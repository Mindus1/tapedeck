//! Extras made from a saved recording: clips (lossless cuts) and scrub previews (sprite sheets of
//! small frames, for the timeline under the video).

use crate::{
    St,
    jobs::{Job, JobError},
    logs::Logged,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use tokio::process::Command;

/// One preview frame every this many seconds, in sheets of `PREVIEW_TILES` × `PREVIEW_TILES`, each frame
/// `PREVIEW_WIDTH` × `PREVIEW_HEIGHT` pixels (`preview_frame`). The interval and the grid are fixed: the website and
/// media players count on them.
pub const PREVIEW_EVERY: u32 = 10;
pub const PREVIEW_TILES: u32 = 10;
pub const PREVIEW_WIDTH: u32 = 160;
pub const PREVIEW_HEIGHT: u32 = 90;

/// Whether previews are made large (Settings › Library and storage), for a TV.
pub fn previews_hq(s: &St) -> bool {
    s.setting("previews_hq").as_deref() == Some("true")
}

/// How wide a recording's thumbnail is, in pixels.
pub fn thumbnail_width(hq: bool) -> u32 {
    if hq { 1280 } else { 320 }
}

/// A sheet frame's width and height: twice each when previews are large, so a sheet is 3200×1800.
pub fn preview_frame(hq: bool) -> (u32, u32) {
    if hq { (2 * PREVIEW_WIDTH, 2 * PREVIEW_HEIGHT) } else { (PREVIEW_WIDTH, PREVIEW_HEIGHT) }
}

/// Clip lengths that make sense, in seconds.
pub fn valid_clip(start: f64, end: f64) -> bool {
    start >= 0.0 && end - start >= 1.0 && end - start <= 3600.0
}

/// A clip's name as it is kept: trimmed, without control characters, short enough for a list and a file name.
pub fn clip_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.chars().count() > 100 {
        return Err("A clip's name is at most 100 characters");
    }
    if name.chars().any(char::is_control) {
        return Err("A clip's name can't contain line breaks or control characters");
    }
    Ok(name.to_string())
}

/// `<video stem>_clip_<start>-<end>.mp4` next to the video, times in whole seconds; with ` (2)`, ` (3)` … when there is one
/// by that name, as after a trimmed start, which moves a clip's times but not its file.
pub fn clip_path(video: &Path, start: f64, end: f64) -> PathBuf {
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = format!("{stem}_clip_{}-{}", start as i64, end as i64);
    let numbered = |n: u32| video.with_file_name(if n == 1 { format!("{name}.mp4") } else { format!("{name} ({n}).mp4") });
    (1..).map(numbered).find(|clip| !clip.exists()).unwrap()
}

/// Copies `start..end` (video seconds) of history entry `id`'s video into its own MP4 without
/// re-encoding: it starts at the keyframe before `start`, so it may begin a second or two early.
pub async fn cut_clip(s: &St, id: i64, video: &Path, start: f64, end: f64) -> Result<PathBuf, String> {
    let out = clip_path(video, start, end);
    let length = format!("{:.3}", end - start);
    let mut inputs: Vec<OsString> = ["-ss", &format!("{start:.3}"), "-i"].map(OsString::from).into();
    inputs.push(video.into());
    inputs.extend(["-t", &length, "-avoid_negative_ts", "make_zero"].map(OsString::from));
    let result = crate::finalize::convert(s, id, crate::Step::Clipping, inputs, &out, (end - start).ceil() as i64)
        .await
        .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
    if !result.status.success() {
        let _ = std::fs::remove_file(&out);
        return Err(format!("Cutting the clip failed: {}", String::from_utf8_lossy(&result.stderr).trim()));
    }
    Ok(out)
}

/// `&`, `<`, `>` and quotes as XML entities.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Kodi/Jellyfin/Plex episode metadata: a channel is a show, each recording an episode on its date.
pub fn episode_nfo(title: &str, channel: &str, aired: &str, minutes: i64, plot: &str, studio: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<episodedetails>\n  <title>{}</title>\n  \
         <showtitle>{}</showtitle>\n  <aired>{aired}</aired>\n  <runtime>{minutes}</runtime>\n  <plot>{}</plot>\n  \
         <studio>{studio}</studio>\n</episodedetails>\n",
        xml(title),
        xml(channel),
        xml(plot)
    )
}

/// Writes `<video>.nfo`, and once per channel folder `tvshow.nfo` plus the profile picture as `poster.jpg`,
/// when the export is turned on in Settings.
pub async fn write_nfo(s: &St, id: i64) {
    if s.setting("nfo_export").as_deref() != Some("true") {
        return;
    }
    let row = s.db.lock().unwrap().query_row(
        "SELECT h.file, COALESCE(h.title, ''), COALESCE(h.display_name, h.login), h.started_at, COALESCE(h.ended_at, h.started_at),
                h.summary, (SELECT url FROM channel_pictures WHERE login = h.login), h.login
         FROM history h WHERE h.id = ?1 AND h.status = 'done'",
        [id],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
            ))
        },
    );
    let Ok((Some(file), title, channel, started, ended, summary, picture, login)) = row else { return };
    let studio = match crate::Platform::of(&login) {
        crate::Platform::Missing(_) => "",
        platform => platform.name(),
    };
    let video = PathBuf::from(file);
    let aired = crate::local(started).date().to_string();
    let plot = summary.and_then(|j| serde_json::from_str::<crate::ai::Summary>(&j).ok()).map(|s| s.summary).unwrap_or_default();
    let _ = std::fs::write(video.with_extension("nfo"), episode_nfo(&title, &channel, &aired, (ended - started) / 60, &plot, studio));
    let Some(folder) = video.parent() else { return };
    if !folder.join("tvshow.nfo").exists() {
        let show = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<tvshow>\n  <title>{}</title>\n  <studio>{studio}</studio>\n</tvshow>\n",
            xml(&channel)
        );
        let _ = std::fs::write(folder.join("tvshow.nfo"), show);
    }
    if let (Some(url), false) = (picture, folder.join("poster.jpg").exists())
        && let Ok(res) = s.http.get(url).send().await.and_then(|r| r.error_for_status())
        && let Ok(bytes) = res.bytes().await
    {
        let _ = std::fs::write(folder.join("poster.jpg"), bytes);
    }
}

/// The folder for all preview sheets when one is set in Settings, else they go next to each video.
pub fn previews_root(db: &rusqlite::Connection) -> Option<PathBuf> {
    db.query_row("SELECT value FROM settings WHERE key = 'previews_path'", [], |r| r.get::<_, String>(0))
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
}

/// The folder a recording's preview sheets go in: one per recording id in `root`, which stays right
/// when the video is moved (archive, trash), else `<video>.previews`.
pub fn previews_dir(root: Option<&Path>, id: i64, video: &Path) -> PathBuf {
    root.map_or_else(|| video.with_extension("previews"), |root| root.join(id.to_string()))
}

/// Where a saved recording's thumbnail goes: in its previews folder when they have a root of their own, else
/// `<video>.jpg`.
pub fn thumbnail_path(root: Option<&Path>, id: i64, video: &Path) -> PathBuf {
    root.map_or_else(|| video.with_extension("jpg"), |root| previews_dir(Some(root), id, video).join("thumbnail.jpg"))
}

/// The preview sheets in `dir`, which can hold the recording's thumbnail too.
fn sheets(dir: &Path) -> Vec<PathBuf> {
    let names = std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok);
    names.filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("sheet"))).map(|e| e.path()).collect()
}

/// Makes the preview sheets of a saved recording. Only keyframes are decoded, which keeps this quick.
/// (Full-range output: the JPEG encoder refuses the limited range streams come in.)
pub async fn previews(s: &St, job: &Job) -> Result<(), JobError> {
    let file: Option<String> =
        s.db.lock().unwrap().query_row("SELECT file FROM history WHERE id = ?1 AND status = 'done'", [job.history_id], |r| r.get(0))?;
    let video = file.map(PathBuf::from).filter(|f| f.extension().is_some_and(|e| e == "mp4"));
    let video = video.ok_or(JobError::Fatal("Only saved MP4 recordings get previews".into()))?;
    let root = previews_root(&s.db.lock().unwrap());
    let dir = previews_dir(root.as_deref(), job.history_id, &video);
    // made apart: the recording keeps the sheets it has until these are there, also when making them fails
    let new = dir.join("new");
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new)?;
    let (width, height) = preview_frame(previews_hq(s));
    let filter = format!(
        "fps=1/{PREVIEW_EVERY}:eof_action=pass,scale={width}:{height}:force_original_aspect_ratio=decrease,\
         pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,tile={PREVIEW_TILES}x{PREVIEW_TILES},format=yuvj420p"
    );
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-skip_frame", "nokey", "-i"])
        .arg(&video)
        .args(["-an", "-vf", &filter, "-fps_mode", "vfr", "-q:v", "6"])
        .arg(sheet_pattern(&new))
        .kill_on_drop(true)
        .logged()
        .output()
        .await?;
    let made = if out.status.success() { sheets(&new) } else { Vec::new() };
    // none counts as failed although ffmpeg is fine with it: a recording without sheets gets a new job whenever it is opened
    if made.is_empty() {
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::remove_dir(&dir); // when nothing else is in it
        return Err(JobError::Fatal(format!("Making previews failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    for old in sheets(&dir) {
        let _ = std::fs::remove_file(old);
    }
    for sheet in &made {
        std::fs::rename(sheet, dir.join(sheet.file_name().unwrap_or_default()))?;
    }
    let _ = std::fs::remove_dir(&new);
    // those from before a previews folder was set
    if root.is_some() {
        let _ = std::fs::remove_dir_all(previews_dir(None, job.history_id, &video));
    }
    s.db.lock().unwrap().execute(
        "UPDATE history SET previews = ?2, previews_at = ?3 WHERE id = ?1",
        rusqlite::params![job.history_id, made.len() as i64, crate::now()],
    )?;
    s.changed("history");
    Ok(())
}

/// Makes every saved recording's previews again, after their size was changed (`previews_hq`). The thumbnails go and
/// are made when next asked for; only then `thumbnail_at` gives them a new address, so nobody keeps one of the old size
/// under it. The sheets get jobs, and those there stay until their job has made the new ones.
pub fn remake_previews(s: &St) -> rusqlite::Result<()> {
    let root = previews_root(&s.db.lock().unwrap());
    let saved: Vec<(i64, String, bool)> = {
        let db = s.db.lock().unwrap();
        let mut query = db.prepare(
            "SELECT id, file, status = 'done' AND file LIKE '%.mp4' FROM history
             WHERE file IS NOT NULL AND status IN ('done', 'failed') AND deleted_at IS NULL",
        )?;
        query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
    };
    for (id, file, _) in &saved {
        let _ = std::fs::remove_file(thumbnail_path(root.as_deref(), *id, Path::new(file)));
    }
    s.db.lock().unwrap().execute("UPDATE history SET thumbnail_at = ?1", [crate::now()])?;
    let videos: Vec<i64> = saved.iter().filter(|(.., mp4)| *mp4).map(|(id, ..)| *id).collect();
    crate::jobs::enqueue_all(s, "previews", &videos)?;
    s.changed("history");
    Ok(())
}

/// Where ffmpeg writes a folder's sheets. It reads the whole path as the pattern, not just the name, so a `%` in a
/// folder's name (a title like "100% run") is written twice.
fn sheet_pattern(dir: &Path) -> PathBuf {
    PathBuf::from(dir.to_string_lossy().replace('%', "%%")).join("sheet%03d.jpg")
}

#[cfg(test)]
mod tests {
    use super::{clip_path, cut_clip, sheet_pattern, valid_clip};
    use crate::jobs::JobError;
    use std::path::{Path, PathBuf};

    /// A 25 s test video with sound in a folder of its own.
    fn video(name: &str) -> PathBuf {
        let dir = crate::test_path(name);
        crate::test_video(25, &dir, &["rec.mp4"]);
        dir.join("rec.mp4")
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cuts_clips_without_reencoding() {
        let (s, video) = (crate::test_state(), video("clip"));
        let clip = cut_clip(&s, 1, &video, 4.0, 9.0).await.unwrap();
        assert_eq!(clip, video.with_file_name("rec_clip_4-9.mp4"));
        assert!(std::fs::metadata(&clip).unwrap().len() > 0);
        let missing = video.with_file_name("gone.mp4");
        assert!(cut_clip(&s, 1, &missing, 0.0, 5.0).await.unwrap_err().starts_with("Cutting the clip failed"));
        assert!(s.progress.lock().unwrap().is_empty());
        assert!(!missing.with_file_name("gone_clip_0-5.mp4").exists());
    }

    #[test]
    fn picks_a_free_clip_name() {
        let dir = crate::test_dir("clip-names");
        let next = || clip_path(&dir.join("rec.mp4"), 10.0, 20.0).file_name().unwrap().to_string_lossy().into_owned();
        // a trimmed start moves a clip's times, its file keeps its name
        for name in ["rec_clip_10-20.mp4", "rec_clip_10-20 (2).mp4", "rec_clip_10-20 (3).mp4"] {
            assert_eq!(next(), name);
            std::fs::write(dir.join(name), "clip").unwrap();
        }
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn makes_preview_sheets() {
        let s = crate::test_state();
        let video = video("previews");
        crate::saved(&s, 1, "chan", 0, &video);
        super::previews(&s, &crate::job("previews", 1)).await.unwrap();
        let sheets: i64 = s.db.lock().unwrap().query_row("SELECT previews FROM history WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(sheets, 1); // 3 frames fit on one sheet
        assert!(s.db.lock().unwrap().query_row("SELECT previews_at FROM history WHERE id = 1", [], |r| r.get::<_, i64>(0)).unwrap() > 0);
        let sheet = video.with_extension("previews").join("sheet001.jpg");
        let size = || crate::ffprobe(&sheet, &["stream=width,height"]);
        assert_eq!(size(), "1600,900");
        // large previews: the same grid, each frame twice as wide and as high
        s.set_setting("previews_hq", "true").unwrap();
        super::previews(&s, &crate::job("previews", 1)).await.unwrap();
        assert_eq!(size(), "3200,1800");
        // a recording stopped at once is shorter than what is between two frames
        crate::test_video(3, video.parent().unwrap(), &["rec.mp4"]);
        super::previews(&s, &crate::job("previews", 1)).await.unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT previews FROM history"), 1);

        std::fs::write(&video, b"not a video").unwrap();
        let dir = video.with_extension("previews");
        // the sheets there stay: the recording still says it has them; without any no empty folder does
        for before in [vec![sheet.clone()], vec![]] {
            let Err(JobError::Fatal(e)) = super::previews(&s, &crate::job("previews", 1)).await else { panic!("previews of nothing") };
            assert!(e.starts_with("Making previews failed"), "{e}");
            assert_eq!(super::sheets(&dir), before);
            assert_eq!(dir.exists(), !before.is_empty());
            let _ = std::fs::remove_file(&sheet);
        }
    }

    #[test]
    fn writes_sheets_below_a_folder_with_a_percent_sign() {
        assert_eq!(sheet_pattern(Path::new("rec/100% run.previews")), Path::new("rec/100%% run.previews/sheet%03d.jpg"));
        assert_eq!(sheet_pattern(Path::new("rec/a.previews")), Path::new("rec/a.previews/sheet%03d.jpg"));
    }

    #[tokio::test]
    async fn makes_previews_only_of_saved_mp4s() {
        let s = crate::test_state();
        crate::saved(&s, 1, "chan", 0, Path::new("rec_folder"));
        assert!(matches!(super::previews(&s, &crate::job("previews", 1)).await, Err(JobError::Fatal(_))));
    }

    #[tokio::test]
    async fn exports_episode_show_and_poster_for_media_servers() {
        let poster = crate::test_serve(axum::Router::new().route("/p.jpg", axum::routing::get(|| async { "jpeg" }))).await;
        let s = crate::test_state();
        let folder = crate::test_path("nfo").join("Chan");
        std::fs::create_dir_all(&folder).unwrap();
        let video = folder.join("rec.mp4");
        crate::saved(&s, 1, "chan", 0, &video);
        crate::seed(
            &s,
            &format!(
                "UPDATE history SET title = 'Day <3> & more', display_name = 'Chan', ended_at = 3600,
                    summary = '{{\"summary\": \"Boss falls\", \"moments\": []}}' WHERE id = 1;
                 INSERT INTO channel_pictures(login, url) VALUES ('chan', '{poster}/p.jpg');"
            ),
        );
        super::write_nfo(&s, 1).await;
        assert!(!video.with_extension("nfo").exists(), "the export is off");

        s.set_setting("nfo_export", "true").unwrap();
        super::write_nfo(&s, 1).await;
        let episode = std::fs::read_to_string(video.with_extension("nfo")).unwrap();
        for part in
            ["<title>Day &lt;3&gt; &amp; more</title>", "<runtime>60</runtime>", "<plot>Boss falls</plot>", "<studio>Twitch</studio>"]
        {
            assert!(episode.contains(part), "{part} in {episode}");
        }
        assert!(episode.contains(&format!("<aired>{}</aired>", crate::local(0).date())), "{episode}");
        assert!(std::fs::read_to_string(folder.join("tvshow.nfo")).unwrap().contains("<title>Chan</title>"));
        assert_eq!(std::fs::read(folder.join("poster.jpg")).unwrap(), b"jpeg");
    }

    #[test]
    fn names_and_checks_clips() {
        assert_eq!(clip_path(Path::new("/r/Vexa/Vexa_2026.mp4"), 10018.4, 10060.9), Path::new("/r/Vexa/Vexa_2026_clip_10018-10060.mp4"));
        assert!(valid_clip(10.0, 52.0));
        assert!(!valid_clip(10.0, 10.5));
        assert!(!valid_clip(-1.0, 5.0));
        assert!(!valid_clip(0.0, 4000.0));
    }
}
