//! Jobs that rewrite or check a saved MP4: transcodes, integrity checks, downloads again from the VOD,
//! embedded subtitles.

use crate::{
    St, capture, finalize,
    jobs::{Job, JobError},
    logs::Logged,
    now, storage, twitch,
};
use rusqlite::params;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// The local hours transcodes start in unless set otherwise, when nobody is likely to be watching.
pub const NIGHT: (u32, u32) = (1, 7);

const AV1_ENCODERS: &[&str] = &["av1_nvenc", "av1_qsv", "av1_vaapi", "libsvtav1"];
const HEVC_ENCODERS: &[&str] = &["hevc_nvenc", "hevc_qsv", "hevc_vaapi", "libx265"];

/// The encoders for `codec` in ffmpeg's `-encoders` listing, hardware ones first. A listed hardware
/// encoder can still lack its device, so they are tried in this order.
pub fn encoders(listing: &str, codec: &str) -> Vec<&'static str> {
    let have: Vec<&str> = listing.lines().filter_map(|l| l.split_whitespace().nth(1)).collect();
    let wanted = match codec {
        "av1" => AV1_ENCODERS,
        "hevc" => HEVC_ENCODERS,
        _ => &[],
    };
    wanted.iter().copied().filter(|e| have.contains(e)).collect()
}

/// This server's ffmpeg's `-encoders` listing, for `encoders`. Asked once: Settings fetches it on every change
/// of the job list, which a running transcode makes each percent.
pub async fn encoder_listing() -> std::io::Result<String> {
    static LISTING: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    LISTING
        .get_or_try_init(|| async {
            let out = Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output().await?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        })
        .await
        .cloned()
}

/// An encoder's quality settings, which aim at looking like the stream at roughly half its size; Settings
/// can replace them.
pub fn quality_args(encoder: &str) -> &'static str {
    match encoder {
        e if e.ends_with("_nvenc") => "-preset p5 -rc vbr -cq 30",
        "hevc_qsv" => "-preset medium -global_quality 25",
        e if e.ends_with("_qsv") => "-global_quality 30",
        e if e.ends_with("_vaapi") => "-qp 30",
        "libsvtav1" => "-crf 35 -preset 8",
        _ => "-crf 26 -preset medium",
    }
}

/// The options Settings' own quality arguments may use, each with one value. ffmpeg takes more outputs, input files
/// and log files among its arguments; whoever gets the admin role mustn't be able to write files with them.
const QUALITY_OPTIONS: &[&str] = &[
    "-crf",
    "-cq",
    "-qp",
    "-qmin",
    "-qmax",
    "-global_quality",
    "-quality",
    "-preset",
    "-tune",
    "-profile:v",
    "-level",
    "-rc",
    "-b:v",
    "-maxrate",
    "-minrate",
    "-bufsize",
    "-g",
    "-bf",
    "-refs",
    "-pix_fmt",
    "-rc-lookahead",
    "-look_ahead",
    "-look_ahead_depth",
    "-spatial_aq",
    "-temporal_aq",
    "-aq-strength",
    "-multipass",
    "-cpu-used",
    "-row-mt",
    "-tiles",
    "-b_ref_mode",
    "-async_depth",
    "-compression_level",
    // caps the frame rate only where the source's is higher, dropping frames: length and audio stay
    "-fpsmax",
];

/// Whether `args` are quality options only, each with one value that is no path and no further option. A rate such as
/// `30000/1001` has its slash between digits.
pub fn check_args(args: &str) -> Result<(), String> {
    let mut words = args.split_whitespace();
    while let Some(option) = words.next() {
        if !QUALITY_OPTIONS.contains(&option) {
            return Err(format!("{option} isn't a quality option ffmpeg takes here"));
        }
        let value = words.next().unwrap_or_default();
        let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        let rate = value.split_once('/').is_some_and(|(a, b)| digits(a) && digits(b));
        let fine = !value.is_empty()
            && (!value.starts_with('-') || value.parse::<f64>().is_ok())
            && (rate || !value.chars().any(|c| c == '/' || c == '\\' || c.is_control()));
        if !fine {
            return Err(format!("{option} needs one value, without / or \\"));
        }
    }
    Ok(())
}

/// ffmpeg arguments before and after the input, with `quality` (else the encoder's own) in between. With `fit`, a
/// frame of another size is scaled into that one, with bars where its shape differs.
// ponytail: custom arguments are split at spaces, no quoting; enough for -crf/-preset style options
fn encoder_args<'a>(encoder: &'a str, quality: Option<&'a str>, fit: Option<(u32, u32)>) -> (Vec<&'a str>, Vec<String>) {
    let vaapi = encoder.ends_with("_vaapi");
    let before = if vaapi { vec!["-vaapi_device", "/dev/dri/renderD128"] } else { vec![] };
    let mut after = vec!["-c:v".to_string(), encoder.to_string()];
    let fit = fit.map(|(w, h)| format!("scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={w}:{h}:-1:-1"));
    let filters: Vec<String> = fit.into_iter().chain(vaapi.then(|| "format=nv12,hwupload".to_string())).collect();
    if !filters.is_empty() {
        after.extend(["-vf".to_string(), filters.join(",")]);
    }
    after.extend(quality.unwrap_or(quality_args(encoder)).split_whitespace().map(String::from));
    if encoder.starts_with("hevc") || encoder == "libx265" {
        after.extend(["-tag:v", "hvc1"].map(String::from)); // what Apple players want for HEVC in MP4
    }
    (before, after)
}

/// A job's file or folder next to the video, removed however the job ends: one whose recording goes to the trash is
/// dropped while it runs (`jobs::cancel`), and nothing of it may stay behind.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0).or_else(|_| std::fs::remove_dir_all(&self.0));
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

/// Fails unless the disk has room for the video `copies` times more, before a job writes it again (`storage::room_for`).
fn room_for_copies(video: &Path, copies: u64) -> std::io::Result<()> {
    storage::room_for(video, copies * video.metadata().map_or(0, |m| m.len()))
}

/// `(video, name, login)` of a saved MP4 recording.
pub(crate) fn saved_mp4(s: &St, id: i64) -> Result<(PathBuf, String, String), JobError> {
    let saved = storage::saved(&s.db.lock().unwrap(), id)?;
    match saved {
        Some((login, name, Some(file))) if file.ends_with(".mp4") => Ok((PathBuf::from(file), name, login)),
        _ => Err(JobError::Fatal("Not a saved MP4 recording (anymore)".into())),
    }
}

pub(crate) async fn probe(video: &Path, entry: &str) -> Option<String> {
    ffprobe(video, &["-show_entries", entry]).await
}

pub(crate) async fn ffprobe(video: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-of", "csv=p=0"])
        .args(args)
        .arg(video)
        .output()
        .await
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty())
}

/// Each `width,height` line of ffprobe's csv.
fn frame_sizes_in(probed: &str) -> Vec<(u32, u32)> {
    let size = |line: &str| {
        let mut numbers = line.split(',').map(|n| n.trim().parse().ok());
        numbers.next()?.zip(numbers.next()?)
    };
    probed.lines().filter_map(size).collect()
}

fn largest(sizes: &[(u32, u32)]) -> Option<(u32, u32)> {
    sizes.iter().copied().max_by_key(|(w, h)| w * h)
}

/// The largest of `sizes` when they aren't all the same.
fn uneven(sizes: &[(u32, u32)]) -> Option<(u32, u32)> {
    largest(sizes).filter(|largest| sizes.iter().any(|size| size != largest))
}

/// One frame at each of five points across a `duration`-second video, for ffprobe's `-read_intervals`.
fn sample_points(duration: f64) -> String {
    (1..=5).map(|i| format!("{}%+#1", duration * f64::from(i) / 6.0)).collect::<Vec<_>>().join(",")
}

/// The picture's size in the header and in frames from across the video. They differ in a recording whose first
/// seconds came smaller than the rest (a stream before its picture is up, a stream that changes quality):
/// joined without re-encoding, its header has the first part's size.
async fn frame_sizes(video: &Path) -> Vec<(u32, u32)> {
    let header = probe(video, "stream=width,height").await.unwrap_or_default();
    let across = match duration(video).await {
        Some(secs) => ffprobe(video, &["-read_intervals", &sample_points(secs), "-show_entries", "frame=width,height"]).await,
        None => None,
    };
    frame_sizes_in(&format!("{header}\n{}", across.unwrap_or_default()))
}

/// Frame rates streams and videos are made at (48: film's high frame rate).
const USUAL_RATES: [f64; 6] = [24.0, 25.0, 30.0, 48.0, 50.0, 60.0];

/// The usual rate within 5 % of `fps`, else `fps` rounded: a variable frame rate averages a little off
/// its nominal one, like 30.6 or 62.8.
fn usual_rate(fps: f64) -> f64 {
    USUAL_RATES
        .into_iter()
        .filter(|usual| (fps - usual).abs() <= usual / 20.0)
        .min_by(|a, b| (fps - a).abs().total_cmp(&(fps - b).abs()))
        .unwrap_or(fps.round())
}

/// `height,avg_frame_rate` from ffprobe the way streams name it, e.g. `1080p60`.
pub(crate) fn resolution_name(probed: &str) -> Option<String> {
    let (height, rate) = probed.split_once(',')?;
    let height: u32 = height.trim().parse().ok()?;
    let fps = match rate.trim().split_once('/') {
        Some((n, d)) => n.parse::<f64>().ok().zip(d.parse::<f64>().ok().filter(|d| *d > 0.0)).map(|(n, d)| n / d),
        None => rate.trim().parse().ok(),
    };
    Some(match fps.filter(|f| *f >= 1.0) {
        Some(fps) => format!("{height}p{}", usual_rate(fps)),
        None => format!("{height}p"),
    })
}

/// Notes the saved video's resolution with its recording.
pub async fn note_resolution(s: &St, id: i64, video: &Path) -> rusqlite::Result<()> {
    let Some(probed) = probe(video, "stream=height,avg_frame_rate").await else { return Ok(()) };
    // the header's height may be only the first frames' (`frame_sizes`)
    let probed = match (largest(&frame_sizes(video).await), probed.split_once(',')) {
        (Some((_, height)), Some((_, rate))) => format!("{height},{rate}"),
        _ => probed,
    };
    let Some(resolution) = resolution_name(&probed) else { return Ok(()) };
    s.db.lock().unwrap().execute("UPDATE history SET resolution = ?2 WHERE id = ?1", params![id, resolution])?;
    Ok(())
}

pub(crate) async fn duration(video: &Path) -> Option<f64> {
    probe(video, "format=duration").await?.parse().ok()
}

fn size(bytes: i64) -> String {
    if bytes >= 1_000_000_000 { format!("{:.1} GB", bytes as f64 / 1e9) } else { format!("{} MB", bytes / 1_000_000) }
}

/// How far a running transcode is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Encoding {
    pub percent: u8,
    /// Times real time.
    pub speed: f64,
    /// At this speed; unknown until ffmpeg reports one.
    pub left_secs: Option<i64>,
    /// The new file so far.
    pub bytes: u64,
    /// The new file's size at this rate; unknown until 1 % is done.
    pub final_bytes: Option<u64>,
}

/// Follows ffmpeg's `-progress` output of an encode of a `total`-second video.
struct EncodeProgress {
    total: f64,
    done: f64,
    speed: f64,
    bytes: u64,
}

impl EncodeProgress {
    /// Takes one line; at the end of each report, how far it is (at most 99 % until ffmpeg has exited).
    fn line(&mut self, line: &str) -> Option<Encoding> {
        match line.split_once('=')? {
            ("out_time_us", us) => self.done = us.parse::<f64>().map_or(self.done, |us| us / 1e6),
            ("speed", x) => self.speed = x.trim().trim_end_matches('x').parse().unwrap_or(self.speed),
            ("total_size", b) => self.bytes = b.parse().unwrap_or(self.bytes),
            ("progress", _) => {
                let percent = if self.total > 0.0 { (self.done / self.total * 100.0).clamp(0.0, 99.0) as u8 } else { 0 };
                let left_secs = (self.speed > 0.0).then(|| ((self.total - self.done).max(0.0) / self.speed) as i64);
                let share = if self.total > 0.0 { self.done / self.total } else { 0.0 };
                let final_bytes = (share >= 0.01).then(|| (self.bytes as f64 / share.min(1.0)) as u64);
                return Some(Encoding { percent, speed: self.speed, left_secs, bytes: self.bytes, final_bytes });
            }
            _ => {}
        }
        None
    }
}

/// ffmpeg encoding `video` into `tmp` with the encoder's arguments `(before, after)` the input, telling
/// how far it is as job `job`'s progress.
async fn encode(
    s: &St,
    job: i64,
    video: &Path,
    tmp: &Path,
    (before, after): (&[&str], &[String]),
) -> std::io::Result<std::process::Output> {
    let mut args: Vec<std::ffi::OsString> = before.iter().map(Into::into).collect();
    args.extend(["-i".into(), video.into()]);
    // the transcript's subtitle track too, which ffmpeg leaves out by default (`-map 0` would also take the chapters'
    // data track, which can't be copied into an MP4)
    args.extend(["-map", "0:v?", "-map", "0:a?", "-map", "0:s?", "-c", "copy"].map(Into::into));
    args.extend(after.iter().map(Into::into));
    args.extend(finalize::MP4_OUT.map(Into::into));
    args.push(tmp.into());
    with_progress(s, job, duration(video).await.unwrap_or(0.0), args).await
}

/// ffmpeg with `args`, telling how far it is through `total` seconds as job `job`'s progress.
async fn with_progress(s: &St, job: i64, total: f64, args: Vec<std::ffi::OsString>) -> std::io::Result<std::process::Output> {
    let mut progress = EncodeProgress { total, done: 0.0, speed: 0.0, bytes: 0 };
    let out = finalize::ffmpeg(args, |line| {
        if let Some(now) = progress.line(line) {
            let before = s.encoding.lock().unwrap().insert(job, now);
            // the list is fetched again on each change: once per percent is enough
            if before.is_none_or(|b| b.percent != now.percent) {
                s.changed("jobs");
            }
        }
    })
    .await;
    s.encoding.lock().unwrap().remove(&job);
    out
}

/// Whether `login`'s recordings are transcoded without being asked: its rules, else Settings.
pub fn automatic(s: &St, login: &str) -> bool {
    let global = s.setting("transcode_auto").as_deref() != Some("false");
    crate::channels::rules(&s.db.lock().unwrap(), login).transcode.unwrap_or(global)
}

/// How a channel's recordings are transcoded, as Settings › Storage has it: codec ("" off), encoder ("" the first
/// that works), the encoder's quality arguments ("" its own) and whether videos in the codec are re-encoded.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Options {
    pub codec: String,
    pub encoder: String,
    pub args: String,
    pub same: bool,
    /// Where `same` is set, for Transcode now to say where to change it.
    #[serde(skip)]
    pub same_from: Level,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Channel,
    Service,
    Settings,
}

/// `login`'s `Options`: what its own rules set, then its service's, then Settings (`resolve`).
pub fn options(s: &St, login: &str) -> Options {
    let own = crate::channels::own_rules(&s.db.lock().unwrap(), login);
    let [service, settings] = levels_above(s, crate::Platform::of(login));
    resolve(&[(Level::Channel, own), service, settings])
}

/// What a channel of `platform` gets where its own rules set nothing: its service's, then Settings.
pub fn service_options(s: &St, platform: crate::Platform) -> Options {
    resolve(&levels_above(s, platform))
}

fn levels_above(s: &St, platform: crate::Platform) -> [(Level, crate::channels::Rules); 2] {
    let service = crate::channels::service_rules(&s.db.lock().unwrap(), platform);
    let setting = |key: &str| Some(s.setting(key).unwrap_or_default());
    let settings = crate::channels::Rules {
        transcode_codec: setting("transcode_codec"),
        transcode_encoder: setting("transcode_encoder"),
        transcode_args: setting("transcode_args"),
        transcode_same: Some(s.setting("transcode_same").as_deref() == Some("true")),
        ..Default::default()
    };
    [(Level::Service, service), (Level::Settings, settings)]
}

/// The `Options` of `levels`, the most specific first (each field unset takes the next one's). The level that picks the
/// encoder or a codec decides the encoder (its own, else the first that works); arguments are written for one encoder,
/// so those of a level after that one don't apply and the encoder's own do.
fn resolve(levels: &[(Level, crate::channels::Rules)]) -> Options {
    let decides = levels.iter().position(|(_, r)| r.transcode_encoder.is_some() || r.transcode_codec.is_some()).unwrap_or(levels.len());
    let upto = &levels[..(decides + 1).min(levels.len())];
    let same = levels.iter().find_map(|(level, r)| Some((r.transcode_same?, *level)));
    Options {
        codec: levels.iter().find_map(|(_, r)| r.transcode_codec.clone()).unwrap_or_default(),
        encoder: levels.get(decides).and_then(|(_, r)| r.transcode_encoder.clone()).unwrap_or_default(),
        args: upto.iter().find_map(|(_, r)| r.transcode_args.as_deref()).unwrap_or_default().trim().to_string(),
        same: same.is_some_and(|(same, _)| same),
        same_from: same.map_or(Level::Settings, |(_, level)| level),
    }
}

/// Whether `video` is in the codec already and the options leave those as they are.
pub async fn keeps_codec(o: &Options, video: &Path) -> bool {
    !o.same && probe(video, "stream=codec_name").await.as_deref() == Some(o.codec.as_str())
}

/// Re-encodes a recording to AV1 or HEVC. The original is replaced only when the result is as long and smaller.
pub async fn transcode(s: &St, job: &Job) -> Result<(), JobError> {
    let (video, name, login) = saved_mp4(s, job.history_id)?;
    let options = options(s, &login);
    let codec = &options.codec;
    // Transcode now and the schedule may both have asked: the second would encode the first one's result once more. By hand
    // one that kept the original is tried again.
    let handled = "SELECT transcode_encoder IS NOT NULL OR (?2 = 'transcode' AND transcoded) FROM history WHERE id = ?1";
    let handled: bool = s.db.lock().unwrap().query_row(handled, params![job.history_id, job.kind], |r| r.get(0))?;
    if handled {
        return Ok(());
    }
    let mark_done = |s: &St| s.db.lock().unwrap().execute("UPDATE history SET transcoded = 1 WHERE id = ?1", [job.history_id]);
    if keeps_codec(&options, &video).await {
        info!("[{login}] {name} is {codec} already, left as it is");
        mark_done(s)?;
        return Ok(());
    }
    if let Err(full) = room_for_copies(&video, 1) {
        // failed, a scheduled one would wait for Retry (`awaits_transcode`); this way the next night asks again
        if job.kind == "transcode" {
            warn!("[{login}] {name} isn't transcoded for now: {full}");
            return Ok(());
        }
        return Err(full.into());
    }
    let mut candidates = encoders(&encoder_listing().await?, codec);
    // one picked in Settings or the rules, with its arguments if any
    let picked = Some(options.encoder.as_str()).filter(|e| !e.is_empty());
    // saved before the options were checked: the encoder's own then
    let custom = Some(options.args.as_str()).filter(|a| !a.trim().is_empty()).filter(|a| match check_args(a) {
        Ok(()) => true,
        Err(e) => {
            warn!("[{login}] The transcode arguments are left out: {e}");
            false
        }
    });
    if let Some(picked) = picked {
        candidates.retain(|e| *e == picked);
    }
    if candidates.is_empty() {
        return Err(JobError::Fatal(format!("This ffmpeg has no {} encoder", picked.unwrap_or(codec))));
    }
    let tmp = Scratch(video.with_extension("transcode.mp4"));
    // ffmpeg scales every frame to the first one's size: with frames of several sizes, all go into the largest
    let fit = uneven(&frame_sizes(&video).await);
    let mut failures = Vec::new();
    for encoder in candidates {
        let quality = custom.filter(|_| picked.is_some()).unwrap_or(quality_args(encoder));
        let (before, after) = encoder_args(encoder, Some(quality), fit);
        let out = encode(s, job.id, &video, &tmp, (&before, &after)).await?;
        if out.status.success() {
            return replace_with_transcode(s, job.history_id, &video, &tmp, (&name, &login), encoder, quality).await;
        }
        failures.push(format!("{encoder}: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("failed")));
    }
    Err(JobError::Fatal(format!("Transcoding failed. {}", failures.join("; "))))
}

/// The encoder and its `quality` arguments are kept with the recording when its file is replaced.
async fn replace_with_transcode(
    s: &St,
    id: i64,
    video: &Path,
    tmp: &Path,
    (name, login): (&str, &str),
    encoder: &str,
    quality: &str,
) -> Result<(), JobError> {
    as_long(video, tmp, "The transcoded file").await?;
    as_large(video, tmp).await?;
    let (bytes, new) = (std::fs::metadata(video)?.len() as i64, std::fs::metadata(tmp)?.len() as i64);
    if new >= bytes {
        s.db.lock().unwrap().execute("UPDATE history SET transcoded = 1 WHERE id = ?1", [id])?;
        s.activity("transcoded", login, Some(id), format!("{name}: transcoding wouldn't make it smaller, kept the original"));
        return Ok(());
    }
    // the original's, noted afresh: one noted before may be missing or named the way it was then
    note_resolution(s, id, video).await?;
    swap_in(tmp, video).await?;
    s.db.lock().unwrap().execute(
        "UPDATE history SET transcoded = 1, bytes = ?2, original_bytes = ?3, transcode_encoder = ?4, transcode_args = ?5,
            original_resolution = resolution WHERE id = ?1",
        params![id, new, bytes, encoder, quality],
    )?;
    // a transcode may change the frame rate (`-fpsmax`) and writes a constant one
    note_resolution(s, id, video).await?;
    s.activity("transcoded", login, Some(id), format!("{name}: transcoded with {encoder} ({quality}), {} saved", size(bytes - new)));
    s.changed("history");
    Ok(())
}

/// Keeps the original when the file `tmp` that is to replace it isn't as long (within 2 s).
async fn as_long(video: &Path, tmp: &Path, what: &str) -> Result<(), JobError> {
    let (before, after) = (duration(video).await, duration(tmp).await);
    if before.zip(after).is_some_and(|(a, b)| (a - b).abs() <= 2.0) {
        return Ok(());
    }
    Err(JobError::Fatal(format!("{what} is {after:?} s long instead of {before:?} s; the original stays")))
}

/// Keeps the original when the transcoded file `tmp` has a smaller picture.
async fn as_large(video: &Path, tmp: &Path) -> Result<(), JobError> {
    match largest(&frame_sizes(video).await).zip(largest(&frame_sizes(tmp).await)) {
        Some(((w, h), (new_w, new_h))) if new_w * new_h < w * h => {
            Err(JobError::Fatal(format!("The transcoded file's picture is {new_w}×{new_h} instead of {w}×{h}; the original stays")))
        }
        _ => Ok(()),
    }
}

/// Puts the transcript (`<stem>.vtt`) into the MP4 as a subtitle track, so the file carries it wherever it
/// goes; a track of an earlier transcript is replaced, and without a transcript (it was removed) it goes.
pub async fn embed_subtitles(s: &St, job: &Job) -> Result<(), JobError> {
    let (video, ..) = saved_mp4(s, job.history_id)?;
    room_for_copies(&video, 1)?;
    let vtt = Some(video.with_extension("vtt")).filter(|vtt| vtt.exists());
    let tmp = Scratch(video.with_extension("subtitles.mp4"));
    // MP4 keeps text subtitles as mov_text (`-c:s` after `-c copy`: the last one wins); `-map 0` would also
    // take the chapters' data stream, which can't be copied into an MP4
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(&video);
    if let Some(vtt) = &vtt {
        ffmpeg.arg("-i").arg(vtt);
    }
    ffmpeg.args(["-map", "0:v?", "-map", "0:a?"]);
    if vtt.is_some() {
        ffmpeg.args(["-map", "1:s"]);
    }
    let out =
        ffmpeg.args(["-c", "copy", "-c:s", "mov_text"]).args(finalize::MP4_OUT).arg(&*tmp).kill_on_drop(true).logged().output().await?;
    if !out.status.success() {
        return Err(JobError::Fatal(format!("Embedding the subtitles failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    as_long(&video, &tmp, "The file with subtitles").await?;
    replace_video(s, job.history_id, &tmp, &video).await?;
    s.changed("history");
    Ok(())
}

/// `tmp` in `video`'s place once it is on the disk (`cut::swap_in`), off the runtime's threads: syncing a whole video
/// takes a while.
async fn swap_in(tmp: &Path, video: &Path) -> Result<(), JobError> {
    let (tmp, video) = (tmp.to_path_buf(), video.to_path_buf());
    Ok(tokio::task::spawn_blocking(move || crate::cut::swap_in(&tmp, &video)).await??)
}

/// Puts the rewritten file `tmp` in the place of the recording's `video`, and notes its size.
async fn replace_video(s: &St, id: i64, tmp: &Path, video: &Path) -> Result<(), JobError> {
    swap_in(tmp, video).await?;
    let bytes = std::fs::metadata(video)?.len() as i64;
    s.db.lock().unwrap().execute("UPDATE history SET bytes = ?2 WHERE id = ?1", params![id, bytes])?;
    Ok(())
}

/// Each packet of the picture after the one before by its own duration wherever they were further apart than one and a
/// half: the gap the old join left at every segment. The PTS keeps its distance from the DTS (B-frames).
const CLOSE_PICTURE: &str = "setts=dts='if(N,PREV_OUTDTS+if(gt(DTS-PREV_INDTS,1.5*DURATION),DURATION,DTS-PREV_INDTS),DTS)'\
    :pts='if(N,PREV_OUTDTS+if(gt(DTS-PREV_INDTS,1.5*DURATION),DURATION,DTS-PREV_INDTS),DTS)+PTS-DTS'";
/// The same for the sound, whose packets have no reordering.
const CLOSE_SOUND: &str = "setts=ts='if(N,PREV_OUTPTS+if(gt(PTS-PREV_INPTS,1.5*DURATION),DURATION,PTS-PREV_INPTS),PTS)'";

/// Repairs a recording joined with a gap in its timeline at every segment (`sound_gaps`), whose sound players run on
/// ahead of the picture. The picture's gaps are closed, every packet copied: the file gets the timeline a join gives
/// today, so chat, chapters and transcripts fit it again. The sound's gaps are closed the same way where that leaves it
/// as long as the picture. Else it is brought to the picture's length and encoded again: where the stream dropped frames,
/// closing takes their time out of the picture too, and the sound 0.1.9rc8's repair stretched to the gapped picture
/// (`sound_gaps = 2`) has no gaps left to close. One with less than half a second to close is left as it is, and so is one
/// without sound, or with one whose length can't be told (`sound_secs`).
pub async fn fix_sound(s: &St, job: &Job) -> Result<(), JobError> {
    let id = job.history_id;
    let (video, ..) = saved_mp4(s, id)?;
    let stretched: bool = s.db.lock().unwrap().query_row("SELECT sound_gaps = 2 FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    let unmark = || s.db.lock().unwrap().execute("UPDATE history SET sound_gaps = 0 WHERE id = ?1", [id]);
    let Some(before) = lengths(&video).await else {
        // a file that can be read is as it was made: another try would find the same
        duration(&video).await.ok_or_else(|| JobError::Fatal("The video's length can't be read".into()))?;
        info!("recording {id} has no sound to repair, or none that can be measured");
        unmark()?;
        return Ok(());
    };
    if stretched || before.picture - before.sound >= 0.5 {
        // the picture alone, and the whole file made from it
        room_for_copies(&video, 2)?;
        let picture = Scratch(video.with_extension("picture.mp4"));
        let closed = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
            .arg(&video)
            .args(["-map", "0:v", "-c", "copy", "-bsf:v", CLOSE_PICTURE])
            .args(finalize::MP4_OUT)
            .arg(&*picture)
            .kill_on_drop(true)
            .logged()
            .output()
            .await?;
        let failed = |out: &std::process::Output| {
            JobError::Fatal(format!("Repairing the sound failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
        };
        if !closed.status.success() {
            return Err(failed(&closed));
        }
        let length = duration(&picture).await.ok_or_else(|| JobError::Fatal("The video's length can't be read".into()))?;
        if before.picture - length >= 0.5 {
            let tmp = Scratch(video.with_extension("sound.mp4"));
            let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), picture.as_os_str().into(), "-i".into(), video.as_os_str().into()];
            args.extend(["-map", "0:v", "-map", "1:a", "-map", "1:s?", "-c", "copy"].map(Into::into));
            args.extend(["-map_metadata", "1", "-map_chapters", "1"].map(Into::into));
            if !stretched && (length - before.sound).abs() <= 0.1 {
                args.extend(["-bsf:a", CLOSE_SOUND].map(Into::into));
            } else {
                // played back to back, each sample a little nearer to or further from the last, until the sound ends where the
                // picture does (as 0.1.9rc8's stretch did, the other way)
                let sound = format!("asetpts=N/(SR*{:.9})/TB,aresample=async=2000:min_hard_comp=1:first_pts=0", before.sound / length);
                args.extend(["-af".into(), sound.into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
            }
            args.extend(finalize::MP4_OUT.map(Into::into));
            args.push(tmp.as_os_str().into());
            let out = with_progress(s, job.id, length, args).await?;
            if !out.status.success() {
                return Err(failed(&out));
            }
            repaired(&before, &tmp).await?;
            replace_video(s, id, &tmp, &video).await?;
        }
    }
    unmark()?;
    s.changed("history");
    Ok(())
}

/// A file's picture (seconds and frames) and sound, as the repair compares them.
struct Lengths {
    picture: f64,
    frames: u64,
    /// By its frames (`sound_secs`): how long players play it.
    sound: f64,
}

async fn lengths(video: &Path) -> Option<Lengths> {
    let picture = duration(video).await?;
    let frames = probe(video, "stream=nb_frames").await?.parse().ok()?;
    let sound = ffprobe(video, &["-select_streams", "a:0", "-show_entries", "stream=codec_name,profile,sample_rate,nb_frames"]).await?;
    Some(Lengths { picture, frames, sound: sound_secs(&sound)? })
}

/// Keeps the original unless the repaired file `tmp` has every frame, its sound ends where its picture does, and it got
/// shorter by what gaps of some ten milliseconds every six seconds come to (under one percent).
async fn repaired(before: &Lengths, tmp: &Path) -> Result<(), JobError> {
    let after = lengths(tmp).await.ok_or_else(|| JobError::Fatal("The repaired file's length can't be read".into()))?;
    let keep = |why: String| Err(JobError::Fatal(format!("{why}; the original stays")));
    if after.frames != before.frames {
        return keep(format!("The repaired file has {} frames instead of {}", after.frames, before.frames));
    }
    if (after.picture - after.sound).abs() > 0.1 {
        return keep("The repaired sound isn't as long as the picture".into());
    }
    if after.picture > before.picture || before.picture - after.picture > before.picture / 100.0 + 1.0 {
        return keep(format!("The repaired file is {:.1} s long instead of {:.1} s", after.picture, before.picture));
    }
    Ok(())
}

/// The sound's length by its frames, from ffprobe's `codec_name,profile,sample_rate,nb_frames`: a player plays them one
/// after another whatever their timestamps say. AAC LC only, whose frames are 1024 samples each.
fn sound_secs(probed: &str) -> Option<f64> {
    match probed.trim().split(',').collect::<Vec<_>>()[..] {
        ["aac", "LC", rate, frames] => Some(frames.parse::<f64>().ok()? * 1024.0 / rate.parse::<f64>().ok()?),
        _ => None,
    }
}

/// Whether the recording's Twitch VOD can replace its file: not when it went on after its channel came back (two
/// streams), or its rules paused it (the VOD has what they left out).
pub fn redownloadable(db: &rusqlite::Connection, login: &str, id: i64) -> rusqlite::Result<bool> {
    let differs: bool =
        db.query_row("SELECT EXISTS(SELECT 1 FROM gaps WHERE history_id = ?1 AND cause IN ('offline', 'paused'))", [id], |r| r.get(0))?;
    Ok(crate::Platform::of(login) == crate::Platform::Twitch && !differs)
}

/// Whether a `history` row is left to transcode, an SQL condition: not transcoded yet, and without a transcode that failed,
/// which waits for Retry under Activity, rather than encoding every night to fail the same way.
pub const LEFT_TO_TRANSCODE: &str = "transcoded = 0 AND NOT EXISTS(SELECT 1 FROM jobs
     WHERE history_id = history.id AND kind IN ('transcode', 'transcode_now') AND state = 'failed')";

fn awaits_transcode(db: &rusqlite::Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(&format!("SELECT {LEFT_TO_TRANSCODE} FROM history WHERE id = ?1"), [id], |r| r.get(0))
}

/// Reads every packet of the file: a cut-off or corrupted file makes ffmpeg report errors.
pub async fn verify(s: &St, job: &Job) -> Result<(), JobError> {
    let (video, name, login) = saved_mp4(s, job.history_id)?;
    // ffmpeg's error would read as damage
    if !video.exists() {
        return Err(JobError::Retry(format!("{} isn't there", video.display())));
    }
    note_resolution(s, job.history_id, &video).await?;
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-v", "error", "-i"])
        .arg(&video)
        .args(["-map", "0", "-c", "copy", "-f", "null", "-"])
        .kill_on_drop(true)
        .logged()
        .output()
        .await?;
    let errors = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let damaged = (!out.status.success() || !errors.is_empty()).then(|| errors.lines().take(20).collect::<Vec<_>>().join("\n"));
    let was_damaged: bool = {
        let db = s.db.lock().unwrap();
        let before = db.query_row("SELECT damaged IS NOT NULL FROM history WHERE id = ?1", [job.history_id], |r| r.get(0))?;
        db.execute("UPDATE history SET checked_at = ?2, damaged = ?3 WHERE id = ?1", params![job.history_id, now(), damaged])?;
        before
    };
    // "right after recording": once the new file checked out fine
    let transcode_now =
        s.setting("transcode_when").as_deref() == Some("after") && !options(s, &login).codec.is_empty() && automatic(s, &login);
    let awaits = || awaits_transcode(&s.db.lock().unwrap(), job.history_id);
    if damaged.is_none() && transcode_now && awaits()? {
        crate::jobs::enqueue(s, "transcode", job.history_id)?;
    }
    if damaged.is_some() && !was_damaged {
        // the page offers what `redownload` can do
        let text = if redownloadable(&s.db.lock().unwrap(), &login, job.history_id)? {
            format!("{name}: the file is damaged. Its page offers to download it again from the VOD.")
        } else {
            format!("{name}: the file is damaged.")
        };
        s.activity("damaged", &login, Some(job.history_id), text);
    }
    s.changed("history");
    Ok(())
}

/// Why a download can't replace the original, if it can't: it is shorter (streamlink skips VOD segments it can't
/// fetch and still succeeds). It may be longer than an original with holes, or one too broken to read. An original can
/// be longer than what was `recorded`: each gap filled from the VOD before v0.1.10 plays up to 10 s twice.
fn too_short(original: Option<f64>, recorded: f64, download: Option<f64>) -> Option<String> {
    let Some(got) = download else { return Some("The download's length can't be read; the original stays".into()) };
    let secs = original?.min(recorded);
    (got < secs - 2.0).then(|| format!("The download is {got:.0} s long instead of {secs:.0} s; the original stays"))
}

/// Downloads the recorded stretch of the stream again from its VOD and replaces the (damaged) file.
pub async fn redownload(s: &St, job: &Job) -> Result<(), JobError> {
    let id = job.history_id;
    let (video, name, login) = saved_mp4(s, id)?;
    let (quality, user_id, stream_id, started_at, ended_at, recorded): (String, Option<String>, Option<String>, i64, i64, i64) =
        s.db.lock().unwrap().query_row(
            concat!(
                "SELECT COALESCE(quality, 'best'), user_id, stream_id, started_at, COALESCE(ended_at, started_at), ",
                video_secs!(),
                " FROM history WHERE id = ?1"
            ),
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
    let (Some(user_id), Some(stream_id)) = (user_id, stream_id) else {
        return Err(JobError::Fatal("The stream of this recording is unknown".into()));
    };
    if crate::Platform::of(&login) != crate::Platform::Twitch {
        return Err(JobError::Fatal("Only Twitch recordings can be downloaded again".into()));
    }
    // the stream id is the last one's: an earlier stream's footage isn't in its VOD, and the VOD would bring back
    // what the rules paused
    if !redownloadable(&s.db.lock().unwrap(), &login, id)? {
        return Err(JobError::Fatal(
            "The VOD doesn't match this recording: it holds more than one stream, or its rules paused part of it".into(),
        ));
    }
    let Some(vod) = twitch::archive_video(s, &user_id, &stream_id).await.map_err(JobError::Retry)? else {
        return Err(JobError::Fatal("Twitch no longer has a VOD of this stream".into()));
    };
    let vod_start = vod.created_at.parse::<jiff::Timestamp>()?.as_second();
    // A recording whose missed start was filled in may be dated from its stream's start, some seconds before the VOD
    // begins. A VOD that begins much later lacks what was recorded.
    let from = started_at.max(vod_start);
    if from - started_at > 30 {
        return Err(JobError::Fatal("The VOD begins later than this recording".into()));
    }
    // no retry: a stream goes on for longer than the job's few attempts
    if finalize::still_on(s, &login, &stream_id).await.map_err(JobError::Retry)? {
        return Err(JobError::Fatal("This stream is still live. Its VOD can be downloaded once it has ended.".into()));
    }
    let dir = Scratch(video.with_extension("redownload"));
    let range = Some((from - vod_start, ended_at - from));
    let target = format!("twitch.tv/videos/{}", vod.id);
    let mut fetched = finalize::fetch_stream(s, &target, &quality, &dir, range, capture::full, |_| {}).await;
    // one join at a time, as in `finalize::join`: two at once would both count the same room
    let turn = s.joining.lock().await;
    if fetched.is_ok() && finalize::no_room_for_mp4(s, &dir).await {
        fetched = Err(finalize::DISK_FULL.into());
    }
    if let Err(why) = fetched {
        finalize::remove_parts(&dir).await;
        // no retry on a full disk: each would fetch all of it again, down to where no capture may start
        return Err(if why == finalize::DISK_FULL { JobError::Fatal(why) } else { JobError::Retry(why) });
    }
    let segments = finalize::read_segments(vec![(dir.to_path_buf(), from, true)]).await.map_err(|e| JobError::Retry(e.to_string()))?;
    let list = dir.join("concat.txt");
    std::fs::write(&list, capture::concat_list(&segments))?;
    // the VOD runs unbroken from there, so chapters need no mapping into video time
    let meta = {
        let db = s.db.lock().unwrap();
        finalize::history_chapters(&db, id, from, ended_at).and_then(|c| finalize::file_metadata(&db, id, &c))?
    };
    let meta_file = dir.join("meta.ffmeta");
    std::fs::write(&meta_file, meta)?;
    let tmp = Scratch(video.with_extension("redownload.mp4"));
    let total: f64 = segments.iter().map(|seg| seg.duration).sum();
    let out = finalize::convert(
        s,
        id,
        crate::Step::Joining,
        capture::CONCAT_INPUT
            .map(std::ffi::OsString::from)
            .into_iter()
            .chain([list.into_os_string(), "-i".into(), meta_file.into_os_string()])
            .chain(["-map_metadata", "1", "-map_chapters", "1"].map(std::ffi::OsString::from))
            .collect(),
        &tmp,
        total as i64,
    )
    .await?;
    finalize::remove_parts(&dir).await;
    drop(turn);
    if !out.status.success() {
        return Err(JobError::Fatal(format!("Joining the VOD download failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let (before, after) = (duration(&video).await, duration(&tmp).await);
    // the VOD can't have the seconds before it began
    let before_vod = (from - started_at) as f64;
    if let Some(why) = too_short(before.map(|secs| secs - before_vod), recorded as f64 - before_vod, after) {
        return Err(JobError::Fatal(why));
    }
    swap_in(&tmp, &video).await?;
    let bytes = std::fs::metadata(&video)?.len() as i64;
    // the recording may have run on past the VOD's end, while its platform still listed the stream
    let vod_secs = twitch::secs(&vod.duration);
    let until = if vod_secs == 0 { ended_at } else { ended_at.min(vod_start + vod_secs) };
    let shifted = {
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        downloaded(&tx, id, bytes)?;
        let shifted = finalize::keeping_places(&tx, id, || fill_gaps(&tx, id, from, until))?;
        tx.commit()?;
        shifted
    };
    note_resolution(s, id, &video).await?;
    s.activity("redownloaded", &login, Some(id), format!("{name}: downloaded again from the VOD"));
    s.changed("history");
    crate::jobs::enqueue(s, "previews", id)?;
    subtitles_again(s, id, &video, shifted)
}

/// Subtitles for a file downloaded again, which has no track of them. The `.vtt` gets the times the transcript has now, also
/// when nothing moved this time: Tapedeck may have stopped after an earlier attempt moved the transcript, before it got
/// here. Where the gaps it now has `shifted` them, what those were missing is transcribed if that can be done: a new
/// transcript queues the subtitles itself.
fn subtitles_again(s: &St, id: i64, video: &Path, shifted: bool) -> Result<(), JobError> {
    let vtt = video.with_extension("vtt");
    if !vtt.exists() {
        return Ok(());
    }
    let lines = {
        let db = s.db.lock().unwrap();
        // those of a transcription that failed halfway aren't what the file was written from
        if crate::cut::transcribed(&db, id)? { crate::transcribe::segments(&db, id)? } else { Vec::new() }
    };
    if !lines.is_empty() {
        std::fs::write(vtt, crate::transcribe::vtt(&lines))?;
    }
    let engine_on = matches!(s.setting("ai_engine").as_deref(), Some("cloud" | "local"));
    crate::jobs::enqueue(s, if shifted && engine_on { "transcribe" } else { "subtitles" }, id)?;
    Ok(())
}

/// The recording's file is now the VOD's download: checked, and neither transcoded nor with previews yet.
fn downloaded(db: &rusqlite::Connection, id: i64, bytes: i64) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE history SET bytes = ?2, damaged = NULL, checked_at = ?3, transcoded = 0, previews = 0,
            transcode_encoder = NULL, transcode_args = NULL, original_bytes = NULL, original_resolution = NULL, sound_gaps = 0
         WHERE id = ?1",
        params![id, bytes, now()],
    )
}

/// Marks the gaps a VOD download from `from` to `until` has the footage of as filled, up to there, and dates the recording
/// from `from`; says whether that moved anything in the video, after which an unfinished transcription starts over. An
/// unfilled missed start ends where the recording began and stays before the video.
fn fill_gaps(db: &rusqlite::Connection, id: i64, from: i64, until: i64) -> rusqlite::Result<bool> {
    db.execute(
        "INSERT INTO gaps(history_id, from_at, to_at, cause) SELECT history_id, ?2, to_at, cause FROM gaps
         WHERE history_id = ?1 AND filled = 0 AND from_at < ?2 AND to_at > ?2",
        params![id, until],
    )?;
    let filled = db.execute(
        "UPDATE gaps SET filled = 1, to_at = MIN(to_at, ?3) WHERE history_id = ?1 AND filled = 0 AND to_at > ?2 AND from_at < ?3",
        params![id, from, until],
    )?;
    let moved = db.execute("UPDATE history SET started_at = ?2 WHERE id = ?1 AND started_at < ?2", params![id, from])?;
    let shifted = filled + moved > 0;
    if shifted {
        db.execute("UPDATE jobs SET progress = 0 WHERE history_id = ?1 AND kind = 'transcribe' AND state != 'done'", [id])?;
    }
    Ok(shifted)
}

pub fn transcode_hours(s: &St) -> (u32, u32) {
    s.setting("transcode_hours").and_then(|h| serde_json::from_str(&h).ok()).unwrap_or(NIGHT)
}

/// Whether queued transcodes may start now: in the set hours, or any time when they run right after recording.
pub fn transcode_window_open(s: &St) -> bool {
    s.setting("transcode_when").as_deref() == Some("after")
        || crate::channels::in_hours(crate::local(crate::now()).hour() as u32, transcode_hours(s))
}

#[cfg(test)]
mod tests {
    use super::{Encoding, check_args, encoders};

    #[test]
    fn counts_the_sound_by_its_frames() {
        assert_eq!(super::sound_secs("aac,LC,48000,3750\n"), Some(80.0));
        assert_eq!(super::sound_secs("aac,HE-AAC,48000,3750"), None); // frames of another length
        assert_eq!(super::sound_secs("opus,N/A,48000,4000"), None);
        assert_eq!(super::sound_secs("aac,LC,48000,N/A"), None);
    }

    #[test]
    fn takes_only_quality_options() {
        for encoder in ["av1_nvenc", "hevc_qsv", "av1_qsv", "hevc_vaapi", "libsvtav1", "libx265"] {
            assert_eq!(check_args(super::quality_args(encoder)), Ok(()), "{encoder}");
        }
        assert_eq!(check_args("-crf 20 -qp -1 -b:v 6M"), Ok(()));
        for rate in ["30", "30000/1001", "ntsc"] {
            assert_eq!(check_args(&format!("-crf 20 -fpsmax {rate}")), Ok(()), "{rate}");
        }
        assert_eq!(check_args("-f mp4 /config/x"), Err("-f isn't a quality option ffmpeg takes here".into()));
        assert_eq!(check_args("-crf 20 -y"), Err("-y isn't a quality option ffmpeg takes here".into()));
        assert_eq!(check_args("-crf 20 -vstats_file x"), Err("-vstats_file isn't a quality option ffmpeg takes here".into()));
        assert_eq!(check_args("-crf 20 out.mp4"), Err("out.mp4 isn't a quality option ffmpeg takes here".into()));
        for wrong in [
            "-preset",
            "-preset ../x",
            "-preset a\\b",
            "-preset -f",
            "-preset a\0b",
            "-preset 1/",
            "-preset /1",
            "-preset 1/2/3",
            "-preset a/b",
        ] {
            assert_eq!(check_args(wrong), Err("-preset needs one value, without / or \\".into()), "{wrong}");
        }
    }
    use crate::{
        St,
        jobs::{Job, JobError},
        now, one, saved,
    };
    use rusqlite::params;
    use std::path::{Path, PathBuf};

    fn job(kind: &str) -> Job {
        Job { id: 1, kind: kind.into(), history_id: 1, progress: 0, arg: None }
    }

    fn fatal(result: Result<(), JobError>) -> String {
        match result {
            Err(JobError::Fatal(e)) => e,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn checks_and_transcodes_only_saved_mp4s() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'chan', 0, 'failed', 'a.mp4')");
        for result in [super::verify(&s, &job("verify")).await, super::transcode(&s, &job("transcode")).await] {
            assert_eq!(fatal(result), "Not a saved MP4 recording (anymore)");
        }
    }

    #[test]
    fn takes_how_to_transcode_from_the_channel_then_its_service_then_settings() {
        let s = crate::test_state();
        for (key, value) in
            [("transcode_codec", "av1"), ("transcode_encoder", "av1_nvenc"), ("transcode_args", "-cq 28"), ("transcode_same", "true")]
        {
            s.set_setting(key, value).unwrap();
        }
        use super::Level::{Channel, Settings};
        let options = |login: &str| super::options(&s, login);
        let settings =
            super::Options { codec: "av1".into(), encoder: "av1_nvenc".into(), args: "-cq 28".into(), same: true, same_from: Settings };
        assert_eq!(options("vexa"), settings);
        s.set_setting("rules_twitch", r#"{"transcode_codec":"hevc","transcode_encoder":"libx265"}"#).unwrap();
        // the channel's "": the encoder's own arguments, whatever the levels above say
        crate::seed(&s, r#"INSERT INTO channel_rules(login, rules) VALUES ('vexa', '{"transcode_args":"","transcode_same":false}')"#);
        let hevc = super::Options { codec: "hevc".into(), encoder: "libx265".into(), args: String::new(), same: false, same_from: Channel };
        assert_eq!(options("vexa"), hevc);
        // Settings' arguments are for its av1_nvenc: the service's libx265 goes with its own
        let service = super::Options { same: true, same_from: Settings, ..hevc };
        assert_eq!((options("moss"), super::service_options(&s, crate::Platform::Twitch)), (service.clone(), service));
        assert_eq!(options("kick:moss"), settings);
    }

    #[test]
    fn arguments_go_with_the_encoder_they_were_written_for() {
        use super::Level::{Channel, Service, Settings};
        use crate::channels::Rules;
        let level = |codec: Option<&str>, encoder: Option<&str>, args: Option<&str>| Rules {
            transcode_codec: codec.map(String::from),
            transcode_encoder: encoder.map(String::from),
            transcode_args: args.map(String::from),
            ..Default::default()
        };
        let settings = (Settings, level(Some("hevc"), Some("hevc_nvenc"), Some("-cq 24")));
        let service = (Service, level(Some("hevc"), Some("libx265"), Some("-crf 30")));
        let resolve = |channel: Rules, service: &(super::Level, Rules)| {
            let o = super::resolve(&[(Channel, channel), service.clone(), settings.clone()]);
            (o.codec, o.encoder, o.args)
        };
        let used = |codec: &str, encoder: &str, args: &str| (codec.to_string(), encoder.to_string(), args.to_string());
        // the channel's encoder over the service's arguments: that encoder's own
        assert_eq!(resolve(level(Some("hevc"), Some("hevc_qsv"), None), &service), used("hevc", "hevc_qsv", ""));
        // the channel's arguments with the encoder it takes from its service
        assert_eq!(resolve(level(None, None, Some("-crf 20")), &service), used("hevc", "libx265", "-crf 20"));
        assert_eq!(resolve(Rules::default(), &service), used("hevc", "libx265", "-crf 30"));
        // a codec of its own picks its encoder too: the first that works, without the arguments above
        assert_eq!(resolve(level(Some("av1"), None, None), &service), used("av1", "", ""));
        assert_eq!(resolve(Rules::default(), &(Service, Rules::default())), used("hevc", "hevc_nvenc", "-cq 24"));
    }

    #[tokio::test]
    async fn a_scheduled_transcode_leaves_a_transcoded_recording_alone() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status, file, transcoded) VALUES (1, 'chan', 0, 'done', 'a.mp4', 1)");
        // even with the setting that re-encodes videos already in the codec
        for (key, value) in [("transcode_codec", "hevc"), ("transcode_same", "true")] {
            s.set_setting(key, value).unwrap();
        }
        super::transcode(&s, &job("transcode")).await.unwrap();
    }

    /// Helix answering with the VODs `x` (of stream `s1`) and `9` (of `s2`, with a broken date); the channel `live` is on
    /// with `s1`.
    async fn helix() -> St {
        let videos = serde_json::json!({"data": [
            {"id": "x", "stream_id": "s1", "created_at": "2026-10-30T20:00:00Z"},
            {"id": "9", "stream_id": "s2", "created_at": "yesterday"}
        ]});
        let live = crate::twitch::StreamInfo { id: "s1".into(), user_login: "live".into(), ..Default::default() };
        let live = serde_json::json!({ "data": [live] });
        let app = axum::Router::new()
            .route("/helix/videos", axum::routing::get(move || async move { axum::Json(videos) }))
            .route("/helix/streams", axum::routing::get(move || async move { axum::Json(live) }));
        let s = crate::mock_state(&crate::test_serve(app).await);
        for (key, value) in [("client_id", "c"), ("twitch_user_token", "t"), ("twitch_user_expires", "99999999999")] {
            s.set_setting(key, value).unwrap();
        }
        s
    }

    fn redownloadable(s: &St, login: &str, user_id: Option<&str>, stream_id: &str, file: &Path) {
        let db = s.db.lock().unwrap();
        db.execute("DELETE FROM history", []).unwrap();
        db.execute(
            "INSERT INTO history(id, login, started_at, ended_at, status, file, user_id, stream_id) VALUES (1, ?1, ?2, ?3, 'done', ?4, ?5, ?6)",
            params![login, now() - 3600, now(), file.to_string_lossy(), user_id, stream_id],
        )
        .unwrap();
    }

    #[tokio::test]
    async fn downloads_again_only_from_a_twitch_vod() {
        let s = helix().await;
        let video = Path::new("rec.mp4");
        redownloadable(&s, "chan", None, "s1", video);
        assert_eq!(fatal(super::redownload(&s, &job("redownload")).await), "The stream of this recording is unknown");
        redownloadable(&s, "yt:UC1", Some("u"), "s1", video);
        assert!(fatal(super::redownload(&s, &job("redownload")).await).starts_with("Only Twitch"));
        redownloadable(&s, "chan", Some("u"), "s3", video);
        assert_eq!(fatal(super::redownload(&s, &job("redownload")).await), "Twitch no longer has a VOD of this stream");
        // a channel back within the resume wait: two streams in one recording
        crate::seed(&s, "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 10, 20, 'offline')");
        assert!(fatal(super::redownload(&s, &job("redownload")).await).starts_with("The VOD doesn't match this recording"));
        // a stretch its rules paused for: the VOD would bring it back
        crate::seed(&s, "UPDATE gaps SET cause = 'paused'");
        assert!(fatal(super::redownload(&s, &job("redownload")).await).starts_with("The VOD doesn't match this recording"));
        crate::seed(&s, "DELETE FROM gaps");
        redownloadable(&s, "chan", Some("u"), "s2", video);
        fatal(super::redownload(&s, &job("redownload")).await); // the VOD's date doesn't parse
        // what a VOD that begins this much later has isn't what was recorded
        redownloadable(&s, "chan", Some("u"), "s1", video);
        crate::seed(&s, "UPDATE history SET started_at = unixepoch('2026-10-30T20:00:00Z') - 31");
        assert_eq!(fatal(super::redownload(&s, &job("redownload")).await), "The VOD begins later than this recording");
        // stopped while its stream goes on: what streamlink would fetch isn't what was recorded
        redownloadable(&s, "live", Some("u"), "s1", video);
        assert!(fatal(super::redownload(&s, &job("redownload")).await).starts_with("This stream is still live"));
    }

    #[test]
    fn a_vod_download_fills_the_gaps_inside_it() {
        let db = crate::db::test_db();
        db.execute_batch(
            r#"INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'chan', 100, 1030, 'done');
             INSERT INTO gaps(id, history_id, from_at, to_at, cause, filled)
                VALUES (1, 1, 40, 100, 'head', 0), (2, 1, 300, 400, 'interrupted', 0), (3, 1, 980, 1030, 'interrupted', 0);
             INSERT INTO clips(history_id, start, end, file, created_at) VALUES (1, 100, 130, 'a.mp4', 0), (1, 500, 530, 'b.mp4', 0);
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 3000, 'hi'), (1, 500250, 503000, 'boss');
             UPDATE history SET summary = '{"summary":"","moments":[{"at":0,"text":"hi"},{"at":500,"text":"boss"}]}';
             INSERT INTO jobs(kind, history_id, state, progress, created_at, updated_at) VALUES ('transcribe', 1, 'queued', 3, 0, 0);"#,
        )
        .unwrap();
        assert!(crate::finalize::keeping_places(&db, 1, || super::fill_gaps(&db, 1, 100, 1000)).unwrap());
        let filled = |id: i64| db.query_row("SELECT filled FROM gaps WHERE id = ?1", [id], |r| r.get::<_, bool>(0)).unwrap();
        assert!(!filled(1) && filled(2));
        // the VOD ends at 1000, before the recording does: what lies after that is still missing
        let last = "SELECT group_concat(from_at || '-' || to_at || ':' || filled ORDER BY from_at) FROM gaps WHERE from_at > 400";
        assert_eq!(db.query_row(last, [], |r| r.get::<_, String>(0)).unwrap(), "980-1000:1,1000-1030:0");
        // a transcription that waited to go on would go on in the old video's times
        assert_eq!(db.query_row("SELECT progress FROM jobs", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(!super::fill_gaps(&db, 1, 100, 1000).unwrap()); // nothing left to fill
        // a clip after the gap goes on at the moment it was cut from, as long as its file
        let clips = || db.query_row("SELECT group_concat(start || '-' || end) FROM clips", [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(clips(), "100.0-130.0,600.0-630.0");
        // and so do the summary's moments and what was said
        let moments = "SELECT group_concat(value ->> '$.at') FROM history, json_each(summary, '$.moments')";
        let lines = "SELECT group_concat(start_ms || '-' || end_ms) FROM transcript_segments";
        let said = || [moments, lines].map(|sql| db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap());
        assert_eq!(said(), ["0,600", "0-3000,600250-603000"]);
        // the VOD begins 4 s after the recording did: it is dated from there, and who watches it stays at the same moment
        db.execute(
            "INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 2, 0), ('viewer', 1, 500, 0)",
            [],
        )
        .unwrap();
        assert!(crate::finalize::keeping_places(&db, 1, || super::fill_gaps(&db, 1, 104, 1000)).unwrap());
        let now = "SELECT started_at || ' ' || (SELECT group_concat(position) FROM watch_progress) FROM history";
        assert_eq!(db.query_row(now, [], |r| r.get::<_, String>(0)).unwrap(), "104 0.0,496.0");
        assert_eq!(clips(), "96.0-126.0,596.0-626.0");
        assert_eq!(said(), ["0,596", "0-0,596250-599000"]);
    }

    #[test]
    fn a_vod_download_gets_subtitles_that_fit_it() {
        let s = crate::test_state();
        let dir = crate::test_dir("subtitles-again");
        let (video, vtt) = (dir.join("rec.mp4"), dir.join("rec.vtt"));
        std::fs::write(&vtt, "old").unwrap();
        crate::seed(&s, "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 600000, 603000, 'boss')");
        // nothing moved this time: Tapedeck may have stopped after an earlier attempt moved the transcript, before it wrote
        // the file. There is no engine to transcribe it again with
        super::subtitles_again(&s, 1, &video, false).unwrap();
        assert!(std::fs::read_to_string(&vtt).unwrap().contains("00:10:00.000 --> 00:10:03.000\nboss"));
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind) FROM jobs"), "subtitles");
    }

    #[test]
    fn a_vod_download_forgets_the_transcode() {
        let db = crate::db::test_db();
        db.execute_batch(
            "INSERT INTO history(id, login, started_at, status, bytes, transcoded, transcode_encoder, transcode_args, original_bytes,
                original_resolution, resolution) VALUES (1, 'chan', 0, 'done', 400, 1, 'libx265', '-crf 26', 1000, '1080p60', '1080p30');",
        )
        .unwrap();
        super::downloaded(&db, 1, 900).unwrap();
        let left: (i64, bool, bool) = db
            .query_row(
                "SELECT bytes, transcoded, COALESCE(transcode_encoder, transcode_args, original_bytes, original_resolution) IS NULL
                 FROM history",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(left, (900, false, true));
    }

    #[test]
    fn replaces_the_original_only_with_a_download_as_long() {
        use super::too_short;
        for (original, download) in [(Some(3600.0), 3599.0), (Some(3000.0), 3600.0), (None, 10.0)] {
            assert_eq!(too_short(original, 3600.0, Some(download)), None);
        }
        assert_eq!(too_short(Some(3600.0), 3600.0, None).unwrap(), "The download's length can't be read; the original stays");
        // three gaps filled in, each with a few seconds that play twice
        assert_eq!(too_short(Some(216.0), 190.0, Some(192.0)), None);
        assert_eq!(too_short(Some(216.0), 190.0, Some(180.3)).unwrap(), "The download is 180 s long instead of 190 s; the original stays");
    }

    /// Runs streamlink, which has no plugin for the VOD address `twitch.tv/videos/x`, and says so.
    #[tokio::test]
    #[ignore]
    async fn retries_a_failed_vod_download() {
        let s = helix().await;
        let dir = crate::test_dir("redownload");
        redownloadable(&s, "chan", Some("u"), "s1", &dir.join("rec.mp4"));
        let result = super::redownload(&s, &job("redownload")).await;
        assert!(matches!(&result, Err(JobError::Retry(e)) if e.starts_with("The VOD download failed: ")), "{result:?}");
        assert!(!dir.join("rec.redownload").exists());
    }

    /// A 3 s test video encoded with these libx264 settings.
    fn video(dir: &Path, name: &str, quality: &[&str]) -> PathBuf {
        crate::test_video(3, dir, &[quality, &[name]].concat());
        dir.join(name)
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn flags_a_damaged_file_once() {
        let s = crate::test_state();
        let dir = crate::test_path("verify");
        let rec = video(&dir, "rec.mp4", &[]);
        saved(&s, 1, "chan", 0, &rec);
        // set to transcode right after recording: once it checked out fine, unless it was transcoded already
        for (key, value) in [("transcode_codec", "hevc"), ("transcode_when", "after")] {
            s.set_setting(key, value).unwrap();
        }
        super::verify(&s, &job("verify")).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind) FROM jobs"), "transcode");
        crate::seed(&s, "DELETE FROM jobs; UPDATE history SET transcoded = 1");
        super::verify(&s, &job("verify")).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        assert!(one::<Option<i64>>(&s, "SELECT checked_at FROM history").is_some());
        assert!(one::<Option<String>>(&s, "SELECT damaged FROM history").is_none());
        assert_eq!(one::<String>(&s, "SELECT resolution FROM history"), "180p30");

        let bytes = std::fs::read(&rec).unwrap();
        std::fs::write(&rec, &bytes[..bytes.len() / 2]).unwrap(); // cut off, index and all
        super::verify(&s, &job("verify")).await.unwrap();
        super::verify(&s, &job("verify")).await.unwrap();
        assert!(one::<Option<String>>(&s, "SELECT damaged FROM history").is_some());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity WHERE kind = 'damaged'"), 1);
    }

    // the button and the schedule both asked for it, and the button's turn came second
    #[tokio::test]
    async fn a_transcoded_recording_isnt_encoded_once_more() {
        let s = crate::test_state();
        s.set_setting("transcode_codec", "hevc").unwrap();
        saved(&s, 1, "chan", 0, Path::new("no-such-file.mp4"));
        for done in ["transcoded = 1, transcode_encoder = 'libx265'", "transcoded = 1, transcode_encoder = NULL"] {
            crate::seed(&s, &format!("UPDATE history SET {done}"));
            super::transcode(&s, &job("transcode")).await.unwrap();
            // by hand also when an earlier one kept the original, as it wasn't smaller
            let kept = done.ends_with("NULL");
            assert_eq!(super::transcode(&s, &job("transcode_now")).await.is_err(), kept, "{done}");
        }
    }

    /// A recording joined as before 0.1.9rc8: each 2 s segment after the one before by its longest stream.
    fn joined_the_old_way(dir: &Path, name: &str) -> PathBuf {
        let parts = dir.join(format!("{name}.parts"));
        crate::test_video(60, &parts, &["-f", "segment", "-segment_time", "2", "-segment_format", "mpegts", "seg%03d.ts"]);
        let mut segments: Vec<String> =
            std::fs::read_dir(&parts).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        segments.sort();
        std::fs::write(parts.join("list.txt"), segments.iter().map(|name| format!("file '{name}'\n")).collect::<String>()).unwrap();
        let rec = dir.join(format!("{name}.mp4"));
        let joined = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "concat", "-safe", "0", "-i", "list.txt", "-c", "copy"])
            .arg(&rec)
            .current_dir(&parts)
            .status();
        assert!(joined.unwrap().success());
        rec
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn closes_the_gaps_the_old_join_left() {
        let s = crate::test_state();
        let dir = crate::test_path("fix-sound");
        let rec = joined_the_old_way(&dir, "rec");
        saved(&s, 1, "chan", 0, &rec);
        crate::seed(&s, "UPDATE history SET sound_gaps = 1");
        let before = super::lengths(&rec).await.unwrap();
        assert!(before.picture - before.sound >= 0.5, "{} s of picture, {} s of sound", before.picture, before.sound);

        super::fix_sound(&s, &job("fix_sound")).await.unwrap();
        let after = super::lengths(&rec).await.unwrap();
        assert_eq!(after.frames, before.frames);
        assert!((after.picture - after.sound).abs() < 0.1, "{} s of picture, {} s of sound", after.picture, after.sound);
        // the sound copied with its gaps closed: as long as players played it before
        assert!((after.sound - before.sound).abs() < 0.001);
        let gaps = crate::recorder::pipeline_test::audio_gaps(&rec);
        assert!(gaps.is_empty(), "gaps in the sound at (time, length) {gaps:?}");
        assert_eq!(one::<i64>(&s, "SELECT sound_gaps FROM history"), 0);
        assert_eq!(one::<i64>(&s, "SELECT bytes FROM history"), std::fs::metadata(&rec).unwrap().len() as i64);

        // nothing left to repair: the file stays as it is
        let modified = std::fs::metadata(&rec).unwrap().modified().unwrap();
        super::fix_sound(&s, &job("fix_sound")).await.unwrap();
        assert_eq!(std::fs::metadata(&rec).unwrap().modified().unwrap(), modified);
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn a_recording_whose_sound_cant_be_measured_isnt_offered_for_repair_again() {
        let s = crate::test_state();
        let dir = crate::test_dir("fix-no-sound");
        let marked = || one::<i64>(&s, "SELECT sound_gaps FROM history");
        saved(&s, 1, "chan", 0, &dir.join("rec.mp4"));
        for codec in [&["-an"][..], &["-c:a", "libopus"]] {
            crate::seed(&s, "UPDATE history SET sound_gaps = 1");
            video(&dir, "rec.mp4", codec);
            super::fix_sound(&s, &job("fix_sound")).await.unwrap();
            assert_eq!(marked(), 0, "{codec:?}");
        }
        // one that can't be read may be a disk that is away
        crate::seed(&s, "UPDATE history SET sound_gaps = 1");
        std::fs::remove_file(dir.join("rec.mp4")).unwrap();
        assert!(super::fix_sound(&s, &job("fix_sound")).await.is_err());
        assert_eq!(marked(), 1);
    }

    /// Runs ffmpeg: what 0.1.9rc8's repair did, the sound stretched to the gapped picture's length.
    #[tokio::test]
    #[ignore]
    async fn brings_back_the_sound_0_1_9rc8_stretched() {
        let s = crate::test_state();
        let dir = crate::test_path("fix-stretched");
        let gapped = joined_the_old_way(&dir, "gapped");
        let rec = dir.join("rec.mp4");
        let stretched = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&gapped)
            .args(["-c:v", "copy", "-af", "aresample=async=2000:min_hard_comp=1:first_pts=0", "-c:a", "aac"])
            .arg(&rec)
            .status();
        assert!(stretched.unwrap().success());
        saved(&s, 1, "chan", 0, &rec);
        crate::seed(&s, "UPDATE history SET sound_gaps = 2");
        let before = super::lengths(&rec).await.unwrap();
        assert!((before.picture - before.sound).abs() < 0.1, "stretched to the picture");

        super::fix_sound(&s, &job("fix_sound")).await.unwrap();
        let after = super::lengths(&rec).await.unwrap();
        assert_eq!(after.frames, before.frames);
        assert!(before.picture - after.picture >= 0.5, "the picture's gaps closed: {} s, {} s before", after.picture, before.picture);
        assert!((after.picture - after.sound).abs() < 0.1, "{} s of picture, {} s of sound", after.picture, after.sound);
        assert!(crate::recorder::pipeline_test::audio_gaps(&rec).is_empty());
        assert_eq!(one::<i64>(&s, "SELECT sound_gaps FROM history"), 0);
    }

    /// Runs ffmpeg: a recording that goes to the trash while it is transcoded takes the transcode along.
    #[tokio::test]
    #[ignore]
    async fn trashing_a_recording_stops_its_transcode() {
        let s = crate::test_state();
        let dir = crate::test_path("transcode-trashed");
        s.set_setting("download_path", &dir.to_string_lossy()).unwrap();
        s.set_setting("transcode_codec", "hevc").unwrap();
        // long enough to be caught at it: ffmpeg tells how far it is every half second
        crate::test_video(120, &dir, &["-qp", "0", "rec.mp4"]);
        let rec = dir.join("rec.mp4");
        let bytes = std::fs::metadata(&rec).unwrap().len();
        saved(&s, 1, "chan", 0, &rec);
        crate::jobs::enqueue(&s, "transcode_now", 1).unwrap();
        let worker = tokio::spawn(crate::jobs::worker(s.clone(), crate::jobs::Lane::Night));
        crate::until(|| !s.encoding.lock().unwrap().is_empty()).await;
        crate::storage::trash(&s, 1).await.unwrap();
        worker.abort();
        assert_eq!(std::fs::metadata(dir.join(".trash/1/rec.mp4")).unwrap().len(), bytes, "the original, untouched");
        // on Windows the killed ffmpeg may have had it open for another moment, and then it stays
        #[cfg(unix)]
        assert!(!dir.join("rec.transcode.mp4").exists() && !dir.join(".trash/1/rec.transcode.mp4").exists());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        assert!(s.job_tasks.lock().unwrap().is_empty());
    }

    /// Runs ffmpeg, which says something about each frame here, as it does about each broken one of a damaged recording.
    #[tokio::test]
    #[ignore]
    async fn an_encode_with_much_to_say_ends() {
        let s = crate::test_state();
        let args = "-loglevel info -f lavfi -i testsrc2=s=64x64:r=30:d=30 -vf showinfo -f null -".split(' ').map(Into::into).collect();
        let ran = super::with_progress(&s, 1, 30.0, args);
        let out =
            tokio::time::timeout(std::time::Duration::from_secs(60), ran).await.expect("ffmpeg waits for its errors to be read").unwrap();
        assert!(out.status.success() && out.stderr.len() > 65536, "{} bytes", out.stderr.len());
    }

    /// Runs ffmpeg: re-encodes a lossless and a heavily compressed video to HEVC.
    #[tokio::test]
    #[ignore]
    async fn transcodes_when_it_saves_space() {
        let s = crate::test_state();
        let dir = crate::test_path("transcode");
        let (big, small) = (video(&dir, "big.mp4", &["-qp", "0"]), video(&dir, "small.mp4", &["-crf", "51"]));
        saved(&s, 1, "chan", 0, &big);
        saved(&s, 2, "chan", 0, &small);
        std::fs::write(dir.join("big.vtt"), "WEBVTT\n\n00:00:00.500 --> 00:00:02.000\nhello chat\n").unwrap();
        super::embed_subtitles(&s, &job("subtitles")).await.unwrap();
        let before = std::fs::metadata(&big).unwrap().len() as i64;

        s.set_setting("transcode_codec", "vp9").unwrap();
        assert_eq!(fatal(super::transcode(&s, &job("transcode")).await), "This ffmpeg has no vp9 encoder");
        s.set_setting("transcode_codec", "h264").unwrap();
        super::transcode(&s, &job("transcode")).await.unwrap(); // already h264
        assert_eq!(std::fs::metadata(&big).unwrap().len() as i64, before);
        assert_eq!(one::<i64>(&s, "SELECT transcoded FROM history WHERE id = 1"), 1);
        s.set_setting("transcode_same", "true").unwrap();
        assert!(!super::keeps_codec(&super::options(&s, "chan"), &big).await, "re-encoded when Settings say so");
        s.set_setting("transcode_same", "false").unwrap();

        s.set_setting("transcode_codec", "hevc").unwrap();
        // by hand: a night transcode leaves a recording that was handled already (found in h264 above)
        super::transcode(&s, &job("transcode_now")).await.unwrap();
        assert_eq!(super::probe(&big, "stream=codec_name").await.as_deref(), Some("hevc"));
        assert!(streams(&big).contains(&"mov_text,subtitle".to_string()), "the transcript stays");
        let bytes = std::fs::metadata(&big).unwrap().len() as i64;
        assert!(bytes < before);
        assert_eq!(one::<i64>(&s, "SELECT bytes FROM history WHERE id = 1"), bytes);
        let (encoder, args): (String, String) =
            s.db.lock()
                .unwrap()
                .query_row("SELECT transcode_encoder, transcode_args FROM history WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
        assert_eq!(
            (args.as_str(), one::<i64>(&s, "SELECT original_bytes FROM history WHERE id = 1")),
            (super::quality_args(&encoder), before)
        );
        super::transcode(&s, &Job { id: 2, kind: "transcode".into(), history_id: 2, progress: 0, arg: None }).await.unwrap();
        assert_eq!(super::probe(&small, "stream=codec_name").await.as_deref(), Some("h264"));
        assert_eq!(one::<Option<i64>>(&s, "SELECT original_bytes FROM history WHERE id = 2"), None); // kept
        let texts = one::<String>(&s, "SELECT group_concat(text, ' | ') FROM activity ORDER BY id");
        let used = format!("chan: transcoded with {encoder} ({args}), ");
        assert!(texts.contains(&used) && texts.contains("chan: transcoding wouldn't make it smaller"), "{texts}");
        assert!(!dir.join("big.transcode.mp4").exists() && !dir.join("small.transcode.mp4").exists());
        assert!(s.encoding.lock().unwrap().is_empty()); // no progress left over once done
    }

    /// Runs ffmpeg: the channel's encoder and arguments, its service's codec, over Settings'.
    #[tokio::test]
    #[ignore]
    async fn transcodes_with_the_channels_options() {
        let s = crate::test_state();
        let dir = crate::test_path("transcode-rules");
        let rec = video(&dir, "rec.mp4", &["-qp", "0"]);
        saved(&s, 1, "chan", 0, &rec);
        for (key, value) in [("transcode_codec", "av1"), ("transcode_encoder", "av1_nvenc"), ("transcode_args", "-cq 28")] {
            s.set_setting(key, value).unwrap();
        }
        s.set_setting("rules_twitch", r#"{"transcode_codec":"hevc","transcode_encoder":"hevc_nvenc","transcode_args":"-cq 20"}"#).unwrap();
        // an encoder comes with its codec (`check_rules`), so a change above can't leave it with another one
        let rules = r#"{"transcode_codec":"hevc","transcode_encoder":"libx265","transcode_args":" -crf 30 -preset ultrafast -fpsmax 15 "}"#;
        crate::seed(&s, &format!("INSERT INTO channel_rules(login, rules) VALUES ('chan', '{rules}')"));
        super::transcode(&s, &job("transcode")).await.unwrap();
        assert_eq!(super::probe(&rec, "stream=codec_name").await.as_deref(), Some("hevc"));
        let used: (String, String) =
            s.db.lock()
                .unwrap()
                .query_row("SELECT transcode_encoder, transcode_args FROM history WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
        assert_eq!(used, ("libx265".into(), "-crf 30 -preset ultrafast -fpsmax 15".into()));
        // the new file's resolution, and the original's before it
        assert_eq!(one::<String>(&s, "SELECT resolution || ' from ' || original_resolution FROM history"), "180p15 from 180p30");
    }

    /// `codec_name,codec_type` of each of the file's streams.
    fn streams(video: &Path) -> Vec<String> {
        crate::ffprobe(video, &["stream=codec_name,codec_type"]).lines().map(str::to_string).collect()
    }

    #[tokio::test]
    #[ignore]
    async fn embeds_the_transcript_as_subtitles() {
        let s = crate::test_state();
        let dir = crate::test_path("subtitles");
        let plain = video(&dir, "plain.mp4", &[]);
        // tags and chapters, as a saved recording has them
        let meta = ";FFMETADATA1\ntitle=Boss rush\n[CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=2\ntitle=Intro\n";
        std::fs::write(dir.join("meta.ffmeta"), meta).unwrap();
        let rec = dir.join("rec.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&plain)
            .arg("-i")
            .arg(dir.join("meta.ffmeta"))
            .args(["-map", "0", "-map_metadata", "1", "-map_chapters", "1", "-c", "copy"])
            .arg(&rec)
            .status()
            .unwrap();
        assert!(made.success());
        saved(&s, 1, "chan", 0, &rec);
        let length = super::duration(&rec).await;
        // transcribed twice: the second transcript replaces the first
        for line in ["hello chat", "hello again"] {
            std::fs::write(dir.join("rec.vtt"), format!("WEBVTT\n\n00:00:00.500 --> 00:00:02.000\n{line}\n")).unwrap();
            super::embed_subtitles(&s, &job("subtitles")).await.unwrap();
        }
        // the chapters are a track of their own
        assert_eq!(streams(&rec), ["h264,video", "aac,audio", "mov_text,subtitle", "bin_data,data"]);
        let probe = |entries: &str| crate::ffprobe(&rec, &[entries]);
        assert_eq!((probe("chapter_tags=title"), probe("format_tags=title")), ("Intro".into(), "Boss rush".into()));
        let text =
            std::process::Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&rec).args(["-map", "0:s", "-f", "webvtt", "-"]).output();
        let text = String::from_utf8_lossy(&text.unwrap().stdout).to_string();
        assert!(text.contains("hello again") && !text.contains("hello chat"), "{text}");
        assert_eq!(super::duration(&rec).await, length);
        assert_eq!(one::<i64>(&s, "SELECT bytes FROM history WHERE id = 1"), std::fs::metadata(&rec).unwrap().len() as i64);
        assert!(!dir.join("rec.subtitles.mp4").exists());

        // a removed transcript takes its track along; tags and chapters stay
        std::fs::remove_file(dir.join("rec.vtt")).unwrap();
        super::embed_subtitles(&s, &job("subtitles")).await.unwrap();
        assert_eq!(streams(&rec), ["h264,video", "aac,audio", "bin_data,data"]);
        assert_eq!((probe("chapter_tags=title"), probe("format_tags=title")), ("Intro".into(), "Boss rush".into()));
    }

    #[test]
    fn names_resolutions_like_streams() {
        let name = |probed: &str| super::resolution_name(probed);
        assert_eq!(name("1080,60/1").as_deref(), Some("1080p60"));
        assert_eq!(name("720,30000/1001").as_deref(), Some("720p30"));
        assert_eq!(name("1440,0/0").as_deref(), Some("1440p"));
        assert_eq!(name("N/A,N/A"), None);
        // a variable frame rate's average reads as the usual rate within 5 %; others stay as they are
        let rates = |probed: &[&str]| probed.iter().map(|rate| name(&format!("1080,{rate}")).unwrap()).collect::<Vec<_>>();
        let usual = ["30.6", "31", "62", "63", "30000/1001", "60000/1001", "24000/1001", "26"];
        assert_eq!(rates(&usual), ["1080p30", "1080p30", "1080p60", "1080p60", "1080p30", "1080p60", "1080p24", "1080p25"]);
        let other = ["32", "27", "48", "120", "144", "15"];
        assert_eq!(rates(&other), ["1080p32", "1080p27", "1080p48", "1080p120", "1080p144", "1080p15"]);
    }

    #[test]
    fn follows_ffmpegs_progress() {
        let mut p = super::EncodeProgress { total: 100.0, done: 0.0, speed: 0.0, bytes: 0 };
        let report = |p: &mut super::EncodeProgress, lines: &str| lines.lines().filter_map(|l| p.line(l)).last();
        let first = report(&mut p, "frame=10\ntotal_size=N/A\nout_time_us=N/A\nspeed=N/A\nprogress=continue");
        // nothing to go by yet
        assert_eq!(first, Some(Encoding { percent: 0, speed: 0.0, left_secs: None, bytes: 0, final_bytes: None }));
        let later = report(&mut p, "total_size=200000000\nout_time_us=40000000\nspeed=   2x\nprogress=continue");
        assert_eq!(
            later,
            Some(Encoding { percent: 40, speed: 2.0, left_secs: Some(30), bytes: 200_000_000, final_bytes: Some(500_000_000) })
        );
        assert_eq!(report(&mut p, "out_time_us=100000000\nprogress=end").unwrap().percent, 99); // done once ffmpeg exits
        assert_eq!(p.line("bitrate=1200kbits/s"), None);
    }

    #[test]
    fn picks_available_encoders_hardware_first() {
        let listing = " V....D libx264              libx264 H.264\n V....D libsvtav1            SVT-AV1\n V....D av1_nvenc            NVIDIA NVENC av1\n";
        assert_eq!(encoders(listing, "av1"), ["av1_nvenc", "libsvtav1"]);
        assert!(encoders(listing, "hevc").is_empty());
        assert!(encoders(listing, "").is_empty());
    }

    #[test]
    fn sets_quality_per_encoder_and_tags_hevc_for_apple() {
        let fit = "scale=1920:1080:force_original_aspect_ratio=decrease:force_divisible_by=2,pad=1920:1080:-1:-1";
        let full_hd = Some((1920, 1080));
        // arguments from Settings replace only the quality part; frames of another size are fitted into the largest
        for (encoder, args, size, expected) in [
            ("av1_nvenc", None, None, "-c:v av1_nvenc -preset p5 -rc vbr -cq 30"),
            ("hevc_qsv", None, None, "-c:v hevc_qsv -preset medium -global_quality 25 -tag:v hvc1"),
            ("av1_qsv", None, None, "-c:v av1_qsv -global_quality 30"),
            ("av1_vaapi", None, None, "-c:v av1_vaapi -vf format=nv12,hwupload -qp 30"),
            ("libsvtav1", None, None, "-c:v libsvtav1 -crf 35 -preset 8"),
            ("libx265", None, None, "-c:v libx265 -crf 26 -preset medium -tag:v hvc1"),
            ("libx265", Some(" -crf 22  -preset slow"), None, "-c:v libx265 -crf 22 -preset slow -tag:v hvc1"),
            ("hevc_vaapi", Some("-qp 24"), None, "-c:v hevc_vaapi -vf format=nv12,hwupload -qp 24 -tag:v hvc1"),
            ("libsvtav1", None, full_hd, &format!("-c:v libsvtav1 -vf {fit} -crf 35 -preset 8")),
            ("av1_vaapi", None, full_hd, &format!("-c:v av1_vaapi -vf {fit},format=nv12,hwupload -qp 30")),
        ] {
            assert_eq!(super::encoder_args(encoder, args, size).1.join(" "), expected, "{encoder} {args:?} {size:?}");
        }
        assert_eq!(super::encoder_args("av1_vaapi", None, None).0.join(" "), "-vaapi_device /dev/dri/renderD128");
    }

    #[test]
    fn reads_the_largest_frame_size() {
        // ffprobe's csv, where a frame with side data gets a trailing comma
        let sizes = super::frame_sizes_in("64,64,\n320,180\n\n320,180\nN/A,N/A\n");
        assert_eq!(sizes, [(64, 64), (320, 180), (320, 180)]);
        assert_eq!(super::uneven(&sizes), Some((320, 180)));
        assert_eq!(super::uneven(&[(320, 180), (320, 180)]), None);
        assert_eq!(super::uneven(&[]), None);
        assert_eq!(super::sample_points(600.0), "100%+#1,200%+#1,300%+#1,400%+#1,500%+#1");
    }

    /// Runs ffmpeg: a recording whose first second came at 64×64 keeps the size of the rest.
    #[tokio::test]
    #[ignore]
    async fn keeps_the_picture_size_of_a_recording_that_starts_smaller() {
        let s = crate::test_state();
        let dir = crate::test_dir("transcode-mixed");
        let ffmpeg = |args: &[&str]| {
            let made = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-y"])
                .args(args)
                .current_dir(&dir)
                .status();
            assert!(made.unwrap().success());
        };
        for (name, source) in [("small.ts", "testsrc2=s=64x64:r=30:d=1"), ("large.ts", "testsrc2=s=320x180:r=30:d=2")] {
            ffmpeg(&["-f", "lavfi", "-i", source, "-c:v", "libx264", "-g", "30", "-qp", "0", "-pix_fmt", "yuv420p", name]);
        }
        // joined as parts are: the header takes the first part's size
        std::fs::write(dir.join("parts.txt"), "file 'small.ts'\nfile 'large.ts'\n").unwrap();
        ffmpeg(&["-f", "concat", "-safe", "0", "-i", "parts.txt", "-c", "copy", "rec.mp4"]);
        let rec = dir.join("rec.mp4");
        saved(&s, 1, "chan", 0, &rec);
        assert_eq!(super::probe(&rec, "stream=width,height").await.as_deref(), Some("64,64"));
        super::note_resolution(&s, 1, &rec).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT resolution FROM history"), "180p30");

        s.set_setting("transcode_codec", "hevc").unwrap();
        super::transcode(&s, &job("transcode")).await.unwrap();
        assert_eq!(super::probe(&rec, "stream=codec_name").await.as_deref(), Some("hevc"));
        let sizes = super::frame_sizes(&rec).await;
        assert!(sizes.len() > 1 && sizes.iter().all(|size| *size == (320, 180)), "{sizes:?}");

        // whatever made it smaller, a result with a smaller picture doesn't replace the original
        let shrunk = video(&dir, "shrunk.mp4", &["-vf", "scale=64:64"]);
        let kept = fatal(super::replace_with_transcode(&s, 1, &rec, &shrunk, ("chan", "chan"), "libx265", "").await);
        assert_eq!(kept, "The transcoded file's picture is 64×64 instead of 320×180; the original stays");
        assert_eq!(super::probe(&rec, "stream=width,height").await.as_deref(), Some("320,180"));
    }
}
