//! Trims the start or end off a saved recording, or splits it in two: the plan, the tables and the job that does it.

use crate::{
    St, Step,
    ai::Summary,
    capture::{Gap, video_offset, wall_offset},
    chat::{ChatLine, chat_file},
    finalize::{self, history_titles},
    jobs::{self, Job, JobError},
    library, naming,
    recorder::BoxErr,
    storage::{self, Working},
    transcode::{duration, ffprobe, probe, saved_mp4},
    transcribe,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// A cut through a saved recording, at seconds into its video: what is before or after it goes, or both stay as two.
#[derive(Debug, PartialEq)]
pub enum Cut {
    Start(f64),
    End(f64),
    Split(f64),
}

impl Cut {
    /// The cut a job of `kind` makes.
    pub fn parse(kind: &str, at: f64) -> Option<Cut> {
        match kind {
            "trim_start" => Some(Cut::Start(at)),
            "trim_end" => Some(Cut::End(at)),
            "split" => Some(Cut::Split(at)),
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Cut::Start(_) => "trim_start",
            Cut::End(_) => "trim_end",
            Cut::Split(_) => "split",
        }
    }

    pub fn at(&self) -> f64 {
        let (Cut::Start(at) | Cut::End(at) | Cut::Split(at)) = self;
        *at
    }

    /// The database counts a recording's wall clock in whole seconds.
    fn second(&self) -> i64 {
        self.at().round() as i64
    }

    /// Transcript lines are finer than that, and have to move by what the video does.
    fn ms(&self) -> i64 {
        (self.at() * 1000.0).round() as i64
    }
}

/// Whether both sides of the cut stay at least 10 seconds long.
pub fn valid(cut: &Cut, length: f64) -> bool {
    (10.0..=length - 10.0).contains(&cut.at())
}

/// Where a lossless cut at `at` can begin: the last keyframe at or before it. Without video any position will do.
pub fn keyframe_before(keyframes: &[f64], at: f64) -> f64 {
    keyframes.iter().copied().filter(|k| *k <= at).reduce(f64::max).unwrap_or(at)
}

/// What a cut leaves, as wall-clock `(started_at, ended_at)`.
#[derive(Debug, PartialEq)]
pub struct Plan {
    /// What the recording keeps.
    pub first: (i64, i64),
    /// The new recording's, for a split.
    pub second: Option<(i64, i64)>,
    /// How many seconds earlier in its video everything after the cut is now.
    pub shift: i64,
}

/// A gap the video leaves out right at the cut belongs to neither side: what is before the cut ends where its last
/// second does, what is after it starts where the video goes on.
pub fn plan(cut: &Cut, started_at: i64, ended_at: i64, gaps: &[Gap]) -> Plan {
    let k = cut.second();
    let before = (started_at, started_at + wall_offset(k - 1, gaps) + 1);
    let after = (started_at + wall_offset(k, gaps), ended_at);
    match cut {
        Cut::Start(_) => Plan { first: after, second: None, shift: k },
        Cut::End(_) => Plan { first: before, second: None, shift: 0 },
        Cut::Split(_) => Plan { first: before, second: Some(after), shift: k },
    }
}

/// Writes a cut into every table tied to the video; `bytes` is the size of the kept (or first) file, `second` a split's
/// other file and its size. Returns the new recording's id for a split. `plan` is `cut`'s own, and `cut` is at the very
/// time the new file begins (its keyframe): the tables move by it. Runs on a connection whose transaction the caller
/// opened: the job notes in the same one that its file still has to be swapped, and neither may be there without the
/// other.
pub fn apply(db: &Connection, id: i64, cut: &Cut, plan: &Plan, bytes: i64, second: Option<(&str, i64)>) -> rusqlite::Result<Option<i64>> {
    let Some(range) = plan.second else {
        let keep = if matches!(cut, Cut::Start(_)) { keep_after } else { keep_before };
        keep(db, id, cut, plan.first, bytes)?;
        return Ok(None);
    };
    let (second_file, second_bytes) = second.ok_or(rusqlite::Error::InvalidQuery)?;
    // the second is a copy of the whole recording with its start trimmed, the first then loses its end
    let own = columns(db, "history")?;
    db.execute(&format!("INSERT INTO history({own}) SELECT {own} FROM history WHERE id = ?1"), [id])?;
    let second = db.last_insert_rowid();
    db.execute("UPDATE history SET file = ?2 WHERE id = ?1", params![second, second_file])?;
    for table in SHARED {
        let own = columns(db, table)?;
        db.execute(&format!("INSERT INTO {table}(history_id, {own}) SELECT ?2, {own} FROM {table} WHERE history_id = ?1"), [id, second])?;
    }
    // who hasn't come to the second yet hasn't started it
    db.execute("DELETE FROM watch_progress WHERE history_id = ?1 AND position <= ?2", params![second, cut.at()])?;
    // moved, not copied: a clip is one file, and its share links open it only through its own recording
    db.execute("UPDATE clips SET history_id = ?2 WHERE history_id = ?1 AND start >= ?3", params![id, second, cut.at()])?;
    db.execute("UPDATE share_items SET history_id = ?1 WHERE clip_id IN (SELECT id FROM clips WHERE history_id = ?1)", [second])?;
    keep_after(db, second, cut, range, second_bytes)?;
    keep_before(db, id, cut, plan.first, bytes)?;
    Ok(Some(second))
}

/// The tables of which a split's second recording gets a copy, before each half loses what is on the other's side.
const SHARED: [&str; 6] = ["gaps", "stream_events", "bookmarks", "transcript_segments", "watch_progress", "stars"];

/// The columns a copied row takes along, from the database, so one added later is copied too.
fn columns(db: &Connection, table: &str) -> rusqlite::Result<String> {
    db.query_row("SELECT group_concat(name) FROM pragma_table_info(?1) WHERE name NOT IN ('id', 'history_id')", [table], |r| r.get(0))
}

/// The clips a split moved to recording `second`, as `(id, file)`: their files are still named after the first.
fn moved_clips(db: &Connection, second: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    db.prepare("SELECT id, file FROM clips WHERE history_id = ?1 ORDER BY id")?
        .query_map([second], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Leaves recording `id` with what its video shows from the cut on. Only the cut's side is looked at: what lies past the
/// recording's other edge (a bookmark at its very end, the viewers of a stream that went on) stays as it was.
fn keep_after(db: &Connection, id: i64, cut: &Cut, range: (i64, i64), bytes: i64) -> rusqlite::Result<()> {
    let (start, k, ms, at) = (range.0, cut.second(), cut.ms(), cut.at());
    let (login, started_at): (String, i64) =
        db.query_row("SELECT login, started_at FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    // a bookmark in a gap right before the new start is shown where the video goes on, which is kept
    let cut_at = started_at + wall_offset(k - 1, &crate::api::gaps_of(db, id, started_at)?) + 1;
    db.execute("DELETE FROM bookmarks WHERE history_id = ?1 AND t < ?2 * 1000", params![id, cut_at])?;
    db.execute("UPDATE bookmarks SET t = ?2 * 1000 + t % 1000 WHERE history_id = ?1 AND t < ?2 * 1000", params![id, start])?;

    db.execute("DELETE FROM gaps WHERE history_id = ?1 AND to_at <= ?2", params![id, start])?;
    db.execute("UPDATE gaps SET from_at = ?2 WHERE history_id = ?1 AND from_at < ?2", params![id, start])?;

    // The stream still shows at the new start what it last did before it. The category is the last row's; the title may
    // be an older row's, since not every row has one (a category from the VOD, a placeholder title).
    let last: Option<(Option<String>, Option<String>, Option<i64>)> = db
        .query_row(
            "SELECT title, game_name, viewer_count FROM stream_events WHERE history_id = ?1 AND at <= ?2 ORDER BY at DESC, id DESC LIMIT 1",
            params![id, start],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((title, game, viewers)) = last {
        let titles = history_titles(db, id, &login, started_at, start)?;
        let title = titles.into_iter().rfind(|c| c.start <= start - started_at).map(|c| c.title).or(title);
        db.execute("DELETE FROM stream_events WHERE history_id = ?1 AND at <= ?2", params![id, start])?;
        db.execute(
            "INSERT INTO stream_events(history_id, at, title, game_name, viewer_count) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, start, title, game, viewers],
        )?;
    }

    // a line of no length at the cut itself comes after it
    db.execute("DELETE FROM transcript_segments WHERE history_id = ?1 AND end_ms <= ?2 AND start_ms < ?2", params![id, ms])?;
    db.execute(
        "UPDATE transcript_segments SET start_ms = MAX(0, start_ms - ?2), end_ms = end_ms - ?2 WHERE history_id = ?1",
        params![id, ms],
    )?;
    // not clamped: a clip is a file of its own and stays, also where the video no longer has its range
    db.execute("UPDATE clips SET start = start - ?2, end = end - ?2 WHERE history_id = ?1", params![id, at])?;
    db.execute("UPDATE watch_progress SET position = MAX(0, position - ?2) WHERE history_id = ?1", params![id, at])?;
    set_range(db, id, range, bytes, k)
}

/// Leaves recording `id` with what its video shows before the cut; its other edge is left alone like `keep_after`'s, so
/// a missed start stays noted.
fn keep_before(db: &Connection, id: i64, cut: &Cut, range: (i64, i64), bytes: i64) -> rusqlite::Result<()> {
    let (end, ms) = (range.1, cut.ms());
    // the recording went on with another stream and has that one's id: none of it is left, and downloading it again
    // would replace the video with that stream's
    db.execute(
        "UPDATE history SET stream_id = NULL WHERE id = ?1
         AND EXISTS(SELECT 1 FROM gaps WHERE history_id = ?1 AND cause = 'offline' AND from_at >= ?2)",
        params![id, end],
    )?;
    db.execute("DELETE FROM gaps WHERE history_id = ?1 AND from_at >= ?2", params![id, end])?;
    db.execute("UPDATE gaps SET to_at = ?2 WHERE history_id = ?1 AND to_at > ?2", params![id, end])?;
    db.execute("DELETE FROM stream_events WHERE history_id = ?1 AND at >= ?2", params![id, end])?;
    db.execute("DELETE FROM bookmarks WHERE history_id = ?1 AND t >= ?2 * 1000", params![id, end])?;
    db.execute("DELETE FROM transcript_segments WHERE history_id = ?1 AND start_ms >= ?2", params![id, ms])?;
    // subtitles put into the video mustn't outlast it
    db.execute("UPDATE transcript_segments SET end_ms = MIN(end_ms, ?2) WHERE history_id = ?1", params![id, ms])?;
    // to the second, as `video_secs!` counts the length this is compared with
    db.execute("UPDATE watch_progress SET position = MIN(position, ?2) WHERE history_id = ?1", params![id, cut.second()])?;
    set_range(db, id, range, bytes, 0)
}

/// The recording's new range and size, and its summary's moments `shift` seconds earlier, those inside the video. Needs
/// the gaps as they are after the cut, since the video's length comes from them.
fn set_range(db: &Connection, id: i64, (started_at, ended_at): (i64, i64), bytes: i64, shift: i64) -> rusqlite::Result<()> {
    // The size before a transcode goes along in proportion, or what was cut off would count as saved by it. The file is
    // a new one: whether it is damaged is for the next integrity check to say.
    db.execute(
        "UPDATE history SET started_at = ?2, ended_at = ?3, bytes = ?4, previews = 0, checked_at = NULL, damaged = NULL,
            original_bytes = CAST(1.0 * original_bytes * ?4 / bytes AS INTEGER) WHERE id = ?1",
        params![id, started_at, ended_at, bytes],
    )?;
    let (summary, length): (Option<String>, i64) =
        db.query_row(concat!("SELECT summary, ", video_secs!(), " FROM history WHERE id = ?1"), [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if let Some(mut summary) = summary.and_then(|s| serde_json::from_str::<Summary>(&s).ok()) {
        summary.moments.iter_mut().for_each(|m| m.at -= shift);
        summary.moments.retain(|m| (0..length).contains(&m.at));
        db.execute("UPDATE history SET summary = ?2 WHERE id = ?1", params![id, serde_json::json!(summary).to_string()])?;
    }
    Ok(())
}

pub const TOO_SHORT: &str = "Both sides of a cut must be at least 10 seconds long";
pub const BUSY: &str = "This recording is busy: wait for its other jobs to finish";
const NO_KEYFRAME: &str = "The video can only be cut at a keyframe, and the one before this position leaves less than 10 seconds";
const CHANGED: &str = "The recording has changed since this cut was asked for";

/// What a cut's job keeps in `jobs.arg`.
#[derive(Serialize, Deserialize, Default)]
pub struct Arg {
    /// Where to cut, in seconds into the video; once that is done, how much went (for a split: where it was), for Activity.
    #[serde(default)]
    pub at: f64,
    /// The video's length when the cut was asked for: after another cut or a new download, `at` is another moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<i64>,
    /// The tables are cut, the files still have to follow. Only there after `apply`, in whose transaction it is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap: Option<Swap>,
}

#[derive(Serialize, Deserialize)]
pub struct Swap {
    /// A split's new recording. Its row has the name its file is to get.
    second: Option<i64>,
    /// An empty file by that name is the one `place_second` made to keep it, not somebody else's.
    #[serde(default)]
    reserved: bool,
    /// Whether the transcript was complete, so the new files get a new `.vtt`; if not, the old one goes. Without one, the
    /// `.vtt` isn't from our transcript and stays. Noted once: the first run of `finish` already changes the files that tell.
    subtitles: Option<bool>,
}

/// What a cut writes beside the video until its files are swapped: the new file, a split's second, and their tags. All that
/// a cut that doesn't get to the tables ever removes. No recording's file can have such a name, since it ends in `.mp4` (an
/// old one in `.ts`), and a folder by it stays: they are only ever removed as files.
fn scratch(video: &Path) -> [PathBuf; 3] {
    ["cut.tmp", "cut2.tmp", "cut.ffmeta"].map(|ext| video.with_extension(ext))
}

/// Removes the scratch files of this video when dropped.
struct Unfinished<'a>(&'a Path);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        scratch(self.0).iter().for_each(|f| drop(std::fs::remove_file(f)));
    }
}

/// Cuts a saved recording. The new files are written beside the old one first, which stays whole until the tables are
/// cut; from that transaction on the job only finishes, however often it is started again, and never cuts twice.
pub async fn run(s: &St, job: &Job) -> Result<(), JobError> {
    let arg: Arg = serde_json::from_str(job.arg.as_deref().unwrap_or_default())?;
    if !s.begin_progress(job.history_id, Step::Trimming) {
        return Err(JobError::Retry("A clip is being cut from the recording".into()));
    }
    let _cutting = Working(s, job.history_id, Step::Trimming);
    let arg = if arg.swap.is_some() { arg } else { cut_video(s, job, arg).await? };
    // whatever is in the way (a file open elsewhere, a disk that is gone) may pass, and the tables can't go back
    finish(s, job, &arg).await.map_err(|e| JobError::Retry(e.to_string()))
}

/// Writes the new files, then cuts the tables and notes the swap in one transaction. Stopped or failed before that, it
/// takes its files along, and the recording is as it was.
async fn cut_video(s: &St, job: &Job, asked: Arg) -> Result<Arg, JobError> {
    let id = job.history_id;
    // before anything that cleans up: the scratch files are then the only ones that fit the tables
    if storage::cut_pending(&s.db.lock().unwrap(), id)? {
        return Err(JobError::Retry(BUSY.into()));
    }
    let (video, ..) = saved_mp4(s, id)?;
    let [tmp, second_tmp, meta] = scratch(&video);
    let unfinished = Unfinished(&video);
    let (started_at, ended_at, length): (i64, i64, i64) = s.db.lock().unwrap().query_row(
        concat!("SELECT started_at, COALESCE(ended_at, started_at), ", video_secs!(), " FROM history WHERE id = ?1"),
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if asked.length.is_some_and(|l| l != length) {
        return Err(JobError::Fatal(CHANGED.into()));
    }
    let in_file = duration(&video).await.ok_or_else(|| JobError::Fatal("The video's length can't be read".into()))?;
    // the tables and the file can differ by a little: the cut has to lie inside both
    let shorter = in_file.min(length as f64);
    let parse = |at| Cut::parse(&job.kind, at).ok_or_else(|| JobError::Fatal(format!("Unknown job {}", job.kind)));
    let mut cut = parse(asked.at)?;
    if !valid(&cut, shorter) {
        return Err(JobError::Fatal(TOO_SHORT.into()));
    }
    if !matches!(cut, Cut::End(_)) {
        let found = keyframes(&video, asked.at).await.ok_or_else(|| JobError::Retry("The video's keyframes can't be read".into()))?;
        cut = parse(keyframe_before(&found, asked.at))?;
        if !valid(&cut, shorter) {
            return Err(JobError::Fatal(NO_KEYFRAME.into()));
        }
    }
    let (plan, metadata) = {
        let mut db = s.db.lock().unwrap();
        let plan = plan(&cut, started_at, ended_at, &crate::api::gaps_of(&db, id, started_at)?);
        // the tags and chapters the tables will give once cut: cut here, read, and rolled back
        let tx = db.transaction()?;
        let new = apply(&tx, id, &cut, &plan, 0, Some(("", 0)))?;
        let metadata = (metadata(&tx, id)?, new.map(|new| metadata(&tx, new)).transpose()?);
        (plan, metadata)
    };
    let kept = match cut {
        Cut::Start(at) => in_file - at,
        Cut::End(at) => at,
        Cut::Split(_) => in_file,
    };
    storage::room_for(&video, (std::fs::metadata(&video)?.len() as f64 * kept / in_file) as u64)?;
    let side = async |after: bool, out: &Path, text: &str| -> Result<i64, JobError> {
        std::fs::write(&meta, text)?;
        write_side(s, id, (&video, in_file), &meta, out, (cut.at(), after)).await
    };
    let bytes = side(matches!(cut, Cut::Start(_)), &tmp, &metadata.0).await?;
    let second = match &metadata.1 {
        Some(text) => {
            let bytes = side(true, &second_tmp, text).await?;
            let (s, video) = (s.clone(), video.clone());
            Some((tokio::task::spawn_blocking(move || second_path(&s, &video)).await??, bytes))
        }
        None => None,
    };
    let has_vtt = video.with_extension("vtt").try_exists()?;
    let mut db = s.db.lock().unwrap();
    let tx = db.transaction()?;
    // a recording may have taken the name since the folder was read
    if let Some((file, _)) = &second
        && naming::named(&tx, &file.with_extension(""), None)?
    {
        return Err(JobError::Retry(format!("{} is another recording's", file.display())));
    }
    // SQLite hands ids on: one removed meanwhile may be another recording by now
    let same: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE id = ?1 AND file = ?2 AND status = 'done' AND deleted_at IS NULL
                       AND started_at = ?3 AND COALESCE(ended_at, started_at) = ?4)",
        params![id, video.to_string_lossy(), started_at, ended_at],
        |r| r.get(0),
    )?;
    let second = second.map(|(file, bytes)| (file.to_string_lossy().into_owned(), bytes));
    let lines: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM transcript_segments WHERE history_id = ?1)", [id], |r| r.get(0))?;
    let complete = transcribed(&tx, id)?;
    // a transcription that failed early left no lines either, but maybe the `.vtt` of the one before it
    let subtitles = (lines || !complete).then_some(has_vtt && complete);
    let new = apply(&tx, id, &cut, &plan, bytes, second.as_ref().map(|(file, bytes)| (file.as_str(), *bytes)))?;
    // a transcription that goes on from its last chunk would go on in the old video's times
    tx.execute("UPDATE jobs SET progress = 0 WHERE history_id = ?1 AND kind = 'transcribe' AND state != 'done'", [id])?;
    let went = if matches!(cut, Cut::End(_)) { in_file - cut.at() } else { cut.at() };
    let arg = Arg { at: went, swap: Some(Swap { second: new, reserved: false, subtitles }), ..Default::default() };
    if !same || !crate::jobs::note(&tx, job, &arg)? {
        return Err(JobError::Fatal(CHANGED.into()));
    }
    // The tables need these files from here on. Before the commit: one that fails may have got to the disk all the same.
    std::mem::forget(unfinished);
    tx.commit()?;
    s.categories.lock().unwrap().remove(&id);
    Ok(arg)
}

/// Whether the recording's last transcription came to its end: one that failed left the lines of the chunks it got to, also
/// beside the `.vtt` of the one before it. One without `total` didn't get to its chunks: where the lines are still there it
/// changed nothing, else it has removed those of the one before.
pub(crate) fn transcribed(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    let last = "SELECT state = 'done' AND (EXISTS(SELECT 1 FROM transcript_segments WHERE history_id = ?1)
                    OR id = (SELECT MAX(id) FROM jobs WHERE history_id = ?1 AND kind = 'transcribe'))
                FROM jobs WHERE history_id = ?1 AND kind = 'transcribe' AND total IS NOT NULL ORDER BY id DESC LIMIT 1";
    Ok(db.query_row(last, [id], |r| r.get(0)).optional()?.unwrap_or(true))
}

/// The keyframes up to 30 s before `at`, in seconds into the video; the one before that too when none is as near. Empty
/// without a video stream, `None` when they couldn't be read.
async fn keyframes(video: &Path, at: f64) -> Option<Vec<f64>> {
    let around = format!("{}%{}", (at - 30.0).max(0.0), at + 1.0);
    // the format's name comes last, and only when nothing failed before it
    let entries = "frame=pts_time:stream=codec_type:format=format_name";
    let probed = ffprobe(video, &["-skip_frame", "nokey", "-show_entries", entries, "-read_intervals", &around]).await?;
    // a frame with side data gets a trailing comma
    let found: Vec<f64> = probed.lines().filter_map(|l| l.trim().trim_end_matches(',').parse().ok()).collect();
    let no_video = probed.contains("mp4") && !probed.lines().any(|l| l.starts_with("video"));
    (!found.is_empty() || no_video).then_some(found)
}

/// A free name for a split's second file, ` (2)`, ` (3)` … after the first's. Nothing beside the video may go by it, or it
/// would count as the new recording's (`storage::belongs`), nor a recording in the trash, which would come back over it.
/// Reads the folder, so not on an async thread.
fn second_path(s: &St, video: &Path) -> rusqlite::Result<PathBuf> {
    let stem = video.file_stem().unwrap_or_default().to_string_lossy();
    for n in 2.. {
        let name = video.with_file_name(format!("{stem} ({n})"));
        if !naming::on_disk(&name) && !naming::named(&s.db.lock().unwrap(), &name, None)? {
            return Ok(naming::beside(&name, "mp4"));
        }
    }
    unreachable!()
}

/// The scratch files that cuts which never got to the tables may have left when they were stopped, of recording `id` or of
/// all. None of a recording with a pending swap: they are then the only files that fit its tables.
pub fn leftovers(db: &Connection, id: Option<i64>) -> Vec<PathBuf> {
    let videos: Vec<String> = db
        .prepare(concat!(
            "SELECT h.file FROM jobs j JOIN history h ON h.id = j.history_id
             WHERE j.kind IN ('trim_start', 'trim_end', 'split') AND j.state != 'done'
               AND h.file LIKE '%.mp4' AND (?1 IS NULL OR h.id = ?1) AND NOT ",
            cut_pending!("h.id")
        ))
        .and_then(|mut st| st.query_map([id], |r| r.get(0))?.collect())
        .unwrap_or_default();
    videos.iter().flat_map(|video| scratch(Path::new(video))).collect()
}

/// Recording `id`'s tags and chapters for its file.
fn metadata(db: &Connection, id: i64) -> rusqlite::Result<String> {
    let (started_at, ended_at) =
        db.query_row("SELECT started_at, COALESCE(ended_at, started_at) FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let gaps = crate::api::gaps_of(db, id, started_at)?;
    let chapters = finalize::into_video(finalize::history_chapters(db, id, started_at, ended_at)?, |at| video_offset(at, &gaps));
    finalize::file_metadata(db, id, &finalize::without_lone_chapter(chapters))
}

/// Copies what `video` (`length` seconds) has before or `after` the cut into `out`, and gives its size. Fails when it
/// isn't as long as it should be.
async fn write_side(
    s: &St,
    id: i64,
    (video, length): (&Path, f64),
    meta: &Path,
    out: &Path,
    (at, after): (f64, bool),
) -> Result<i64, JobError> {
    let mut args: Vec<OsString> = Vec::new();
    if after {
        // ffmpeg counts from the file's first timestamp. To the microsecond: rounded down to a millisecond, the position
        // would lie before its keyframe, and the copy begin at the one before.
        let first: f64 = probe(video, "format=start_time").await.and_then(|t| t.parse().ok()).unwrap_or(0.0);
        args.extend(["-ss".into(), format!("{:.6}", at - first).into()]);
    }
    args.extend(["-i".into(), video.into(), "-i".into(), meta.into()]);
    // Without the subtitle track: a line across the cut would begin before the picture and push all of it back. The job
    // that puts the transcript into the file does so again.
    args.extend(["-map", "0:v?", "-map", "0:a?", "-map_metadata", "1", "-map_chapters", "1"].map(OsString::from));
    if !after {
        args.extend(["-t".into(), format!("{at:.6}").into()]);
    }
    // the scratch file's name doesn't say so
    args.extend(["-f", "mp4"].map(OsString::from));
    let expected = if after { length - at } else { at };
    let result = finalize::convert(s, id, Step::Trimming, args, out, expected as i64).await?;
    // its end let go of the recording, which is still being cut
    if !s.begin_progress(id, Step::Trimming) {
        return Err(JobError::Retry("A clip is being cut from the recording".into()));
    }
    if !result.status.success() {
        return Err(JobError::Fatal(format!("Cutting the video failed: {}", String::from_utf8_lossy(&result.stderr).trim())));
    }
    let got = duration(out).await.ok_or_else(|| JobError::Fatal("The cut file's length can't be read".into()))?;
    if (got - expected).abs() > 2.0 {
        return Err(JobError::Fatal(format!("The cut file is {got:.1} s long instead of {expected:.1} s; the original stays")));
    }
    let file = out.to_path_buf();
    tokio::task::spawn_blocking(move || on_disk(&file)).await??;
    Ok(std::fs::metadata(out)?.len() as i64)
}

/// Waits until `file` and its name are on the disk: the old video goes once the tables say so, and a power cut mustn't
/// leave the database ahead of the files.
pub(crate) fn on_disk(file: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(file)?.sync_all()?;
    sync_folder(file);
    Ok(())
}

/// Waits until the names in the folder `file` is in are on the disk. Windows can't open a folder as a file, and syncs names
/// on its own.
pub(crate) fn sync_folder(file: &Path) {
    let _ = file.parent().map(|dir| std::fs::File::open(dir).and_then(|dir| dir.sync_all()));
}

/// Brings the files in line with the cut tables. Each step may have been done before, by a run that was stopped.
async fn finish(s: &St, job: &Job, arg: &Arg) -> Result<(), BoxErr> {
    let id = job.history_id;
    let Some(swap) = &arg.swap else { return Ok(()) };
    let video = storage::file_of(s, id)?.ok_or("The recording has no file")?;
    let (login, name, started_at, ended_at): (String, String, i64, i64) = s.db.lock().unwrap().query_row(
        "SELECT login, COALESCE(display_name, login), started_at, COALESCE(ended_at, started_at) FROM history WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let [tmp, second_tmp, meta] = scratch(&video);
    let _ = std::fs::remove_file(meta);
    if tmp.try_exists()? {
        std::fs::rename(&tmp, &video)?;
    } else if !video.try_exists()? {
        // a disk that isn't there looks as if the swap was done, also where its folder exists on the mount point
        return Err(format!("{} isn't there", video.display()).into());
    }
    // also after a rename by a run that was stopped right then
    sync_folder(&video);
    let second = match swap.second {
        Some(id) => {
            let (s, video, job, reserved) = (s.clone(), video.clone(), job.id, swap.reserved);
            Some((id, tokio::task::spawn_blocking(move || place_second(&s, job, id, &video, &second_tmp, reserved)).await??))
        }
        None => None,
    };

    // What was written in a gap right at a split is the second's, like the bookmarks set in it.
    let after = job.kind == "trim_start";
    let edge = if after { started_at } else { ended_at } * 1000;
    let second_chat = match &second {
        Some((id, file)) => {
            let start: i64 = s.db.lock().unwrap().query_row("SELECT started_at FROM history WHERE id = ?1", [id], |r| r.get(0))?;
            Some((file.clone(), start))
        }
        None => None,
    };
    let whole = video.clone();
    tokio::task::spawn_blocking(move || {
        split_chat(&whole, second_chat.as_ref().map(|(file, start)| (file.as_path(), *start)), edge, after)
    })
    .await??;
    let sides: Vec<(i64, &Path)> = std::iter::once((id, video.as_path())).chain(second.iter().map(|(id, f)| (*id, f.as_path()))).collect();
    if let Some((second, file)) = &second {
        rename_clips(s, *second, &video, file)?;
    }
    for (id, file) in sides {
        let segments = transcribe::segments(&s.db.lock().unwrap(), id)?;
        let vtt = file.with_extension("vtt");
        let subtitles = swap.subtitles == Some(true) && !segments.is_empty();
        let written = match swap.subtitles {
            Some(_) if subtitles => replace(&vtt, &transcribe::vtt(&segments)),
            Some(_) => remove(std::fs::remove_file(&vtt)),
            None => Ok(()),
        };
        if subtitles && written.is_ok() {
            jobs::enqueue(s, "subtitles", id)?;
        }
        let root = library::previews_root(&s.db.lock().unwrap());
        let thumbnail = remove(std::fs::remove_file(library::thumbnail_path(root.as_deref(), id, file)));
        // only now, as in `library::remake_previews`: nobody keeps the old picture under the new address
        s.db.lock().unwrap().execute("UPDATE history SET thumbnail_at = ?2 WHERE id = ?1", [id, crate::now()])?;
        // old subtitles or an old picture are no reason to hold back the recording, which can't be trashed until this is done
        for e in [written, thumbnail].into_iter().filter_map(Result::err) {
            warn!("an old file of recording {id} stays after its cut: {e}");
        }
        // removes the old sheets
        jobs::enqueue(s, "previews", id)?;
        crate::chat_index::index_later(s, id);
        library::write_nfo(s, id).await;
    }
    let secs = arg.at.round() as i64;
    let at = format!("{}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60);
    let (kind, text) = match job.kind.as_str() {
        "trim_start" => ("trimmed", format!("Trimmed {name}: removed the first {at}")),
        "trim_end" => ("trimmed", format!("Trimmed {name}: removed the last {at}")),
        _ => ("split", format!("Split {name} at {at}")),
    };
    s.activity(kind, &login, Some(id), text);
    s.changed("history");
    Ok(())
}

/// Gives the second file (`tmp`) of a split the name in recording `id`'s row, or the next free one where something else has
/// taken that since: only a file made here is ever replaced. Returns the name it has. Reads the folder, so not on an async
/// thread.
fn place_second(s: &St, job: i64, id: i64, video: &Path, tmp: &Path, reserved: bool) -> Result<PathBuf, BoxErr> {
    let mut file = storage::file_of(s, id)?.ok_or("The split's second recording has no file")?;
    if !tmp.try_exists()? {
        if !file.try_exists()? {
            return Err(format!("{} isn't there", file.display()).into());
        }
        sync_folder(&file);
        return Ok(file);
    }
    let note = |reserved: bool| {
        let sql = "UPDATE jobs SET arg = json_set(arg, '$.swap.reserved', json(?2)) WHERE id = ?1";
        s.db.lock().unwrap().execute(sql, params![job, reserved.to_string()])
    };
    // made by a run that was stopped, or failed, right before the rename
    let ours = reserved && storage::siblings(&file) == [file.clone()] && std::fs::metadata(&file)?.len() == 0;
    if !ours {
        note(false)?;
        loop {
            let name = file.with_extension("");
            let taken = naming::on_disk(&name) || naming::named(&s.db.lock().unwrap(), &name, Some(id))?;
            if taken {
                file = second_path(s, video)?;
                s.db.lock().unwrap().execute("UPDATE history SET file = ?2 WHERE id = ?1", params![id, file.to_string_lossy()])?;
            }
            match std::fs::File::create_new(&file) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        // Once it is there: stopped in between, an empty file stays behind and the next name is taken. The other way round
        // somebody else's could pass for it.
        note(true)?;
    }
    std::fs::rename(tmp, &file)?;
    sync_folder(&file);
    Ok(file)
}

/// A removal that found nothing to remove is fine.
fn remove(result: std::io::Result<()>) -> std::io::Result<()> {
    result.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// Writes `file` in one go and onto the disk: stopped halfway, also by a power cut, the old one is still there.
fn replace(file: &Path, text: &str) -> std::io::Result<()> {
    let new = naming::beside(file, "new");
    std::fs::write(&new, text)?;
    swap_in(&new, file)
}

/// Puts `new` in the place of `file` once its data is on the disk: after a power cut the name must not point to a file
/// that never got there, with the old one gone.
pub(crate) fn swap_in(new: &Path, file: &Path) -> std::io::Result<()> {
    on_disk(new)?;
    std::fs::rename(new, file)?;
    sync_folder(file);
    Ok(())
}

/// Leaves the video's chat with the messages before `edge` (milliseconds), or with those from it on (`after`); a split's
/// second recording, its file and when it starts, gets those. A side without any has no chat file, like a recording nobody
/// wrote in.
fn split_chat(video: &Path, second: Option<(&Path, i64)>, edge: i64, after: bool) -> std::io::Result<()> {
    let chat = chat_file(video);
    let text = match std::fs::read(&chat) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&text);
    let part = |after: bool, start: i64| -> String {
        let ours = |text: &str| {
            let mut line = serde_json::from_str::<ChatLine>(text).ok().filter(|l| (l.t >= edge) == after)?;
            if !after || line.t >= start {
                return Some(text.to_string());
            }
            // written in the gap: at its end, where the video goes on
            line.t = start + line.t % 1000;
            serde_json::to_string(&line).ok()
        };
        text.lines().filter_map(ours).flat_map(|l| [l, "\n".into()]).collect()
    };
    if let Some((file, start)) = second {
        let file = chat_file(file);
        // the first's is cut only once this one is there: if it is, the messages may be nowhere else any more
        let part = part(true, start * 1000);
        if !part.is_empty() && !file.try_exists()? {
            replace(&file, &part)?;
        }
        // also one that a stopped run had only just renamed
        sync_folder(&file);
    }
    let part = part(after, edge);
    if !part.is_empty() {
        return replace(&chat, &part);
    }
    std::fs::remove_file(&chat)?;
    sync_folder(&chat);
    Ok(())
}

/// Names the files of the clips a split moved to recording `second` after its file.
fn rename_clips(s: &St, second: i64, video: &Path, file: &Path) -> Result<(), BoxErr> {
    let stem = |f: &Path| f.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (old, new) = (format!("{}_clip_", stem(video)), format!("{}_clip_", stem(file)));
    let clips = moved_clips(&s.db.lock().unwrap(), second)?;
    for (id, path) in clips {
        let path = PathBuf::from(path);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // one renamed before has the second's name already
        let Some(rest) = name.strip_prefix(&old) else { continue };
        let to = path.with_file_name(format!("{new}{rest}"));
        // with both there the other is somebody else's, and the clip keeps its name; with neither there is nothing to rename
        match (path.try_exists()?, to.try_exists()?) {
            (true, false) => std::fs::rename(&path, &to)?,
            (false, true) => {}
            _ => continue,
        }
        // a power cut mustn't leave the table ahead of the rename
        sync_folder(&to);
        s.db.lock().unwrap().execute("UPDATE clips SET file = ?2 WHERE id = ?1", params![id, to.to_string_lossy()])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ffprobe, one, seed};

    const GAPS: [Gap; 2] = [(600, 660, false), (1200, 1230, true)];

    fn planned(cut: &Cut) -> Plan {
        plan(cut, 1000, 4600, &GAPS)
    }

    #[test]
    fn plans_a_cut() {
        for (cut, first, second, shift) in [
            (Cut::Start(300.0), (1300, 4600), None, 300),
            (Cut::Start(299.6), (1300, 4600), None, 300), // a keyframe's time, to the second
            (Cut::Start(600.0), (1660, 4600), None, 600), // the video's second 600 lies after the gap
            (Cut::End(600.0), (1000, 1600), None, 0),
            (Cut::Split(600.0), (1000, 1600), Some((1660, 4600)), 600),
        ] {
            assert_eq!(planned(&cut), Plan { first, second, shift }, "{cut:?}");
        }
    }

    #[test]
    fn keeps_ten_seconds_on_both_sides() {
        for cut in [Cut::Start, Cut::End, Cut::Split] {
            let ok = |at| valid(&cut(at), 60.0);
            assert_eq!([9.9, 10.0, 50.0, 50.1, f64::NAN].map(ok), [false, true, true, false, false]);
            assert!(!valid(&cut(10.0), 19.0));
        }
    }

    #[test]
    fn cuts_at_the_keyframe_before() {
        assert_eq!(keyframe_before(&[0.0, 2.0, 4.0], 3.9), 2.0);
        assert_eq!(keyframe_before(&[0.0, 2.0, 4.0], 4.0), 4.0);
        assert_eq!(keyframe_before(&[], 3.9), 3.9);
    }

    /// 1000–4600 with a missed start, two gaps the video leaves out and a filled one: 3480 s of video, whose second 200
    /// is 1260, 600 is 1720 and 930 is 2050, inside the filled gap.
    const ROWS: &str = r#"INSERT INTO history(id, login, stream_id, title, file, started_at, ended_at, bytes, original_bytes, status, previews, checked_at, summary)
                VALUES (1, 'vexa', 's1', 'Boss rush', 'a.mp4', 1000, 4600, 1000000, 2000000, 'done', 3, 5000,
                    '{"summary":"A day","moments":[{"at":100,"text":"intro"},{"at":930,"text":"boss"},{"at":2000,"text":"chess"},{"at":3480,"text":"past the end"}]}');
             INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 400, 1000, 'head', 0), (1, 1200, 1260, 'interrupted', 0),
                (1, 1660, 1720, 'ad', 0), (1, 2000, 2100, 'interrupted', 1);
             INSERT INTO stream_events(history_id, at, title, game_name, viewer_count) VALUES (1, 990, 'Hi', 'Just Chatting', 1),
                (1, 1500, 'Boss rush', 'Elden Ring', 50), (1, 1900, NULL, 'Chess', 60), (1, 3000, 'Finale', 'Go', 70), (1, 4700, 'After', 'Go', 80);
             INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES ('admin', 1, 1100000, 'early', 0), ('admin', 1, 1680500, 'in the gap', 0),
                ('admin', 1, 2049999, 'just before', 0), ('viewer', 1, 2050000, 'first', 0), ('admin', 1, 4600000, 'the very end', 0);
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 5000, 'welcome'), (1, 925000, 935000, 'across the cut'),
                (1, 930000, 930000, 'an instant'), (1, 940000, 945000, 'after it');
             INSERT INTO clips(id, history_id, start, end, file, name, created_at) VALUES (1, 1, 100, 130, 'a_1.mp4', '', 0), (2, 1, 925.5, 940, 'a_2.mp4', '', 0),
                (3, 1, 1000, 1030, 'a_3.mp4', 'Boss', 0);
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 500, 7), ('viewer', 1, 3400, 8);"#;

    fn seeded() -> Connection {
        let db = crate::db::test_db();
        db.execute_batch(ROWS).unwrap();
        db
    }

    /// The rows of `sql`'s one text column, in its order.
    fn rows(db: &Connection, sql: &str) -> Vec<String> {
        crate::rows(db, sql)
    }

    fn length(db: &Connection, id: i64) -> i64 {
        db.query_row(concat!("SELECT ", video_secs!(), " FROM history WHERE id = ?1"), [id], |r| r.get(0)).unwrap()
    }

    /// Recording 1 cut the way the job does it.
    fn cut(db: &Connection, cut: Cut) -> Option<i64> {
        let gaps = crate::api::gaps_of(db, 1, 1000).unwrap();
        let plan = plan(&cut, 1000, 4600, &gaps);
        let second = plan.second.map(|_| ("b.mp4", 300_000));
        apply(db, 1, &cut, &plan, 700_000, second).unwrap()
    }

    fn gaps(db: &Connection, id: i64) -> Vec<String> {
        rows(db, &format!("SELECT from_at || '-' || to_at || ':' || filled FROM gaps WHERE history_id = {id} ORDER BY from_at"))
    }

    fn events(db: &Connection, id: i64) -> Vec<String> {
        rows(
            db,
            &format!(
                "SELECT at || ' ' || COALESCE(title, '-') || ', ' || game_name || ' ' || viewer_count FROM stream_events WHERE history_id = {id} ORDER BY at"
            ),
        )
    }

    fn bookmarks(db: &Connection, id: i64) -> Vec<String> {
        rows(db, &format!("SELECT t || ' ' || viewer || ' ' || note FROM bookmarks WHERE history_id = {id} ORDER BY t"))
    }

    fn lines(db: &Connection, id: i64) -> Vec<String> {
        rows(
            db,
            &format!(
                "SELECT start_ms || '-' || end_ms || ' ' || text FROM transcript_segments WHERE history_id = {id} ORDER BY start_ms, id"
            ),
        )
    }

    fn clips(db: &Connection, id: i64) -> Vec<String> {
        rows(db, &format!("SELECT id || ': ' || start || '-' || end || ' ' || file FROM clips WHERE history_id = {id} ORDER BY id"))
    }

    fn watched(db: &Connection, id: i64) -> Vec<String> {
        rows(
            db,
            &format!("SELECT viewer || ' ' || position || ' ' || updated_at FROM watch_progress WHERE history_id = {id} ORDER BY viewer"),
        )
    }

    fn history(db: &Connection, id: i64) -> Vec<String> {
        rows(
            db,
            &format!(
                "SELECT started_at || '-' || ended_at || ' ' || file || ' ' || bytes || ' of ' || original_bytes || ' ' || previews FROM history WHERE id = {id}"
            ),
        )
    }

    fn moments(db: &Connection, id: i64) -> Vec<String> {
        rows(
            db,
            &format!(
                "SELECT m.value ->> 'at' || ' ' || (m.value ->> 'text') FROM history, json_each(summary, '$.moments') m WHERE history.id = {id}"
            ),
        )
    }

    /// The search index still matches its table: only its insert and delete triggers keep it, and none runs on an update.
    fn check_search(db: &Connection) {
        db.execute("INSERT INTO transcript_fts(transcript_fts, rank) VALUES ('integrity-check', 1)", []).unwrap();
    }

    /// When each second of the recording's video was filmed.
    fn pictures(db: &Connection, id: i64) -> Vec<i64> {
        let started_at = db.query_row("SELECT started_at FROM history WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        let gaps = crate::api::gaps_of(db, id, started_at).unwrap();
        (0..length(db, id)).map(|v| started_at + wall_offset(v, &gaps)).collect()
    }

    /// The title and the category the recording's page shows at each second of the video.
    fn shown(db: &Connection, id: i64) -> Vec<(String, String)> {
        let (login, started_at, ended_at): (String, i64, i64) = db
            .query_row("SELECT login, started_at, ended_at FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        let titles = history_titles(db, id, &login, started_at, ended_at).unwrap();
        let games: Vec<(i64, String)> = db
            .prepare("SELECT at, game_name FROM stream_events WHERE history_id = ?1 ORDER BY at")
            .unwrap()
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let at = |t: i64| {
            let title = titles.iter().rfind(|c| c.start <= t - started_at).unwrap().title.clone();
            (title, games.iter().rfind(|(at, _)| *at <= t).unwrap().1.clone())
        };
        pictures(db, id).into_iter().map(at).collect()
    }

    /// Cuts of the seeded recording all over its video, and at, before and after every edge of a gap.
    fn cuts() -> impl Iterator<Item = i64> {
        (10..=3470).step_by(97).chain([199, 200, 201, 599, 600, 601, 879, 880, 881, 930, 979, 980, 981, 3470])
    }

    #[test]
    fn a_trimmed_start_moves_what_is_tied_to_the_video() {
        let db = seeded();
        assert_eq!(length(&db, 1), 3480);
        assert_eq!(cut(&db, Cut::Start(930.0)), None);
        assert_eq!(history(&db, 1), ["2050-4600 a.mp4 700000 of 1400000 0"]);
        assert_eq!(length(&db, 1), 2550);
        assert_eq!(gaps(&db, 1), ["2050-2100:1"]);
        // the last event before the start had no title: the one before it still counts
        assert_eq!(events(&db, 1), ["2050 Boss rush, Chess 60", "3000 Finale, Go 70", "4700 After, Go 80"]);
        // one set at the very end is at the end's second itself
        assert_eq!(bookmarks(&db, 1), ["2050000 viewer first", "4600000 admin the very end"]);
        assert_eq!(lines(&db, 1), ["0-5000 across the cut", "0-0 an instant", "10000-15000 after it"]);
        assert_eq!(clips(&db, 1), ["1: -830.0--800.0 a_1.mp4", "2: -4.5-10.0 a_2.mp4", "3: 70.0-100.0 a_3.mp4"]);
        assert_eq!(watched(&db, 1), ["admin 0.0 7", "viewer 2470.0 8"]);
        assert_eq!(moments(&db, 1), ["0 boss", "1070 chess"]);
        check_search(&db);
        assert_eq!(rows(&db, "SELECT CAST(rowid AS TEXT) FROM transcript_fts WHERE transcript_fts MATCH 'cut OR welcome'"), ["2"]);
    }

    #[test]
    fn a_trimmed_end_drops_what_came_after() {
        let db = seeded();
        assert_eq!(cut(&db, Cut::End(930.0)), None);
        assert_eq!(history(&db, 1), ["1000-2050 a.mp4 700000 of 1400000 0"]);
        assert_eq!(length(&db, 1), 930);
        assert_eq!(gaps(&db, 1), ["400-1000:0", "1200-1260:0", "1660-1720:0", "2000-2050:1"]); // still without its missed start
        assert_eq!(events(&db, 1), ["990 Hi, Just Chatting 1", "1500 Boss rush, Elden Ring 50", "1900 -, Chess 60"]);
        assert_eq!(bookmarks(&db, 1), ["1100000 admin early", "1680500 admin in the gap", "2049999 admin just before"]);
        assert_eq!(lines(&db, 1), ["0-5000 welcome", "925000-930000 across the cut"]);
        assert_eq!(clips(&db, 1), ["1: 100.0-130.0 a_1.mp4", "2: 925.5-940.0 a_2.mp4", "3: 1000.0-1030.0 a_3.mp4"]);
        assert_eq!(watched(&db, 1), ["admin 500.0 7", "viewer 930.0 8"]);
        assert_eq!(moments(&db, 1), ["100 intro"]);
        check_search(&db);
    }

    #[test]
    fn a_cut_keeps_the_fraction_where_times_are_finer_than_a_second() {
        // the file starts at the keyframe, 0.48 s after the second the wall clock is cut at
        let db = seeded();
        cut(&db, Cut::Start(930.48));
        assert_eq!(history(&db, 1), ["2050-4600 a.mp4 700000 of 1400000 0"]);
        assert_eq!(lines(&db, 1), ["0-4520 across the cut", "9520-14520 after it"]);
        let clips_at =
            |db: &Connection, id| rows(db, &format!("SELECT printf('%d: %.2f-%.2f', id, start, end) FROM clips WHERE history_id = {id}"));
        assert_eq!(clips_at(&db, 1), ["1: -830.48--800.48", "2: -4.98-9.52", "3: 69.52-99.52"]);
        assert_eq!(rows(&db, "SELECT printf('%.2f', position) FROM watch_progress ORDER BY viewer"), ["0.00", "2469.52"]);

        let db = seeded();
        cut(&db, Cut::End(930.48));
        assert_eq!(lines(&db, 1), ["0-5000 welcome", "925000-930480 across the cut", "930000-930000 an instant"]);
        assert_eq!(watched(&db, 1), ["admin 500.0 7", "viewer 930.0 8"]); // the length the tables give the video

        // what begins between the second and the keyframe is the first's, whose file has it
        let db = seeded();
        db.execute_batch("UPDATE clips SET start = 930.2 WHERE id = 3; UPDATE watch_progress SET position = 930.4 WHERE viewer = 'viewer'")
            .unwrap();
        cut(&db, Cut::Split(930.48));
        assert_eq!((clips(&db, 1).len(), clips(&db, 2).len(), watched(&db, 2).len()), (3, 0, 0));
        assert_eq!(lines(&db, 2), ["0-4520 across the cut", "9520-14520 after it"]);
    }

    #[test]
    fn a_split_needs_its_second_file() {
        let db = seeded();
        let cut = Cut::Split(930.0);
        assert!(apply(&db, 1, &cut, &planned(&cut), 700_000, None).is_err());
        assert_eq!(rows(&db, "SELECT CAST(COUNT(*) AS TEXT) FROM history"), ["1"]);
    }

    #[test]
    fn every_file_a_cut_writes_is_one_to_check() {
        for c in [Cut::Start(930.0), Cut::End(930.0), Cut::Split(930.0)] {
            let db = seeded();
            db.execute_batch("UPDATE history SET damaged = 'moov atom not found'").unwrap();
            cut(&db, c);
            assert_eq!(rows(&db, "SELECT CAST(COUNT(*) AS TEXT) FROM history WHERE checked_at IS NOT NULL OR damaged IS NOT NULL"), ["0"]);
        }
    }

    #[test]
    fn a_trim_keeps_every_second_in_its_place() {
        let db = seeded();
        let (all, said) = (pictures(&db, 1), shown(&db, 1));
        for k in cuts() {
            for (c, kept) in [(Cut::Start(k as f64), k as usize..all.len()), (Cut::End(k as f64), 0..k as usize)] {
                db.execute_batch("BEGIN").unwrap();
                cut(&db, c);
                assert!(pictures(&db, 1) == all[kept.clone()], "{k}");
                assert!(shown(&db, 1) == said[kept], "{k}");
                db.execute_batch("ROLLBACK").unwrap();
            }
        }
        assert_eq!(pictures(&db, 1), all); // all in the caller's transaction
    }

    #[test]
    fn a_bookmark_in_a_gap_at_the_cut_goes_with_the_picture_it_is_shown_at() {
        // it is listed where the video goes on, with its milliseconds: at 600.5
        let db = seeded();
        cut(&db, Cut::Start(600.0));
        assert_eq!(bookmarks(&db, 1)[0], "1720500 admin in the gap");
        let db = seeded();
        cut(&db, Cut::End(600.0));
        assert_eq!(bookmarks(&db, 1), ["1100000 admin early"]);
    }

    #[test]
    fn forgets_the_stream_when_only_an_earlier_one_is_left() {
        // the channel came back as s2, and the recording's stream id is the last one's
        let stream = |c| {
            let db = seeded();
            db.execute_batch("UPDATE gaps SET cause = 'offline' WHERE from_at = 1660").unwrap();
            cut(&db, c);
            db.query_row("SELECT stream_id FROM history WHERE id = 1", [], |r| r.get::<_, Option<String>>(0)).unwrap()
        };
        assert_eq!(stream(Cut::End(600.0)), None);
        assert_eq!(stream(Cut::End(601.0)).as_deref(), Some("s1"));
        assert_eq!(stream(Cut::Start(600.0)).as_deref(), Some("s1"));
    }

    #[test]
    fn a_split_gives_each_half_its_share() {
        let db = seeded();
        db.execute_batch(
            "INSERT INTO stars(viewer, history_id) VALUES ('admin', 1), ('viewer', 1);
             INSERT INTO play_links(token_hash, history_id, expires_at) VALUES ('player', 1, 9);
             INSERT INTO share_items(share_id, position, history_id, clip_id) VALUES (1, 0, 1, NULL), (1, 1, 1, 1), (1, 2, 1, 3);
             INSERT INTO jobs(kind, history_id, created_at, updated_at) VALUES ('split', 1, 0, 0);
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'p1', 1000);",
        )
        .unwrap();
        assert_eq!(cut(&db, Cut::Split(930.0)), Some(2));
        assert_eq!(history(&db, 1), ["1000-2050 a.mp4 700000 of 1400000 0"]);
        assert_eq!(history(&db, 2), ["2050-4600 b.mp4 300000 of 600000 0"]);
        // each half has what the trim that leaves it has, so what is said across the cut is heard in both
        for (id, trim) in [(1, Cut::End(930.0)), (2, Cut::Start(930.0))] {
            let trimmed = seeded();
            cut(&trimmed, trim);
            assert_eq!(length(&db, id), length(&trimmed, 1), "{id}");
            for rows_of in [gaps, events, bookmarks, lines, moments] {
                assert_eq!(rows_of(&db, id), rows_of(&trimmed, 1), "{id}");
            }
        }
        check_search(&db);
        assert_eq!(clips(&db, 1), ["1: 100.0-130.0 a_1.mp4", "2: 925.5-940.0 a_2.mp4"]);
        assert_eq!(clips(&db, 2), ["3: 70.0-100.0 a_3.mp4"]);
        assert_eq!(moved_clips(&db, 2).unwrap(), [(3, "a_3.mp4".to_string())]);
        assert_eq!(watched(&db, 1), ["admin 500.0 7", "viewer 930.0 8"]);
        assert_eq!(watched(&db, 2), ["viewer 2470.0 8"]);
        let by_recording = |table, what| rows(&db, &format!("SELECT history_id || ' ' || {what} FROM {table} ORDER BY history_id, {what}"));
        assert_eq!(by_recording("stars", "viewer"), ["1 admin", "1 viewer", "2 admin", "2 viewer"]);
        assert_eq!(by_recording("play_links", "token_hash"), ["1 player"]);
        assert_eq!(by_recording("share_items", "COALESCE(clip_id, 'whole')"), ["1 1", "1 whole", "2 3"]);
        assert_eq!(by_recording("jobs", "kind"), ["1 split"]);
        assert_eq!(by_recording("recording_parts", "dir"), ["1 p1"]);
    }

    #[test]
    fn a_split_keeps_every_second_once() {
        // a placeholder isn't shown: the title before it goes on
        crate::services::extension::tests::registered("victor2", serde_json::json!({}));
        for login in ["vexa", "victor2:vexa"] {
            let db = seeded();
            db.execute("UPDATE history SET login = ?1", [login]).unwrap();
            db.execute("UPDATE stream_events SET title = ?1 WHERE at = 3000", ["vexa's stream"]).unwrap();
            let (all, said) = (pictures(&db, 1), shown(&db, 1));
            for k in cuts() {
                db.execute_batch("BEGIN").unwrap();
                let second = cut(&db, Cut::Split(k as f64)).unwrap();
                assert!([pictures(&db, 1), pictures(&db, second)].concat() == all, "{k}");
                assert!([shown(&db, 1), shown(&db, second)].concat() == said, "{login} {k}");
                // each bookmark is on one side
                assert_eq!(bookmarks(&db, 1).len() + bookmarks(&db, second).len(), 5, "{k}");
                db.execute_batch("ROLLBACK").unwrap();
            }
        }
    }

    #[test]
    fn a_split_copies_every_column_of_the_recording() {
        let db = seeded();
        let columns = rows(&db, "SELECT name FROM pragma_table_info('history')");
        for c in &columns {
            db.execute(&format!("UPDATE history SET {c} = 77 WHERE {c} IS NULL"), []).unwrap();
        }
        cut(&db, Cut::Split(930.0));
        let differ: Vec<&String> = columns
            .iter()
            .filter(|c| db.query_row(&format!("SELECT COUNT(DISTINCT {c}) = 2 FROM history"), [], |r| r.get(0)).unwrap())
            .collect();
        assert_eq!(differ, ["id", "file", "started_at", "ended_at", "bytes", "summary", "original_bytes"]);
        let emptied: Vec<&String> = columns
            .iter()
            .filter(|c| db.query_row(&format!("SELECT {c} IS NULL FROM history WHERE id = 2"), [], |r| r.get(0)).unwrap())
            .collect();
        assert_eq!(emptied, ["checked_at", "damaged"]);
    }

    /// A new table tied to a recording needs a place here: in `apply`, or below with why a cut leaves it alone.
    #[test]
    fn a_cut_knows_every_table_of_a_recording() {
        let untouched = [
            ("activity", "what happened to the recording before stays true of it"),
            ("jobs", "a cut waits until the recording has no other, and its own goes on with the first half"),
            ("play_links", "a player's link opens whatever the recording's file is, for some hours"),
            ("recording_parts", "only read until the recording is saved"),
        ];
        let db = crate::db::test_db();
        let tables = rows(
            &db,
            "SELECT m.name FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type = 'table' AND c.name = 'history_id' ORDER BY m.name",
        );
        let mut known: Vec<&str> = SHARED.into_iter().chain(["clips", "share_items"]).chain(untouched.map(|(table, _)| table)).collect();
        known.sort_unstable();
        assert_eq!(tables, known);
    }

    fn job(kind: &str, arg: &str) -> Job {
        Job { id: 1, kind: kind.into(), history_id: 1, progress: 0, arg: Some(arg.into()) }
    }

    /// Every file in `dir` and below with its text, as `name: text`.
    fn files(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .flat_map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                if p.is_dir() { files(&p) } else { vec![format!("{name}: {}", String::from_utf8_lossy(&std::fs::read(&p).unwrap()))] }
            })
            .collect();
        out.sort();
        out
    }

    const CHAT: [&str; 5] = [
        r#"{"t":1100000,"user":"a","color":"","text":"early","emotes":"","badges":""}"#,
        r#"{"t":2049999,"user":"b","color":"","text":"just before","emotes":"","badges":""}"#,
        r#"{"t":2050000,"user":"c","color":"","text":"first","emotes":"","badges":""}"#,
        r#"{"t":4601000,"user":"d","color":"","text":"after the end","emotes":"","badges":""}"#,
        "garbage",
    ];

    /// The seeded recording in a folder of its own, cut in the tables only: its job is as `run` left it in the same
    /// transaction, and every file as ffmpeg left it.
    fn committed(name: &str, c: Cut) -> (St, PathBuf, Job) {
        let s = crate::test_state();
        let dir = crate::test_dir(name);
        for (name, text) in [
            ("a.mp4", "whole"),
            ("a.cut.tmp", "kept"),
            ("a.vtt", "old"),
            ("a.jpg", "old"),
            ("a_clip_100-130.mp4", "clip 1"),
            ("a_clip_1000-1030.mp4", "clip 3"),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        std::fs::write(dir.join("a.chat.jsonl"), CHAT.join("\n")).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let kind = c.kind();
        let second = {
            let db = s.db.lock().unwrap();
            db.execute_batch(ROWS).unwrap();
            db.execute("UPDATE history SET file = ?1", [path("a.mp4")]).unwrap();
            db.execute(
                "UPDATE clips SET file = CASE id WHEN 3 THEN ?2 ELSE ?1 END",
                [path("a_clip_100-130.mp4"), path("a_clip_1000-1030.mp4")],
            )
            .unwrap();
            let plan = plan(&c, 1000, 4600, &crate::api::gaps_of(&db, 1, 1000).unwrap());
            let file = path("a (2).mp4");
            apply(&db, 1, &c, &plan, 700_000, plan.second.map(|_| (file.as_str(), 300_000))).unwrap()
        };
        if second.is_some() {
            std::fs::write(dir.join("a.cut2.tmp"), "second").unwrap();
        }
        let arg = serde_json::json!({ "at": 930.0, "swap": { "second": second, "subtitles": true } }).to_string();
        crate::exec(
            &s,
            "INSERT INTO jobs(id, kind, history_id, state, arg, created_at, updated_at) VALUES (1, ?1, 1, 'running', ?2, 0, 0)",
            [kind, &arg],
        );
        (s, dir, job(kind, &arg))
    }

    fn texts(s: &St) -> Vec<String> {
        crate::all(s, "SELECT kind || ': ' || text FROM activity ORDER BY id")
    }

    #[tokio::test]
    async fn a_pending_swap_is_finished_without_cutting_again() {
        let (s, dir, _) = committed("cut-swap", Cut::End(930.0));
        let pending = job("trim_end", r#"{"swap":{"second":null}}"#);
        run(&s, &pending).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.mp4")).unwrap(), "kept");
        assert!(!dir.join("a.cut.tmp").exists());
        // stopped after the swap: nothing left to rename, the rest is done again
        run(&s, &pending).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.mp4")).unwrap(), "kept");
        assert_eq!(history(&s.db.lock().unwrap(), 1)[0].split(' ').next(), Some("1000-2050"));
        assert!(s.progress.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_trim_leaves_files_that_match_the_tables() {
        let (s, dir, job) = committed("cut-start-files", Cut::Start(930.0));
        run(&s, &job).await.unwrap();
        let chat = format!("a.chat.jsonl: {}\n{}\n", CHAT[2], CHAT[3]);
        let vtt = format!(
            "a.vtt: {}",
            crate::transcribe::vtt(&[(0, 5000, "across the cut".into()), (0, 0, "an instant".into()), (10000, 15000, "after it".into())])
        );
        assert_eq!(files(&dir), [chat.as_str(), "a.mp4: kept", &vtt, "a_clip_100-130.mp4: clip 1", "a_clip_1000-1030.mp4: clip 3"]);
        assert_eq!(texts(&s), ["trimmed: Trimmed vexa: removed the first 0:15:30"]);
        let queued = "SELECT kind || history_id FROM jobs WHERE state = 'queued' ORDER BY kind";
        assert_eq!(rows(&s.db.lock().unwrap(), queued), ["previews1", "subtitles1"]); // the new file has no track yet

        let (s, dir, job) = committed("cut-end-files", Cut::End(930.0));
        seed(&s, "DELETE FROM transcript_segments");
        run(&s, &job).await.unwrap();
        assert_eq!(files(&dir)[0], format!("a.chat.jsonl: {}\n{}\n", CHAT[0], CHAT[1]));
        assert!(!dir.join("a.vtt").exists());
        assert_eq!(texts(&s), ["trimmed: Trimmed vexa: removed the last 0:15:30"]);
        assert_eq!(rows(&s.db.lock().unwrap(), queued), ["previews1"]);
    }

    #[tokio::test]
    async fn a_split_stopped_between_any_two_steps_ends_the_same() {
        let after = [
            format!("a (2).chat.jsonl: {}\n{}\n", CHAT[2], CHAT[3]),
            "a (2).mp4: second".into(),
            "a (2).vtt".into(),
            "a (2)_clip_1000-1030.mp4: clip 3".into(),
            format!("a.chat.jsonl: {}\n{}\n", CHAT[0], CHAT[1]),
            "a.mp4: kept".into(),
            "a.vtt".into(),
            "a_clip_100-130.mp4: clip 1".into(),
        ];
        for stopped in 0..=6 {
            let (s, dir, mut job) = committed(&format!("cut-split-{stopped}"), Cut::Split(930.0));
            let at = |name: &str| dir.join(name);
            // what a run stopped there had done of the files
            if stopped >= 1 {
                std::fs::rename(at("a.cut.tmp"), at("a.mp4")).unwrap();
            }
            if stopped >= 2 {
                std::fs::write(at("a (2).mp4"), "").unwrap(); // the name is kept, the file not there yet
                job.arg = job.arg.map(|arg| arg.replace("\"second\"", "\"reserved\":true,\"second\""));
            }
            if stopped >= 3 {
                std::fs::rename(at("a.cut2.tmp"), at("a (2).mp4")).unwrap();
            }
            if stopped >= 4 {
                std::fs::write(at("a (2).chat.jsonl"), format!("{}\n{}\n", CHAT[2], CHAT[3])).unwrap();
            }
            if stopped >= 5 {
                std::fs::write(at("a.chat.jsonl"), format!("{}\n{}\n", CHAT[0], CHAT[1])).unwrap();
            }
            if stopped >= 6 {
                std::fs::rename(at("a_clip_1000-1030.mp4"), at("a (2)_clip_1000-1030.mp4")).unwrap();
            }
            for _ in 0..2 {
                run(&s, &job).await.unwrap();
                let left = files(&dir);
                assert_eq!(left.len(), after.len(), "{stopped}: {left:?}");
                assert!(left.iter().zip(&after).all(|(l, a)| l.starts_with(a.as_str())), "{stopped}: {left:?}");
                let db = s.db.lock().unwrap();
                assert_eq!(rows(&db, "SELECT file FROM clips WHERE id = 3"), [at("a (2)_clip_1000-1030.mp4").to_string_lossy()]);
                assert_eq!(rows(&db, "SELECT CAST(COUNT(*) AS TEXT) FROM history"), ["2"]);
                assert_eq!(
                    rows(&db, "SELECT kind || history_id FROM jobs WHERE state = 'queued' ORDER BY kind, history_id"),
                    ["previews1", "previews2", "subtitles1", "subtitles2"]
                );
            }
            assert_eq!(texts(&s)[0], "split: Split vexa at 0:15:30");
        }
    }

    /// What has the second's name by the time its file gets one stays as it is, and everything of the second goes by the next.
    #[tokio::test]
    async fn a_split_leaves_a_taken_name_to_whoever_has_it() {
        let cases = [
            ("file", Some("foreign"), false),
            ("empty", Some(""), false),
            ("kept", Some("foreign"), true), // put in the place of the empty file made to keep the name
            ("folder", None, false),         // of a recording in parts
        ];
        for (case, text, reserved) in cases {
            let (s, dir, mut job) = committed(&format!("cut-taken-{case}"), Cut::Split(930.0));
            if reserved {
                job.arg = job.arg.map(|arg| arg.replace("\"second\"", "\"reserved\":true,\"second\""));
            }
            match text {
                Some(text) => std::fs::write(dir.join("a (2).mp4"), text).unwrap(),
                None => std::fs::create_dir(dir.join("a (2)")).unwrap(),
            }
            let theirs = || (dir.join("a (2)").is_dir(), std::fs::read_to_string(dir.join("a (2).mp4")).ok());
            let before = theirs();
            for _ in 0..2 {
                run(&s, &job).await.unwrap();
                assert_eq!(theirs(), before, "{case}");
                assert_eq!(std::fs::read_to_string(dir.join("a (3).mp4")).unwrap(), "second", "{case}");
                let db = s.db.lock().unwrap();
                assert_eq!(rows(&db, "SELECT file FROM history WHERE id = 2"), [dir.join("a (3).mp4").to_string_lossy()], "{case}");
                assert_eq!(
                    rows(&db, "SELECT file FROM clips WHERE id = 3"),
                    [dir.join("a (3)_clip_1000-1030.mp4").to_string_lossy()],
                    "{case}"
                );
            }
            let there = |name: &str| dir.join(name).exists();
            assert!(there("a (3).vtt") && there("a (3).chat.jsonl") && there("a (3)_clip_1000-1030.mp4"), "{case}");
            assert!(!there("a (2).vtt") && !there("a (2).chat.jsonl") && !there("a.cut2.tmp"), "{case}");
        }
    }

    #[tokio::test]
    async fn a_pending_split_waits_for_its_second_file() {
        let (s, dir, job) = committed("cut-no-second", Cut::Split(930.0));
        std::fs::rename(dir.join("a.cut2.tmp"), dir.join("away")).unwrap();
        assert!(matches!(run(&s, &job).await, Err(JobError::Retry(_))));
        std::fs::rename(dir.join("away"), dir.join("a.cut2.tmp")).unwrap();
        run(&s, &job).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a (2).mp4")).unwrap(), "second");
    }

    #[tokio::test]
    async fn a_pending_swap_waits_for_its_folder() {
        let (s, dir, job) = committed("cut-no-folder", Cut::End(930.0));
        let away = dir.with_extension("away");
        std::fs::rename(&dir, &away).unwrap(); // a disk that isn't there
        assert!(matches!(run(&s, &job).await, Err(JobError::Retry(_))));
        std::fs::create_dir(&dir).unwrap(); // its folder exists on the mount point
        assert!(matches!(run(&s, &job).await, Err(JobError::Retry(_))));
        assert!(texts(&s).is_empty() && files(&dir).is_empty());
        std::fs::remove_dir(&dir).unwrap();
        std::fs::rename(&away, &dir).unwrap();
        run(&s, &job).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.mp4")).unwrap(), "kept");
    }

    #[tokio::test]
    async fn an_old_picture_or_subtitles_that_stay_hold_nothing_back() {
        let (s, dir, job) = committed("cut-cosmetic", Cut::End(930.0));
        for name in ["a.jpg", "a.vtt"] {
            std::fs::remove_file(dir.join(name)).unwrap();
            std::fs::create_dir(dir.join(name)).unwrap(); // can't be removed or replaced as a file
        }
        run(&s, &job).await.unwrap();
        assert_eq!(texts(&s).len(), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'subtitles'"), 0); // they would have the old times
    }

    /// A client keeps a thumbnail by its `thumbnail_at`: the picture of a cut video is another one.
    #[tokio::test]
    async fn a_cut_gives_each_side_a_new_thumbnail_address() {
        for c in [Cut::Start(930.0), Cut::End(930.0), Cut::Split(930.0)] {
            let (s, dir, job) = committed(&format!("cut-thumbnail-{}", c.kind()), c);
            assert_eq!(one::<i64>(&s, "SELECT MAX(thumbnail_at) FROM history"), 0);
            run(&s, &job).await.unwrap();
            assert!(!dir.join("a.jpg").exists());
            assert!(one::<i64>(&s, "SELECT MIN(thumbnail_at) FROM history") > 0);
        }
    }

    #[tokio::test]
    async fn lines_of_a_failed_transcription_become_no_subtitles() {
        let (s, dir, _) = committed("cut-partial", Cut::Split(930.0));
        run(&s, &job("split", r#"{"swap":{"second":2,"subtitles":false}}"#)).await.unwrap();
        assert!(!files(&dir).iter().any(|f| f.contains(".vtt")));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'subtitles'"), 0);

        let complete = || transcribed(&s.db.lock().unwrap(), 1).unwrap();
        assert!(complete());
        let add = |state: &str, total: &str| {
            seed(
                &s,
                &format!(
                    "INSERT INTO jobs(kind, history_id, state, total, created_at, updated_at) VALUES ('transcribe', 1, '{state}', {total}, 0, 0)"
                ),
            )
        };
        add("failed", "NULL"); // there never was one before it: a `.vtt` isn't ours
        assert!(complete());
        add("failed", "5");
        assert!(!complete());
        add("done", "5");
        assert!(complete());
        // one that failed before it had its chunks: the lines say whether it got to removing them
        add("failed", "NULL");
        assert!(complete());
        seed(&s, "DELETE FROM transcript_segments");
        assert!(!complete());
    }

    #[tokio::test]
    async fn subtitles_that_are_not_ours_stay() {
        let (s, dir, _) = committed("cut-foreign-vtt", Cut::Split(930.0));
        run(&s, &job("split", r#"{"swap":{"second":2}}"#)).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.vtt")).unwrap(), "old");
        assert!(!dir.join("a (2).vtt").exists());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'subtitles'"), 0);
    }

    #[test]
    fn a_side_without_messages_has_no_chat_file() {
        let dir = crate::test_dir("cut-no-chat");
        let (video, other) = (dir.join("a.mp4"), dir.join("a (2).mp4"));
        // how many messages the two files have after a split at `edge`, done twice as by a job that was stopped
        let split = |edge: i64| {
            let _ = std::fs::remove_file(chat_file(&other));
            std::fs::write(chat_file(&video), CHAT.join("\n")).unwrap();
            for _ in 0..2 {
                split_chat(&video, Some((&other, edge / 1000)), edge, false).unwrap();
            }
            [&video, &other].map(|f| chat_file(f).exists().then(|| said(f).len()))
        };
        assert_eq!(split(0), [None, Some(4)]);
        assert_eq!(split(5_000_000), [Some(4), None]);
    }

    #[test]
    fn what_was_written_in_a_gap_at_a_split_is_at_the_start_of_the_second() {
        let dir = crate::test_dir("cut-gap-chat");
        let (video, other) = (dir.join("a.mp4"), dir.join("a (2).mp4"));
        std::fs::write(chat_file(&video), CHAT.join("\n")).unwrap();
        // the video before the cut ends at 2049, and goes on at 3000
        split_chat(&video, Some((&other, 3000)), 2_049_000, false).unwrap();
        let shown = |file: &Path, started_at: i64| -> Vec<(f64, String)> {
            let text = crate::chat::text(&chat_file(file));
            crate::chat::read_chat(&text, started_at, &[]).iter().map(|m| (m.at, m.whole().unwrap().text)).collect()
        };
        assert_eq!(shown(&video, 1000), [(100.0, "early".into())]);
        assert_eq!(shown(&other, 3000), [(0.0, "first".into()), (0.999, "just before".into()), (1601.0, "after the end".into())]);
    }

    #[tokio::test]
    async fn a_cut_with_a_pending_swap_is_refused_and_keeps_its_files() {
        let (s, dir, _) = committed("cut-pending-refused", Cut::Split(930.0));
        let before = files(&dir);
        let again = run(&s, &job("trim_start", r#"{"at":500,"length":930}"#)).await;
        assert!(matches!(&again, Err(JobError::Retry(e)) if e == BUSY), "{again:?}");
        assert_eq!(files(&dir), before);
    }

    #[tokio::test]
    async fn a_restart_removes_what_an_unfinished_cut_wrote() {
        let (s, dir, _) = committed("cut-leftovers", Cut::Split(930.0));
        std::fs::write(dir.join("a.cut.ffmeta"), "tags").unwrap();
        std::fs::write(dir.join("a (2).mp4"), "somebody's").unwrap();
        std::fs::create_dir(dir.join("a (3)")).unwrap();
        let set = |arg: &str| crate::exec(&s, "UPDATE jobs SET kind = 'split', state = 'running', arg = ?1", [arg]);
        let there = || ["a.cut.tmp", "a.cut2.tmp", "a.cut.ffmeta", "a.mp4", "a (2).mp4", "a (3)"].map(|name| dir.join(name).exists());
        assert!(scratch(&dir.join("a.mp4")).iter().all(|f| storage::siblings(&dir.join("a.mp4")).contains(f))); // the trash takes them
        // with the disk away nothing can be removed; what stays goes at the next start, also when the job has failed since
        set(r#"{"at":930}"#);
        let away = dir.with_extension("away");
        std::fs::rename(&dir, &away).unwrap();
        crate::jobs::recover(&s);
        std::fs::rename(&away, &dir).unwrap();
        assert_eq!(there(), [true; 6]);
        seed(&s, "UPDATE jobs SET state = 'failed'");
        crate::jobs::recover(&s);
        assert_eq!(there(), [false, false, false, true, true, true]);
        // a folder by such a name is somebody's
        std::fs::create_dir(dir.join("a.cut2.tmp")).unwrap();
        crate::jobs::recover(&s);
        drop(Unfinished(&dir.join("a.mp4")));
        assert!(dir.join("a.cut2.tmp").is_dir());
        std::fs::remove_dir(dir.join("a.cut2.tmp")).unwrap();
        // once the tables are cut the new files are the only ones that fit them
        std::fs::write(dir.join("a.cut.tmp"), "kept").unwrap();
        std::fs::write(dir.join("a.cut2.tmp"), "second").unwrap();
        set(r#"{"swap":{"second":null}}"#);
        seed(&s, "UPDATE jobs SET state = 'failed', not_before = 99999999999");
        // also with an earlier cut of the recording, which failed, queued again
        seed(
            &s,
            r#"INSERT INTO jobs(id, kind, history_id, state, arg, created_at, updated_at) VALUES (2, 'split', 1, 'queued', '{"at":50}', 0, 0)"#,
        );
        crate::jobs::recover(&s);
        assert!(dir.join("a.cut.tmp").exists() && dir.join("a.cut2.tmp").exists());
        assert_eq!(one::<String>(&s, "SELECT state || not_before FROM jobs WHERE id = 1"), "queued0"); // also after its last attempt
    }

    #[tokio::test]
    async fn cuts_only_a_recording_that_is_as_it_was_asked_for() {
        let (s, dir, _) = committed("cut-changed", Cut::End(930.0));
        seed(&s, "UPDATE jobs SET arg = NULL"); // no swap pending: its scratch file is a leftover
        let fatal = async |arg: &str| match run(&s, &job("trim_start", arg)).await {
            Err(JobError::Fatal(e)) => e,
            other => panic!("{other:?}"),
        };
        // trimmed since, so the position is another one now
        assert_eq!(fatal(r#"{"at":500,"length":3480}"#).await, CHANGED);
        assert!(!dir.join("a.cut.tmp").exists(), "its scratch file goes with it");
        seed(&s, "UPDATE history SET deleted_at = 1");
        assert_eq!(fatal(r#"{"at":500}"#).await, "Not a saved MP4 recording (anymore)");
        // a clip being cut reads the file
        assert!(s.begin_progress(1, crate::Step::Clipping));
        assert!(matches!(run(&s, &job("trim_start", r#"{"at":500}"#)).await, Err(JobError::Retry(_))));
        assert_eq!(s.progress.lock().unwrap()[&1].step, crate::Step::Clipping);
    }

    #[test]
    fn a_split_takes_a_name_nothing_goes_by() {
        let dir = crate::test_dir("cut-names");
        let s = crate::test_state();
        let next = || second_path(&s, &dir.join("a 1.5.mp4")).unwrap();
        assert_eq!(next(), dir.join("a 1.5 (2).mp4"));
        // a clip of one that was removed would count as the new recording's
        std::fs::write(dir.join("a 1.5 (2)_clip_1-5.mp4"), "").unwrap();
        assert_eq!(next(), dir.join("a 1.5 (3).mp4"));
        // one in the trash comes back to its old name
        let trashed = next();
        crate::exec(
            &s,
            "INSERT INTO history(login, started_at, status, file, deleted_at) VALUES ('x', 0, 'done', ?1, 1)",
            [trashed.to_string_lossy()],
        );
        assert_eq!(next(), dir.join("a 1.5 (4).mp4"));
    }

    /// A 60 s recording `a.mp4` from 1000 on with keyframes every 47 frames or as `gop` says, two categories (from 1030 the
    /// second), and the job `kind` at `at` for it.
    fn recorded(name: &str, gop: &str, kind: &str, at: f64) -> (St, PathBuf, Job) {
        let s = crate::test_state();
        let dir = crate::test_path(name);
        crate::test_video(60, &dir, &["-g", gop, "a.mp4"]);
        let arg = serde_json::json!({ "at": at, "length": 60 }).to_string();
        save(&s, &dir, kind, &arg);
        (s, dir, job(kind, &arg))
    }

    fn save(s: &St, dir: &Path, kind: &str, arg: &str) {
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, started_at, ended_at, status, title, file, bytes) VALUES (1, 'vexa', 1000, 1060, 'done', 'Day', ?1, 10)",
            [dir.join("a.mp4").to_string_lossy()],
        )
        .unwrap();
        db.execute_batch(
            "INSERT INTO stream_events(history_id, at, title, game_name) VALUES (1, 1000, 'Day', 'Chess'), (1, 1030, 'Day', 'Go');
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 18000, 23000, 'across'), (1, 30000, 32000, 'late');",
        )
        .unwrap();
        db.execute(
            "INSERT INTO jobs(id, kind, history_id, state, arg, created_at, updated_at) VALUES (1, ?1, 1, 'running', ?2, 0, 0)",
            [kind, arg],
        )
        .unwrap();
    }

    /// Gives the saved recording an unfilled gap of 10 s at `at`, with a message right before, inside and right after it.
    fn gap_with_chat(s: &St, dir: &Path, at: i64) {
        seed(
            s,
            &format!(
                "UPDATE history SET ended_at = ended_at + 10;
                 UPDATE stream_events SET at = at + 10 WHERE at >= {at};
                 INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, {at}, {at} + 10, 'interrupted', 0)"
            ),
        );
        let line = |t: i64, text: &str| format!(r#"{{"t":{t},"user":"a","color":"","text":"{text}","emotes":"","badges":""}}"#);
        let lines = [line(at * 1000 - 1, "before"), line(at * 1000 + 5000, "in the gap"), line(at * 1000 + 10_000, "after")];
        std::fs::write(dir.join("a.chat.jsonl"), lines.join("\n")).unwrap();
    }

    /// What was said in the chat of `video`.
    fn said(video: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(chat_file(video)).unwrap();
        text.lines().map(|l| serde_json::from_str::<ChatLine>(l).unwrap().text).collect()
    }

    fn seconds(file: &Path) -> f64 {
        crate::ffprobe(file, &["format=duration"]).parse().unwrap()
    }

    /// The picture `at` seconds into the video, as a checksum.
    fn picture(file: &Path, at: f64) -> String {
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-ss", &at.to_string(), "-i"])
            .arg(file)
            .args(["-frames:v", "1", "-map", "0:v", "-f", "md5", "-"])
            .output()
            .unwrap();
        assert!(out.stdout.starts_with(b"MD5="), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    const CHAPTERS: &str = "chapter=start_time:chapter_tags=title";

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cut_trims_the_start_at_a_keyframe() {
        let (s, dir, job) = recorded("cut-start", "60", "trim_start", 21.3);
        let video = dir.join("a.mp4");
        gap_with_chat(&s, &dir, 1020);
        s.categories.lock().unwrap().insert(1, vec![("Elden Ring".into(), 1)]);
        run(&s, &job).await.unwrap();
        assert!(s.categories.lock().unwrap().is_empty());
        assert_eq!(said(&video), ["after"]);
        assert!((seconds(&video) - 40.0).abs() < 0.2, "{}", seconds(&video));
        let (started_at, bytes) = (one::<i64>(&s, "SELECT started_at FROM history"), one::<i64>(&s, "SELECT bytes FROM history"));
        assert_eq!((started_at, bytes), (1030, std::fs::metadata(&video).unwrap().len() as i64));
        assert_eq!(ffprobe(&video, &[CHAPTERS]), "0.000000,Chess\n10.000000,Go");
        assert_eq!(ffprobe(&video, &["format_tags=title"]), "Day");
        assert_eq!(texts(&s), ["trimmed: Trimmed vexa: removed the first 0:00:20"]);
        assert_eq!(scratch(&video).map(|f| f.exists()), [false; 3]);
        assert!(s.progress.lock().unwrap().is_empty());

        // 40 s are left of it
        seed(&s, "UPDATE jobs SET state = 'done'");
        let refused = run(&s, &super::tests::job("trim_start", r#"{"at":35}"#)).await;
        assert!(matches!(&refused, Err(JobError::Fatal(e)) if e == TOO_SHORT), "{refused:?}");
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cut_needs_ten_seconds_before_its_keyframe() {
        // keyframes every 20 s: the one before 15 is the video's first
        let (s, dir, job) = recorded("cut-sparse", "600", "split", 15.0);
        let before = std::fs::metadata(dir.join("a.mp4")).unwrap().len();
        assert!(matches!(run(&s, &job).await, Err(JobError::Fatal(e)) if e == NO_KEYFRAME));
        assert_eq!(std::fs::metadata(dir.join("a.mp4")).unwrap().len(), before);
        assert_eq!((one::<i64>(&s, "SELECT COUNT(*) FROM history"), files(&dir).len()), (1, 1));
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cut_trims_the_end() {
        let (s, dir, job) = recorded("cut-end", "60", "trim_end", 35.0);
        let video = dir.join("a.mp4");
        let first = picture(&video, 0.0);
        gap_with_chat(&s, &dir, 1035);
        // subtitles of somebody else's, as there is no transcript
        seed(&s, "DELETE FROM transcript_segments");
        std::fs::write(dir.join("a.vtt"), "theirs").unwrap();
        run(&s, &job).await.unwrap();
        assert_eq!(said(&video), ["before"]);
        assert_eq!(std::fs::read_to_string(dir.join("a.vtt")).unwrap(), "theirs");
        assert!((seconds(&video) - 35.0).abs() < 0.2, "{}", seconds(&video));
        assert_eq!((picture(&video, 0.0), one::<i64>(&s, "SELECT ended_at FROM history")), (first, 1035));
        assert_eq!(ffprobe(&video, &[CHAPTERS]), "0.000000,Chess\n30.000000,Go");
        assert_eq!(texts(&s), ["trimmed: Trimmed vexa: removed the last 0:00:25"]);
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cut_splits_into_two_recordings() {
        let (s, dir, job) = recorded("cut-split", "60", "split", 21.3);
        let (video, other) = (dir.join("a.mp4"), dir.join("a (2).mp4"));
        let at_cut = picture(&video, 20.0);
        gap_with_chat(&s, &dir, 1020);
        std::fs::write(dir.join("a_clip_30-40.mp4"), "clip").unwrap();
        crate::exec(
            &s,
            "INSERT INTO clips(id, history_id, start, end, file, name, created_at) VALUES (1, 1, 30, 40, ?1, '', 0)",
            [dir.join("a_clip_30-40.mp4").to_string_lossy()],
        );
        run(&s, &job).await.unwrap();
        assert!((seconds(&video) - 20.0).abs() < 0.2 && (seconds(&other) - 40.0).abs() < 0.2, "{} {}", seconds(&video), seconds(&other));
        assert_eq!(picture(&other, 0.0), at_cut);
        let db = s.db.lock().unwrap();
        assert_eq!(
            rows(&db, "SELECT started_at || '-' || ended_at || ' ' || status FROM history ORDER BY id"),
            ["1000-1020 done", "1030-1070 done"]
        );
        assert_eq!(rows(&db, "SELECT file FROM history WHERE id = 2"), [other.to_string_lossy()]);
        assert_eq!(rows(&db, "SELECT history_id || ' ' || file FROM clips"), [format!("2 {}", dir.join("a (2)_clip_30-40.mp4").display())]);
        assert!(dir.join("a (2)_clip_30-40.mp4").exists() && !dir.join("a_clip_30-40.mp4").exists());
        assert_eq!((said(&video), said(&other)), (vec!["before".into()], vec!["in the gap".into(), "after".into()]));
        assert!(
            crate::chat::read_chat(&crate::chat::text(&chat_file(&other)), 1030, &[]).iter().all(|m| m.at == 0.0),
            "both where the video goes on"
        );
        // one category is no chapter
        assert_eq!([&video, &other].map(|half| ffprobe(half, &[CHAPTERS])), ["", "0.000000,Chess\n10.000000,Go"]);
    }

    /// Runs ffmpeg: subtitles in the file, in the `.vtt` and the picture stay in step, also after a second cut.
    #[tokio::test]
    #[ignore]
    async fn cut_keeps_subtitles_in_step_with_the_picture() {
        // keyframes every 47 frames: the last one before 21.3 is at 611 / 30 s, that is 20.3666…
        let (s, dir, job) = recorded("cut-subtitles", "47", "trim_start", 21.3);
        let video = dir.join("a.mp4");
        std::fs::write(dir.join("a.vtt"), crate::transcribe::vtt(&[(18000, 23000, "across".into()), (30000, 32000, "late".into())]))
            .unwrap();
        let embed = async || crate::transcode::embed_subtitles(&s, &super::tests::job("subtitles", "{}")).await.unwrap();
        embed().await;
        let original = dir.join("original.mp4");
        std::fs::copy(&video, &original).unwrap();
        let cues = || -> Vec<String> {
            let packets = ffprobe(&video, &["packet=pts_time,duration_time,size", "-select_streams", "s"]);
            packets.lines().filter(|p| !p.ends_with(",2")).map(String::from).collect() // but the empty ones in between
        };
        assert_eq!(cues(), ["18.000000,5.000000,8", "30.000000,2.000000,6"]);
        run(&s, &job).await.unwrap();
        assert_eq!(picture(&video, 0.0), picture(&original, 611.0 / 30.0));
        assert_eq!(ffprobe(&video, &["stream=start_time", "-select_streams", "v"]), "0.000000");
        assert!(std::fs::read_to_string(dir.join("a.vtt")).unwrap().contains("00:00:09.633 --> 00:00:11.633"));
        embed().await;
        assert_eq!(cues(), ["0.000000,2.633000,8", "9.633000,2.000000,6"]);
        // the picture with the track in it is still where it was
        assert_eq!(picture(&video, 9.6333), picture(&original, 30.0));

        seed(&s, "UPDATE jobs SET state = 'done' WHERE id != 1; UPDATE jobs SET arg = NULL");
        run(&s, &super::tests::job("trim_start", r#"{"at":10.5}"#)).await.unwrap_err(); // the keyframe before it is at 9.4
        run(&s, &super::tests::job("trim_start", r#"{"at":11.5}"#)).await.unwrap();
        let start: f64 = 13.0 * 47.0 / 30.0 + 7.0 * 47.0 / 30.0;
        assert_eq!(picture(&video, 0.0), picture(&original, start));
        // each cut rounds to a millisecond
        assert!((one::<i64>(&s, "SELECT MAX(end_ms) FROM transcript_segments") as f64 / 1000.0 - (32.0 - start)).abs() < 0.002);
    }

    /// Runs ffmpeg: a file without video has no keyframes, one that can't be read is no such file.
    #[tokio::test]
    #[ignore]
    async fn cut_tells_no_video_from_a_failed_probe() {
        let dir = crate::test_path("cut-probe");
        crate::test_video(12, &dir, &["-g", "60", "a.mp4"]);
        crate::test_video(12, &dir, &["-vn", "sound.mp4"]);
        std::fs::write(dir.join("broken.mp4"), "no video").unwrap();
        assert_eq!(keyframes(&dir.join("a.mp4"), 5.0).await, Some(vec![0.0, 2.0, 4.0]));
        assert_eq!(keyframes(&dir.join("sound.mp4"), 5.0).await, Some(vec![]));
        assert_eq!(keyframes(&dir.join("broken.mp4"), 5.0).await, None);
        assert_eq!(keyframes(&dir.join("missing.mp4"), 5.0).await, None);
    }

    /// Runs ffmpeg: a split stopped after any time has either changed nothing or is finished by its job.
    #[tokio::test]
    #[ignore]
    async fn cut_stopped_anywhere_loses_nothing() {
        let (_, made, _) = recorded("cut-stopped-made", "60", "split", 21.3);
        let whole = std::fs::read(made.join("a.mp4")).unwrap();
        let halves = |dir: &Path, second: &str| {
            let got = (seconds(&dir.join("a.mp4")), seconds(&dir.join(second)));
            assert!((got.0 - 20.0).abs() < 0.2 && (got.1 - 40.0).abs() < 0.2, "{got:?}");
        };
        // Killed between the commit and the first rename, and between the two. Nothing is awaited up to the second, so no
        // time below stops it there. And with a foreign file at every name the split had in mind by then.
        for (renamed, foreign) in [(false, false), (true, false), (false, true), (true, true)] {
            let s = crate::test_state();
            let dir = crate::test_dir("cut-stopped-committed");
            std::fs::write(dir.join("a.mp4"), &whole).unwrap();
            let arg = r#"{"at":21.3,"length":60}"#;
            save(&s, &dir, "split", arg);
            cut_video(&s, &job("split", arg), serde_json::from_str(arg).unwrap()).await.unwrap();
            assert!(std::fs::read(dir.join("a.mp4")).unwrap() == whole);
            assert_eq!(["a.cut.tmp", "a.cut2.tmp", "a (2).mp4"].map(|name| dir.join(name).exists()), [true, true, false]);
            assert_eq!(one::<String>(&s, "SELECT group_concat(started_at || '-' || ended_at) FROM history"), "1000-1020,1020-1060");
            if renamed {
                std::fs::rename(dir.join("a.cut.tmp"), dir.join("a.mp4")).unwrap();
            }
            if foreign {
                std::fs::write(dir.join("a (2).mp4"), "foreign").unwrap();
            }
            s.progress.lock().unwrap().clear();
            crate::jobs::recover(&s);
            assert_eq!(one::<String>(&s, "SELECT state FROM jobs WHERE id = 1"), "queued");
            run(&s, &job("split", &one::<String>(&s, "SELECT arg FROM jobs WHERE id = 1"))).await.unwrap();
            let second = if foreign { "a (3).mp4" } else { "a (2).mp4" };
            halves(&dir, second);
            assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 2"), dir.join(second).to_string_lossy());
            assert_eq!(scratch(&dir.join("a.mp4")).map(|f| f.exists()), [false; 3]);
            // the job has had both names by now; neither is a start's to clear up, also when it counts as unfinished
            let files = files(&dir);
            for state in ["running", "failed"] {
                seed(&s, &format!("UPDATE jobs SET state = '{state}' WHERE id = 1"));
                crate::jobs::recover(&s);
                seed(&s, &format!("UPDATE jobs SET state = '{state}', arg = json_remove(arg, '$.swap') WHERE id = 1"));
                crate::jobs::recover(&s);
            }
            assert!(super::tests::files(&dir) == files);
            let _ = std::fs::remove_dir_all(&dir);
        }

        let mut untouched = 0;
        for n in 0.. {
            let s = crate::test_state();
            let dir = crate::test_path(&format!("cut-stopped-{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("a.mp4"), &whole).unwrap();
            let arg = r#"{"at":21.3,"length":60}"#;
            save(&s, &dir, "split", arg);
            // On a runtime of its own: dropping that waits for a step still on a blocking thread, which the next run must
            // not overlap with. A killed server takes it along.
            let ended = std::thread::spawn({
                let s = s.clone();
                move || {
                    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    let stop = std::time::Duration::from_millis(n * 15);
                    runtime.block_on(async { tokio::time::timeout(stop, run(&s, &job("split", arg))).await.is_ok() })
                }
            })
            .join()
            .unwrap();
            assert!(s.progress.lock().unwrap().is_empty());
            if one::<i64>(&s, "SELECT COUNT(*) FROM history") == 1 {
                untouched += 1;
                // as `jobs::cancel` and a restart do, until the killed ffmpeg has let go of its file
                crate::until(|| {
                    leftovers(&s.db.lock().unwrap(), None).iter().for_each(|f| drop(std::fs::remove_file(f)));
                    std::fs::read_dir(&dir).unwrap().count() == 1
                })
                .await;
                assert!(std::fs::read(dir.join("a.mp4")).unwrap() == whole, "{n}");
                assert_eq!(one::<String>(&s, "SELECT started_at || '-' || ended_at FROM history"), "1000-1060");
            } else {
                let arg: String = one(&s, "SELECT arg FROM jobs WHERE id = 1");
                run(&s, &job("split", &arg)).await.unwrap();
                halves(&dir, "a (2).mp4");
                assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 2);
            }
            let _ = std::fs::remove_dir_all(&dir);
            if ended {
                break;
            }
        }
        assert!(untouched > 3, "{untouched}");
    }
}
