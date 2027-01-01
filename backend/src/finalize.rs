use crate::{
    Platform, St, capture,
    logs::Logged,
    now,
    recorder::{BoxErr, delay, spawn_capture, stream_selector, unless_skipped},
    twitch,
};
use rusqlite::params;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
};

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Chapter {
    /// Seconds from the start of the recording.
    pub start: i64,
    pub end: i64,
    pub title: String,
}

/// A chapter per run of equal names in the `(at, name)` rows (time order), each until the next; the
/// first starts with the recording.
fn runs(rows: impl IntoIterator<Item = (i64, String)>, started_at: i64, ended_at: i64) -> Vec<Chapter> {
    let mut out: Vec<Chapter> = Vec::new();
    for (at, title) in rows {
        if out.last().is_some_and(|c| c.title == title) {
            continue;
        }
        let start = if out.is_empty() { 0 } else { (at - started_at).max(0) };
        if let Some(prev) = out.last_mut() {
            prev.end = start;
        }
        out.push(Chapter { start, end: ended_at - started_at, title });
    }
    out
}

/// One chapter per game (category) the stream showed, from the polled `(at, game)` rows in time
/// order.
pub fn chapters(games: &[(i64, String)], started_at: i64, ended_at: i64) -> Vec<Chapter> {
    let named = games.iter().map(|(at, game)| (*at, if game.is_empty() { "No category".to_string() } else { game.clone() }));
    without_lone_chapter(runs(named, started_at, ended_at))
}

/// One chapter is nothing to jump between.
pub fn without_lone_chapter(chapters: Vec<Chapter>) -> Vec<Chapter> {
    if chapters.len() < 2 { Vec::new() } else { chapters }
}

/// Chapters cut at stream times, at their times in the video (`at`). One that lies in a gap the video leaves out goes
/// (a category seen only while the capture was paused), and the alike ones on either side of it are one again.
pub fn into_video(chapters: Vec<Chapter>, at: impl Fn(i64) -> i64) -> Vec<Chapter> {
    let mut out: Vec<Chapter> = Vec::new();
    for c in chapters {
        let (start, end) = (at(c.start), at(c.end));
        if end <= start {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.title == c.title => last.end = end,
            _ => out.push(Chapter { start, end, title: c.title }),
        }
    }
    out
}

/// ffmpeg's metadata file format: tags plus chapters, special characters backslash-escaped.
pub fn ffmetadata(title: &str, artist: &str, date: &str, comment: &str, chapters: &[Chapter]) -> String {
    let esc = |s: &str| {
        s.chars().fold(String::new(), |mut out, c| {
            if matches!(c, '=' | ';' | '#' | '\\' | '\n') {
                out.push('\\');
            }
            out.push(c);
            out
        })
    };
    let mut out = format!(";FFMETADATA1\ntitle={}\nartist={}\ndate={date}\ncomment={}\n", esc(title), esc(artist), esc(comment));
    for c in chapters {
        out += &format!("[CHAPTER]\nTIMEBASE=1/1\nSTART={}\nEND={}\ntitle={}\n", c.start, c.end, esc(&c.title));
    }
    out
}

/// Closes a part at `end`. One that got no video goes, unless it is the recording's only one: a restart right after
/// a stream ended, while its platform still called it live. The gap before it then runs on to the next part (see
/// `open_recording`); its folder stays for that part's name and goes with the recording's. An only part without video
/// stays, and its time is a gap: the video begins with the next part. True if it went.
pub(crate) fn close_part(db: &rusqlite::Connection, history_id: i64, dir: &str, end: i64, video: bool) -> rusqlite::Result<bool> {
    let dropped = !video
        && db.execute(
            "DELETE FROM recording_parts WHERE history_id = ?1 AND dir = ?2
             AND EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1 AND dir != ?2 AND from_vod = 0)",
            params![history_id, dir],
        )? > 0;
    if !dropped {
        db.execute("UPDATE recording_parts SET ended_at = ?3 WHERE history_id = ?1 AND dir = ?2", params![history_id, dir, end])?;
    }
    if !dropped && !video {
        db.execute(
            "INSERT INTO gaps(history_id, from_at, to_at, cause)
             SELECT history_id, started_at, ended_at, 'interrupted' FROM recording_parts
             WHERE history_id = ?1 AND dir = ?2 AND started_at < ended_at",
            params![history_id, dir],
        )?;
    }
    Ok(dropped)
}

/// Closes a part whose capture ended, at `ended_at`, and takes the capture off the running ones; a stop by the user
/// finalizes the recording at once (one by its rules, while its title has a word they pause for, or by the recording limit,
/// doesn't).
pub(crate) async fn finish_part(s: &St, login: &str, history_id: i64, part_dir: &Path, ended_at: i64, stopped: bool, note: Option<String>) {
    let video = capture::has_video(part_dir);
    let (dropped, paused) = {
        let db = s.db.lock().unwrap();
        let dropped = close_part(&db, history_id, &part_dir.to_string_lossy(), ended_at, video).unwrap_or_else(|e| {
            error!("history {history_id}: {e}");
            false
        });
        // a part that never was says nothing on the recording's page
        if let Some(note) = note.as_ref().filter(|_| !dropped) {
            let _ = db.execute("UPDATE history SET error = ?2 WHERE id = ?1", params![history_id, note]);
        }
        let paused = db
            .query_row("SELECT paused_for IS NOT NULL OR limited_at IS NOT NULL FROM history WHERE id = ?1", [history_id], |r| r.get(0))
            .unwrap_or(false);
        (dropped, paused)
    };
    // Only now, or a poll in between would open the next part without the gap before it; and only its own entry: stopped, it
    // may be recording again under the same id.
    let ended = |r: &mut crate::Recording| r.kill.as_ref().is_none_or(|kill| kill.is_closed());
    let _ = s.recordings.lock().unwrap().extract_if(|id, r| *id == history_id && ended(r)).count();
    s.changed("recordings");
    if dropped {
        info!("[{login}] the capture got no video, so its part is dropped");
    }
    if let Some(error) = note.as_deref() {
        warn!("[{login}] {error}");
    }
    // otherwise the poller decides whether the stream goes on
    if stopped && !paused && claim_finalize(s, history_id) {
        finalize(s, history_id).await;
    }
}

/// Remux progress from one `ffmpeg -progress` line; capped at 99 until ffmpeg has exited.
pub fn remux_percent(line: &str, total_secs: i64) -> Option<u8> {
    let us: i64 = line.strip_prefix("out_time_us=")?.parse().ok()?;
    let percent = if total_secs > 0 { us / 10_000 / total_secs } else { 99 };
    Some(percent.clamp(0, 99) as u8)
}

/// Claims a recording whose capture ended for joining; false if it isn't (or no longer) `recording`.
/// `ended_at` is set now so the UI stops counting while the file is joined; a gap after the last part (whose
/// restart got no video) is still part of the stream. Not while a part is open: after a stop, its capture leaves
/// the map before `run` closes the part, and `finish_part` claims it then.
pub(crate) fn claim_finalize(s: &St, id: i64) -> bool {
    let claimed = s.db.lock().unwrap().execute(
        "UPDATE history SET status = 'processing',
            ended_at = (SELECT MAX(t) FROM (SELECT COALESCE(ended_at, started_at) AS t FROM recording_parts WHERE history_id = ?1
                                            UNION ALL SELECT to_at FROM gaps WHERE history_id = ?1))
         WHERE id = ?1 AND status = 'recording'
           AND NOT EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1 AND ended_at IS NULL)",
        [id],
    );
    s.changed("history");
    claimed.is_ok_and(|n| n == 1)
}

/// Joins a claimed recording's segments, in wall-clock order, into one MP4 with tags and chapters.
/// On success the folder goes; on failure it is kept.
pub async fn finalize(s: &St, id: i64) {
    if folder_gone(s, id).await {
        return;
    }
    // nothing is fetched for a recording too short even with every gap filled
    if too_short(s, id, FILLED_SECS).await {
        return;
    }
    fetch_missed(s, id).await;
    if too_short(s, id, video_secs!()).await {
        return;
    }
    join(s, id).await;
}

async fn fetch_missed(s: &St, id: i64) {
    if let Some(Err(e)) = unless_skipped(s, &s.skip_fetch, id, backfill(s, id)).await {
        warn!("history {id}: no backfill from the VOD: {e}");
    }
    s.end_progress(id, crate::Step::Fetching);
}

/// Saves a failed recording whose parts were kept once more, in the background: its drive is back, say, or there is room
/// now. False when it isn't one. The channel's `min_minutes` doesn't apply: this one was asked for.
pub fn join_again(s: &St, id: i64) -> rusqlite::Result<bool> {
    let queued = {
        let db = s.db.lock().unwrap();
        let claimed = db.execute(
            "UPDATE history SET status = 'processing', error = NULL WHERE id = ?1 AND status = 'failed' AND deleted_at IS NULL
               AND file IS NOT NULL AND EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1)
               AND NOT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?1 AND state IN ('queued', 'running'))",
            [id],
        )?;
        if claimed == 0 {
            return Ok(false);
        }
        // a past stream's download is joined by its job, whose Retry would otherwise join it beside this
        db.execute(
            "UPDATE jobs SET state = 'queued', attempts = 0, not_before = 0, error = NULL
             WHERE history_id = ?1 AND kind = 'vod' AND state = 'failed'",
            [id],
        )?
    };
    s.changed("history");
    if queued > 0 {
        s.changed("jobs");
        s.jobs_wake.notify_waiters();
        return Ok(true);
    }
    let s = s.clone();
    tokio::spawn(async move {
        if !folder_gone(&s, id).await {
            fetch_missed(&s, id).await;
            join(&s, id).await;
        }
    });
    Ok(true)
}

/// Fails a recording whose folder, or that of one of its parts, isn't there, and says whether it did: a share that isn't
/// mounted right now, not a recording without data. Asked first, since without its parts it can look too short to keep,
/// and what is fetched would make the folder anew on the mount point and be joined alone.
async fn folder_gone(s: &St, id: i64) -> bool {
    type Folders = (PathBuf, i64, Option<String>, Vec<(PathBuf, bool)>);
    let loaded = || -> rusqlite::Result<Folders> {
        let db = s.db.lock().unwrap();
        let (dir, ended_at, note): (String, i64, Option<String>) =
            db.query_row("SELECT file, COALESCE(ended_at, started_at), error FROM history WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        let parts = db
            .prepare("SELECT dir, COALESCE(ended_at, started_at) > started_at FROM recording_parts WHERE history_id = ?1")?
            .query_map([id], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((PathBuf::from(dir), ended_at, note, parts))
    };
    let Ok((dir, ended_at, note, parts)) = loaded() else { return false };
    let missing: Vec<_> = parts.into_iter().filter(|(part, _)| !part.exists()).collect();
    // A part whose capture couldn't start ended as it began, and may never have had a folder. The recording's own may be there
    // without any of its parts': a restart on the empty mount point made it.
    let gone = missing.iter().any(|(_, lasted)| *lasted) || (!missing.is_empty() && !dir.exists());
    if gone {
        keep_parts(s, id, &dir, ended_at, note, NO_FOLDER.into()).await;
    }
    gone
}

/// The second half of `finalize`: a recording's parts into its MP4, and its result.
async fn join(s: &St, id: i64) {
    if folder_gone(s, id).await {
        return;
    }
    let loaded = {
        let db = s.db.lock().unwrap();
        db.query_row("SELECT file, started_at, COALESCE(ended_at, started_at), error, login FROM history WHERE id = ?1", [id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, String>(4)?))
        })
        .and_then(|row| Ok((row, parts(&db, id)?)))
    };
    let Ok(((dir, started_at, ended_at, note, login), parts)) = loaded else {
        return error!("history {id}: cannot load the recording to finalize");
    };
    let dir = PathBuf::from(dir);
    let segments = match read_segments(parts).await {
        Ok(segments) => segments,
        Err(e) => return keep_parts(s, id, &dir, ended_at, note, format!("The recording's parts can't be read: {e}")).await,
    };
    if segments.is_empty() {
        remove_parts(&dir).await;
        let error = note.filter(|e| !e.is_empty()).unwrap_or_else(|| "No data recorded".into());
        set_result(s, id, "failed", None, ended_at, None, Some(error));
        return;
    }
    // One at a time: each needs the room for a file as large as its parts, and two at once would both count the same room.
    let Some(_turn) = unless_skipped(s, &s.stop_join, id, s.joining.lock()).await else {
        return keep_parts(s, id, &dir, ended_at, note, STOPPED.into()).await;
    };
    if no_room_for_mp4(s, &dir).await {
        return keep_parts(s, id, &dir, ended_at, note, NO_ROOM.into()).await;
    }
    let total: f64 = segments.iter().map(|seg| seg.duration).sum();
    let meta = {
        let db = s.db.lock().unwrap();
        history_chapters(&db, id, started_at, ended_at).and_then(|wall| {
            // chapters were cut at wall-clock times; the video leaves the gaps out
            let at = |offset: i64| capture::media_time(&segments, (started_at + offset) as f64) as i64;
            file_metadata(&db, id, &without_lone_chapter(into_video(wall, at)))
        })
    };
    let list = dir.join("concat.txt");
    let meta_file = dir.join("meta.ffmeta");
    let mp4 = crate::naming::beside(&dir, "mp4");
    let written = std::fs::write(&list, capture::concat_list(&segments)).and_then(|_| std::fs::write(&meta_file, meta.unwrap_or_default()));
    let out = match written {
        Ok(()) => {
            let mut args: Vec<OsString> = capture::CONCAT_INPUT.map(OsString::from).into();
            args.extend([list.into_os_string(), "-i".into(), meta_file.into_os_string()]);
            args.extend(["-map_metadata", "1", "-map_chapters", "1"].map(OsString::from));
            unless_skipped(s, &s.stop_join, id, convert(s, id, crate::Step::Joining, args, &mp4, total as i64)).await
        }
        Err(e) => Some(Err(e)),
    };
    let error = match out {
        Some(Ok(o)) if o.status.success() => match incomplete(&mp4, total).await {
            Some(why) => format!("ffmpeg remux failed: {why}"),
            None => {
                // off the async threads: a long stream's chat takes seconds to go through
                let (chat, login) = (dir.join("chat.jsonl"), login.clone());
                let aligned = tokio::task::spawn_blocking(move || crate::chat::align_twins(&chat, crate::chat::src_of(&login))).await;
                if let Err(e) = aligned.map_err(std::io::Error::from).flatten()
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    warn!("history {id}: chat not aligned: {e}");
                }
                let _ = std::fs::rename(dir.join("chat.jsonl"), crate::naming::beside(&dir, "chat.jsonl"));
                let bytes = std::fs::metadata(&mp4).map(|m| m.len() as i64).ok();
                // the result first: after a stop between the two, a restart would join what is left of the folder over the MP4;
                // and only once it is saved, or that restart would find nothing to join
                if set_result(s, id, "done", Some(&mp4), ended_at, bytes, note) {
                    remove_parts(&dir).await;
                }
                return;
            }
        },
        Some(Ok(o)) => format!("ffmpeg remux failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Some(Err(e)) => format!("Failed to start ffmpeg: {e}"),
        None => {
            s.end_progress(id, crate::Step::Joining);
            STOPPED.into()
        }
    };
    let _ = std::fs::remove_file(&mp4);
    keep_parts(s, id, &dir, ended_at, note, error).await;
}

/// Why a recording isn't joined when the user stopped that.
const STOPPED: &str = "Converting was stopped; the parts are kept";

/// Why a recording isn't joined on a disk the MP4 would fill.
const NO_ROOM: &str = "Not converting: the disk has too little room for the MP4; the parts are kept";

/// Whether joining the parts in `dir` would leave their disk less room than a running capture needs: the MP4 takes about
/// as much again as they do until they go, and writing it would end every capture on the disk before ffmpeg ran out of
/// room itself.
pub(crate) async fn no_room_for_mp4(s: &St, dir: &Path) -> bool {
    capture::no_room_for(dir, s.folder_size(dir).await)
}

/// Why the joined `mp4` can't stand for its parts, if it can't: they are deleted on this word, and ffmpeg's exit code
/// doesn't promise that every entry was read to its end. `total` is what the playlists list. A segment still being
/// written when its capture died is in the video without counting, so the video is rather longer than that. It also has
/// to be on the disk: after a power cut the parts would be gone and the video not written yet.
async fn incomplete(mp4: &Path, total: f64) -> Option<String> {
    let Some(length) = crate::transcode::duration(mp4).await else { return Some("the video can't be read".into()) };
    // ponytail: 1 %, and at least 10 s, may be missing; a part shorter than that can be left out unnoticed
    if length + (total / 100.0).max(10.0) < total {
        return Some(format!("the video is {length:.0} s long instead of {total:.0} s"));
    }
    let file = mp4.to_path_buf();
    let synced = tokio::task::spawn_blocking(move || crate::cut::on_disk(&file)).await;
    synced.map_err(std::io::Error::from).flatten().err().map(|e| format!("the video isn't on the disk: {e}"))
}

/// Why a recording with parts wasn't joined although nothing of them could be found. The path stays in the log: viewers
/// see the error, not the server's folders.
pub(crate) const NO_FOLDER: &str = "The recording's folder can't be found. Is its drive connected?";

/// A recording that couldn't be joined keeps its parts: their folder stays its file.
async fn keep_parts(s: &St, id: i64, dir: &Path, ended_at: i64, note: Option<String>, error: String) {
    error!("finalize {}: {error}", dir.display());
    let error = note.into_iter().chain([error]).collect::<Vec<_>>().join("\n\n");
    set_result(s, id, "failed", Some(dir), ended_at, Some(s.folder_size(dir).await as i64), Some(error));
}

/// Downloads a past stream's VOD as the recording `job` is for, which `POST /vods` made: `processing`, with its
/// folder and without parts. The whole VOD becomes one part that began with the stream, and from there it is joined
/// like any recording, so tags, chapters and what follows a saved recording are the same. The channel's
/// `min_minutes` doesn't apply: this one was asked for. A download that fails marks the recording failed; Retry under
/// Activity starts it again, at the join if the download was through.
pub async fn download_vod(s: &St, job: &crate::jobs::Job) -> Result<(), crate::jobs::JobError> {
    use crate::jobs::JobError;
    let id = job.history_id;
    let (vod, downloaded) = {
        let db = s.db.lock().unwrap();
        let waiting = db.execute(
            "UPDATE history SET status = 'processing', error = NULL WHERE id = ?1 AND status IN ('processing', 'failed') AND deleted_at IS NULL",
            [id],
        )?;
        if waiting == 0 {
            return Err(JobError::Fatal("This recording isn't waiting for its VOD".into()));
        }
        db.query_row(
            "SELECT login, file, COALESCE(quality, 'best'), vod_id, started_at, COALESCE(ended_at, started_at),
                    EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1) FROM history WHERE id = ?1",
            [id],
            |r| {
                let vod = VodDownload {
                    login: r.get(0)?,
                    dir: PathBuf::from(r.get::<_, String>(1)?),
                    quality: r.get(2)?,
                    vod_id: r.get(3)?,
                    started_at: r.get(4)?,
                    ended_at: r.get(5)?,
                };
                Ok((vod, r.get::<_, bool>(6)?))
            },
        )?
    };
    s.changed("history");
    if !downloaded {
        let fetched = fetch_vod(s, id, &vod).await;
        s.end_progress(id, crate::Step::Downloading);
        if let Err(e) = fetched {
            remove_parts(&vod.dir.join("v1")).await;
            set_result(s, id, "failed", Some(&vod.dir), vod.ended_at, None, Some(e.clone()));
            return Err(JobError::Fatal(e));
        }
    }
    join(s, id).await;
    // a join that failed (no room for the MP4, say) leaves the part: the job fails too, so Activity offers Retry
    let failed: Option<String> =
        s.db.lock()
            .unwrap()
            .query_row("SELECT COALESCE(error, '') FROM history WHERE id = ?1 AND status = 'failed'", [id], |r| r.get(0))
            .ok();
    failed.map_or(Ok(()), |why| Err(JobError::Fatal(why)))
}

/// Why a VOD download stopped halfway, as its stall guard says it.
pub(crate) const DISK_FULL: &str = "The download was stopped: the disk is almost full";

/// Why a VOD's download failed: the last thing streamlink said, if it said anything.
pub(crate) fn vod_failure(said: &str) -> String {
    match said.lines().rev().find(|line| !line.trim().is_empty()) {
        Some(why) => format!("The VOD download failed: {}", crate::sites::hide_secrets(why.trim(), None)),
        None => "The VOD download failed".into(),
    }
}

/// What a `download_vod` recording's row says about it: its folder, and the VOD's length as `ended_at`, until the
/// download is through and says how long it really is.
struct VodDownload {
    login: String,
    dir: PathBuf,
    quality: String,
    vod_id: Option<String>,
    started_at: i64,
    ended_at: i64,
}

/// The VOD of a `download_vod` recording into `<dir>/v1`, with the part's row and the categories the stream showed.
async fn fetch_vod(s: &St, id: i64, vod: &VodDownload) -> Result<(), String> {
    let VodDownload { login, dir, quality, started_at, .. } = vod;
    let (started_at, secs) = (*started_at, vod.ended_at - started_at);
    let vod_id = vod.vod_id.as_deref().ok_or("The recording doesn't say which VOD it is")?;
    if capture::full(dir) {
        return Err("Not downloading: the disk is almost full".into());
    }
    let part = dir.join("v1");
    s.set_progress(id, crate::Step::Downloading, 0);
    let target = match Platform::of(login) {
        Platform::Twitch => format!("twitch.tv/videos/{vod_id}"),
        Platform::Kick => match crate::kick::video(s, vod_id).await? {
            Some((_, _, vod)) => format!("hls://{}", vod.source),
            None => return Err("Kick no longer has this VOD".into()),
        },
        Platform::YouTube => {
            crate::youtube::fetch_past(s, id, vod_id, quality, &part).await?;
            return add_vod_part(s, id, &part, started_at).await;
        }
        Platform::Other => return Err("Past streams of other sites can't be downloaded".into()),
        Platform::Extension(manifest) => return Err(format!("{} keeps no past streams", manifest.name)),
        Platform::Missing(_) => return Err("This service isn't installed".into()),
    };
    let progress = |got| s.set_progress(id, crate::Step::Downloading, crate::youtube::fetch_percent(got, secs));
    fetch_stream(s, &target, quality, &part, None, capture::full, progress).await?;
    add_vod_part(s, id, &part, started_at).await?;
    if Platform::of(login) == Platform::Twitch
        && let Err(e) = categories_before(s, id, vod_id, started_at, i64::MAX).await
    {
        warn!("history {id}: no categories from the VOD: {e}");
    }
    Ok(())
}

/// What streamlink or ffmpeg says on `stderr`, read as it comes: a pipe nobody reads fills up and stops them, and
/// streamlink's last line is why a download failed (a subscriber-only VOD without the token, say).
pub(crate) fn said(mut stderr: impl AsyncRead + Unpin + Send + 'static) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        // a path or a title may come in the system's own encoding
        String::from_utf8_lossy(&text).into_owned()
    })
}

/// A VOD, or a `range` of it (seconds into it, and how many from there), through streamlink into `part`, telling `progress`
/// how many seconds of video it has. It stops when the disk is `full`.
pub(crate) async fn fetch_stream(
    s: &St,
    target: &str,
    quality: &str,
    part: &Path,
    range: Option<(i64, i64)>,
    full: impl Fn(&Path) -> bool,
    progress: impl Fn(i64),
) -> Result<(), String> {
    // what a fetch that was cut off left here would be joined with this one's: the join takes every segment in the folder
    remove_parts(part).await;
    let (from, secs) = range.unzip();
    let offset = from.map(|from| ["--hls-start-offset".to_string(), capture::hms(from)]);
    let length = secs.map(|secs| ["--stream-segmented-duration".to_string(), capture::hms(secs)]);
    let extra: Vec<String> = offset.into_iter().chain(length).flatten().collect();
    // streamlink takes whole segments, up to one of the VOD's (10 s on Twitch) too much: ffmpeg cuts that off
    let rate = crate::recorder::download_rate(s);
    let (mut streamlink, mut ffmpeg) = spawn_capture(s, target, &stream_selector(quality), &extra, part, rate, secs)
        .map_err(|e| format!("Failed to start streamlink: {e}"))?;
    let (streamlink_said, _ffmpeg_said) = (streamlink.stderr.take().map(said), ffmpeg.stderr.take().map(said));
    let ran = {
        let ended = async { (streamlink.wait().await, ffmpeg.wait().await) };
        tokio::pin!(ended);
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let (mut wrote, mut since) = (None, Instant::now());
        // once ffmpeg has the whole range it stops reading, which streamlink ends with an error over
        let whole = || secs.is_some_and(|secs| capture::listed_secs(part) > secs as f64 - 1.0);
        loop {
            tokio::select! {
                ended = &mut ended => break Ok(matches!(ended, (Ok(a), Ok(b)) if b.success() && (a.success() || whole()))),
                _ = tick.tick() => {
                    if full(part) {
                        break Err(DISK_FULL.to_string());
                    }
                    progress(capture::listed_secs(part) as i64);
                    // A stuck download must not hold up the queue: however long the VOD, five minutes without video is one.
                    // Any write counts, since with a low download limit a whole segment can take longer.
                    let last = capture::last_write(part);
                    if last != wrote {
                        (wrote, since) = (last, Instant::now());
                    }
                    if since.elapsed() >= Duration::from_secs(300) {
                        break Err("The VOD download failed: no video came for 5 minutes".to_string());
                    }
                }
            }
        }
    };
    if ran.is_err() {
        // waited for: a segment they write once the folder is removed would join the next part's
        let _ = tokio::join!(streamlink.kill(), ffmpeg.kill());
    }
    if !ran? || capture::listed(part).is_empty() {
        let said = match streamlink_said {
            Some(said) => said.await.unwrap_or_default(),
            None => String::new(),
        };
        return Err(vod_failure(&said));
    }
    Ok(())
}

/// The downloaded part's row, which began with the stream; the recording ends where its video does.
async fn add_vod_part(s: &St, id: i64, part: &Path, started_at: i64) -> Result<(), String> {
    let segments = read_segments(vec![(part.to_path_buf(), started_at, true)]).await.unwrap_or_default();
    let got: f64 = segments.iter().map(|seg| seg.duration).sum();
    if got <= 0.0 {
        return Err(vod_failure(""));
    }
    let db = s.db.lock().unwrap();
    let ended_at = started_at + got as i64;
    db.execute(
        "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES (?1, 1, ?2, ?3, ?4, 1)",
        params![id, part.to_string_lossy(), started_at, ended_at],
    )
    .and_then(|_| db.execute("UPDATE history SET ended_at = ?2 WHERE id = ?1", params![id, ended_at]))
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// How long a `history` row's video is at most once its gaps are filled, in seconds, an SQL expression: its span and
/// the start it missed, which lies before that span until `backfill` has fetched it (the `head` gap).
const FILLED_SECS: &str = concat!(
    span_secs!(),
    " + (SELECT COALESCE(SUM(MAX(0, history.started_at - from_at)), 0) FROM gaps
         WHERE history_id = history.id AND filled = 0 AND cause = 'head')"
);

/// Throws a recording away that is shorter than its channel's `min_minutes` rule, measured by `length` (`FILLED_SECS` or
/// `video_secs!`), unless it is starred or in a share link that works.
async fn too_short(s: &St, id: i64, length: &str) -> bool {
    let row = s.db.lock().unwrap().query_row(
        &format!("SELECT login, COALESCE(display_name, login), file, {length} FROM history WHERE id = ?1 AND NOT {}", kept!()),
        [id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?)),
    );
    let Ok((login, name, file, secs)) = row else { return false };
    let min = crate::channels::rules(&s.db.lock().unwrap(), &login).min_minutes;
    if min.is_none_or(|m| secs >= m.saturating_mul(60)) {
        return false;
    }
    // a fetch still running for YouTube would make the folder anew, and save its part for the next recording, which may get
    // this one's id
    s.skip_fetch.lock().unwrap().insert(id);
    s.skipped.notify_waiters();
    crate::youtube::fetch_ended(s, id).await;
    if let Some(dir) = file {
        remove_parts(Path::new(&dir)).await;
        let _ = std::fs::remove_file(crate::naming::beside(Path::new(&dir), "chat.jsonl"));
    }
    let _ = crate::storage::forget(s, id);
    s.changed("history");
    s.activity("discarded", &login, None, format!("{name}: a {} stream was thrown away, shorter than the channel's minimum", delay(secs)));
    true
}

/// The length of a VOD's segments (its last one is shorter): streamlink takes whole ones.
const VOD_SEGMENT_SECS: i64 = 10;

/// A stream's VOD as `backfill` uses it: what streamlink records, when it starts, and the id it is remembered by
/// (`history.vod_id`).
struct Vod {
    target: String,
    start: i64,
    /// Its length; 0 when its platform doesn't say.
    secs: i64,
    /// Its stream is still on.
    growing: bool,
    id: Option<String>,
}

/// Whether the Twitch channel `login` is still live with stream `stream_id`, so that stream's VOD still grows. Streamlink
/// counts an offset into a playlist without an end from its newest video, so it would fetch another stretch than asked for.
pub(crate) async fn still_on(s: &St, login: &str, stream_id: &str) -> Result<bool, String> {
    let live = twitch::live_streams(s, &[login.to_string()]).await?;
    Ok(live.get(login).is_some_and(|stream| stream.id == stream_id))
}

/// Fills the recording's gaps from the stream's VOD, each as a part of its own that `capture::segments`
/// puts in its place. A gap stays when there is no VOD (the channel doesn't keep them, or it is
/// sub-only without the OAuth token), the download fails, or the stream is still on (the user stopped its recording) and
/// the gap isn't its start; one the channel's rules paused for isn't wanted.
async fn backfill(s: &St, id: i64) -> Result<(), BoxErr> {
    let (login, dir, quality, user_id, stream_id, gaps) = {
        let db = s.db.lock().unwrap();
        let (login, dir, quality, user_id, stream_id): (String, String, String, Option<String>, Option<String>) =
            db.query_row("SELECT login, file, COALESCE(quality, 'best'), user_id, stream_id FROM history WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        let gaps: Vec<(i64, i64, i64)> = db
            .prepare(
                "SELECT id, from_at, to_at FROM gaps
                 WHERE history_id = ?1 AND filled = 0 AND to_at - from_at >= ?2 AND cause NOT IN ('offline', 'paused')",
            )?
            .query_map(params![id, capture::MIN_BACKFILL_SECS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        (login, PathBuf::from(dir), quality, user_id, stream_id, gaps)
    };
    let (Some(user_id), Some(stream_id)) = (user_id, stream_id) else { return Ok(()) };
    let vod: Result<Option<Vod>, BoxErr> = match Platform::of(&login) {
        // YouTube's gaps are filled while the stream is live; what is left is tried once more (its rewind
        // window outlasts the stream for a while)
        Platform::YouTube => {
            crate::youtube::finish_fill(s, id).await;
            return Ok(());
        }
        // another site's past streams aren't looked for
        Platform::Other | Platform::Extension(_) | Platform::Missing(_) => return Ok(()),
        Platform::Twitch => {
            let found = async {
                let Some(v) = twitch::archive_video(s, &user_id, &stream_id).await? else { return Ok(None) };
                let start = v.created_at.parse::<jiff::Timestamp>()?.as_second();
                let growing = still_on(s, &login, &stream_id).await?;
                Ok(Some(Vod {
                    target: format!("twitch.tv/videos/{}", v.id),
                    start,
                    secs: twitch::secs(&v.duration),
                    growing,
                    id: Some(v.id),
                }))
            };
            found.await
        }
        Platform::Kick => crate::kick::archive_video(s, &login, &stream_id)
            .await
            .map(|v| v.map(|v| Vod { target: format!("hls://{}", v.source), start: v.start, secs: v.secs, growing: v.live, id: v.uuid }))
            .map_err(Into::into),
    };
    // Remembered, so the daily check can tell when the VOD is gone (`storage::check_vods`). Not for a recording that
    // went on with the channel's next stream (an `offline` gap): it has more than one VOD, and this is only the last.
    if let Ok(Some(Vod { id: Some(vod_id), .. })) = &vod {
        s.db.lock().unwrap().execute(
            "UPDATE history SET vod_id = ?2 WHERE id = ?1 AND NOT EXISTS(SELECT 1 FROM gaps WHERE history_id = ?1 AND cause = 'offline')",
            params![id, vod_id],
        )?;
    }
    if gaps.is_empty() {
        return Ok(());
    }
    let Some(Vod { target, start: vod_start, secs, growing, id: vod_id }) = vod? else {
        return Err(format!("{} keeps no VOD of this stream", Platform::of(&login).name()).into());
    };
    let vod_end = if growing || secs == 0 { i64::MAX } else { vod_start + secs };
    let mut filled = 0;
    // Of a VOD that still grows only the start can be asked for (`still_on`), and of Kick's not even that: without an
    // offset streamlink begins at the live edge there.
    let reachable = |from: i64| !growing || (from <= vod_start && Platform::of(&login) == Platform::Twitch);
    // gaps of an earlier stream of the same recording (see open_recording) aren't in this one's VOD
    let gaps = gaps.into_iter().filter(|g| g.2 - vod_start >= capture::MIN_BACKFILL_SECS && reachable(g.1));
    // Streamlink begins at the VOD's first segment that starts at the offset or later, and at its last one when none does,
    // which for a gap that begins in that one, or after the VOD's end, is video from before the gap.
    // ponytail: any other gap gets video from up to a segment later than it begins, noted as if it began there; to tell takes
    // the lengths of the VOD's segments, from its playlist
    let gaps = gaps.filter(|g| vod_end - g.1 >= VOD_SEGMENT_SECS);
    // a VOD begins some seconds after its stream is said to have
    let gaps: Vec<_> = gaps.map(|(gap_id, began, to)| (gap_id, began, began.max(vod_start), to)).collect();
    let total = gaps.iter().map(|(_, _, from, to)| to.min(&vod_end) - from).sum();
    let mut done = 0;
    let mut head_until = None;
    for (gap_id, began, from, until) in gaps {
        let to = until.min(vod_end);
        let before = done;
        done += to - from;
        let progress = |got| s.set_progress(id, crate::Step::Fetching, crate::youtube::fetch_percent(before + got, total));
        let idx: i64 =
            s.db.lock()
                .unwrap()
                .query_row("SELECT COALESCE(MAX(idx), 0) + 1 FROM recording_parts WHERE history_id = ?1", [id], |r| r.get(0))?;
        let part_dir = dir.join(format!("v{idx}"));
        let range = Some((from - vod_start, to - from));
        let fetched = fetch_stream(s, &target, &quality, &part_dir, range, capture::full, progress).await;
        // streamlink passes over a segment it can't fetch and still succeeds: a missed start of hours isn't given up for a
        // few of them, as a join isn't (`incomplete`)
        let short = (to - from) as f64 - capture::listed_secs(&part_dir);
        let enough = short < (VOD_SEGMENT_SECS as f64 + 1.0).max((to - from) as f64 / 100.0);
        if let Err(why) = fetched.and_then(|()| if enough { Ok(()) } else { Err(format!("{short:.0} of {} s didn't come", to - from)) }) {
            remove_parts(&part_dir).await;
            warn!("history {id}: the gap at {from}: {why}");
            continue;
        }
        // what came is the end of the stretch: where that is the VOD's end, it is short by as much as its first segment began late
        let (asked, from) = (from, from + short.round().max(0.0) as i64);
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let starts = keeping_places(&tx, id, || {
            tx.execute(
                "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                params![id, idx, part_dir.to_string_lossy(), from, to],
            )?;
            for (from, to) in [(asked, from), (to, until)].into_iter().filter(|(from, to)| from < to) {
                let missing =
                    "INSERT INTO gaps(history_id, from_at, to_at, cause) SELECT history_id, ?2, ?3, cause FROM gaps WHERE id = ?1";
                tx.execute(missing, [gap_id, from, to])?;
            }
            tx.execute("UPDATE gaps SET filled = 1, from_at = ?2, to_at = ?3 WHERE id = ?1", [gap_id, from, to])?;
            // a missed start, or a first capture that got no video: the video now begins with this part, and chat, chapters
            // and viewers are timed from there
            tx.execute("UPDATE history SET started_at = ?2 WHERE id = ?1 AND started_at >= ?3", params![id, from, began])
        })?;
        tx.commit()?;
        if starts > 0 {
            head_until = Some(to);
        }
        filled += to - from;
    }
    if let (Some(until), Some(video), Platform::Twitch) = (head_until, &vod_id, Platform::of(&login))
        && let Err(e) = categories_before(s, id, video, vod_start, until).await
    {
        warn!("history {id}: no categories from the VOD: {e}");
    }
    if filled > 0 {
        let (login, name): (String, String) =
            s.db.lock().unwrap().query_row("SELECT login, COALESCE(display_name, login) FROM history WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        s.activity("backfilled", &login, Some(id), format!("{name}: {} of gaps filled in from the VOD", delay(filled)));
    }
    Ok(())
}

/// Makes `change`, which fills gaps of recording `id` (and may move its start), and keeps every viewer's place in it, where
/// its clips are from, its summary's moments and its transcript's lines: those are seconds of video, and all the video after
/// a filled gap moves by it. A place at 0 is marked as unwatched and stays so. `db` is the transaction all go into.
pub(crate) fn keeping_places<T>(db: &rusqlite::Connection, id: i64, change: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let timeline = || {
        let started_at: i64 = db.query_row("SELECT started_at FROM history WHERE id = ?1", [id], |r| r.get(0))?;
        Ok::<_, rusqlite::Error>((started_at, crate::api::gaps_of(db, id, started_at)?))
    };
    let (began, before) = timeline()?;
    let changed = change()?;
    let (begins, after) = timeline()?;
    let moved = |at: f64| crate::chat::video_at(crate::chat::wall_at(at, began, &before), begins, &after);
    let places: Vec<(String, f64)> = db
        .prepare("SELECT viewer, position FROM watch_progress WHERE history_id = ?1 AND position > 0")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (viewer, position) in places {
        // before the start, when that moved past it
        let place = moved(position).max(0.0);
        db.execute("UPDATE watch_progress SET position = ?3 WHERE history_id = ?1 AND viewer = ?2", params![id, viewer, place])?;
    }
    let clips: Vec<(i64, f64)> = db
        .prepare("SELECT id, start FROM clips WHERE history_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (clip, start) in clips {
        // as long as its file, and not clamped, as after a cut
        db.execute("UPDATE clips SET start = ?2, end = ?2 + end - start WHERE id = ?1", params![clip, moved(start)])?;
    }
    let summary: Option<String> = db.query_row("SELECT summary FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    if let Some(mut summary) = summary.and_then(|s| serde_json::from_str::<crate::ai::Summary>(&s).ok()) {
        summary.moments.iter_mut().for_each(|m| m.at = moved(m.at as f64).max(0.0) as i64);
        db.execute("UPDATE history SET summary = ?2 WHERE id = ?1", params![id, serde_json::json!(summary).to_string()])?;
    }
    let lines: Vec<(i64, i64)> = db
        .prepare("SELECT id, start_ms FROM transcript_segments WHERE history_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (line, start) in lines {
        let by = (moved(start as f64 / 1000.0) * 1000.0).round() as i64 - start;
        db.execute(
            "UPDATE transcript_segments SET start_ms = MAX(0, start_ms + ?2), end_ms = MAX(0, end_ms + ?2) WHERE id = ?1",
            params![line, by],
        )?;
    }
    Ok(changed)
}

/// The categories the recording's video shows up to `until`, from the stream's VOD, as stream events: the start filled in
/// from the VOD gets its own chapters instead of the first category seen.
async fn categories_before(s: &St, id: i64, video_id: &str, vod_start: i64, until: i64) -> Result<(), BoxErr> {
    let categories: Vec<_> =
        twitch::vod_categories(s, video_id).await?.into_iter().map(|(offset, game)| (vod_start + offset, game)).collect();
    let db = s.db.lock().unwrap();
    let started_at: i64 = db.query_row("SELECT started_at FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    // the video begins in the last one from before it; a VOD may have hours of others before that
    let first = categories.iter().rposition(|(at, _)| *at <= started_at).unwrap_or(0);
    for (at, game) in categories.into_iter().skip(first).filter(|(at, _)| *at < until) {
        let event = "INSERT INTO stream_events(history_id, at, game_name) VALUES (?1, ?2, ?3)";
        db.execute(event, params![id, at.max(started_at), game])?;
    }
    Ok(())
}

/// The segments of `parts`, read off the async threads: thousands of them on a network share take seconds.
pub async fn read_segments(parts: Vec<(PathBuf, i64, bool)>) -> std::io::Result<Vec<capture::Segment>> {
    let read = move || {
        // only live parts are placed by their files' times
        let live = parts.iter().find(|(_, _, from_vod)| !from_vod);
        capture::segments(&parts, live.map_or(0.0, |(part, started_at, _)| capture::clock_skew(part, *started_at)))
    };
    tokio::task::spawn_blocking(read).await?
}

/// Deletes a folder of parts off the async threads, for the same reason.
pub async fn remove_parts(dir: &Path) {
    let folder = dir.to_path_buf();
    let removed = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(folder)).await;
    if let Ok(Err(e)) = removed
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!("{} can't be deleted: {e}", dir.display());
    }
}

/// Deletes the parts still beside the MP4 of a recording saved in the last week: Tapedeck was stopped while it deleted them,
/// or a share wouldn't. Only the parts themselves, and their folder once it is empty: another recording may be in there, or
/// in a folder that goes by the MP4's name, once the templates changed.
pub async fn remove_saved_parts(s: &St) {
    let parts: Vec<(String, String)> = {
        let db = s.db.lock().unwrap();
        db.prepare(
            "SELECT h.file, p.dir FROM history h JOIN recording_parts p ON p.history_id = h.id
             WHERE h.status = 'done' AND h.file IS NOT NULL AND COALESCE(h.downloaded_at, h.ended_at) > ?1",
        )
        .and_then(|mut st| st.query_map([now() - 7 * 86_400], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default()
    };
    for (video, part) in parts.iter().map(|(video, part)| (Path::new(video), Path::new(part))) {
        let Some(dir) = part.parent().filter(|dir| crate::naming::beside(dir, "mp4") == video) else { continue };
        if part.is_dir() && video.is_file() {
            remove_parts(part).await;
            for scratch in ["concat.txt", "meta.ffmeta"] {
                let _ = std::fs::remove_file(dir.join(scratch));
            }
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// `(folder, started_at, from_vod)` of a recording's parts.
fn parts(db: &rusqlite::Connection, id: i64) -> rusqlite::Result<Vec<(PathBuf, i64, bool)>> {
    db.prepare("SELECT dir, started_at, from_vod FROM recording_parts WHERE history_id = ?1 ORDER BY idx")?
        .query_map([id], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?, r.get(2)?)))?
        .collect()
}

/// The history entry's MP4 tags plus `chapters`, in ffmpeg's metadata format.
pub(crate) fn file_metadata(db: &rusqlite::Connection, id: i64, chapters: &[Chapter]) -> rusqlite::Result<String> {
    let (started_at, login, name, title): (i64, String, String, String) = db.query_row(
        "SELECT started_at, login, COALESCE(display_name, login), COALESCE(title, '') FROM history WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let date = crate::local(started_at).date().to_string();
    Ok(ffmetadata(&title, &name, &date, &crate::services::channel_url(db, &login), chapters))
}

/// The chapters of history entry `id`, from the games polled while it was recorded (wall-clock times).
pub fn history_chapters(db: &rusqlite::Connection, id: i64, started_at: i64, ended_at: i64) -> rusqlite::Result<Vec<Chapter>> {
    let games = db
        .prepare("SELECT at, COALESCE(game_name, '') FROM stream_events WHERE history_id = ?1 ORDER BY at")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(chapters(&games, started_at, ended_at))
}

/// The titles the stream of history entry `id` had while it was recorded (wall-clock times). Rows without one
/// (an EventSub announcement, a category from the VOD) and a service's placeholder don't count.
pub fn history_titles(db: &rusqlite::Connection, id: i64, login: &str, started_at: i64, ended_at: i64) -> rusqlite::Result<Vec<Chapter>> {
    let generic = Platform::of(login).placeholder_title(login);
    let titles = db
        .prepare("SELECT at, title FROM stream_events WHERE history_id = ?1 AND TRIM(COALESCE(title, '')) != '' ORDER BY at")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    let real = titles.into_iter().filter(|(_, title)| generic.as_ref().is_none_or(|g| !title.eq_ignore_ascii_case(g)));
    Ok(runs(real, started_at, ended_at))
}

/// How every MP4 Tapedeck writes ends: the index first, so it plays while it loads, and the movie timed in milliseconds.
/// ffmpeg 9 otherwise times it in the tracks' least common multiple (720000 for 90 kHz video and 48 kHz sound), and the
/// chapter track with it, whose 32-bit durations then can't hold a chapter over about 99 minutes.
pub const MP4_OUT: [&str; 4] = ["-movflags", "+faststart", "-movie_timescale", "1000"];

/// ffmpeg copying `inputs` into a faststart MP4, reporting how far `step` is for history entry `id`.
pub async fn convert(
    s: &St,
    id: i64,
    step: crate::Step,
    inputs: Vec<OsString>,
    mp4: &Path,
    total_secs: i64,
) -> std::io::Result<std::process::Output> {
    s.set_progress(id, step, 0);
    let mut args = inputs;
    args.extend(["-c", "copy"].into_iter().chain(MP4_OUT).map(OsString::from));
    args.push(mp4.into());
    let out = ffmpeg(args, |line| {
        if let Some(percent) = remux_percent(line, total_secs) {
            s.set_progress(id, step, percent);
        }
    })
    .await;
    s.end_progress(id, step);
    out
}

/// ffmpeg with `args`, handing each line of its `-progress` to `progress`. Its errors are read meanwhile: it stops once
/// that pipe is full (a video with many broken frames), and would never end.
pub async fn ffmpeg(args: Vec<OsString>, mut progress: impl FnMut(&str)) -> std::io::Result<std::process::Output> {
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-y"])
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .logged()
        .spawn()?;
    let errors = said(child.stderr.take().unwrap());
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        progress(&line);
    }
    Ok(std::process::Output { status: child.wait().await?, stdout: Vec::new(), stderr: errors.await.unwrap_or_default().into_bytes() })
}

/// Whether the recording has parts from its VOD, which it knows, so the VOD's chat replay can fill their chat.
fn from_vod(db: &rusqlite::Connection, id: i64) -> bool {
    db.query_row(
        "SELECT vod_id IS NOT NULL AND EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1 AND from_vod = 1) FROM history WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Saves what became of a recording and has what follows it start; false when it couldn't be saved.
fn set_result(s: &St, id: i64, status: &str, file: Option<&Path>, ended_at: i64, bytes: Option<i64>, error: Option<String>) -> bool {
    // the user's skip and stop were for the run that ends here: a retry starts without them
    s.skip_fetch.lock().unwrap().remove(&id);
    s.stop_join.lock().unwrap().remove(&id);
    let row = {
        let db = s.db.lock().unwrap();
        db.execute(
            "UPDATE history SET status = ?2, file = ?3, ended_at = ?4, bytes = ?5, error = ?6 WHERE id = ?1",
            params![id, status, file.map(|f| f.to_string_lossy()), ended_at, bytes, error],
        )
        .and_then(|_| {
            db.query_row("SELECT login, COALESCE(display_name, login) FROM history WHERE id = ?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
        })
    };
    let (login, name) = match row {
        Ok(row) => row,
        Err(e) => {
            error!("history {id}: {e}");
            return false;
        }
    };
    s.changed("history");
    let text = match (status, error.as_deref().and_then(|e| e.lines().rev().find(|l| !l.trim().is_empty()))) {
        ("done", _) => format!("{name}: recording saved"),
        (_, Some(reason)) => format!("{name}: recording failed. {}", reason.trim().chars().take(160).collect::<String>()),
        _ => format!("{name}: recording failed"),
    };
    s.activity(if status == "done" { "recording_saved" } else { "recording_failed" }, &login, Some(id), text);
    let engine = s.setting("ai_engine").unwrap_or_default();
    // its own statement: the lock must be released before s.setting takes it again
    let rules = crate::channels::rules(&s.db.lock().unwrap(), &login);
    let wanted = rules.transcribe.unwrap_or(s.setting("ai_auto").as_deref() == Some("true"));
    let auto = status == "done" && wanted && matches!(engine.as_str(), "cloud" | "local");
    let mp4 = file.is_some_and(|f| f.extension().is_some_and(|e| e == "mp4"));
    if status == "done" {
        crate::chat_index::index_later(s, id);
    }
    if status == "done" && mp4 {
        let _ = crate::jobs::enqueue(s, "previews", id);
        let _ = crate::jobs::enqueue(s, "verify", id);
        // what the live chat missed: YouTube's whatever it was, Twitch's where the VOD filled in
        let replayed = match Platform::of(&login) {
            Platform::YouTube => true,
            Platform::Twitch => from_vod(&s.db.lock().unwrap(), id),
            Platform::Kick | Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        };
        if rules.chat() && replayed {
            let _ = crate::jobs::enqueue(s, "chat", id);
        }
        let s = s.clone();
        tokio::spawn(async move { crate::library::write_nfo(&s, id).await });
    }
    if auto && mp4 {
        let _ = crate::jobs::enqueue(s, "transcribe", id);
    }
    true
}

/// History rows a crashed or killed previous run left behind. Parts it was capturing end at their last write
/// (one without video goes, see `close_part`), before the poller can start the next part.
pub fn leftovers(s: &St) -> Vec<(i64, bool)> {
    let db = s.db.lock().unwrap();
    // the closed ones too: Tapedeck 0.3.0 and earlier left their playlists as they were
    let parts: Vec<String> = db
        .prepare(
            "SELECT p.dir FROM recording_parts p JOIN history h ON h.id = p.history_id
             WHERE h.status IN ('recording', 'processing') AND p.from_vod = 0",
        )
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
        .unwrap();
    for dir in parts {
        if let Err(e) = capture::list_the_rest(Path::new(&dir)) {
            warn!("{dir}: its playlist stays incomplete: {e}");
        }
    }
    let open: Vec<(i64, String, i64)> = db
        .prepare("SELECT history_id, dir, started_at FROM recording_parts WHERE ended_at IS NULL")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .unwrap();
    for (id, dir, started_at) in open {
        let part = Path::new(&dir);
        let video = capture::has_video(part);
        // on a drive that isn't there now it counts as having video, up to when its stream was last seen
        let seen = || db.query_row("SELECT MAX(at) FROM stream_events WHERE history_id = ?1", [id], |r| r.get(0)).ok().flatten();
        let skew = capture::clock_skew(part, started_at);
        let wrote = capture::last_write(part).map(|at| at - skew as i64);
        let end = wrote.or_else(|| seen().filter(|_| video)).unwrap_or(started_at).max(started_at);
        let _ = crate::sites::note_interrupted(&db, id, part, end - started_at);
        let _ = close_part(&db, id, &dir, end, video);
    }
    let mut stmt = db
        .prepare(
            // a VOD download is its job's to go on with (`jobs::recover` queues it again)
            "SELECT id, EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id) FROM history h
             WHERE status IN ('recording', 'processing') AND deleted_at IS NULL
             AND NOT (status = 'recording' AND EXISTS(SELECT 1 FROM recording_parts p WHERE p.history_id = h.id))
             AND NOT EXISTS(SELECT 1 FROM jobs j WHERE j.history_id = h.id AND j.kind = 'vod' AND j.state IN ('queued', 'running'))",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).and_then(Iterator::collect).unwrap()
}

/// Finishes what an interrupted run left, one at a time, in the background. Recordings in parts whose
/// capture was running are left to the poller (`leftovers` skips them): it starts the next part if their stream
/// goes on. One without parts recorded nothing.
pub async fn recover(s: St, rows: Vec<(i64, bool)>) {
    for (id, in_parts) in rows {
        if in_parts {
            finalize(&s, id).await;
        } else {
            set_result(&s, id, "failed", None, now(), None, Some("No output file after restart".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::tests::{mock, texts};
    use crate::{one, seed};
    use serde_json::json;

    /// A recording of `login` in `dir` with one part, from 1000 to 1060.
    fn recording(s: &St, id: i64, login: &str, user_id: &str, dir: &Path) {
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, stream_id, user_id, file, started_at, ended_at, status, display_name, error)
             VALUES (?1, ?2, 's1', ?3, ?4, 1000, 1060, 'processing', 'Chan', 'capture note')",
            params![id, login, user_id, dir.to_string_lossy()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (?1, 1, ?2, 1000, 1060)",
            params![id, dir.join("p1").to_string_lossy()],
        )
        .unwrap();
        db.execute("INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (?1, 1010, 1040, 'interrupted')", [id]).unwrap();
    }

    #[tokio::test]
    async fn throws_away_a_recording_whose_video_is_shorter_than_the_minimum() {
        // 41 minutes from start to end, 25 of them video: a stream that couldn't be recorded in between
        let room = |min: i64| {
            let s = crate::test_state();
            let dir = crate::test_path(&format!("room{min}"));
            for part in ["p1", "p2"] {
                std::fs::create_dir_all(dir.join(part)).unwrap();
            }
            std::fs::write(dir.with_extension("chat.jsonl"), "").unwrap();
            seed(
                &s,
                &format!(
                    "INSERT INTO history(id, login, file, started_at, ended_at, status, display_name) VALUES (1, 'web:room', '{d}', 0, 2472, 'processing', 'Room');
                     INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{d}/p1', 0, 684), (1, 2, '{d}/p2', 1680, 2472);
                     INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 684, 1680, 'held');",
                    d = dir.display()
                ),
            );
            let rules = crate::channels::Rules { min_minutes: Some(min), ..Default::default() };
            crate::set_rules(&s, "web:room", &rules);
            (s, dir)
        };
        let (s, dir) = room(30);
        finalize(&s, 1).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
        assert!(!dir.exists() && !dir.with_extension("chat.jsonl").exists());
        assert_eq!(texts(&s, "discarded"), ["Room: a 24 min stream was thrown away, shorter than the channel's minimum"]);
        let (s, _) = room(20);
        finalize(&s, 1).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 1);
    }

    #[tokio::test]
    async fn a_recording_waits_for_the_one_being_joined() {
        let s = crate::test_state();
        let dir = crate::test_path("join-turn");
        std::fs::create_dir_all(dir.join("p1")).unwrap();
        std::fs::write(dir.join("p1/index.m3u8"), "#EXTINF:6.0,\nseg00000.ts\n").unwrap();
        std::fs::write(dir.join("p1/seg00000.ts"), "x").unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, ended_at, status) VALUES (1, 'web:room', '{d}', 1000, 1006, 'processing');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{d}/p1', 1000, 1006);",
                d = dir.display()
            ),
        );
        let _other = s.joining.lock().await;
        let joined = tokio::spawn({
            let s = s.clone();
            async move { finalize(&s, 1).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!dir.join("concat.txt").exists(), "it is being joined");
        // and can be stopped while it waits, which keeps its parts
        s.skip_fetch.lock().unwrap().insert(1);
        s.stop_join.lock().unwrap().insert(1);
        s.skipped.notify_waiters();
        joined.await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "failed");
        assert_eq!(one::<String>(&s, "SELECT error FROM history"), "Converting was stopped; the parts are kept");
        assert!(dir.join("p1/seg00000.ts").exists());
        // both were for this run: a retry isn't stopped before it starts
        assert!(s.skip_fetch.lock().unwrap().is_empty() && s.stop_join.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_recording_whose_drive_is_gone_keeps_its_place() {
        let root = crate::test_path("drive-gone");
        let saved = |s: &St| -> (String, String, String) {
            s.db.lock()
                .unwrap()
                .query_row("SELECT status, error, file FROM history", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
        };
        let min = crate::channels::Rules { min_minutes: Some(30), ..Default::default() };
        // Tapedeck started before the share was mounted, so how long the recording is isn't known: it isn't too short
        let s = crate::test_state();
        let dir = root.join("unmounted").to_string_lossy().into_owned();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, ended_at, status) VALUES (1, 'web:room', '{dir}', 1000, 1000, 'processing');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{dir}/p1', 1000, 1000);"
            ),
        );
        crate::set_rules(&s, "web:room", &min);
        finalize(&s, 1).await;
        assert_eq!(saved(&s), ("failed".into(), NO_FOLDER.into(), dir));
        // its second part was captured on the mount point, where the first one isn't
        let s = crate::test_state();
        let dir = root.join("mount-point");
        std::fs::create_dir_all(dir.join("p2")).unwrap();
        std::fs::write(dir.join("p2/seg00000.ts"), "x").unwrap();
        let dir = dir.to_string_lossy().into_owned();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, ended_at, status) VALUES (1, 'web:room', '{dir}', 1000, 9000, 'processing');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{dir}/p1', 1000, 5000), (1, 2, '{dir}/p2', 6000, 9000);"
            ),
        );
        finalize(&s, 1).await;
        assert_eq!(saved(&s), ("failed".into(), NO_FOLDER.into(), dir));
        // a part that never started has no folder, and is no reason
        seed(&s, "UPDATE recording_parts SET ended_at = started_at WHERE idx = 1");
        assert!(!folder_gone(&s, 1).await);
        // the restart on the mount point got no video, so its part was dropped (`close_part`) and only its folder is there
        let s = crate::test_state();
        let dir = root.join("dropped-restart");
        std::fs::create_dir_all(dir.join("p2")).unwrap();
        std::fs::write(dir.join("chat.jsonl"), "").unwrap();
        recording(&s, 1, "web:room", "1", &dir);
        finalize(&s, 1).await;
        assert!(dir.join("chat.jsonl").exists());
        assert_eq!(saved(&s), ("failed".into(), format!("capture note\n\n{NO_FOLDER}"), dir.to_string_lossy().into_owned()));
    }

    #[test]
    fn a_part_on_a_drive_that_is_gone_ended_when_its_stream_was_last_seen() {
        let s = crate::test_state();
        let dir = crate::test_path("leftover-drive").join("rec");
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, status) VALUES (1, 'chan', '{d}', 1000, 'recording');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, '{d}/p1', 1000);
                 INSERT INTO stream_events(history_id, at) VALUES (1, 1060), (1, 4600);",
                d = dir.display()
            ),
        );
        leftovers(&s);
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM recording_parts"), 4600);
        // where the folder can be read and has no video, there was none
        std::fs::create_dir_all(dir.join("p1")).unwrap();
        seed(&s, "UPDATE recording_parts SET ended_at = NULL");
        leftovers(&s);
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM recording_parts"), 1000);
    }

    #[tokio::test]
    async fn counts_a_missed_start_before_it_is_fetched() {
        // a 2 h stream caught for its last 20 minutes, on a channel that keeps nothing under 30
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, display_name) VALUES (1, 'chan', 6000, 7200, 'processing', 'Chan');
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 0, 6000, 'head');",
        );
        let rules = crate::channels::Rules { min_minutes: Some(30), ..Default::default() };
        crate::set_rules(&s, "chan", &rules);
        // the VOD may still have its start: it goes on to the backfill
        assert!(!too_short(&s, 1, FILLED_SECS).await);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 1);
        // nothing came of that: the video is the 20 minutes
        assert!(too_short(&s, 1, video_secs!()).await);
        assert_eq!(texts(&s, "discarded"), ["Chan: a 20 min stream was thrown away, shorter than the channel's minimum"]);
    }

    #[tokio::test]
    async fn keeps_a_short_recording_that_is_starred_or_in_a_link_that_works() {
        for (why, sql, kept) in crate::db::KEEPING {
            let s = crate::test_state();
            seed(&s, "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'chan', 0, 60, 'processing')");
            seed(&s, sql);
            crate::set_rules(&s, "chan", &crate::channels::Rules { min_minutes: Some(30), ..Default::default() });
            // asked before the fetch and after it
            for length in [FILLED_SECS, video_secs!()] {
                assert_eq!(too_short(&s, 1, length).await, !kept, "{why}");
                assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), kept as i64, "{why}");
                if !kept {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn remembers_the_vod_of_a_recording_without_gaps() {
        let (s, _) = mock(&[]).await;
        // Twitch keeps a VOD of user 1's stream and none of user 2's; neither recording has a gap to fill
        for (id, user_id) in [(1, "1"), (2, "2")] {
            recording(&s, id, "chan", user_id, &crate::test_path(&format!("vod{id}")));
        }
        seed(&s, "DELETE FROM gaps");
        for id in [1, 2] {
            backfill(&s, id).await.unwrap();
        }
        assert_eq!(one::<Option<String>>(&s, "SELECT vod_id FROM history WHERE id = 1"), Some("v1".into()));
        assert_eq!(one::<Option<String>>(&s, "SELECT vod_id FROM history WHERE id = 2"), None);
        // a recording that went on with the channel's next stream has two VODs: none is remembered as "the" original
        recording(&s, 3, "chan", "1", &crate::test_path("vod3"));
        seed(&s, "UPDATE gaps SET cause = 'offline' WHERE history_id = 3");
        backfill(&s, 3).await.unwrap();
        assert_eq!(one::<Option<String>>(&s, "SELECT vod_id FROM history WHERE id = 3"), None);
    }

    #[tokio::test]
    async fn a_vod_that_still_grows_fills_only_what_it_begins_with() {
        // the user stopped both recordings while their streams go on; what is tried shows in the log, as their folders are
        // under a file
        let live = twitch::StreamInfo { id: "s1".into(), user_login: "chan".into(), ..Default::default() };
        let (twitch, _) = mock(&[live]).await;
        let videos = json!([{ "id": 7, "start_time": "2026-11-01 10:00:00", "source": "http://127.0.0.1:9/vod.m3u8", "is_live": true }]);
        let kick = axum::Router::new()
            .route("/api/v2/channels/{slug}/videos", axum::routing::get(move || std::future::ready(axum::Json(videos.clone()))));
        let kick = crate::mock_state(&crate::test_serve(kick).await);
        let start = crate::rfc3339("2026-11-01T10:00:00Z").unwrap().as_second();
        for (s, id, login, stream, tried) in [(twitch, 4711, "chan", "s1", vec![start]), (kick, 4712, "kick:xqc", "7", vec![])] {
            let dir = PathBuf::from(s.setting("download_path").unwrap()).join("rec");
            recording(&s, id, login, "1", &dir);
            seed(
                &s,
                &format!(
                    "UPDATE history SET stream_id = '{stream}';
                     UPDATE gaps SET from_at = {}, to_at = {};
                     INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES ({id}, {start}, {}, 'head');",
                    start + 600,
                    start + 660,
                    start + 300
                ),
            );
            backfill(&s, id).await.unwrap();
            let failed = |at: &i64| {
                let line = format!("history {id}: the gap at {at}: ");
                crate::logs::since(0).0.iter().any(|l| l.text.starts_with(&line))
            };
            assert_eq!([start, start + 600].into_iter().filter(failed).collect::<Vec<_>>(), tried, "{login}");
        }
    }

    /// A VOD download as `POST /vods` leaves it: the recording `id`, being saved, and its queued job.
    fn vod_download(s: &St, id: i64, dir: &Path) {
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, stream_id, vod_id, title, quality, file, started_at, ended_at, status, display_name)
             VALUES (?1, 'chan', 's1', 'v1', 'Past stream', 'best', ?2, 1000, 1060, 'processing', 'Chan')",
            params![id, dir.to_string_lossy()],
        )
        .unwrap();
        db.execute("INSERT INTO jobs(id, kind, history_id, created_at, updated_at) VALUES (?1, 'vod', ?1, 0, 0)", [id]).unwrap();
    }

    #[tokio::test]
    async fn a_vod_download_that_fails_marks_its_recording_failed() {
        let (s, _) = mock(&[]).await;
        // the recording's folder is under a file, so the download can't even start
        let dir = PathBuf::from(s.setting("download_path").unwrap()).join("rec");
        vod_download(&s, 1, &dir);
        let job = crate::job("vod", 1);
        let failed = download_vod(&s, &job).await;
        assert!(matches!(failed, Err(crate::jobs::JobError::Fatal(ref why)) if why.starts_with("Failed to start streamlink")));
        let (status, error): (String, String) =
            s.db.lock().unwrap().query_row("SELECT status, error FROM history", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(status == "failed" && error.starts_with("Failed to start streamlink"), "{status}: {error}");
        assert_eq!(s.progress.lock().unwrap().get(&1).map(|p| p.step), None);
        // Retry under Activity runs the job again: the recording is being saved again, and fails the same way here
        assert!(download_vod(&s, &job).await.is_err());
        assert_eq!(texts(&s, "recording_failed").len(), 2);
        // a download that is through but can't be joined fails the same way, so Activity offers Retry for it too
        seed(
            &s,
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES (1, 1, 'nowhere', 1000, 1060, 1)",
        );
        assert!(matches!(download_vod(&s, &job).await, Err(crate::jobs::JobError::Fatal(ref why)) if why == NO_FOLDER));
        // one that is saved isn't touched by a job that comes late
        seed(&s, "UPDATE history SET status = 'done'");
        assert!(matches!(download_vod(&s, &job).await, Err(crate::jobs::JobError::Fatal(ref why)) if why.contains("isn't waiting")));
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
    }

    #[tokio::test]
    async fn parts_left_beside_a_saved_recording_go() {
        let s = crate::test_state();
        let root = crate::test_path("left-parts");
        // three were saved, and the first two still have a part: Tapedeck was stopped while it deleted them. Beside the
        // second's, and in the folder that goes by the third's name, other recordings are by now.
        for file in ["a/p1/seg00000.ts", "a/concat.txt", "a.mp4", "b/p1/seg00000.ts", "b/other.mp4", "b.mp4", "c/other.mp4", "c.mp4"] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "x").unwrap();
        }
        // one that is still being recorded, and one whose video isn't there
        for file in ["d/p1/seg00000.ts", "e/p1/seg00000.ts"] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "x").unwrap();
        }
        for (id, name, status) in [(1, "a", "done"), (2, "b", "done"), (3, "c", "done"), (4, "d", "recording"), (5, "e", "done")] {
            let file = root.join(if status == "done" { format!("{name}.mp4") } else { name.into() });
            let db = s.db.lock().unwrap();
            db.execute(
                "INSERT INTO history(id, login, file, started_at, ended_at, status) VALUES (?1, 'chan', ?2, ?3, ?3, ?4)",
                params![id, file.to_string_lossy(), now(), status],
            )
            .unwrap();
            db.execute(
                "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (?1, 1, ?2, 0, 60)",
                params![id, root.join(name).join("p1").to_string_lossy()],
            )
            .unwrap();
        }
        remove_saved_parts(&s).await;
        let there = |file: &str| root.join(file).exists();
        assert!(!there("a") && there("a.mp4"));
        assert!(!there("b/p1") && there("b/other.mp4") && there("c/other.mp4"));
        assert!(there("d/p1/seg00000.ts") && there("e/p1/seg00000.ts"));
    }

    #[tokio::test]
    async fn leaves_a_queued_vod_download_to_its_job_after_a_restart() {
        let s = crate::test_state();
        for id in [1, 2, 3] {
            vod_download(&s, id, &crate::test_path(&format!("vod-restart-{id}")));
        }
        // one was running when the server stopped, one is through downloading and was being joined, and one has no
        // job any more (it was cancelled halfway through the request, say)
        seed(
            &s,
            "UPDATE jobs SET state = 'running' WHERE id = 1;
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES (2, 1, 'v1', 1000, 1060, 1);
             DELETE FROM jobs WHERE id = 3;",
        );
        let left: Vec<i64> = leftovers(&s).into_iter().map(|(id, ..)| id).collect();
        assert_eq!(left, [3]);
    }

    #[tokio::test]
    async fn fails_a_recording_without_data_after_trying_to_fill_its_gaps() {
        let (s, _) = mock(&[]).await;
        // no VOD of this stream; a YouTube one with no known segments to fetch; a VOD whose part can't be
        // written (the recording's folder is under a file)
        let not_a_folder = PathBuf::from(s.setting("download_path").unwrap());
        let cases = [
            ("chan", "2", crate::test_path("no-vod")),
            ("yt:UCSJ4gkVC6NrvII8umztf0Ow", "UCSJ4gkVC6NrvII8umztf0Ow", crate::test_path("yt")),
            ("chan", "1", not_a_folder.join("rec")),
        ];
        for (id, (login, user_id, dir)) in (1..).zip(&cases) {
            // the folder a capture made, with nothing in it
            let _ = std::fs::create_dir_all(dir.join("p1"));
            recording(&s, id, login, user_id, dir);
            finalize(&s, id).await;
        }
        let db = s.db.lock().unwrap();
        let rows: Vec<(String, String)> = db
            .prepare("SELECT status, error FROM history")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(rows.iter().all(|(status, _)| status == "failed"), "{rows:?}");
        assert!(rows[..2].iter().all(|(_, error)| error == "capture note"), "{rows:?}");
        // the one whose folder can't be there keeps pointing to it, to be joined once it is
        assert_eq!(rows[2].1, format!("capture note\n\n{NO_FOLDER}"));
        let kept: String = db.query_row("SELECT file FROM history WHERE id = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, cases[2].2.to_string_lossy());
        let filled: (i64, i64) = db
            .query_row("SELECT SUM(filled), (SELECT COUNT(*) FROM recording_parts) FROM gaps", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(filled, (0, 3));
    }

    #[tokio::test]
    async fn queues_work_for_a_saved_recording() {
        let s = crate::test_state();
        s.set_setting("ai_engine", "cloud").unwrap();
        s.set_setting("ai_auto", "true").unwrap();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, display_name) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', 0, 'processing', '@LofiGirl'),
                (2, 'chan', 0, 'processing', 'Chan'), (3, 'chan', 0, 'processing', 'Chan')",
        );
        set_result(&s, 1, "done", Some(Path::new("rec.mp4")), 60, Some(1234), None);
        set_result(&s, 2, "failed", Some(Path::new("rec")), 60, None, Some("ffmpeg said\nNo space left on device\n".into()));
        set_result(&s, 3, "failed", None, 60, None, None);
        let db = s.db.lock().unwrap();
        let jobs: Vec<String> = crate::rows(&db, "SELECT kind FROM jobs WHERE history_id = 1 ORDER BY kind");
        assert_eq!(jobs, ["chat", "previews", "transcribe", "verify"]);
        assert_eq!(db.query_row("SELECT COUNT(*) FROM jobs WHERE history_id != 1", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let (status, file, bytes): (String, String, i64) =
            db.query_row("SELECT status, file, bytes FROM history WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!((status.as_str(), file.as_str(), bytes), ("done", "rec.mp4", 1234));
        let log: Vec<String> = crate::rows(&db, "SELECT text FROM activity ORDER BY id");
        assert_eq!(log, ["@LofiGirl: recording saved", "Chan: recording failed. No space left on device", "Chan: recording failed"]);
    }

    #[tokio::test]
    async fn a_twitch_recording_gets_the_replays_chat_where_the_vod_filled_in() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, vod_id) VALUES (1, 'chan', 0, 'processing', 'v1'), (2, 'chan', 0, 'processing', 'v2'),
                (3, 'chan', 0, 'processing', NULL);
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES
                (1, 1, 'v1', 0, 60, 1), (2, 1, 'p1', 0, 60, 0), (3, 1, 'v1', 0, 60, 1);",
        );
        for id in 1..=3 {
            set_result(&s, id, "done", Some(Path::new("rec.mp4")), 60, Some(1), None);
        }
        assert_eq!(one::<String>(&s, "SELECT group_concat(history_id) FROM jobs WHERE kind = 'chat'"), "1");
    }

    #[tokio::test]
    async fn leaves_a_recording_its_rules_paused_to_the_poller() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, stream_id, file, started_at, status, paused_for) VALUES (1, 'chan', 's1', 'missing', 100, 'recording', 'VOD');
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, 'missing/p1', 100);",
        );
        // stopped while its title had a word they pause for: it goes on once the word is gone
        finish_part(&s, "chan", 1, Path::new("missing/p1"), crate::now(), true, None).await;
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
        assert!(one::<Option<i64>>(&s, "SELECT ended_at FROM recording_parts").is_some());
    }

    #[tokio::test]
    async fn reads_what_a_tool_says_in_any_encoding() {
        assert_eq!(super::said(&b"caf\xe9.ts\nerror: gone"[..]).await.unwrap(), "caf\u{fffd}.ts\nerror: gone");
    }

    #[test]
    fn a_failed_vod_download_says_what_streamlink_said_last() {
        let said = "[cli][info] Found matching plugin twitch\nerror: No playable streams found on this URL\n\n";
        assert_eq!(vod_failure(said), "The VOD download failed: error: No playable streams found on this URL");
        assert_eq!(vod_failure(" \n"), "The VOD download failed");
    }

    #[test]
    fn ends_open_parts_after_a_restart_by_what_they_recorded() {
        let s = crate::test_state();
        let tmp = crate::test_path("open-parts");
        std::fs::create_dir_all(tmp.join("p1")).unwrap();
        std::fs::write(tmp.join("p1/seg00000.ts"), "x").unwrap();
        let path = |name: &str| tmp.join(name).to_string_lossy().into_owned();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status) VALUES (1, 'chan', 100, 'recording'), (2, 'other', 400, 'recording');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{}', 100, 200);
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 2, '{}', 300), (2, 1, '{}', 400);",
                path("p1"),
                path("p2"),
                path("q1")
            ),
        );
        leftovers(&s);
        // a restart that got no video goes; a recording's only part stays, though it recorded nothing
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE history_id = 1"), 1);
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM recording_parts WHERE history_id = 2"), 400);
    }

    #[test]
    #[ignore = "runs ffmpeg"]
    fn lists_again_what_a_restart_left_out_of_a_playlist() {
        let s = crate::test_state();
        let dir = crate::test_path("emptied-playlist");
        let part = dir.join("p1");
        crate::test_video(9, &part, &["-f", "segment", "-segment_time", "2", "-segment_list", "index.m3u8", "seg%05d.ts"]);
        let whole = std::fs::read_to_string(part.join("index.m3u8")).unwrap();
        let listed = capture::listed(&part);
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, status) VALUES (1, 'chan', '{d}', 1000, 'recording');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, '{d}/p1', 1000);",
                d = dir.display()
            ),
        );
        // told to end twice, ffmpeg leaves nothing in it; killed, what it had before the last segment. The part is still open
        // the first time, and closed by then the others.
        let killed = &whole[..whole.rfind("#EXTINF").unwrap()];
        for left in ["", "\0\0\0\0", killed] {
            std::fs::write(part.join("index.m3u8"), left).unwrap();
            leftovers(&s);
            let again = capture::listed(&part);
            assert_eq!(again.len(), listed.len(), "{left:?}");
            for ((secs, name), (expected, file)) in again.iter().zip(&listed) {
                assert!(name == file && (secs - expected).abs() < 0.1, "{left:?}: {name} {secs}, not {file} {expected}");
            }
        }
    }

    #[tokio::test]
    async fn recovers_what_a_restart_left_behind() {
        let s = crate::test_state();
        let tmp = crate::test_path("leftovers");
        std::fs::create_dir_all(tmp.join("capturing")).unwrap();
        std::fs::write(tmp.join("capturing/seg00000.ts"), "x").unwrap();
        let path = |name: &str| tmp.join(name).to_string_lossy().into_owned();
        {
            let db = s.db.lock().unwrap();
            let rows = [(1, "recording", path("capturing")), (2, "processing", path("joining")), (3, "recording", path("gone.ts"))];
            for (id, status, file) in rows.iter().chain(&[(4, "done", path("done.mp4"))]) {
                db.execute(
                    "INSERT INTO history(id, login, file, started_at, status) VALUES (?1, 'chan', ?2, 0, ?3)",
                    params![id, file, status],
                )
                .unwrap();
            }
            db.execute("INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, ?1, 0)", [path("capturing")]).unwrap();
            db.execute(
                "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (2, 1, ?1, 0, 60)",
                [path("joining/p1")],
            )
            .unwrap();
        }
        let rows = leftovers(&s);
        assert_eq!(rows, [(2, true), (3, false)]);
        let written = capture::last_write(&tmp.join("capturing")).unwrap();
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM recording_parts WHERE history_id = 1"), written);

        recover(s.clone(), rows).await;
        let db = s.db.lock().unwrap();
        let results: Vec<(i64, String, String)> = db
            .prepare("SELECT id, status, COALESCE(error, '') FROM history ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let want = [
            (1, "recording", ""), // left to the poller
            (2, "failed", NO_FOLDER),
            (3, "failed", "No output file after restart"),
            (4, "done", ""),
        ];
        assert_eq!(results, want.map(|(id, status, error)| (id, status.to_string(), error.to_string())));
    }

    #[test]
    fn tags_a_recording_with_its_chapters() {
        let db = crate::db::test_db();
        db.execute_batch(
            "INSERT INTO history(id, login, title, started_at, status, display_name) VALUES (1, 'yt:UCSJ4gkVC6NrvII8umztf0Ow', 'Beats', 1000, 'done', '@LofiGirl');
             INSERT INTO stream_events(history_id, at, game_name) VALUES (1, 1000, 'Music'), (1, 1060, NULL);",
        )
        .unwrap();
        let chapters = history_chapters(&db, 1, 1000, 1120).unwrap();
        assert_eq!(
            chapters.iter().map(|c| (c.start, c.end, c.title.as_str())).collect::<Vec<_>>(),
            [(0, 60, "Music"), (60, 120, "No category")]
        );
        let meta = file_metadata(&db, 1, &chapters).unwrap();
        assert!(meta.starts_with(";FFMETADATA1\ntitle=Beats\nartist=@LofiGirl\n"), "{meta}");
        assert!(meta.contains("comment=https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow\n[CHAPTER]"), "{meta}");
        assert_eq!(crate::services::channel_url(&db, "vexa"), "https://www.twitch.tv/vexa");
        db.execute(
            "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:example.tv-news', 'https://example.tv/News?token=S3cret', 'streamlink', 'streamlink', 'News')",
            [],
        )
        .unwrap();
        assert_eq!(crate::services::channel_url(&db, "web:example.tv-news"), "https://example.tv/News"); // the file may be shared
    }

    #[tokio::test]
    async fn chapters_the_start_filled_in_from_the_vod() {
        use crate::twitch::tests::{data, mock};
        let (s, _) = mock(|_| {
            data(json!({ "video": { "moments": { "edges": [
                { "node": { "type": "GAME_CHANGE", "positionMilliseconds": 0, "description": "Just Chatting" } },
                { "node": { "type": "GAME_CHANGE", "positionMilliseconds": 3_600_000, "description": "Elden Ring" } },
                { "node": { "type": "GAME_CHANGE", "positionMilliseconds": 12_000_000, "description": "Chess" } },
            ] } } }))
        })
        .await;
        // recorded from 3 h into the stream; the start is filled in from the VOD, which began at 500
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 500, 'processing');
                 INSERT INTO stream_events(history_id, at, game_name) VALUES (1, 11300, 'Elden Ring'), (1, 12500, 'Chess');",
        );
        categories_before(&s, 1, "v1", 500, 11300).await.unwrap();
        let chapters = history_chapters(&s.db.lock().unwrap(), 1, 500, 14900).unwrap();
        assert_eq!(
            chapters.iter().map(|c| (c.start, c.end, c.title.as_str())).collect::<Vec<_>>(),
            [(0, 3600, "Just Chatting"), (3600, 12000, "Elden Ring"), (12000, 14400, "Chess")]
        );
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stream_events"), 4); // Chess was seen while recording
        // recorded from 3 h into it, by a first capture that got no video: the hours before aren't in the recording
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (2, 'vexa', 11300, 'processing')");
        categories_before(&s, 2, "v1", 500, 11360).await.unwrap();
        let noted = "SELECT group_concat(at || ' ' || game_name) FROM stream_events WHERE history_id = 2";
        assert_eq!(one::<Option<String>>(&s, noted).as_deref(), Some("11300 Elden Ring"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn parts_that_cannot_be_read_stay_the_recordings() {
        use std::os::unix::fs::PermissionsExt;
        let s = crate::test_state();
        let dir = crate::test_path("unreadable-parts");
        let part = dir.join("p1");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("seg00000.ts"), "x").unwrap();
        recording(&s, 1, "chan", "2", &dir);
        s.skip_fetch.lock().unwrap().insert(1);
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o000)).unwrap();
        finalize(&s, 1).await;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).unwrap();
        // not "No data recorded", and nothing is deleted: the folder stays the recording's file
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "failed");
        let error: String = one(&s, "SELECT error FROM history");
        assert!(error.starts_with("capture note\n\nThe recording's parts can't be read: "), "{error}");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), dir.to_string_lossy());
        assert!(part.join("seg00000.ts").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn does_not_join_where_the_mp4_has_no_room() {
        let s = crate::test_state();
        let dir = crate::test_path("no-room");
        let part = dir.join("p1");
        std::fs::create_dir_all(&part).unwrap();
        // sparse files: 256 TiB of segments that take no room themselves, more than any disk has free
        for i in 0..256 {
            std::fs::File::create(part.join(format!("seg{i:05}.ts"))).unwrap().set_len(1 << 40).unwrap();
        }
        recording(&s, 1, "chan", "2", &dir);
        s.skip_fetch.lock().unwrap().insert(1);
        finalize(&s, 1).await;
        // failed before ffmpeg wrote anything, with its parts
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "failed");
        assert_eq!(one::<String>(&s, "SELECT error FROM history"), format!("capture note\n\n{NO_ROOM}"));
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), dir.to_string_lossy());
        assert!(part.join("seg00000.ts").exists() && !crate::naming::beside(&dir, "mp4").exists());
    }

    #[test]
    fn makes_chapters_from_game_changes() {
        let polls = |games: &[(i64, &str)]| games.iter().map(|(at, g)| (*at, g.to_string())).collect::<Vec<_>>();
        // started recording at 100, polled every 60 s, ended at 400
        let games = polls(&[(100, "Just Chatting"), (160, "Just Chatting"), (220, "Elden Ring"), (280, ""), (340, "Elden Ring")]);
        let got: Vec<_> = chapters(&games, 100, 400).into_iter().map(|c| (c.start, c.end, c.title)).collect();
        let want = [(0, 120, "Just Chatting"), (120, 180, "Elden Ring"), (180, 240, "No category"), (240, 300, "Elden Ring")];
        assert_eq!(got, want.map(|(start, end, title)| (start, end, title.to_string())));
        assert!(chapters(&polls(&[(100, "Chess"), (160, "Chess")]), 100, 400).is_empty()); // one game: nothing to jump between
        assert!(chapters(&polls(&[(100, ""), (160, "")]), 100, 400).is_empty()); // nor without any
        assert!(chapters(&[], 100, 400).is_empty());
    }

    #[test]
    fn lists_the_titles_a_stream_had() {
        crate::services::extension::tests::registered("uniform3", serde_json::json!({}));
        let db = crate::db::test_db();
        db.execute_batch(
            "INSERT INTO stream_events(history_id, at, title) VALUES
                (1, 100, ''), (1, 160, 'Reacting: Video A'), (1, 220, 'Reacting: Video A'), (1, 280, NULL), (1, 340, 'Reacting: Video B'),
                (2, 100, 'anna''s stream'), (2, 160, 'Hi everyone');",
        )
        .unwrap();
        let got = |id, login| {
            history_titles(&db, id, login, 100, 400).unwrap().into_iter().map(|c| (c.start, c.end, c.title)).collect::<Vec<_>>()
        };
        // no title at first (an EventSub announcement): the first one there is starts the recording
        assert_eq!(got(1, "vexa"), [(0, 240, "Reacting: Video A".to_string()), (240, 300, "Reacting: Video B".to_string())]);
        assert_eq!(got(2, "uniform3:anna"), [(0, 300, "Hi everyone".to_string())]); // a placeholder isn't one
    }

    #[test]
    fn writes_ffmpeg_metadata() {
        let ch = [Chapter { start: 0, end: 60, title: "A=B".into() }, Chapter { start: 60, end: 90, title: "C".into() }];
        let meta = ffmetadata("Day 3; #1", "Vexa", "2026-10-29", "https://www.twitch.tv/vexa", &ch);
        assert_eq!(
            meta,
            ";FFMETADATA1\ntitle=Day 3\\; \\#1\nartist=Vexa\ndate=2026-10-29\ncomment=https://www.twitch.tv/vexa\n\
             [CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=60\ntitle=A\\=B\n[CHAPTER]\nTIMEBASE=1/1\nSTART=60\nEND=90\ntitle=C\n"
        );
    }

    #[test]
    fn parses_ffmpeg_progress() {
        assert_eq!(remux_percent("out_time_us=30000000", 60), Some(50));
        assert_eq!(remux_percent("out_time_us=90000000", 60), Some(99)); // never 100 before ffmpeg exits
        assert_eq!(remux_percent("out_time_us=N/A", 60), None);
        assert_eq!(remux_percent("frame=120", 60), None);
        assert_eq!(remux_percent("out_time_us=1000000", 0), Some(99)); // unknown duration
    }
}

#[cfg(test)]
mod pipeline_test {
    use super::finalize;
    use crate::{ffprobe, one};
    use std::path::Path;

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn fills_a_kick_recordings_gaps_from_its_vod() {
        let dir = crate::test_path("kick-vod");
        // Kick's VOD: an HLS playlist, served here, in segments of 10 s, with noise for as many bytes as a real one's
        let vod = dir.join("vod");
        let noise = ["-vf", "noise=alls=40:allf=t", "-crf", "1", "-sc_threshold", "0"];
        let hls = ["-f", "hls", "-hls_time", "10", "-hls_playlist_type", "vod", "index.m3u8"];
        crate::test_video(30, &vod, &[&noise[..], &hls[..]].concat());
        let start = crate::rfc3339("2026-11-01T10:00:00Z").unwrap().as_second();
        let videos = axum::routing::get(|headers: axum::http::HeaderMap| async move {
            let host = headers["host"].to_str().unwrap().to_string();
            axum::Json(serde_json::json!([{ "id": 135685949, "start_time": "2026-11-01 10:00:00", "duration": 30_000,
                    "source": format!("http://{host}/vod/index.m3u8") }]))
        });
        let app = axum::Router::new()
            .route("/api/v2/channels/{slug}/videos", videos)
            .nest_service("/vod", tower_http::services::ServeDir::new(&vod));
        let s = crate::mock_state(&crate::test_serve(app).await);
        let recording = dir.join("rec");
        // left by a fetch that was cut off
        std::fs::create_dir_all(recording.join("v1")).unwrap();
        std::fs::write(recording.join("v1/seg00099.ts"), "x").unwrap();
        crate::seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file, user_id, stream_id)
                 VALUES (1, 'kick:xqc', {}, 'recording', '{}', '676', '135685949');
                 INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 3.5, 0), ('viewer', 1, 8, 0);
                 INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, {}, {}, 'head'), (1, {}, {}, 'interrupted');",
                start + 10,
                recording.display(),
                // the VOD begins some seconds after the stream is said to have
                start - 5,
                start + 10,
                start + 16,
                start + 24
            ),
        );
        super::backfill(&s, 1).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT SUM(filled) FROM gaps"), 2);
        assert_eq!(one::<i64>(&s, "SELECT started_at FROM history"), start); // the video begins with the VOD now
        for (at, gap) in [(start, 10.0), (start + 16, 8.0)] {
            let part: String = one(&s, &format!("SELECT dir FROM recording_parts WHERE from_vod = 1 AND started_at = {at}"));
            let seconds = crate::capture::listed_secs(Path::new(&part));
            // no longer than the gap, whatever the VOD is cut in: what comes after it would be moved in the video
            assert!((gap - seconds).abs() < 0.5, "{seconds} s fetched for a {gap} s gap");
        }
        assert!(!recording.join("v1/seg00099.ts").exists(), "the join takes every segment in the folder");
        // who watched it while it ran goes on at the same moment: one before the second gap, one 2 s after it
        assert_eq!(one::<String>(&s, "SELECT group_concat(viewer || ':' || position) FROM watch_progress"), "admin:13.5,viewer:26.0");
        // recorded from before the VOD begins, by a first capture that got no video: it begins with the VOD all the same
        crate::seed(
            &s,
            &format!(
                "DELETE FROM gaps; DELETE FROM recording_parts; UPDATE history SET started_at = {};
                 INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, {}, {}, 'interrupted'), (1, {}, {}, 'interrupted');",
                start - 7,
                start - 7,
                start + 10,
                start + 16,
                start + 24
            ),
        );
        super::backfill(&s, 1).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT started_at FROM history"), start);
        // The VOD has segments from 0, 10 and 20 to its end at 30, and streamlink begins at the first one after the offset,
        // else at the last: each gap, and what of it is filled with how much video.
        for (from, to, broken, gaps, parts) in [
            (35, 125, false, "35-125:0", ""),                       // after the VOD's end
            (24, 28, false, "24-28:0", ""),                         // inside its last segment, which would give 20 to 24
            (12, 45, false, "12-20:0,20-30:1,30-45:0", "20-30=10"), // past its end, and 12 to 20 is in a segment before
            (0, 30, true, "0-10:0,10-30:1", "10-30=20"),            // one segment can't be fetched, which streamlink passes over
        ] {
            if broken {
                std::fs::remove_file(vod.join("index1.ts")).unwrap();
            }
            crate::seed(
                &s,
                &format!(
                    "DELETE FROM gaps; DELETE FROM recording_parts; UPDATE history SET started_at = {start};
                     INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, {}, {}, 'interrupted');",
                    start + from,
                    start + to
                ),
            );
            super::backfill(&s, 1).await.unwrap();
            let noted =
                format!("SELECT group_concat((from_at - {start}) || '-' || (to_at - {start}) || ':' || filled ORDER BY from_at) FROM gaps");
            assert_eq!(one::<String>(&s, &noted), gaps);
            let part = format!("SELECT group_concat((started_at - {start}) || '-' || (ended_at - {start}) || '=') FROM recording_parts");
            let part = one::<Option<String>>(&s, &part).map(|part| {
                let dir: String = one(&s, "SELECT dir FROM recording_parts");
                format!("{part}{:.0}", crate::capture::listed_secs(Path::new(&dir)))
            });
            assert_eq!(part.unwrap_or_default(), parts);
        }
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn a_fetch_stops_when_the_disk_is_full() {
        let dir = crate::test_path("fetch-full-disk");
        let vod = dir.join("vod");
        crate::test_video(30, &vod, &["-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "index.m3u8"]);
        let base = crate::test_serve(axum::Router::new().fallback_service(tower_http::services::ServeDir::new(&vod))).await;
        let s = crate::test_state();
        let (target, part) = (format!("hls://{base}/index.m3u8"), dir.join("v2"));
        let fetched = super::fetch_stream(&s, &target, "best", &part, None, |_| true, |_| {}).await;
        assert_eq!(fetched.unwrap_err(), super::DISK_FULL);
        // its tools are gone, so its folder can go
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    #[ignore = "runs streamlink and ffmpeg"]
    async fn downloads_a_vod_into_a_tagged_mp4() {
        const UUID: &str = "b054e4a9-f252-4a42-95b9-deeaf14ecc9b";
        let dir = crate::test_path("vod-download");
        // Kick's VOD: an HLS playlist, served here, which its address for the one video points at
        let vod = dir.join("vod");
        crate::test_video(30, &vod, &["-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "index.m3u8"]);
        let video = axum::routing::get(|headers: axum::http::HeaderMap| async move {
            let host = headers["host"].to_str().unwrap().to_string();
            axum::Json(
                serde_json::json!({ "uuid": UUID, "deleted_at": null, "is_pruned": false, "source": format!("http://{host}/vod/index.m3u8"),
                "livestream": { "id": 7, "session_title": "Past stream", "start_time": "2026-11-01T10:00:00+00:00", "duration": 30000,
                    "is_live": false, "channel": { "slug": "xqc", "user": { "username": "xQc" } } } }),
            )
        });
        let app = axum::Router::new().route("/api/v1/video/{uuid}", video).nest_service("/vod", tower_http::services::ServeDir::new(&vod));
        let s = crate::mock_state(&crate::test_serve(app).await);
        let start = crate::rfc3339("2026-11-01T10:00:00Z").unwrap().as_second();
        let recording = dir.join("xQc_2026-11-01");
        std::fs::create_dir_all(&recording).unwrap();
        // as `POST /vods` leaves it; the channel throws away recordings under an hour, which isn't meant for these
        crate::seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, stream_id, vod_id, title, quality, file, started_at, ended_at, status, display_name)
                 VALUES (1, 'kick:xqc', '7', '{UUID}', 'Past stream', 'best', '{}', {start}, {}, 'processing', 'xQc');
                 INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (1, 'vod', 1, 'running', 0, 0);",
                recording.display(),
                start + 30
            ),
        );
        let rules = crate::channels::Rules { min_minutes: Some(60), ..Default::default() };
        crate::set_rules(&s, "kick:xqc", &rules);

        super::download_vod(&s, &crate::job("vod", 1)).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
        let mp4 = crate::naming::beside(&recording, "mp4");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), mp4.to_string_lossy());
        assert_eq!(ffprobe(&mp4, &["format_tags=title"]), "Past stream");
        let seconds: f64 = ffprobe(&mp4, &["format=duration"]).parse().unwrap();
        assert!((28.0..=32.0).contains(&seconds), "{seconds} s of a 30 s VOD");
        // timed by the stream, not by when it was downloaded
        assert_eq!(one::<i64>(&s, "SELECT started_at FROM history"), start);
        assert!((28..=32).contains(&(one::<i64>(&s, "SELECT ended_at FROM history") - start)));
        assert_eq!(one::<i64>(&s, "SELECT from_vod FROM recording_parts"), 1);
        assert!(!recording.exists() && s.progress.lock().unwrap().is_empty());
        // and what follows any saved recording
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind IN ('previews', 'verify')"), 2);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity WHERE kind = 'recording_saved'"), 1);
    }

    /// A recording of `dir` in the database, its one part `p1` captured over the last `secs` seconds.
    fn recording(s: &crate::St, dir: &Path, secs: i64) {
        let (start, end) = (crate::now() - secs, crate::now());
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, stream_id, title, file, started_at, ended_at, status, display_name, error)
             VALUES (1, 'chan', 's1', 'Joined', ?1, ?2, ?3, 'processing', 'Chan', 'capture note')",
            rusqlite::params![dir.to_string_lossy(), start, end],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, ?1, ?2, ?3)",
            rusqlite::params![dir.join("p1").to_string_lossy(), start, end],
        )
        .unwrap();
        db.execute("INSERT INTO stream_events(history_id, at, game_name) VALUES (1, ?1, 'Chess'), (1, ?2, 'Go')", [start, start + 2])
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn joins_parts_into_a_tagged_mp4_next_to_its_chat() {
        let s = crate::test_state();
        let dir = crate::test_path("join").join("Chan_2026-11-01");
        crate::test_video(4, &dir.join("p1"), &["-f", "segment", "-segment_time", "2", "-segment_list", "index.m3u8", "seg%05d.ts"]);
        std::fs::write(dir.join("chat.jsonl"), "{\"t\":0,\"user\":\"a\",\"color\":\"\",\"text\":\"hi\",\"emotes\":\"\",\"badges\":\"\"}\n")
            .unwrap();
        recording(&s, &dir, 4);
        finalize(&s, 1).await;
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
        let mp4 = crate::naming::beside(&dir, "mp4");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), mp4.to_string_lossy());
        assert_eq!(ffprobe(&mp4, &["format_tags=title"]), "Joined");
        assert!(!dir.exists() && dir.with_extension("chat.jsonl").exists());
        assert!(s.progress.lock().unwrap().is_empty());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind IN ('previews', 'verify')"), 2);

        let jpg = dir.with_extension("jpg");
        crate::recorder::thumbnail(&mp4, &jpg, 1, 320).await.unwrap();
        assert_eq!(ffprobe(&jpg, &["stream=width"]), "320");
        // for a TV
        crate::recorder::thumbnail(&mp4, &jpg, 1, 1280).await.unwrap();
        assert_eq!(ffprobe(&jpg, &["stream=width"]), "1280");
        let past_the_end = dir.with_extension("end.jpg");
        assert!(crate::recorder::thumbnail(&mp4, &past_the_end, 60, 320).await.unwrap_err().starts_with("No thumbnail"));
        assert!(!past_the_end.exists());
    }

    /// Without `-movie_timescale`, the chapter track is timed like the video (90 kHz from a stream's MPEG-TS), whose
    /// 32-bit durations can't hold a chapter over about 13 hours; ffmpeg 9 times it finer still where the sound is
    /// encoded again (the image's smoke test checks that).
    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn keeps_a_chapter_of_hours() {
        let s = crate::test_state();
        let dir = crate::test_path("long-chapter");
        crate::test_video(2, &dir, &["-f", "mpegts", "in.ts"]);
        let chapters = "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=50000000\ntitle=Long\n\
                        [CHAPTER]\nTIMEBASE=1/1000\nSTART=50000000\nEND=50000100\ntitle=After\n";
        std::fs::write(dir.join("meta.ffmeta"), format!(";FFMETADATA1\n{chapters}")).unwrap();
        let mut inputs: Vec<std::ffi::OsString> = vec!["-i".into(), dir.join("in.ts").into(), "-i".into(), dir.join("meta.ffmeta").into()];
        inputs.extend(["-map", "0", "-map_chapters", "1"].map(std::ffi::OsString::from));
        let out = super::convert(&s, 1, crate::Step::Joining, inputs, &dir.join("out.mp4"), 2).await.unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let read = ffprobe(&dir.join("out.mp4"), &["chapter=start_time,end_time:chapter_tags=title"]);
        assert_eq!(read, "0.000000,50000.000000,Long\n50000.000000,50000.100000,After");
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn a_failed_recording_is_saved_once_its_parts_can_be_joined() {
        let s = crate::test_state();
        let dir = crate::test_path("join-again").join("Chan_2026-11-01");
        recording(&s, &dir, 4);
        finalize(&s, 1).await;
        assert_eq!(one::<String>(&s, "SELECT error FROM history"), format!("capture note\n\n{}", super::NO_FOLDER));
        // a size, even none, tells the UI that parts were kept
        assert_eq!(one::<Option<i64>>(&s, "SELECT bytes FROM history"), Some(0));
        // its drive is back. It was asked for, so that the channel keeps nothing this short doesn't matter
        crate::test_video(4, &dir.join("p1"), &["-f", "segment", "-segment_time", "2", "-segment_list", "index.m3u8", "seg%05d.ts"]);
        let hour = crate::channels::Rules { min_minutes: Some(60), ..Default::default() };
        crate::set_rules(&s, "chan", &hour);
        assert!(super::join_again(&s, 1).unwrap());
        assert!(!super::join_again(&s, 1).unwrap(), "it is being saved already");
        crate::until(|| one::<String>(&s, "SELECT status FROM history") != "processing").await;
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
        assert_eq!(one::<Option<String>>(&s, "SELECT error FROM history"), None);
        crate::until(|| !dir.exists()).await;
        assert!(crate::naming::beside(&dir, "mp4").exists());
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn the_parts_stay_until_the_result_is_saved() {
        let s = crate::test_state();
        let dir = crate::test_path("unsaved-join").join("Chan_2026-11-01");
        crate::test_video(4, &dir.join("p1"), &["-f", "segment", "-segment_time", "2", "-segment_list", "index.m3u8", "seg%05d.ts"]);
        recording(&s, &dir, 4);
        crate::seed(
            &s,
            "CREATE TRIGGER full BEFORE UPDATE ON history WHEN NEW.status = 'done' BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
        );
        finalize(&s, 1).await;
        // still being saved, which the next start does again from its parts
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "processing");
        assert!(dir.join("p1/seg00000.ts").exists());
        crate::seed(&s, "DROP TRIGGER full");
        crate::finalize::recover(s.clone(), crate::finalize::leftovers(&s)).await;
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
        assert!(!dir.exists());
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn a_video_that_cannot_be_synced_does_not_stand_for_its_parts() {
        let dir = crate::test_path("unsynced");
        crate::test_video(2, &dir, &["out.mp4"]);
        let mp4 = dir.join("out.mp4");
        assert_eq!(super::incomplete(&mp4, 2.0).await, None);
        let mut permissions = std::fs::metadata(&mp4).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&mp4, permissions).unwrap();
        let why = super::incomplete(&mp4, 2.0).await.unwrap_or_default();
        assert!(why.starts_with("the video isn't on the disk: "), "{why}");
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn keeps_the_folder_when_joining_fails() {
        let s = crate::test_state();
        let dir = crate::test_path("unjoinable").join("Chan_2026-11-01");
        std::fs::create_dir_all(dir.join("p1")).unwrap();
        std::fs::write(dir.join("p1/index.m3u8"), "#EXTM3U\n#EXTINF:6.0,\nseg00000.ts\n#EXT-X-ENDLIST\n").unwrap();
        std::fs::write(dir.join("p1/seg00000.ts"), "not video").unwrap();
        recording(&s, &dir, 6);
        finalize(&s, 1).await;
        let error: String = one(&s, "SELECT error FROM history");
        assert!(error.starts_with("capture note\n\nffmpeg remux failed"), "{error}");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), dir.to_string_lossy());
        assert!(dir.join("p1/seg00000.ts").exists() && !dir.with_extension("mp4").exists());
        assert!(one::<i64>(&s, "SELECT bytes FROM history") > 0);
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn keeps_the_parts_of_a_video_that_came_out_short() {
        let s = crate::test_state();
        let dir = crate::test_path("short-join").join("Chan_2026-11-01");
        crate::test_video(4, &dir.join("p1"), &["-f", "segment", "-segment_time", "2", "-segment_list", "index.m3u8", "seg%05d.ts"]);
        // the playlist lists a minute for each segment of 2 s, as if most of the video hadn't made it into the MP4
        let listed: String = (0..3).map(|i| format!("#EXTINF:60.0,\nseg{i:05}.ts\n")).collect();
        std::fs::write(dir.join("p1/index.m3u8"), listed).unwrap();
        recording(&s, &dir, 4);
        finalize(&s, 1).await;
        let error: String = one(&s, "SELECT error FROM history");
        assert!(error.starts_with("capture note\n\nffmpeg remux failed: the video is "), "{error}");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), dir.to_string_lossy());
        assert!(dir.join("p1/seg00000.ts").exists() && !dir.with_extension("mp4").exists());
    }
}
