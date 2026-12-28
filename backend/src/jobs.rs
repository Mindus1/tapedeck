//! Background work on finished recordings (transcripts, summaries, previews, storage), kept in the `jobs` table so it
//! survives restarts: a job saves its progress as it goes and continues from there.

use crate::{St, ai, cut, library, now, transcode, transcribe};
use rusqlite::{OptionalExtension, params};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lane {
    /// Local transcription and previews take the CPU: one at a time.
    Heavy,
    /// Waits on a cloud API or a download: a few at once.
    Network,
    /// Rewrites or moves a saved MP4 (transcode, download again, embed subtitles, repair the sound, cut, to the archive or
    /// the current folders): one at a time, so none replaces the file under another. Transcodes start only in the set hours unless
    /// asked for by hand.
    Night,
    /// A past stream downloading as a recording of its own: one at a time, which is enough and leaves the connection to
    /// the live captures. It writes no saved file, so it needn't wait for the transcodes.
    Download,
}

impl Lane {
    /// What the UI calls the queue.
    pub fn name(self) -> &'static str {
        match self {
            Lane::Heavy => "local",
            Lane::Network => "online",
            Lane::Night => "files",
            Lane::Download => "downloads",
        }
    }
}

pub fn lane(kind: &str, engine: &str) -> Lane {
    match kind {
        "vod" => Lane::Download,
        "transcode" | "transcode_now" | "redownload" | "subtitles" | "fix_sound" | "archive" | "relayout" | "trim_start" | "trim_end"
        | "split" => Lane::Night,
        "previews" | "verify" => Lane::Heavy,
        "transcribe" if engine == "local" => Lane::Heavy,
        _ => Lane::Network,
    }
}

/// `(id, kind, not_before)` of the queued jobs, oldest first.
pub type Queued = (i64, String, i64);

/// The next job for `for_lane`: the oldest one due. Cloud work waits while the month's budget is used up,
/// queued transcodes for their hours (`window_open`); one asked for by hand (`transcode_now`) doesn't.
pub fn next_job(queued: &[Queued], for_lane: Lane, engine: &str, now: i64, budget_left: bool, window_open: bool) -> Option<i64> {
    queued
        .iter()
        .filter(|(_, kind, not_before)| *not_before <= now && lane(kind, engine) == for_lane)
        .filter(|(_, kind, _)| window_open || kind != "transcode")
        .find(|(_, kind, _)| for_lane != Lane::Network || budget_left || !matches!(kind.as_str(), "transcribe" | "summarize"))
        .map(|(id, ..)| *id)
}

/// A failed attempt is retried after 1, 2, 4 … minutes (at most an hour); after this many it stays failed.
pub const MAX_ATTEMPTS: i64 = 5;

pub fn retry_delay(attempts: i64) -> i64 {
    (60 << attempts.clamp(0, 6)).min(3600)
}

/// Whether this month's cloud spending is under the cap (`None` or 0: no cap).
pub fn budget_left(spent: f64, cap: Option<f64>) -> bool {
    cap.is_none_or(|cap| cap <= 0.0 || spent < cap)
}

/// Why a job didn't finish: worth another attempt later (network, rate limit) or not, or nothing went wrong and it waits
/// for its turn again like one that hasn't begun (`next_job`).
#[derive(Debug)]
pub enum JobError {
    Retry(String),
    Fatal(String),
    Wait(String),
}

impl<E: std::fmt::Display> From<E> for JobError {
    fn from(e: E) -> Self {
        JobError::Fatal(e.to_string())
    }
}

pub struct Job {
    pub id: i64,
    pub kind: String,
    pub history_id: i64,
    pub progress: i64,
    /// What it needs besides its recording, as JSON (`cut::Arg`).
    pub arg: Option<String>,
}

/// Notes `arg` with the job, which is what it goes on from after a restart; false when the job is gone.
pub fn note(db: &rusqlite::Connection, job: &Job, arg: &impl serde::Serialize) -> rusqlite::Result<bool> {
    let arg = serde_json::json!(arg).to_string();
    let noted = db.execute(
        "UPDATE jobs SET arg = ?4 WHERE id = ?1 AND kind = ?2 AND history_id = ?3",
        params![job.id, job.kind, job.history_id, arg],
    )?;
    Ok(noted == 1)
}

/// Queues a job unless one of the same kind for the same recording is already waiting or running; a transcode
/// asked for by hand stands for the scheduled one too. A recording in the trash gets none.
pub fn enqueue(s: &St, kind: &str, history_id: i64) -> rusqlite::Result<()> {
    enqueue_all(s, kind, &[history_id])
}

/// `enqueue` for each of these recordings.
pub fn enqueue_all(s: &St, kind: &str, history_ids: &[i64]) -> rusqlite::Result<()> {
    let insert = "INSERT INTO jobs(kind, history_id, arg, created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?4 WHERE NOT EXISTS(
            SELECT 1 FROM jobs WHERE (kind = ?1 OR (?1 = 'transcode' AND kind = 'transcode_now'))
              AND history_id = ?2 AND state IN ('queued', 'running'))
         AND NOT EXISTS(SELECT 1 FROM history WHERE id = ?2 AND deleted_at IS NOT NULL)";
    add(s, kind, history_ids, None, insert).map(drop)
}

/// Queues a job with an `arg` for a recording that has no other waiting or running, and says whether it did: what it is
/// told (a position in the video) may not hold after another one.
pub fn enqueue_with(s: &St, kind: &str, history_id: i64, arg: &str) -> rusqlite::Result<bool> {
    Ok(enqueue_all_with(s, kind, &[history_id], arg)? == 1)
}

/// `enqueue_with` for each of these recordings; how many of them got the job.
pub fn enqueue_all_with(s: &St, kind: &str, history_ids: &[i64], arg: &str) -> rusqlite::Result<usize> {
    let insert = concat!(
        "INSERT INTO jobs(kind, history_id, arg, created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?4 WHERE NOT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?2 AND state IN ('queued', 'running'))
           AND NOT EXISTS(SELECT 1 FROM history WHERE id = ?2 AND deleted_at IS NOT NULL) AND NOT ",
        cut_pending!("?2")
    );
    add(s, kind, history_ids, Some(arg), insert)
}

/// Runs `insert` for each recording in one commit, as each commit waits for the disk with the database locked: a whole
/// Library's, one by one, took minutes. How many jobs that added.
fn add(s: &St, kind: &str, history_ids: &[i64], arg: Option<&str>, insert: &str) -> rusqlite::Result<usize> {
    let mut added = Vec::new();
    {
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let mut insert = tx.prepare_cached(insert)?;
        for id in history_ids {
            if insert.execute(params![kind, id, arg, now()])? > 0 {
                added.push(id);
            }
        }
        drop(insert);
        tx.commit()?;
    }
    match added[..] {
        [] => return Ok(0),
        [id] => info!("queued {kind} for recording {id}"),
        _ => info!("queued {kind} for {} recordings", added.len()),
    }
    s.changed("jobs");
    s.jobs_wake.notify_waiters();
    Ok(added.len())
}

/// A recording going to the trash takes its jobs along: the waiting and failed ones go (what they cost stays booked,
/// `spending`), and a running one is stopped and waited for, so none touches the files once they move. Dropping its future
/// kills its ffmpeg, and transcode, subtitles, fix_sound, redownload and a cut remove their scratch files. The audio a
/// transcription would have gone on from goes here.
pub async fn cancel(s: &St, history_id: i64) {
    let unfinished = {
        let db = s.db.lock().unwrap();
        let unfinished = cut::leftovers(&db, Some(history_id));
        let _ = db.execute("DELETE FROM jobs WHERE history_id = ?1 AND state != 'done'", [history_id]);
        unfinished
    };
    let tasks: Vec<_> = s.job_tasks.lock().unwrap().extract_if(|_, (id, _)| *id == history_id).map(|(_, (_, task))| task).collect();
    let stopped = !tasks.is_empty();
    for task in tasks {
        task.abort();
        let _ = task.await;
    }
    // a download has one from when it is queued and only ends it at its end: the recording would stay busy, or the next one,
    // which gets its id
    s.progress.lock().unwrap().remove(&history_id);
    s.changed("jobs");
    let video = crate::storage::file_of(s, history_id).ok().flatten();
    // ponytail: a killed streamlink or ffmpeg lets go of its files a moment later, and Windows won't move or remove an
    // open file: asked until it would, for 10 s; waiting for the process itself would need it handed out of the job
    if stopped
        && cfg!(windows)
        && let Some(video) = video.as_ref().filter(|v| v.exists())
    {
        for _ in 0..100 {
            if std::fs::rename(video, video).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    // what a killed ffmpeg or whisper still held open when its job was dropped
    unfinished.iter().for_each(|f| drop(std::fs::remove_file(f)));
    if let Some(video) = video
        && video.extension().is_some_and(|e| e == "mp4")
    {
        transcribe::remove_audio(&video);
    }
}

/// Jobs a stopped run left running start again from their saved progress. A cut that hasn't got to the tables starts over,
/// so what it wrote goes now: its job may be cancelled before it runs. One that has is finished
/// whatever its last attempts came to.
pub fn recover(s: &St) {
    let unfinished = {
        let db = s.db.lock().unwrap();
        let _ = db.execute("UPDATE jobs SET state = 'queued' WHERE state = 'running'", []);
        let _ = db.execute("UPDATE jobs SET state = 'queued', not_before = 0 WHERE state != 'done' AND arg ->> '$.swap' IS NOT NULL", []);
        cut::leftovers(&db, None)
    };
    unfinished.iter().for_each(|f| drop(std::fs::remove_file(f)));
}

/// The month (local time) cloud spending is booked under, as `spending.month` has it.
fn month() -> String {
    crate::local(now()).strftime("%Y-%m").to_string()
}

/// Cloud spending in this month (local time). Read from `spending`, not from the jobs: those go with their recording or
/// from the list, and what they cost was spent all the same.
pub fn spent_this_month(db: &rusqlite::Connection) -> rusqlite::Result<f64> {
    db.query_row("SELECT COALESCE(SUM(usd), 0) FROM spending WHERE month = ?1", [month()], |r| r.get(0))
}

/// Whether this month's budget has room for more cloud work.
pub fn within_budget(s: &St) -> rusqlite::Result<bool> {
    let cap = s.setting("ai_budget_usd").and_then(|v| v.parse().ok());
    Ok(budget_left(spent_this_month(&s.db.lock().unwrap())?, cap))
}

pub async fn worker(s: St, for_lane: Lane) {
    loop {
        let woken = s.jobs_wake.notified(); // before looking, so nothing that changes meanwhile is missed
        match claim(&s, for_lane) {
            Some(job) => {
                run(&s, job).await;
                s.jobs_wake.notify_waiters(); // another lane's job may have waited for this one's recording
            }
            None => {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    _ = woken => {}
                }
            }
        }
    }
}

/// The queued jobs whose recording is free for them. Each `SELECT` inside is run once, not per queued job: a whole
/// Library's jobs may wait, and the database is locked meanwhile.
const CLAIMABLE: &str = "SELECT id, kind, not_before FROM jobs WHERE state = 'queued'
     AND history_id NOT IN (SELECT id FROM history WHERE deleted_at IS NOT NULL)
     -- nothing works on a recording's files while they are cut, downloaded again or move to another folder, and none of
     -- these happens under any
     AND history_id NOT IN (SELECT history_id FROM jobs
        WHERE state = 'running' AND kind IN ('archive', 'relayout', 'trim_start', 'trim_end', 'split', 'redownload'))
     AND (kind NOT IN ('archive', 'relayout', 'trim_start', 'trim_end', 'split', 'redownload')
        OR history_id NOT IN (SELECT history_id FROM jobs WHERE state = 'running'))
     -- nor on a cut one whose files still have to follow (`cut_pending!`), but for the job that sees to it, which goes first
     AND (arg ->> '$.swap' IS NOT NULL OR history_id NOT IN (
        SELECT history_id FROM jobs WHERE state != 'done' AND arg ->> '$.swap' IS NOT NULL
        UNION SELECT arg ->> '$.swap.second' FROM jobs WHERE state != 'done' AND arg ->> '$.swap.second' IS NOT NULL))
     ORDER BY arg ->> '$.swap' IS NULL, id";

/// Takes the next job of the lane, if any; only one worker can claim a job.
fn claim(s: &St, for_lane: Lane) -> Option<Job> {
    let window_open = transcode::transcode_window_open(s);
    let engine = s.setting("ai_engine").unwrap_or_default();
    let budget = within_budget(s).ok()?;
    let db = s.db.lock().unwrap();
    let queued: Vec<Queued> =
        db.prepare(CLAIMABLE).and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()).ok()?;
    let id = next_job(&queued, for_lane, &engine, now(), budget, window_open)?;
    let claimed =
        db.execute("UPDATE jobs SET state = 'running', updated_at = ?2 WHERE id = ?1 AND state = 'queued'", params![id, now()]).ok()?;
    if claimed == 0 {
        return None;
    }
    db.query_row("SELECT id, kind, history_id, progress, arg FROM jobs WHERE id = ?1", [id], |r| {
        Ok(Job { id: r.get(0)?, kind: r.get(1)?, history_id: r.get(2)?, progress: r.get(3)?, arg: r.get(4)? })
    })
    .optional()
    .ok()?
}

/// Runs a job in a task of its own, which `cancel` can stop.
pub(crate) async fn run(s: &St, job: Job) {
    let (id, kind) = (job.id, job.kind.clone());
    info!("job {id} ({kind}) for recording {} started", job.history_id);
    s.changed("jobs");
    let (done, result) = tokio::sync::oneshot::channel();
    let history_id = job.history_id;
    let task = tokio::spawn({
        let s = s.clone();
        async move {
            let _ = done.send(work(&s, &job).await);
        }
    });
    s.job_tasks.lock().unwrap().insert(id, (history_id, task));
    // its recording may have gone to the trash since it was claimed, before `cancel` could find the task
    let gone = s.db.lock().unwrap().query_row("SELECT NOT EXISTS(SELECT 1 FROM jobs WHERE id = ?1)", [id], |r| r.get(0)).unwrap_or(false);
    if gone && let Some((_, task)) = s.job_tasks.lock().unwrap().remove(&id) {
        task.abort();
    }
    let result = result.await;
    s.job_tasks.lock().unwrap().remove(&id);
    let Ok(result) = result else {
        // stopped by `cancel`, which removed its row, or it panicked
        s.encoding.lock().unwrap().remove(&id);
        let failed = "UPDATE jobs SET state = 'failed', error = 'The job stopped before it ended', updated_at = ?2 WHERE id = ?1";
        let _ = s.db.lock().unwrap().execute(failed, params![id, now()]);
        return info!("job {id} ({kind}) stopped before it ended");
    };
    let db = s.db.lock().unwrap();
    // a cut whose files still have to follow the tables is tried until they do
    let (attempts, pending): (i64, bool) = db
        .query_row("SELECT attempts + 1, arg ->> '$.swap' IS NOT NULL FROM jobs WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap_or((MAX_ATTEMPTS, false));
    let _ = match &result {
        Ok(()) => db.execute("UPDATE jobs SET state = 'done', error = NULL, updated_at = ?2 WHERE id = ?1", params![id, now()]),
        Err(JobError::Retry(e)) if pending || attempts < MAX_ATTEMPTS => db.execute(
            "UPDATE jobs SET state = 'queued', attempts = ?2, error = ?3, not_before = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, attempts, e, now() + retry_delay(attempts), now()],
        ),
        Err(JobError::Wait(e)) => {
            db.execute("UPDATE jobs SET state = 'queued', attempts = 0, error = ?2, updated_at = ?3 WHERE id = ?1", params![id, e, now()])
        }
        Err(JobError::Retry(e) | JobError::Fatal(e)) => db.execute(
            "UPDATE jobs SET state = 'failed', attempts = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, attempts, e, now()],
        ),
    };
    drop(db);
    match &result {
        Err(JobError::Retry(e) | JobError::Wait(e)) => warn!("job {id} ({kind}): {e}"),
        Err(JobError::Fatal(e)) => error!("job {id} ({kind}): {e}"),
        Ok(()) => info!("job {id} ({kind}) done"),
    }
    // the replay may have added to the chat
    if kind == "chat" {
        crate::chat_index::index_later(s, history_id);
    }
    s.changed("jobs");
}

async fn work(s: &St, job: &Job) -> Result<(), JobError> {
    match job.kind.as_str() {
        "transcribe" => transcribe::run(s, job).await,
        "summarize" => ai::summarize(s, job).await,
        "previews" => library::previews(s, job).await,
        "transcode" | "transcode_now" => transcode::transcode(s, job).await,
        "verify" => transcode::verify(s, job).await,
        "redownload" => transcode::redownload(s, job).await,
        "subtitles" => transcode::embed_subtitles(s, job).await,
        "fix_sound" => transcode::fix_sound(s, job).await,
        "chat" => crate::chat::replay(s, job).await,
        "archive" => crate::storage::archive_one(s, job).await,
        "relayout" => crate::relayout::run(s, job).await,
        "trim_start" | "trim_end" | "split" => cut::run(s, job).await,
        "vod" => crate::finalize::download_vod(s, job).await,
        other => Err(JobError::Fatal(format!("Unknown job {other}"))),
    }
}

/// Adds what a request cost to the job, which shows it, and to the month's spending, which the budget goes by.
pub fn add_cost(s: &St, job: &Job, usd: f64) {
    if usd > 0.0 {
        let db = s.db.lock().unwrap();
        let _ = db.execute("UPDATE jobs SET cost_usd = cost_usd + ?2, updated_at = ?3 WHERE id = ?1", params![job.id, usd, now()]);
        let booked = "INSERT INTO spending(month, usd) VALUES (?1, ?2) ON CONFLICT(month) DO UPDATE SET usd = usd + excluded.usd";
        let _ = db.execute(booked, params![month(), usd]);
    }
}

#[cfg(test)]
mod tests {
    use super::{Job, Lane, budget_left, claim, enqueue, next_job, recover, retry_delay, run};
    use crate::{St, all};

    fn job_row(s: &St, id: i64) -> (String, i64, Option<String>, i64) {
        s.db.lock()
            .unwrap()
            .query_row("SELECT state, attempts, error, not_before FROM jobs WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap()
    }

    /// A Twitch recording whose redownload fails with a retry: no Twitch Client ID is set.
    fn retrying_redownload(s: &St) {
        crate::seed(
            s,
            "INSERT INTO history(id, login, started_at, status, file, user_id, stream_id) VALUES (1, 'chan', 0, 'done', 'rec.mp4', 'u', 's')",
        );
    }

    #[test]
    fn picks_jobs_by_lane_due_time_and_budget() {
        let queued = [(1, "transcribe".to_string(), 0), (2, "summarize".to_string(), 0), (3, "transcribe".to_string(), 500)];
        // cloud transcription: both kinds wait on the network
        assert_eq!(next_job(&queued, Lane::Network, "cloud", 100, true, true), Some(1));
        assert_eq!(next_job(&queued, Lane::Heavy, "cloud", 100, true, true), None);
        // local whisper: transcripts take the heavy lane, summaries still the network one
        assert_eq!(next_job(&queued, Lane::Heavy, "local", 100, false, true), Some(1));
        assert_eq!(next_job(&queued, Lane::Network, "local", 100, true, true), Some(2));
        assert_eq!(next_job(&queued, Lane::Network, "cloud", 100, false, true), None); // budget used up
        assert_eq!(next_job(&queued[2..], Lane::Network, "cloud", 100, true, true), None); // retry not due yet
        let previews = [(4, "previews".to_string(), 0)];
        assert_eq!(next_job(&previews, Lane::Heavy, "cloud", 100, false, true), Some(4)); // on the CPU, whatever the budget
        // everything that rewrites a saved MP4 takes turns
        let storage = [(5, "transcode".to_string(), 0), (6, "redownload".to_string(), 0), (8, "subtitles".to_string(), 0)];
        assert_eq!(next_job(&storage, Lane::Night, "cloud", 100, false, true), Some(5));
        assert_eq!(next_job(&storage, Lane::Night, "cloud", 100, false, false), Some(6)); // outside the hours, only transcodes wait
        assert_eq!(next_job(&storage[2..], Lane::Night, "cloud", 100, false, false), Some(8));
        let asked = [(7, "transcode_now".to_string(), 0)];
        assert_eq!(next_job(&asked, Lane::Night, "cloud", 100, false, false), Some(7));
        assert_eq!(next_job(&storage, Lane::Network, "cloud", 100, false, true), None);
        // a past stream downloads in a queue of its own: it doesn't wait for transcodes, held back or not
        let behind = [(1, "transcode".to_string(), 0), (2, "transcode".to_string(), 0), (3, "vod".to_string(), 0)];
        assert_eq!(next_job(&behind, Lane::Download, "cloud", 100, false, false), Some(3));
        assert_eq!(next_job(&behind, Lane::Night, "cloud", 100, false, false), None);
        assert_eq!(next_job(&behind, Lane::Night, "cloud", 100, false, true), Some(1));
    }

    #[test]
    fn backs_off_and_caps_spending() {
        assert_eq!(retry_delay(1), 120);
        assert_eq!(retry_delay(10), 3600);
        assert!(budget_left(4.99, Some(5.0)));
        assert!(!budget_left(5.0, Some(5.0)));
        assert!(budget_left(100.0, None));
        assert!(budget_left(100.0, Some(0.0)));
    }

    #[test]
    fn queues_a_kind_once_per_recording_until_it_is_done() {
        let s = crate::test_state();
        let count = |s: &St| -> i64 { s.db.lock().unwrap().query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get(0)).unwrap() };
        enqueue(&s, "previews", 1).unwrap();
        enqueue(&s, "previews", 1).unwrap();
        enqueue(&s, "verify", 1).unwrap();
        assert_eq!(count(&s), 2);
        crate::seed(&s, "UPDATE jobs SET state = 'done'");
        enqueue(&s, "previews", 1).unwrap();
        assert_eq!(count(&s), 3);
    }

    #[test]
    fn queues_many_with_one_change() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, deleted_at) VALUES (4, 'chan', 0, 'done', 1)");
        enqueue(&s, "previews", 2).unwrap();
        let mut events = s.events.subscribe();
        // one that has it, one named twice and one in the trash
        super::enqueue_all(&s, "previews", &[1, 2, 3, 3, 4]).unwrap();
        assert_eq!(crate::all::<i64>(&s, "SELECT history_id FROM jobs ORDER BY id"), [2, 1, 3]);
        assert_eq!((events.try_recv().is_ok(), events.try_recv().is_err()), (true, true));
        // none of them is free for a job that wants its recording to itself, and that changes nothing
        assert_eq!(super::enqueue_all_with(&s, "relayout", &[1, 2, 5], "{}").unwrap(), 1);
        events = s.events.subscribe();
        assert_eq!(super::enqueue_all_with(&s, "relayout", &[1, 2, 5], "{}").unwrap(), 0);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn claims_each_job_once_and_requeues_interrupted_ones() {
        let s = crate::test_state();
        enqueue(&s, "previews", 1).unwrap();
        assert!(claim(&s, Lane::Network).is_none());
        let job = claim(&s, Lane::Heavy).unwrap();
        assert_eq!((job.kind.as_str(), job.history_id, job_row(&s, job.id).0.as_str()), ("previews", 1, "running"));
        assert!(claim(&s, Lane::Heavy).is_none());
        recover(&s);
        assert_eq!(job_row(&s, job.id).0, "queued");
        assert_eq!(claim(&s, Lane::Heavy).map(|j| j.id), Some(job.id));
    }

    #[test]
    fn claims_no_job_of_a_recording_in_the_trash() {
        let s = crate::test_state();
        enqueue(&s, "previews", 1).unwrap();
        // trashed after it was queued, before a worker got to it
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, deleted_at) VALUES (1, 'chan', 0, 'done', 1)");
        assert!(claim(&s, Lane::Heavy).is_none());
    }

    #[test]
    fn nothing_touches_a_recording_while_it_moves_to_the_archive() {
        let s = crate::test_state();
        let running = |kind: &str, id: i64| {
            crate::exec(
                &s,
                "INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES (?1, ?2, 'running', 0, 0)",
                rusqlite::params![kind, id],
            )
        };
        running("archive", 1);
        enqueue(&s, "previews", 1).unwrap();
        enqueue(&s, "previews", 2).unwrap();
        assert_eq!(claim(&s, Lane::Heavy).map(|j| j.history_id), Some(2));
        assert!(claim(&s, Lane::Heavy).is_none());

        running("transcribe", 3);
        enqueue(&s, "archive", 3).unwrap();
        assert!(claim(&s, Lane::Night).is_none(), "it waits for the recording's other work");

        // as one to the current folders
        assert_eq!(super::lane("relayout", "cloud"), Lane::Night);
        running("relayout", 4);
        enqueue(&s, "previews", 4).unwrap();
        assert!(claim(&s, Lane::Heavy).is_none());
        enqueue(&s, "relayout", 3).unwrap();
        assert!(claim(&s, Lane::Night).is_none());
    }

    #[tokio::test]
    async fn a_job_held_back_by_another_runs_as_soon_as_that_one_ends() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'chan', 0, 'done', 'gone.mp4')");
        enqueue(&s, "relayout", 1).unwrap();
        enqueue(&s, "previews", 1).unwrap();
        let workers = [Lane::Night, Lane::Heavy].map(|lane| tokio::spawn(super::worker(s.clone(), lane)));
        // well before a worker looks by itself, every 30 s
        crate::until(|| crate::one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE state IN ('queued', 'running')") == 0).await;
        workers.iter().for_each(|w| w.abort());
    }

    #[test]
    fn a_cut_has_its_recording_to_itself() {
        let s = crate::test_state();
        let jobs = |sql: &str| {
            crate::seed(
                &s,
                &format!("DELETE FROM jobs; INSERT INTO jobs(id, kind, history_id, state, arg, created_at, updated_at) VALUES {sql}"),
            )
        };
        // downloaded again, it is another file, with times of its own for a transcription to go by
        for kind in ["trim_start", "trim_end", "split", "redownload"] {
            // nothing else reads or writes the file meanwhile, and it waits for what does
            jobs(&format!(
                "(1, '{kind}', 1, 'running', '{{}}', 0, 0), (2, 'previews', 1, 'queued', NULL, 0, 0), (3, 'previews', 2, 'queued', NULL, 0, 0)"
            ));
            assert_eq!(claim(&s, Lane::Heavy).map(|j| j.id), Some(3), "{kind}");
            jobs(&format!("(1, 'verify', 1, 'running', NULL, 0, 0), (2, '{kind}', 1, 'queued', '{{\"at\":20}}', 0, 0)"));
            assert!(claim(&s, Lane::Night).is_none(), "{kind}");
            crate::seed(&s, "UPDATE jobs SET state = 'done' WHERE id = 1");
            assert_eq!(claim(&s, Lane::Night).and_then(|j| j.arg).as_deref(), Some("{\"at\":20}"));
        }
        // its file still has to be swapped: nothing works on either half, and it goes before older jobs
        jobs(
            r#"(1, 'redownload', 5, 'queued', NULL, 0, 0), (2, 'split', 1, 'queued', '{"swap":{"second":2}}', 0, 0),
               (3, 'previews', 1, 'queued', NULL, 0, 0), (4, 'previews', 2, 'queued', NULL, 0, 0)"#,
        );
        assert!(claim(&s, Lane::Heavy).is_none());
        assert_eq!(claim(&s, Lane::Night).map(|j| j.id), Some(2));
        crate::seed(&s, "UPDATE jobs SET state = 'done' WHERE id = 2");
        assert_eq!([claim(&s, Lane::Heavy), claim(&s, Lane::Heavy)].map(|j| j.map(|j| j.id)), [Some(3), Some(4)]);
    }

    #[test]
    fn looks_for_a_job_without_going_through_all_of_them_for_each() {
        let plan = crate::plan_of(&crate::db::test_db(), super::CLAIMABLE);
        assert!(plan.iter().any(|step| step.contains("SUBQUERY")) && !plan.iter().any(|step| step.contains("CORRELATED")), "{plan:#?}");
    }

    #[test]
    fn queues_a_cut_only_for_a_recording_without_other_jobs() {
        let s = crate::test_state();
        enqueue(&s, "previews", 1).unwrap();
        assert!(!super::enqueue_with(&s, "split", 1, "{}").unwrap());
        crate::seed(&s, "UPDATE jobs SET state = 'failed'");
        assert!(super::enqueue_with(&s, "split", 1, "{}").unwrap());
        // two at once: the second's position may be another one after the first
        assert!(!super::enqueue_with(&s, "trim_start", 1, "{}").unwrap());
        crate::seed(&s, r#"UPDATE jobs SET state = 'failed', arg = '{"swap":{"second":2}}' WHERE kind = 'split'"#);
        assert!(!super::enqueue_with(&s, "split", 2, "{}").unwrap());
        assert!(super::enqueue_with(&s, "split", 3, "{}").unwrap());
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, deleted_at) VALUES (4, 'chan', 0, 'done', 1)");
        assert!(!super::enqueue_with(&s, "split", 4, "{}").unwrap());
    }

    #[test]
    fn a_transcode_by_hand_stands_for_the_scheduled_one() {
        let s = crate::test_state();
        enqueue(&s, "transcode_now", 1).unwrap();
        enqueue(&s, "transcode", 1).unwrap();
        enqueue(&s, "transcode", 2).unwrap();
        enqueue(&s, "transcode_now", 2).unwrap(); // by hand runs now, outside the set hours
        assert_eq!(all::<String>(&s, "SELECT kind FROM jobs ORDER BY id"), ["transcode_now", "transcode", "transcode_now"]);
    }

    #[test]
    fn holds_back_cloud_work_over_budget_and_transcodes_by_day() {
        let s = crate::test_state();
        s.set_setting("ai_budget_usd", "1").unwrap();
        enqueue(&s, "summarize", 1).unwrap();
        enqueue(&s, "transcode", 1).unwrap();
        let job = crate::job("summarize", 1);
        super::add_cost(&s, &job, 0.0);
        super::add_cost(&s, &job, 0.75);
        super::add_cost(&s, &job, 0.5);
        // spending of an earlier month doesn't count
        crate::seed(&s, "INSERT INTO spending(month, usd) VALUES ('2000-01', 9)");
        assert_eq!(super::spent_this_month(&s.db.lock().unwrap()).unwrap(), 1.25);
        assert!(claim(&s, Lane::Network).is_none());
        assert_eq!(claim(&s, Lane::Night).is_some(), crate::transcode::transcode_window_open(&s));
        // the job shows what it cost, and the month keeps it when the job goes with its recording
        assert_eq!(crate::one::<f64>(&s, "SELECT cost_usd FROM jobs WHERE kind = 'summarize'"), 1.25);
        crate::storage::forget(&s, 1).unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        assert_eq!(super::spent_this_month(&s.db.lock().unwrap()).unwrap(), 1.25);
    }

    #[tokio::test]
    async fn records_how_a_job_ended() {
        let s = crate::test_state();
        retrying_redownload(&s);
        enqueue(&s, "nonsense", 1).unwrap();
        enqueue(&s, "redownload", 1).unwrap();
        run(&s, crate::job("nonsense", 1)).await;
        assert_eq!(job_row(&s, 1), ("failed".into(), 1, Some("Unknown job nonsense".into()), 0));

        run(&s, Job { id: 2, ..crate::job("redownload", 1) }).await;
        let (state, attempts, error, not_before) = job_row(&s, 2);
        assert_eq!((state.as_str(), attempts, error.as_deref()), ("queued", 1, Some(crate::twitch::NOT_SET_UP)));
        assert!(not_before >= crate::now() + retry_delay(1) - 5);
        crate::seed(&s, "UPDATE jobs SET attempts = 4 WHERE id = 2");
        run(&s, Job { id: 2, ..crate::job("redownload", 1) }).await;
        assert_eq!(job_row(&s, 2).0, "failed"); // out of attempts
    }

    #[tokio::test]
    async fn a_recording_its_disk_has_no_room_for_isnt_written_again() {
        let s = crate::test_state();
        s.set_setting("transcode_codec", "hevc").unwrap();
        let dir = crate::test_dir("no-room-again");
        let video = dir.join("rec.mp4");
        // more than the disk has, and none of it taken
        let file = std::fs::File::create(&video).unwrap();
        #[cfg(windows)] // which would set it aside
        std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(&video).output().unwrap();
        file.set_len(15 << 40).unwrap();
        crate::saved(&s, 1, "chan", 0, &video);
        // what a stopped move to another disk had copied; a folder, so that nothing fills this disk if it isn't refused
        let copy = dir.join("moved.mp4");
        std::fs::create_dir(&copy).unwrap();
        let moving = serde_json::json!({ "swap": { "from": &video, "to": &copy, "folder": false } }).to_string();
        let work = |kind: &str| {
            let (s, job) = (s.clone(), Job { arg: Some(moving.clone()), ..crate::job(kind, 1) });
            async move { super::work(&s, &job).await }
        };
        for kind in ["transcode_now", "subtitles", "relayout"] {
            let result = work(kind).await;
            assert!(matches!(&result, Err(super::JobError::Fatal(e)) if e == crate::storage::NO_ROOM), "{kind}: {result:?}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is written, and the copy is gone");
        // the nightly one is asked for again every night, and would wait for Retry once it failed
        work("transcode").await.unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT transcoded FROM history"), 0);
    }

    #[tokio::test]
    async fn a_stopped_job_leaves_no_progress_behind() {
        let s = crate::test_state();
        let task = tokio::spawn({
            let s = s.clone();
            async move {
                s.set_progress(1, crate::Step::Joining, 0);
                std::future::pending().await
            }
        });
        s.job_tasks.lock().unwrap().insert(5, (1, task));
        crate::until(|| !s.progress.lock().unwrap().is_empty()).await;
        super::cancel(&s, 1).await;
        assert!(s.begin_progress(1, crate::Step::Trimming), "it would be busy until a restart");
    }

    #[tokio::test]
    async fn a_pending_swap_is_tried_until_it_is_done() {
        let s = crate::test_state();
        let arg = r#"{"swap":{"second":null}}"#;
        crate::seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (1, 'chan', 0, 60, 'done', '/no/such/folder/a.mp4');
                 INSERT INTO jobs(id, kind, history_id, state, attempts, arg, created_at, updated_at) VALUES (1, 'trim_end', 1, 'running', 30, '{arg}', 0, 0)"
            ),
        );
        run(&s, Job { arg: Some(arg.into()), ..crate::job("trim_end", 1) }).await;
        assert_eq!((job_row(&s, 1).0.as_str(), job_row(&s, 1).1), ("queued", 31));
    }

    #[tokio::test]
    async fn marks_finished_jobs_done() {
        let reply = serde_json::json!({"choices": [{"message": {"content": "{\"summary\": \"GG\", \"moments\": []}"}}]});
        let (url, _) = crate::ai::mock_tests::mock(vec![(200, reply)]).await;
        let s = crate::ai::mock_tests::state(&url);
        crate::seed(
            &s,
            "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (7, 0, 1000, 'gg');
                 UPDATE jobs SET error = 'earlier attempt' WHERE id = 1;",
        );
        run(&s, crate::job("summarize", 7)).await;
        assert_eq!(job_row(&s, 1), ("done".into(), 0, None, 0));
    }

    #[tokio::test]
    async fn a_worker_runs_due_jobs_of_its_lane() {
        let s = crate::test_state();
        retrying_redownload(&s);
        enqueue(&s, "redownload", 1).unwrap();
        let worker = tokio::spawn(super::worker(s.clone(), Lane::Night));
        crate::until(|| job_row(&s, 1).1 > 0).await;
        worker.abort();
        assert_eq!(job_row(&s, 1).0, "queued"); // to be retried later
    }
}
