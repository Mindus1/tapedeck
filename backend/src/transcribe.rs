//! Transcripts of finished recordings: the audio is cut into 10-minute chunks (a cloud request stays
//! small and quick, and a job continues from the next chunk after a restart), each transcribed by the
//! cloud API or a local whisper.cpp, and saved as searchable segments plus a `.vtt` next to the video.

use crate::{
    St, ai,
    jobs::{self, Job, JobError},
    logs::Logged,
};
use rusqlite::params;
use std::path::{Path, PathBuf};
use tokio::process::Command;

const CHUNK_SECS: u32 = 600;

/// The models offered for local transcription; downloaded from the whisper.cpp project on first use.
pub const WHISPER_MODELS: &[&str] = &["tiny", "base", "small", "medium", "large-v3-turbo"];

/// `(file, start secs, end secs)` per line of ffmpeg's CSV segment list.
pub fn parse_chunk_list(csv: &str) -> Vec<(String, f64, f64)> {
    csv.lines()
        .filter_map(|line| {
            let mut fields = line.rsplitn(3, ',');
            let end = fields.next()?.trim().parse().ok()?;
            let start = fields.next()?.trim().parse().ok()?;
            Some((fields.next()?.to_string(), start, end))
        })
        .collect()
}

/// Segments from whisper.cpp's JSON output (`offsets` in milliseconds), as seconds.
pub fn parse_whisper_json(json: &serde_json::Value) -> Vec<ai::Speech> {
    json["transcription"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|seg| {
            let text = seg["text"].as_str()?.trim().to_string();
            let from = seg["offsets"]["from"].as_f64()? / 1000.0;
            let to = seg["offsets"]["to"].as_f64()? / 1000.0;
            Some(ai::Speech { start: from, end: to, text }).filter(|s| !s.text.is_empty())
        })
        .collect()
}

/// WebVTT subtitles from `(start ms, end ms, text)` segments.
pub fn vtt(segments: &[(i64, i64, String)]) -> String {
    let time = |ms: i64| format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    // a cue's text is markup: `<` opens a tag and `&` a character reference, and with `>` written out no `-->` is left
    let plain = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut out = String::from("WEBVTT\n\n");
    for (i, (start, end, text)) in segments.iter().enumerate() {
        out += &format!("{}\n{} --> {}\n{}\n\n", i + 1, time(*start), time(*end), plain(text));
    }
    out
}

/// A recording's transcript as `vtt` takes it.
pub fn segments(db: &rusqlite::Connection, id: i64) -> rusqlite::Result<Vec<(i64, i64, String)>> {
    db.prepare("SELECT start_ms, end_ms, text FROM transcript_segments WHERE history_id = ?1 ORDER BY start_ms")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}

pub async fn run(s: &St, job: &Job) -> Result<(), JobError> {
    let engine = s.setting("ai_engine").unwrap_or_default();
    if engine != "cloud" && engine != "local" {
        return Err(JobError::Fatal("Transcription is turned off in Settings".into()));
    }
    let (file, language, status): (Option<String>, Option<String>, String) =
        s.db.lock().unwrap().query_row("SELECT file, language, status FROM history WHERE id = ?1", [job.history_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let video = file.map(PathBuf::from).filter(|f| status == "done" && f.extension().is_some_and(|e| e == "mp4"));
    let video = video.ok_or(JobError::Fatal("Only saved MP4 recordings can be transcribed".into()))?;
    // the cloud gets small MP3s, whisper.cpp reads WAV; a change of engine starts over
    let (work, ext) = (video.with_extension(format!("transcribe-{engine}")), if engine == "cloud" { "mp3" } else { "wav" });
    let mut progress = job.progress;
    if progress == 0 || !work.join("chunks.csv").exists() {
        s.db.lock().unwrap().execute("DELETE FROM transcript_segments WHERE history_id = ?1", [job.history_id])?;
        progress = 0;
        split_audio(&video, &work, ext).await?;
    }
    let chunks = parse_chunk_list(&std::fs::read_to_string(work.join("chunks.csv"))?);
    s.db.lock()
        .unwrap()
        .execute("UPDATE jobs SET total = ?2, progress = ?3 WHERE id = ?1", params![job.id, chunks.len() as i64, progress])?;
    s.changed("jobs");
    let model = if engine == "local" { Some(whisper_model(s).await?) } else { None };
    let language = known_language(language.as_deref());

    for (i, (name, start, end)) in chunks.iter().enumerate().skip(progress as usize) {
        // the job then waits for the next month like those that haven't begun (`next_job`), and goes on from here
        if model.is_none() && !jobs::within_budget(s)? {
            return Err(JobError::Wait("This month's budget is used up".into()));
        }
        let chunk = work.join(name);
        let speech = match &model {
            Some(model) => whisper(model, &chunk, language).await?,
            None => ai::transcribe_chunk(s, job, &chunk, end - start, language).await?,
        };
        let db = s.db.lock().unwrap();
        // a chunk's segments and the job's progress in one commit: each commit waits for the disk, and a chunk half
        // saved would be saved again after a restart
        let tx = db.unchecked_transaction()?;
        for seg in speech {
            tx.execute(
                "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (?1, ?2, ?3, ?4)",
                params![job.history_id, ((start + seg.start) * 1000.0) as i64, ((start + seg.end) * 1000.0) as i64, seg.text],
            )?;
        }
        tx.execute("UPDATE jobs SET progress = ?2 WHERE id = ?1", params![job.id, i as i64 + 1])?;
        tx.commit()?;
        drop(db);
        s.changed("jobs");
    }

    let segments = segments(&s.db.lock().unwrap(), job.history_id)?;
    // players such as Jellyfin and Plex pick up subtitles next to the video; where nobody speaks there are none, and those
    // of an earlier transcript go
    let (spoken, subtitles) = (!segments.is_empty(), video.with_extension("vtt"));
    let changed =
        if spoken { std::fs::write(&subtitles, vtt(&segments)).map(|()| true)? } else { std::fs::remove_file(&subtitles).is_ok() };
    remove_audio(&video);
    s.changed("history");
    if changed {
        jobs::enqueue(s, "subtitles", job.history_id)?;
    }
    if spoken && s.setting("ai_chat_model").is_some_and(|m| !m.is_empty()) {
        jobs::enqueue(s, "summarize", job.history_id)?;
    }
    Ok(())
}

/// Removes the audio that transcriptions of `video` left to go on from, whichever engine it was cut for.
pub fn remove_audio(video: &Path) {
    for engine in ["cloud", "local"] {
        let _ = std::fs::remove_dir_all(video.with_extension(format!("transcribe-{engine}")));
    }
}

/// Mono 16 kHz audio of the video in chunks, listed with their start and end in `chunks.csv`.
async fn split_audio(video: &Path, work: &Path, ext: &str) -> Result<(), JobError> {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work)?;
    let codec: &[&str] = if ext == "mp3" { &["-c:a", "libmp3lame", "-b:a", "48k"] } else { &["-c:a", "pcm_s16le"] };
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        // ffmpeg runs in the work folder, from where a relative path (the default download path is one) leads elsewhere
        .arg(std::path::absolute(video)?)
        .args(["-vn", "-ac", "1", "-ar", "16000"])
        .args(codec)
        .args(["-f", "segment", "-segment_time", &CHUNK_SECS.to_string(), "-segment_list", "chunks.csv", "-segment_list_type", "csv"])
        .arg(format!("chunk%03d.{ext}"))
        .current_dir(work)
        .kill_on_drop(true)
        .logged()
        .output()
        .await?;
    if !out.status.success() {
        return Err(JobError::Fatal(format!("Cutting the audio failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(())
}

/// The chosen whisper.cpp model in `CONFIG_DIR/models`, downloaded first if needed.
async fn whisper_model(s: &St) -> Result<PathBuf, JobError> {
    let name = s.setting("whisper_model").filter(|m| WHISPER_MODELS.contains(&m.as_str())).unwrap_or_else(|| "base".into());
    let dir = s.config_dir.join("models");
    let file = dir.join(format!("ggml-{name}.bin"));
    if file.exists() {
        return Ok(file);
    }
    std::fs::create_dir_all(&dir)?;
    let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin");
    info!("downloading whisper model {name}");
    // up to 3 GB, on a slow line too: far longer than the client gives a request
    let download = s.http.get(&url).timeout(std::time::Duration::from_secs(6 * 3600));
    let mut res = download.send().await.and_then(|r| r.error_for_status()).map_err(|e| JobError::Retry(e.to_string()))?;
    // written under another name first, so a broken download is never taken for the model
    let part = file.with_extension("part");
    let mut out = std::fs::File::create(&part)?;
    while let Some(bytes) = res.chunk().await.map_err(|e| JobError::Retry(e.to_string()))? {
        std::io::Write::write_all(&mut out, &bytes)?;
    }
    drop(out);
    std::fs::rename(&part, &file)?;
    Ok(file)
}

/// Whether `whisper-cli` is on PATH: the Docker image has it, and the installers build it.
pub fn whisper_installed() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("whisper-cli").is_file()))
}

/// The languages whisper takes, by the codes its models were trained with.
const LANGUAGES: &str = "en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el ms cs ro da hu ta no th ur hr bg lt \
                         la mi ml cy sk te fa lv bn sr az sl kn et mk br eu is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc \
                         ka be tg sd gu am yi lo uz fo ht ps tk nn mt sa lb my bo tl mg as tt haw ln ha ba jw su yue";

/// A stream's language as whisper takes it, or none, for whisper to find it out: a platform's own values (Twitch's
/// `other` and `asl`) end whisper with an error, and one with a region (`zh-hk`) is known by its first part.
fn known_language(language: Option<&str>) -> Option<&'static str> {
    let code = language?.split('-').next()?;
    LANGUAGES.split(' ').find(|known| *known == code)
}

async fn whisper(model: &Path, chunk: &Path, language: Option<&str>) -> Result<Vec<ai::Speech>, JobError> {
    let threads = std::thread::available_parallelism().map(|n| n.get().min(8)).unwrap_or(4);
    let out_base = chunk.with_extension("");
    let out = Command::new("whisper-cli")
        .arg("-m")
        .arg(model)
        .arg("-f")
        .arg(chunk)
        .args(["-oj", "-np", "-l", language.unwrap_or("auto"), "-t", &threads.to_string(), "-of"])
        .arg(&out_base)
        .kill_on_drop(true)
        .logged()
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => JobError::Fatal(
                "whisper-cli isn't installed on this server. Run the installer again (./install.sh, or tapedeck update in the Proxmox container) to build it, or transcribe with a cloud service.".into(),
            ),
            _ => JobError::Fatal(format!("whisper-cli couldn't start: {e}")),
        })?;
    if !out.status.success() {
        return Err(JobError::Fatal(format!("whisper-cli failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out_base.with_extension("json"))?)?;
    Ok(parse_whisper_json(&json))
}

#[cfg(test)]
mod tests {
    use super::{known_language, parse_chunk_list, parse_whisper_json, vtt};
    use crate::ai::mock_tests::{mock, state};
    use crate::jobs::{Job, JobError};
    use serde_json::json;
    use std::path::PathBuf;

    /// A whole transcription job against a stand-in for the cloud API: `cargo test -- --ignored transcribes_a_recording`.
    #[tokio::test]
    #[ignore]
    async fn transcribes_a_recording() {
        let dir = crate::test_dir("transcribe");
        let video = dir.join("rec.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=d=20", "-f", "lavfi", "-i", "color=s=64x64:d=20"])
            .args(["-c:a", "aac", "-c:v", "libx264", "-shortest"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let reply = json!({"text": "hello chat", "segments": [{"start": 2.0, "end": 4.5, "text": "hello chat"}], "usage": {"cost": 0.002}});
        let (url, _) = mock(vec![(200, reply)]).await;
        let s = state(&url);
        s.set_setting("ai_engine", "cloud").unwrap();
        crate::exec(&s, "UPDATE history SET file = ?1 WHERE id = 7", [video.to_string_lossy()]);

        super::run(&s, &crate::job("transcribe", 7)).await.unwrap();
        let (count, summaries): (i64, i64) =
            s.db.lock()
                .unwrap()
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM transcript_segments WHERE history_id = 7 AND start_ms = 2000),
                        (SELECT COUNT(*) FROM jobs WHERE kind = 'summarize' AND state = 'queued')",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
        assert_eq!((count, summaries), (1, 1));
        let subtitles: i64 =
            s.db.lock().unwrap().query_row("SELECT COUNT(*) FROM jobs WHERE kind = 'subtitles'", [], |r| r.get(0)).unwrap();
        assert_eq!(subtitles, 1, "the transcript goes into the MP4 next");
        assert!(std::fs::read_to_string(dir.join("rec.vtt")).unwrap().contains("00:00:02.000 --> 00:00:04.500\nhello chat"));
        assert!(!dir.join("rec.transcribe-cloud").exists(), "the audio chunks are gone");
    }

    fn job(progress: i64) -> Job {
        Job { id: 1, kind: "transcribe".into(), history_id: 7, progress, arg: None }
    }

    /// `rec.mp4` (not a real video) in a folder of its own, with the audio of an earlier attempt already
    /// cut into two chunks for `engine`.
    fn cut_recording(s: &crate::St, name: &str, engine: &str, ext: &str) -> PathBuf {
        let dir = crate::test_path(name);
        let work = dir.join(format!("rec.transcribe-{engine}"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(dir.join("rec.mp4"), b"video").unwrap();
        std::fs::write(work.join("chunks.csv"), format!("chunk000.{ext},0,600\nchunk001.{ext},600,700\n")).unwrap();
        std::fs::write(work.join(format!("chunk001.{ext}")), b"audio").unwrap();
        s.set_setting("ai_engine", engine).unwrap();
        let db = s.db.lock().unwrap();
        db.execute("INSERT OR IGNORE INTO history(id, login, started_at, status) VALUES (7, 'chan', 0, 'done')", []).unwrap();
        db.execute("UPDATE history SET file = ?1 WHERE id = 7", [dir.join("rec.mp4").to_string_lossy()]).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_recording_nobody_speaks_in_gets_no_subtitles_and_no_summary() {
        let nothing = || (200, json!({ "text": " " }));
        let (url, _) = mock(vec![nothing(), nothing()]).await;
        let s = state(&url);
        let queued = || crate::all::<String>(&s, "SELECT kind FROM jobs WHERE id != 1");
        let dir = cut_recording(&s, "silent", "cloud", "mp3");
        super::run(&s, &job(1)).await.unwrap();
        assert!(queued().is_empty() && !dir.join("rec.vtt").exists());
        // those of an earlier transcript go, out of the video too
        cut_recording(&s, "silent", "cloud", "mp3");
        std::fs::write(dir.join("rec.vtt"), "WEBVTT").unwrap();
        super::run(&s, &job(1)).await.unwrap();
        assert_eq!(queued(), ["subtitles"]);
        assert!(!dir.join("rec.vtt").exists());
    }

    #[tokio::test]
    async fn continues_after_the_chunks_already_transcribed() {
        let reply = json!({"text": "second", "segments": [{"start": 2.0, "end": 3.0, "text": "second"}]});
        let (url, _) = mock(vec![(200, reply)]).await;
        let s = state(&url);
        let dir = cut_recording(&s, "transcribe-resume", "cloud", "mp3");
        crate::seed(&s, "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (7, 1000, 2000, 'first')");

        super::run(&s, &job(1)).await.unwrap();
        let progress: (i64, i64) =
            s.db.lock().unwrap().query_row("SELECT progress, total FROM jobs WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(progress, (2, 2));
        let subtitles = std::fs::read_to_string(dir.join("rec.vtt")).unwrap();
        assert!(subtitles.contains("00:00:01.000 --> 00:00:02.000\nfirst") && subtitles.contains("00:10:02.000 --> 00:10:03.000\nsecond"));
        assert!(!dir.join("rec.transcribe-cloud").exists());
    }

    #[tokio::test]
    async fn stops_once_the_months_budget_is_used_up() {
        let reply = json!({"text": "second", "segments": [{"start": 2.0, "end": 3.0, "text": "second"}], "usage": {"cost": 0.02}});
        let (url, requests) = mock(vec![(200, reply)]).await;
        let s = state(&url);
        let dir = cut_recording(&s, "transcribe-budget", "cloud", "mp3");
        let work = dir.join("rec.transcribe-cloud");
        std::fs::write(work.join("chunks.csv"), "chunk000.mp3,0,600\nchunk001.mp3,600,1200\nchunk002.mp3,1200,1300\n").unwrap();
        std::fs::write(work.join("chunk002.mp3"), b"audio").unwrap();
        s.set_setting("ai_budget_usd", "0.01").unwrap();

        // its last chunk waits for the next month, and what is done stays, whatever tries it took to get there
        crate::seed(&s, "UPDATE jobs SET attempts = 4 WHERE id = 1");
        crate::jobs::run(&s, job(1)).await;
        assert_eq!(requests.lock().unwrap().len(), 1);
        let waits = "SELECT state || ' ' || attempts || ' ' || progress || ' ' || error FROM jobs WHERE id = 1";
        assert_eq!(crate::one::<String>(&s, waits), "queued 0 2 This month's budget is used up");
        assert!(work.join("chunk002.mp3").exists() && !dir.join("rec.vtt").exists());
    }

    #[tokio::test]
    async fn refuses_when_turned_off_or_not_a_saved_mp4() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (7, 'chan', 0, 'done', 'rec.ts')");
        let Err(JobError::Fatal(off)) = super::run(&s, &job(0)).await else { panic!("transcribed while off") };
        assert!(off.contains("turned off"), "{off}");
        s.set_setting("ai_engine", "cloud").unwrap();
        let Err(JobError::Fatal(not_mp4)) = super::run(&s, &job(0)).await else { panic!("transcribed a .ts") };
        assert!(not_mp4.contains("Only saved MP4"), "{not_mp4}");
    }

    #[tokio::test]
    async fn local_transcription_needs_whisper_cli_and_its_model() {
        let s = crate::test_state();
        cut_recording(&s, "transcribe-local", "local", "wav");
        s.set_setting("whisper_model", "huge").unwrap(); // not offered: the default one is used
        let models = s.config_dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("ggml-base.bin"), b"not a model").unwrap();
        // whichever way it fails, whisper-cli was what failed (missing, or refusing the fake model)
        let Err(JobError::Fatal(e)) = super::run(&s, &job(1)).await else { panic!("transcribed without whisper") };
        assert!(e.contains("whisper-cli"), "{e}");
    }

    #[tokio::test]
    async fn retries_a_failed_model_download() {
        // a proxy that refuses every tunnel, so the download fails without leaving this machine
        let proxy = crate::test_serve(axum::Router::new()).await;
        let mut s = crate::test_state();
        let http = reqwest::Client::builder().proxy(reqwest::Proxy::all(proxy).unwrap()).build().unwrap();
        std::sync::Arc::get_mut(&mut s).unwrap().http = http;
        cut_recording(&s, "transcribe-download", "local", "wav");
        assert!(matches!(super::run(&s, &job(1)).await, Err(JobError::Retry(_))));
        assert!(!s.config_dir.join("models/ggml-base.bin").exists());
    }

    /// Runs ffmpeg on a file that isn't a video.
    #[tokio::test]
    #[ignore]
    async fn fails_when_the_audio_cannot_be_cut() {
        let s = crate::test_state();
        cut_recording(&s, "transcribe-broken", "cloud", "mp3");
        let Err(JobError::Fatal(e)) = super::run(&s, &job(0)).await else { panic!("cut audio from nothing") };
        assert!(e.starts_with("Cutting the audio failed"), "{e}");
    }

    #[test]
    fn reads_chunk_lists() {
        let csv = "chunk000.mp3,0.000000,600.024000\nchunk001.mp3,600.024000,812.5\n";
        assert_eq!(parse_chunk_list(csv), [("chunk000.mp3".to_string(), 0.0, 600.024), ("chunk001.mp3".to_string(), 600.024, 812.5)]);
    }

    #[test]
    fn reads_whisper_output() {
        let out = json!({"transcription": [
            {"offsets": {"from": 0, "to": 2500}, "text": " Hello chat"},
            {"offsets": {"from": 2500, "to": 4000}, "text": " "}
        ]});
        let speech = parse_whisper_json(&out);
        assert_eq!((speech.len(), speech[0].end, speech[0].text.as_str()), (1, 2.5, "Hello chat"));
    }

    #[test]
    fn leaves_a_language_whisper_does_not_know_to_it() {
        let known = |codes: &[&str]| codes.iter().map(|code| known_language(Some(*code))).collect::<Vec<_>>();
        assert_eq!(known(&["de", "zh-hk", "yue"]), [Some("de"), Some("zh"), Some("yue")]);
        assert_eq!(known(&["other", "asl", ""]), [None, None, None]);
        assert_eq!(known_language(None), None);
    }

    #[test]
    fn writes_subtitles() {
        let out = vtt(&[(1_000, 3_725_500, "a --> b".into()), (4_000_000, 4_001_000, "<3 Tom & Jerry".into())]);
        let cues = "1\n00:00:01.000 --> 01:02:05.500\na --&gt; b\n\n2\n01:06:40.000 --> 01:06:41.000\n&lt;3 Tom &amp; Jerry\n\n";
        assert_eq!(out, format!("WEBVTT\n\n{cues}"));
    }
}
