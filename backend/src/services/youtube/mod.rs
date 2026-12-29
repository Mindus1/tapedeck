//! YouTube without an account: InnerTube (the web player's own API) for profiles, live status and
//! scheduled streams. streamlink records a live video's watch page like a Twitch channel.
//! A channel's key is `yt:<channel id>`; the stream id of a recording is the video id.

pub mod chat;

use crate::{St, channels::Announced, logs::Logged, now, twitch::StreamInfo};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub const PREFIX: &str = "yt:";
const CLIENT_VERSION: &str = "2.20261029.11.00";
/// `params` of a channel's "Live" tab.
const STREAMS_TAB: &str = "EgdzdHJlYW1z8gYECgJ6AA==";
/// Live viewers cost an `updated_metadata` request (~75 KB), so they're refreshed this often.
const VIEWERS_SECS: i64 = 300;
/// How far back YouTube still serves a live stream's segments.
pub const REWIND_SECS: i64 = 12 * 3600;

/// What polls remember between ticks.
#[derive(Default)]
pub struct Cache {
    /// Live viewers by video id, and when they were fetched.
    viewers: Mutex<HashMap<String, (u64, i64)>>,
    /// Members-only videos already reported in the activity log.
    pub warned: Mutex<HashSet<String>>,
    /// Recordings whose gaps are being fetched, one fetch each at a time.
    filling: Mutex<HashSet<i64>>,
    /// The last media playlist address per video: it outlives the stream (until its `expire`), which
    /// streamlink's lookup doesn't.
    playlists: Mutex<HashMap<String, String>>,
}

pub fn channel_id(key: &str) -> &str {
    key.strip_prefix(PREFIX).unwrap_or(key)
}

fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn is_key(input: &str) -> bool {
    input.strip_prefix(PREFIX).is_some_and(is_channel_id)
}

/// What someone typed or pasted that points at YouTube.
#[derive(Debug, PartialEq)]
pub enum Input {
    Channel(String),
    Video(String),
    /// A handle or an old /c/ or /user/ address, which only YouTube can turn into a channel id.
    Url(String),
}

/// `yt:UC…`, `@handle`, or a youtube.com / youtu.be link to a channel or a video.
pub fn parse_input(input: &str) -> Option<Input> {
    let input = input.trim();
    if is_key(input) {
        return Some(Input::Channel(channel_id(input).to_string()));
    }
    if let Some(handle) = input.strip_prefix('@') {
        let valid = !handle.is_empty() && handle.chars().all(|c| c.is_alphanumeric() || "._-".contains(c));
        return valid.then(|| Input::Url(format!("https://www.youtube.com/@{handle}")));
    }
    let rest = input.split_once("://").map_or(input, |(_, rest)| rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let mut parts = path.split(['/', '#']).filter(|p| !p.is_empty());
    let video = |id: Option<&str>| id.filter(|id| is_video_id(id)).map(|id| Input::Video(id.to_string()));
    match (host, parts.next()) {
        ("youtu.be", id) => video(id),
        ("youtube.com", Some("watch")) => video(query.split('&').find_map(|kv| kv.strip_prefix("v="))),
        ("youtube.com", Some("live" | "shorts")) => video(parts.next()),
        ("youtube.com", Some("channel")) => parts.next().filter(|id| is_channel_id(id)).map(|id| Input::Channel(id.to_string())),
        ("youtube.com", Some(first)) if first.starts_with('@') || first == "c" || first == "user" => {
            let name = if first.starts_with('@') { first.to_string() } else { format!("{first}/{}", parts.next()?) };
            Some(Input::Url(format!("https://www.youtube.com/{name}")))
        }
        _ => None,
    }
}

/// A video as `player` describes it.
#[derive(Debug, PartialEq)]
pub enum Video {
    Live(StreamInfo),
    Upcoming {
        at: i64,
        title: String,
    },
    /// For channel members only: streamlink records it only with a member's cookies. `live` while it is
    /// live, from what `player` still tells about it.
    Members {
        title: String,
        live: Option<StreamInfo>,
    },
    /// Ended, or never a live stream.
    Over,
}

fn rfc3339(t: &str) -> Option<i64> {
    crate::rfc3339(t).map(|t| t.as_second())
}

/// The channel's handle from a profile link ("http://www.youtube.com/@LofiGirl").
fn handle_of(url: &str) -> Option<String> {
    url.rsplit('/').next().filter(|h| h.len() > 1 && h.starts_with('@')).map(str::to_string)
}

/// The channel id and the state of a video from `player`. Its playability status says UNPLAYABLE
/// for every playable video on this client, so only the flags count.
pub fn parse_player(v: &Value) -> Option<(String, Video)> {
    let details = &v["videoDetails"];
    let micro = &v["microformat"]["playerMicroformatRenderer"];
    let channel = details["channelId"].as_str()?.to_string();
    let title = details["title"].as_str().unwrap_or_default().to_string();
    let stream = |title: String| {
        let author = details["author"].as_str().unwrap_or_default();
        Some(StreamInfo {
            id: details["videoId"].as_str()?.to_string(),
            user_id: channel.clone(),
            user_login: format!("{PREFIX}{channel}"),
            user_name: micro["ownerProfileUrl"].as_str().and_then(handle_of).unwrap_or_else(|| author.to_string()),
            title,
            game_name: micro["category"].as_str().unwrap_or_default().to_string(),
            viewer_count: 0,
            started_at: micro["liveBroadcastDetails"]["startTimestamp"].as_str().unwrap_or_default().to_string(),
            language: String::new(),
        })
    };
    let video = if v["playabilityStatus"]["errorScreen"]["playerLegacyDesktopYpcOfferRenderer"].is_object() {
        let live = micro["liveBroadcastDetails"]["isLiveNow"].as_bool() == Some(true);
        Video::Members { live: if live { stream(title.clone()) } else { None }, title }
    } else if details["isUpcoming"].as_bool() == Some(true) {
        let slate =
            &v["playabilityStatus"]["liveStreamability"]["liveStreamabilityRenderer"]["offlineSlate"]["liveStreamOfflineSlateRenderer"];
        let at = slate["scheduledStartTime"].as_str().and_then(|t| t.parse().ok());
        let at = at.or_else(|| micro["liveBroadcastDetails"]["startTimestamp"].as_str().and_then(rfc3339))?;
        Video::Upcoming { at, title }
    } else if details["isLive"].as_bool() == Some(true) {
        Video::Live(stream(title)?)
    } else {
        Video::Over
    };
    Some((channel, video))
}

/// Where `navigation/resolve_url` leads: a video (a channel's /live address while it's live, or a
/// watch link) or a channel.
#[derive(Debug, PartialEq)]
pub enum Resolved {
    Video(String),
    Channel(String),
}

pub fn parse_resolved(v: &Value) -> Option<Resolved> {
    let endpoint = &v["endpoint"];
    if let Some(id) = endpoint["watchEndpoint"]["videoId"].as_str() {
        return Some(Resolved::Video(id.to_string()));
    }
    endpoint["browseEndpoint"]["browseId"].as_str().filter(|id| is_channel_id(id)).map(|id| Resolved::Channel(id.to_string()))
}

/// A channel from its "Live" tab: who it is, and the videos there that are live or announced.
#[derive(Debug, Default, PartialEq)]
pub struct Channel {
    pub id: String,
    pub handle: Option<String>,
    pub title: String,
    pub avatar: Option<String>,
    pub live: Vec<String>,
    pub upcoming: Vec<String>,
}

pub fn parse_streams_tab(v: &Value) -> Option<Channel> {
    let meta = &v["metadata"]["channelMetadataRenderer"];
    let mut channel = Channel {
        id: meta["externalId"].as_str()?.to_string(),
        handle: meta["vanityChannelUrl"].as_str().and_then(handle_of),
        title: meta["title"].as_str().unwrap_or_default().to_string(),
        avatar: meta["avatar"]["thumbnails"][0]["url"].as_str().map(str::to_string),
        ..Default::default()
    };
    for (id, lockup) in lockups(v) {
        match state(&badges(lockup)) {
            Some(Tab::Live) => channel.live.push(id.to_string()),
            Some(Tab::Upcoming) => channel.upcoming.push(id.to_string()),
            None => {}
        }
    }
    Some(channel)
}

/// The videos on the selected tab of a `browse` answer: id and lockup.
fn lockups(v: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let tabs = v["contents"]["twoColumnBrowseResultsRenderer"]["tabs"].as_array();
    let tab = tabs.into_iter().flatten().find(|t| t["tabRenderer"]["selected"].as_bool() == Some(true));
    let items = tab.and_then(|t| t["tabRenderer"]["content"]["richGridRenderer"]["contents"].as_array());
    items.into_iter().flatten().filter_map(|item| {
        let lockup = &item["richItemRenderer"]["content"]["lockupViewModel"];
        Some((lockup["contentId"].as_str()?, lockup))
    })
}

fn badges(lockup: &Value) -> Vec<&Value> {
    let overlays = lockup["contentImage"]["thumbnailViewModel"]["overlays"].as_array().into_iter().flatten();
    overlays
        .filter_map(|o| o["thumbnailBottomOverlayViewModel"]["badges"].as_array())
        .flatten()
        .map(|b| &b["thumbnailBadgeViewModel"])
        .collect()
}

enum Tab {
    Live,
    Upcoming,
}

/// Live or announced, by a video's badges; an ended stream's badge is its length.
fn state(badges: &[&Value]) -> Option<Tab> {
    // "Upcoming" is only text, which is why requests ask for English
    if badges.iter().any(|b| b["badgeStyle"] == "THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE") {
        Some(Tab::Live)
    } else if badges.iter().any(|b| b["text"] == "Upcoming") {
        Some(Tab::Upcoming)
    } else {
        None
    }
}

/// A stream that has ended, as a channel's Live tab or `player` tells of it.
#[derive(Debug, PartialEq)]
pub struct PastStream {
    pub id: String,
    pub title: String,
    pub secs: i64,
    pub started_at: i64,
    pub thumbnail: String,
}

fn thumbnail(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

/// "36:27" or "1:02:03" as seconds.
fn length(text: &str) -> Option<i64> {
    text.contains(':').then_some(())?;
    text.split(':').try_fold(0i64, |secs, part| secs.checked_mul(60)?.checked_add(part.parse::<u32>().ok()?.into()))
}

/// When "Streamed 3 hours ago" was, as near as the tab says.
fn ago(text: &str, now: i64) -> Option<i64> {
    let (n, unit) = text.strip_prefix("Streamed ")?.strip_suffix(" ago")?.split_once(' ')?;
    let unit = match unit.trim_end_matches('s') {
        "second" => 1,
        "minute" => 60,
        "hour" => 3600,
        "day" => 86400,
        "week" => 7 * 86400,
        "month" => 30 * 86400,
        "year" => 365 * 86400,
        _ => return None,
    };
    now.checked_sub(n.parse::<i64>().ok()?.checked_mul(unit)?)
}

/// The ended streams on a channel's Live tab (its first page), newest first.
pub fn parse_past_streams(v: &Value, now: i64) -> Vec<PastStream> {
    lockups(v)
        .filter_map(|(id, lockup)| {
            let badges = badges(lockup);
            if state(&badges).is_some() {
                return None;
            }
            let meta = &lockup["metadata"]["lockupMetadataViewModel"];
            let rows = meta["metadata"]["contentMetadataViewModel"]["metadataRows"].as_array().into_iter().flatten();
            let mut parts = rows.filter_map(|r| r["metadataParts"].as_array()).flatten().filter_map(|p| p["text"]["content"].as_str());
            Some(PastStream {
                id: id.to_string(),
                title: meta["title"]["content"].as_str().unwrap_or_default().to_string(),
                secs: badges.iter().find_map(|b| length(b["text"].as_str()?))?,
                started_at: parts.find_map(|text| ago(text, now))?,
                thumbnail: thumbnail(id),
            })
        })
        .collect()
}

/// A channel from its Live tab, and the streams there that have ended.
pub async fn past_streams(s: &St, id: &str) -> Result<(Channel, Vec<PastStream>), String> {
    let v = innertube(s, "browse", json!({ "browseId": id, "params": STREAMS_TAB })).await?;
    let channel = parse_streams_tab(&v).ok_or_else(|| format!("YouTube channel {id} not found"))?;
    Ok((channel, parse_past_streams(&v, now())))
}

/// A video that was a live stream which has ended.
pub struct Past {
    pub channel: String,
    pub author: String,
    pub stream: PastStream,
    /// For channel members only: yt-dlp needs a member's cookies.
    pub members: bool,
}

pub fn parse_past(v: &Value) -> Option<Past> {
    let details = &v["videoDetails"];
    let micro = &v["microformat"]["playerMicroformatRenderer"];
    let broadcast = &micro["liveBroadcastDetails"];
    if details["isLiveContent"] != true || broadcast["isLiveNow"] != false || broadcast["endTimestamp"].is_null() {
        return None;
    }
    let id = details["videoId"].as_str()?;
    Some(Past {
        channel: details["channelId"].as_str()?.to_string(),
        author: micro["ownerProfileUrl"]
            .as_str()
            .and_then(handle_of)
            .unwrap_or_else(|| details["author"].as_str().unwrap_or_default().into()),
        members: v["playabilityStatus"]["errorScreen"]["playerLegacyDesktopYpcOfferRenderer"].is_object(),
        stream: PastStream {
            id: id.to_string(),
            title: details["title"].as_str().unwrap_or_default().to_string(),
            secs: details["lengthSeconds"].as_str()?.parse().ok()?,
            started_at: broadcast["startTimestamp"].as_str().and_then(rfc3339)?,
            thumbnail: thumbnail(id),
        },
    })
}

/// The video `id` if it is a past live stream.
pub async fn past(s: &St, id: &str) -> Result<Option<Past>, String> {
    Ok(parse_past(&innertube(s, "player", json!({ "videoId": id })).await?))
}

/// yt-dlp's arguments for the past stream `id`: H.264 and AAC, what the segments and the MP4 take, as a live capture
/// gets them (YouTube has H.264 up to 1080p). Only the id reaches the address. `rate` is the download limit in bytes a
/// second.
pub fn past_args(id: &str, quality: &str, cookies: Option<&Path>, rate: Option<u64>) -> Vec<String> {
    let mut args: Vec<String> = [
        // a config of the server's user mustn't send the file elsewhere or run anything
        "--ignore-config",
        "--no-playlist",
        "--newline",
        "--progress-template",
        "download:%(progress._percent_str)s",
        // YouTube's player challenges need a JavaScript runtime; Node is the one the image has
        "--js-runtimes",
        "node",
        "-f",
        "bv*[vcodec^=avc1]+ba[acodec^=mp4a]/b[vcodec^=avc1]/b",
        "--merge-output-format",
        "mp4",
        "-o",
        "source.%(ext)s",
    ]
    .map(String::from)
    .into();
    match quality {
        "best" => {}
        "worst" => args.extend(["-S".into(), "+res".into()]),
        res => args.extend(["-S".into(), format!("res:{}", res.trim_end_matches('p'))]),
    }
    if let Some(cookies) = cookies {
        args.extend(["--cookies".into(), cookies.display().to_string()]);
    }
    if let Some(rate) = rate {
        args.extend(["--limit-rate".into(), rate.to_string()]);
    }
    args.push(format!("https://www.youtube.com/watch?v={id}"));
    args
}

/// A progress line of `past_args`' template: " 73.1%".
fn progress_line(line: &str) -> Option<f64> {
    line.trim().strip_suffix('%')?.parse().ok()
}

/// How far a download is from yt-dlp's percent of the file it is on: the video first, then its sound.
pub fn past_percent(file: usize, percent: f64) -> u8 {
    let percent = percent.clamp(0.0, 100.0);
    (if file == 0 { percent * 0.9 } else { 90.0 + percent * 0.1 }).round() as u8
}

/// Downloads the past stream `video` into `part` with yt-dlp, whole, then cuts it into segments with `index.m3u8` as a
/// capture leaves them. A whole file because yt-dlp's own downloader is the one YouTube doesn't slow down.
pub async fn fetch_past(s: &St, history_id: i64, video: &str, quality: &str, part: &Path) -> Result<(), String> {
    crate::finalize::remove_parts(part).await;
    std::fs::create_dir_all(part).map_err(|e| e.to_string())?;
    // a copy, in the config folder rather than among the recordings: yt-dlp writes the cookies it ends with back into
    // the file it was given
    let cookies = match cookies_file(s) {
        Some(file) => {
            let copy = s.config_dir.join(format!("cookies-{history_id}.txt"));
            std::fs::copy(&file, &copy).map_err(|e| e.to_string())?;
            Some(copy)
        }
        None => None,
    };
    // the copy goes however this ends, a cancelled job too
    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _copy = cookies.clone().map(Gone);
    let mut tries = 0;
    let downloaded = loop {
        tries += 1;
        match download(s, history_id, video, quality, part, cookies.as_deref()).await {
            Err(why) if refused(&why) && tries < 3 => {
                warn!("history {history_id}: YouTube refused the download ({why}), trying again in 30 s");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            done => break done,
        }
    };
    downloaded?;
    let source = std::fs::read_dir(part)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("source.") && !entry.file_name().to_string_lossy().ends_with(".part"))
        .ok_or("The VOD download failed: yt-dlp left no video")?;
    // the segments take as much again as the file until it goes
    let size = source.metadata().map_or(0, |m| m.len());
    if crate::capture::no_room_for(part, size) {
        return Err(crate::finalize::DISK_FULL.into());
    }
    cut(part, &source.file_name().to_string_lossy()).await
}

/// A refusal the next try usually gets past: YouTube answers a download with 403 now and then.
fn refused(why: &str) -> bool {
    why.contains("HTTP Error 403")
}

/// One run of yt-dlp into `part`, reporting how far it is.
async fn download(s: &St, history_id: i64, video: &str, quality: &str, part: &Path, cookies: Option<&Path>) -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let mut command = tokio::process::Command::new("yt-dlp");
    command
        .args(past_args(video, quality, cookies, crate::recorder::download_rate(s)))
        .current_dir(part)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // its own process group, so the ffmpeg it merges with goes too when the job is cancelled or gives up
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(target_os = "linux")]
    crate::recorder::die_with_parent(command.as_std_mut(), libc::SIGTERM);
    let mut ytdlp = command.logged().spawn().map_err(|e| format!("Failed to start yt-dlp: {e}"))?;
    let mut group = Group(ytdlp.id());
    let mut lines = BufReader::new(ytdlp.stdout.take().unwrap()).lines();
    let mut stderr = ytdlp.stderr.take().unwrap();
    let said = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    // the file it is on and the percent of it; how much the folder has, and for how long that hasn't grown (merging the
    // video and its sound prints nothing, but the merged file grows)
    let (mut file, mut last, mut had, mut quiet) = (0, 0.0, 0, 0);
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let ok = loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    let Some(percent) = progress_line(&line) else { continue };
                    if percent + 1.0 < last {
                        file += 1;
                    }
                    last = percent;
                    s.set_progress(history_id, crate::Step::Downloading, past_percent(file, percent));
                }
                _ => {
                    let ended = ytdlp.wait().await;
                    group.ended();
                    break ended.is_ok_and(|status| status.success());
                }
            },
            _ = tick.tick() => {
                if crate::capture::full(part) {
                    return Err(crate::finalize::DISK_FULL.into());
                }
                let has = folder_bytes(part);
                quiet = if has > had { 0 } else { quiet + 5 };
                had = has;
                if quiet >= 300 {
                    return Err("The VOD download failed: no video came for 5 minutes".into());
                }
            }
        }
    };
    if ok { Ok(()) } else { Err(crate::finalize::vod_failure(&said.await.unwrap_or_default())) }
}

fn folder_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok).filter_map(|entry| entry.metadata().ok()).map(|m| m.len()).sum()
}

/// A process group (on Windows a process tree), killed when dropped: a download that is cancelled or given up takes
/// yt-dlp's children (ffmpeg, node) along.
pub(crate) struct Group(pub(crate) Option<u32>);

impl Group {
    /// Its leader has ended by itself: on Windows its number may be another process's from now on.
    fn ended(&mut self) {
        if cfg!(windows) {
            self.0 = None;
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        // SAFETY: kill only sends a signal; a group that has ended already answers ESRCH
        #[cfg(unix)]
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        // waited for: it finds the others through the leader, which is killed right after
        #[cfg(windows)]
        let _ = crate::recorder::taskkill(pid).status();
    }
}

/// Cuts `source` in `part` into a part's segments, then lets it go.
pub async fn cut(part: &Path, source: &str) -> Result<(), String> {
    let cut = crate::recorder::segmenter(part, ["-i", source, "-map", "0:v?", "-map", "0:a?"]).logged().output().await;
    let _ = std::fs::remove_file(part.join(source));
    match cut {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!("Cutting the download failed: {}", String::from_utf8_lossy(&out.stderr).trim())),
        Err(e) => Err(format!("Cutting the download failed: {e}")),
    }
}

/// Live viewers from `updated_metadata`.
pub fn parse_viewers(v: &Value) -> Option<u64> {
    v["actions"]
        .as_array()?
        .iter()
        .find_map(|a| a["updateViewershipAction"]["viewCount"]["videoViewCountRenderer"]["originalViewCount"].as_str()?.parse().ok())
}

pub(crate) async fn innertube(s: &St, endpoint: &str, body: Value) -> Result<Value, String> {
    found(s, endpoint, body).await?.ok_or_else(|| "YouTube didn't answer: HTTP status client error (404 Not Found)".into())
}

/// What InnerTube answers, `None` for a 404: `navigation/resolve_url` says so for a handle nobody has. Errors leave out
/// the address, which the UI would show.
async fn found(s: &St, endpoint: &str, mut body: Value) -> Result<Option<Value>, String> {
    body["context"] = json!({ "client": { "clientName": "WEB", "clientVersion": CLIENT_VERSION, "hl": "en", "gl": "US" } });
    let failed = |e: reqwest::Error| format!("YouTube didn't answer: {}", crate::cause(e));
    let res = s.http.post(format!("{}/{endpoint}?prettyPrint=false", s.urls.youtube)).json(&body).send().await;
    crate::sites::heard(s, res.is_ok());
    let res = res.map_err(failed)?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    res.error_for_status().map_err(failed)?.json().await.map(Some).map_err(failed)
}

pub async fn video(s: &St, id: &str) -> Result<(String, Video), String> {
    let v = innertube(s, "player", json!({ "videoId": id })).await?;
    parse_player(&v).ok_or_else(|| format!("YouTube video {id} not found"))
}

/// Whether `player` says a video is gone: deleted (`ERROR`) or private (`LOGIN_REQUIRED`), with nothing
/// about it left. Age-restricted and members-only videos keep their details.
pub fn removed(v: &Value) -> bool {
    let status = &v["playabilityStatus"];
    // "Sign in to confirm you're not a bot" (or your age) is about who asks, not the video
    let challenged = status["reason"].as_str().is_some_and(|r| r.starts_with("Sign in to confirm"));
    v["videoDetails"].is_null() && matches!(status["status"].as_str(), Some("ERROR" | "LOGIN_REQUIRED")) && !challenged
}

/// A video the poll asks about. One that is gone is over: as an error it left its channel unknown for as long as a
/// schedule held on to the video, so nothing started there and what was recorded of it was never saved.
async fn polled(s: &St, id: &str) -> Result<Video, String> {
    let v = innertube(s, "player", json!({ "videoId": id })).await?;
    match parse_player(&v) {
        Some((_, video)) => Ok(video),
        None if removed(&v) => Ok(Video::Over),
        None => Err(format!("YouTube video {id} not found")),
    }
}

/// Looks again at saved YouTube recordings whose video was still there, least recently checked first.
/// One whose video is gone is now the only copy: it gets an activity entry, and cleanup keeps it. (Twitch and Kick
/// VODs: `storage::check_vods`.)
pub async fn check_sources(s: &St) {
    // ponytail: 100 a day, one at a time; a big YouTube library gets round to each one every few days
    let rows: Vec<(i64, String, String, String, String)> =
        s.db.lock()
            .unwrap()
            .prepare(
                "SELECT id, login, COALESCE(display_name, login), stream_id, COALESCE(title, '') FROM history
             WHERE status = 'done' AND deleted_at IS NULL AND source_gone_at IS NULL AND stream_id IS NOT NULL AND login LIKE 'yt:%'
             ORDER BY COALESCE(source_checked_at, 0) LIMIT 100",
            )
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect())
            .unwrap_or_default();
    for (id, login, name, video, title) in rows {
        // a failed request tells nothing: the video is looked at again another day
        let Ok(v) = innertube(s, "player", json!({ "videoId": video })).await else { continue };
        let gone = removed(&v);
        crate::storage::note_source(s, id, Some(gone));
        if gone {
            s.activity(
                "source_gone",
                &login,
                Some(id),
                format!("{name}: \"{title}\" is no longer available on YouTube; this recording is the only copy"),
            );
        }
    }
}

/// The cookies of a signed-in YouTube account (Settings › YouTube), for members-only streams.
pub fn cookies_file(s: &St) -> Option<PathBuf> {
    Some(s.config_dir.join("youtube-cookies.txt")).filter(|p| p.exists())
}

/// When the sign-in in a `cookies.txt` (Netscape format) runs out: the earliest expiry of its login
/// cookies, `None` for session cookies. An error when it holds no YouTube sign-in.
pub fn cookies_expire(text: &str) -> Result<Option<i64>, &'static str> {
    const LOGIN: [&str; 4] = ["LOGIN_INFO", "SAPISID", "__Secure-3PSID", "SID"];
    let expiries: Vec<i64> = text
        .lines()
        .map(|l| l.strip_prefix("#HttpOnly_").unwrap_or(l))
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.trim_end_matches('\r').split('\t').collect();
            (f.len() == 7 && f[0].ends_with("youtube.com") && LOGIN.contains(&f[5])).then(|| f[4].parse().unwrap_or(0))
        })
        .collect();
    if expiries.is_empty() {
        return Err("No YouTube sign-in in this file: export the cookies of youtube.com while signed in");
    }
    Ok(expiries.into_iter().filter(|e| *e > 0).min())
}

/// Keeps the cookies readable only by Tapedeck: they are a signed-in session.
pub fn save_cookies(s: &St, text: &str) -> std::io::Result<()> {
    let path = s.config_dir.join("youtube-cookies.txt");
    let _ = std::fs::remove_file(&path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(path)?, text.as_bytes())
}

pub fn remove_cookies(s: &St) -> std::io::Result<()> {
    match std::fs::remove_file(s.config_dir.join("youtube-cookies.txt")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The video a channel's /live address leads to: its main live stream, else its next scheduled one.
pub(crate) async fn live_video(s: &St, channel: &str) -> Result<Option<String>, String> {
    let v = innertube(s, "navigation/resolve_url", json!({ "url": format!("https://www.youtube.com/channel/{channel}/live") })).await?;
    Ok(match parse_resolved(&v) {
        Some(Resolved::Video(id)) => Some(id),
        _ => None,
    })
}

pub async fn channel(s: &St, id: &str) -> Result<Channel, String> {
    Ok(past_streams(s, id).await?.0)
}

/// Why `resolve` found no channel: an address that leads to none, or another failure's message.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    NoChannel(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoChannel(url) => write!(f, "No YouTube channel at {url}"),
            Error::Other(message) => f.write_str(message),
        }
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Error::Other(message)
    }
}

/// The channel id an input points at, and the video when it is a video link.
pub async fn resolve(s: &St, input: Input) -> Result<(String, Option<String>), Error> {
    match input {
        Input::Channel(id) => Ok((id, None)),
        Input::Video(id) => Ok((video(s, &id).await?.0, Some(id))),
        Input::Url(url) => match found(s, "navigation/resolve_url", json!({ "url": url })).await?.as_ref().and_then(parse_resolved) {
            Some(Resolved::Channel(id)) => Ok((id, None)),
            Some(Resolved::Video(id)) => Ok((video(s, &id).await?.0, Some(id))),
            None => Err(Error::NoChannel(url)),
        },
    }
}

/// Live viewers of a video, fetched at most every few minutes.
async fn viewers(s: &St, id: &str) -> u64 {
    let cached = s.youtube.viewers.lock().unwrap().get(id).copied();
    if let Some((count, _)) = cached.filter(|(_, at)| now() - at < VIEWERS_SECS) {
        return count;
    }
    let fetched = innertube(s, "updated_metadata", json!({ "videoId": id })).await.ok().as_ref().and_then(parse_viewers);
    let count = fetched.or(cached.map(|c| c.0)).unwrap_or(0);
    s.youtube.viewers.lock().unwrap().insert(id.to_string(), (count, now()));
    count
}

/// One poll of YouTube: what is live, scheduled or members-only on these channels.
#[derive(Default)]
pub struct Status {
    pub live: HashMap<String, Vec<StreamInfo>>,
    pub upcoming: HashSet<String>,
    /// (key, video id, title)
    pub members: Vec<(String, String, String)>,
    /// Channels that couldn't be checked: unknown this tick, not offline.
    pub failed: HashSet<String>,
    /// Why, when that is all of them: YouTube itself is the trouble then, not a channel.
    pub error: Option<String>,
}

/// Asks each channel's /live address for its live video, then `player` for that and for the `known`
/// videos (key, video id): the ones schedules claimed, unfinished recordings and running captures.
pub async fn status(s: &St, keys: &[String], known: &[(String, String)]) -> Status {
    let mut out = Status::default();
    let mut error = None;
    // ponytail: every channel at once each tick; spread them out if a lot of channels get rate-limited
    let mut lookups = tokio::task::JoinSet::new();
    for key in keys {
        let (s, key) = (s.clone(), key.clone());
        lookups.spawn(async move {
            let found = live_video(&s, channel_id(&key)).await;
            (key, found)
        });
    }
    let mut videos: Vec<(String, String)> = known.to_vec();
    while let Some(Ok((key, found))) = lookups.join_next().await {
        match found {
            Ok(Some(id)) => videos.push((key, id)),
            Ok(None) => {}
            Err(e) => {
                warn!("youtube: {key}: {e}");
                error = Some(e);
                out.failed.insert(key);
            }
        }
    }
    videos.sort();
    videos.dedup();
    // with a member's cookies streamlink records members-only streams like the others
    let member = cookies_file(s).is_some();
    let mut players = tokio::task::JoinSet::new();
    for (key, id) in videos {
        let s = s.clone();
        players.spawn(async move {
            let state = polled(&s, &id).await;
            (key, id, state)
        });
    }
    while let Some(Ok((key, id, state))) = players.join_next().await {
        let state = match state {
            Ok(Video::Members { live: Some(stream), .. }) if member => Ok(Video::Live(stream)),
            other => other,
        };
        match state {
            Ok(Video::Live(mut stream)) => {
                stream.viewer_count = viewers(s, &id).await;
                out.live.entry(key).or_default().push(stream);
            }
            Ok(Video::Upcoming { .. }) => {
                out.upcoming.insert(id);
            }
            Ok(Video::Members { title, .. }) => out.members.push((key, id, title)),
            Ok(Video::Over) => {}
            Err(e) => {
                warn!("youtube: {id}: {e}");
                error = Some(e);
                out.failed.insert(key);
            }
        }
    }
    out.error = error.filter(|_| keys.iter().all(|key| out.failed.contains(key)));
    out
}

/// The profile of a channel and its live stream, if any.
pub async fn lookup(s: &St, key: &str) -> Result<(Channel, Option<StreamInfo>), String> {
    let channel = channel(s, channel_id(key)).await?;
    let mut stream = None;
    for id in &channel.live {
        if let Ok((_, Video::Live(st))) = video(s, id).await {
            stream = Some(st);
            break;
        }
    }
    Ok((channel, stream))
}

/// Streams the channel announced on its "Live" tab, starting within `horizon` seconds. Far-off placeholders some
/// channels keep scheduled are left out.
pub async fn announced(s: &St, key: &str, horizon: i64) -> Result<Vec<Announced>, String> {
    let mut out = Vec::new();
    for id in channel(s, channel_id(key)).await?.upcoming {
        if let Video::Upcoming { at, title } = polled(s, &id).await?
            && at < now() + horizon
        {
            out.push(Announced { start: at, end: None, title, category: None });
        }
    }
    Ok(out)
}

/// A live media playlist's last segment address, which holds the segment's number as `/sq/<n>/`.
pub fn segment_template(playlist: &str) -> Option<String> {
    playlist.lines().rev().find(|l| !l.starts_with('#') && l.contains("/sq/")).map(|l| l.trim().to_string())
}

/// The address of segment `n`, from any segment's address.
pub fn segment_url(template: &str, n: i64) -> Option<String> {
    let (before, after) = template.split_once("/sq/")?;
    let rest = after.split_once('/').map_or("", |(_, rest)| rest);
    Some(format!("{before}/sq/{n}/{rest}"))
}

/// Fetches the segments a recording's gaps miss from YouTube's rewind window, each gap as a part of its
/// own. They are the capture's own video variant, so they join without re-encoding. Runs while the stream
/// is live, once per recording at a time; a missed start then moves the recording's time origin to it.
pub async fn fill_gaps(s: St, history_id: i64) {
    if !s.youtube.filling.lock().unwrap().insert(history_id) {
        return;
    }
    if let Some(Err(e)) = crate::recorder::unless_skipped(&s, &s.skip_fetch, history_id, fill(&s, history_id, crate::capture::full)).await {
        warn!("history {history_id}: fetching missed segments: {e}");
    }
    s.end_progress(history_id, crate::Step::Fetching);
    s.youtube.filling.lock().unwrap().remove(&history_id);
}

/// Before a recording is joined: waits for a fetch still running, then tries the gaps left once more.
pub async fn finish_fill(s: &St, history_id: i64) {
    fetch_ended(s, history_id).await;
    fill_gaps(s.clone(), history_id).await;
}

/// Waits for a fetch of the recording's missed segments that is still running.
pub async fn fetch_ended(s: &St, history_id: i64) {
    while s.youtube.filling.lock().unwrap().contains(&history_id) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

type BoxErr = Box<dyn std::error::Error + Send + Sync>;

/// How far a fetch of `total` segments is after `done` of them; it shows 99 % at most, since the part is
/// still to be cut and saved.
pub fn fetch_percent(done: i64, total: i64) -> u8 {
    (done * 100 / total.max(1)).clamp(0, 99) as u8
}

/// A gap of a recording whose missing segments are known: `from_seq` up to, not including, `to_seq`.
#[derive(Debug)]
struct Gap {
    id: i64,
    from_at: i64,
    to_at: i64,
    from_seq: i64,
    to_seq: i64,
    cause: String,
}

impl Gap {
    fn head(&self) -> bool {
        self.cause == "head"
    }

    /// Where the gap's segments `first..end` go, `media` seconds of video: when that video begins, and from when to when
    /// it fills the gap. All of it when all were served, though their video may be a little shorter.
    fn place(&self, (first, end): (i64, i64), media: f64) -> (i64, i64, i64) {
        let segment = media / (end - first) as f64;
        // a missed start ends where the capture began; a gap between parts starts where the last one stopped
        let start = if self.head() {
            self.to_at - ((self.to_seq - end) as f64 * segment + media).round() as i64
        } else {
            self.from_at + ((first - self.from_seq) as f64 * segment).round() as i64
        };
        let within = |at: i64| at.clamp(self.from_at, self.to_at);
        let from = if first == self.from_seq { self.from_at } else { within(start) };
        let to = if end == self.to_seq { self.to_at } else { within(start + media.round() as i64) };
        (start, from, to)
    }
}

async fn fill(s: &St, history_id: i64, full: impl Fn(&Path) -> bool) -> Result<(), BoxErr> {
    let (video, quality, dir, login): (String, String, String, String) = s.db.lock().unwrap().query_row(
        "SELECT stream_id, COALESCE(quality, 'best'), file, login FROM history WHERE id = ?1",
        [history_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut tried = HashSet::new();
    // segments asked for so far, across all gaps: the percent shown counts them
    let mut done = 0;
    loop {
        // gaps whose segments are known; one more may close while this one downloads (a capture restart), and what is left
        // of one after a segment that wasn't served is one of its own
        let gaps: Vec<Gap> = s
            .db
            .lock()
            .unwrap()
            .prepare(
                "SELECT id, from_at, to_at, from_seq, to_seq, cause FROM gaps
                 WHERE history_id = ?1 AND filled = 0 AND from_seq IS NOT NULL AND to_seq > from_seq",
            )?
            .query_map([history_id], |r| {
                Ok(Gap { id: r.get(0)?, from_at: r.get(1)?, to_at: r.get(2)?, from_seq: r.get(3)?, to_seq: r.get(4)?, cause: r.get(5)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|g| !tried.contains(&g.id))
            .collect();
        let total = done + gaps.iter().map(|g| g.to_seq - g.from_seq).sum::<i64>();
        let Some(gap) = gaps.into_iter().next() else { return Ok(()) };
        tried.insert(gap.id);
        let template = playlist(s, &video, &quality).await?;
        // A folder no saved part has. Not by the part's number, which it only gets when it is saved (`save_part`): a part of
        // the capture that is dropped meanwhile gives its number back, and the next fetch would take the same folder.
        let saved: HashSet<PathBuf> =
            s.db.lock()
                .unwrap()
                .prepare("SELECT dir FROM recording_parts WHERE history_id = ?1")?
                .query_map([history_id], |r| r.get::<_, String>(0).map(PathBuf::from))?
                .collect::<rusqlite::Result<_>>()?;
        let part_dir = (1..).map(|n| Path::new(&dir).join(format!("v{n}"))).find(|folder| !saved.contains(folder)).unwrap();
        // a try that Tapedeck's end cut off may have left segments here, and the join takes every one in the folder
        crate::finalize::remove_parts(&part_dir).await;
        std::fs::create_dir_all(&part_dir)?;
        let progress = |n: i64| s.set_progress(history_id, crate::Step::Fetching, fetch_percent(done + n, total));
        let run = fetch_run(s, &template, &gap, &part_dir, &full, progress).await;
        if !matches!(run, Ok(Some(_))) {
            crate::finalize::remove_parts(&part_dir).await;
        }
        let Some(served) = run? else {
            done += gap.to_seq - gap.from_seq;
            continue;
        };
        done += served.1 - gap.from_seq;
        let media = crate::capture::listed_secs(&part_dir);
        let name: String = {
            let db = s.db.lock().unwrap();
            save_run(&db, history_id, &gap, &part_dir, served, media)?;
            db.query_row("SELECT COALESCE(display_name, login) FROM history WHERE id = ?1", [history_id], |r| r.get(0))?
        };
        let what = if gap.head() { "the start of the stream" } else { "a gap" };
        s.activity(
            "backfilled",
            &login,
            Some(history_id),
            format!("{name}: {what} fetched from YouTube ({})", crate::recorder::delay(media.round() as i64)),
        );
        s.changed("history");
    }
}

/// After this many segments in a row that couldn't be asked for, a fetch gives up: the connection is down.
const FAILED_IN_A_ROW: u32 = 3;

/// Fetches the first segments of `gap` that YouTube serves, up to the next it doesn't, into `part_dir`; which they are, if
/// there are any. An error when the disk is `full` or YouTube can't be reached.
async fn fetch_run(
    s: &St,
    template: &str,
    gap: &Gap,
    part_dir: &Path,
    full: impl Fn(&Path) -> bool,
    progress: impl Fn(i64),
) -> Result<Option<(i64, i64)>, BoxErr> {
    // the segments go through the same ffmpeg segmenter as a capture (streamlink also just writes
    // them one after another), so the parts join alike
    let mut ffmpeg = crate::recorder::spawn_segmenter(part_dir, std::process::Stdio::piped(), None)?;
    let mut input = ffmpeg.stdin.take().ok_or("ffmpeg has no input")?;
    let said = crate::finalize::said(ffmpeg.stderr.take().ok_or("ffmpeg has no errors")?);
    let clock = std::time::Instant::now();
    let mut pace = crate::capture::Pace::new(crate::recorder::download_rate(s).unwrap_or(0), 0);
    let (mut run, mut failed) = (None, 0);
    let fed: Result<(), BoxErr> = async {
        // ponytail: one segment at a time; a long missed start at 1080p takes a while
        for n in gap.from_seq..gap.to_seq {
            if full(part_dir) {
                return Err(crate::finalize::DISK_FULL.into());
            }
            progress(n - gap.from_seq);
            let bytes = match segment(s, &segment_url(template, n).ok_or("no segment number in the playlist")?).await {
                Ok(Some(bytes)) => bytes,
                _ if run.is_some() => return Ok(()),
                // out of the rewind window already: the rest still fills most of the gap
                Ok(None) => {
                    failed = 0;
                    continue;
                }
                Err(why) => {
                    failed += 1;
                    if failed == FAILED_IN_A_ROW {
                        return Err(why.into());
                    }
                    continue;
                }
            };
            tokio::io::AsyncWriteExt::write_all(&mut input, &bytes).await?;
            run = Some((run.map_or(n, |(first, _)| first), n + 1));
            let pause = pace.wait(bytes.len() as u64, clock.elapsed().as_millis() as u64);
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
        Ok(())
    }
    .await;
    drop(input);
    if fed.is_err() {
        // waited for, so its folder can go
        let _ = ffmpeg.kill().await;
    }
    let segmented = ffmpeg.wait().await?.success();
    fed?;
    if run.is_some() && !segmented {
        warn!("{}: ffmpeg can't cut its segments: {}", part_dir.display(), said.await.unwrap_or_default().trim());
        return Ok(None);
    }
    Ok(run)
}

/// A segment, or `None` when YouTube doesn't serve it (any more). A request that fails, or one YouTube is too busy for, is
/// tried again: a missed start is thousands of them.
async fn segment(s: &St, url: &str) -> Result<Option<axum::body::Bytes>, String> {
    const TRIES: u32 = 3;
    let mut tries = 1;
    loop {
        let why = match async { s.http.get(url).send().await?.error_for_status()?.bytes().await }.await {
            Ok(bytes) => return Ok(Some(bytes)),
            // the address is signed
            Err(e) => e.without_url(),
        };
        if why.status().is_some_and(|code| code.is_client_error() && code != reqwest::StatusCode::TOO_MANY_REQUESTS) {
            return Ok(None);
        }
        if tries == TRIES {
            return Err(why.to_string());
        }
        tokio::time::sleep(Duration::from_secs(if cfg!(test) { 0 } else { 2 }) * tries).await;
        tries += 1;
    }
}

/// Saves the part that segments `served` of `gap` were fetched into, `media` seconds of video. Only their stretch of the
/// gap is filled: what lies before them wasn't served and won't be any more, so it loses its segment numbers, and what
/// lies after them is a gap of its own that is still to be asked for.
fn save_run(db: &rusqlite::Connection, history_id: i64, gap: &Gap, dir: &Path, served: (i64, i64), media: f64) -> rusqlite::Result<()> {
    let (start, from, to) = gap.place(served, media);
    let tx = db.unchecked_transaction()?;
    save_part(&tx, history_id, dir, (start, start + media.round() as i64), (served.0, served.1 - 1))?;
    crate::finalize::keeping_places(&tx, history_id, || {
        tx.execute(
            "UPDATE gaps SET from_at = ?2, to_at = ?3, from_seq = ?4, to_seq = ?5, filled = 1 WHERE id = ?1",
            rusqlite::params![gap.id, from, to, served.0, served.1],
        )?;
        let missing = [(gap.from_at, from, None), (to, gap.to_at, Some((served.1, gap.to_seq)))];
        for (from_at, to_at, segments) in missing.into_iter().filter(|(from, to, _)| from < to) {
            let (from_seq, to_seq) = segments.unzip();
            tx.execute(
                "INSERT INTO gaps(history_id, cause, from_at, to_at, from_seq, to_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![history_id, gap.cause, from_at, to_at, from_seq, to_seq],
            )?;
        }
        if gap.head() {
            // what a later run of the same missed start fills lies after this
            tx.execute("UPDATE history SET started_at = MIN(started_at, ?2) WHERE id = ?1", rusqlite::params![history_id, start])?;
        }
        Ok(())
    })?;
    tx.commit()
}

/// Saves a fetched part under the recording's next number. That is taken here and not when the fetch began: the
/// capture may have opened a part of its own since (a restart), and two parts can't share a number.
fn save_part(db: &rusqlite::Connection, history_id: i64, dir: &Path, at: (i64, i64), seqs: (i64, i64)) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod, first_seq, last_seq)
         SELECT ?1, COALESCE(MAX(idx), 0) + 1, ?2, ?3, ?4, 1, ?5, ?6 FROM recording_parts WHERE history_id = ?1",
        rusqlite::params![history_id, dir.to_string_lossy(), at.0, at.1, seqs.0, seqs.1],
    )
}

/// How long streamlink may look for a video's playlist.
const LOOKUP_SECS: u64 = 60;

/// What streamlink is told to print the address of a video's media playlist: with the member's cookies like the
/// capture (`recorder::streamlink_args`), or it finds no members-only stream.
fn playlist_args(video: &str, quality: &str, cookies: Option<&Path>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(cookies) = cookies {
        args.extend(["--http-cookies-file".to_string(), cookies.display().to_string()]);
    }
    let watch = format!("https://www.youtube.com/watch?v={video}");
    args.extend(["--stream-url".to_string(), watch, crate::recorder::stream_selector(quality)]);
    args
}

/// streamlink's answer to `--stream-url`: the playlist's address, or the last thing it said instead, which goes to the
/// log: without the addresses in it, as they are signed.
fn stream_url(found: bool, said: &str) -> Result<String, String> {
    let said = said.trim();
    if found && said.starts_with("https://") {
        return Ok(said.to_string());
    }
    let why = said.lines().next_back().unwrap_or("streamlink said nothing");
    Err(why.split(' ').filter(|word| !word.contains('/')).collect::<Vec<_>>().join(" "))
}

/// The address of a segment of the video's media playlist at the recording's quality. streamlink finds
/// the playlist while the stream is live; afterwards the last one found is used.
async fn playlist(s: &St, video: &str, quality: &str) -> Result<String, BoxErr> {
    let mut streamlink = tokio::process::Command::new("streamlink");
    // a fetch the user skips is dropped while it waits here (`unless_skipped`): the lookup ends with it
    streamlink.args(playlist_args(video, quality, cookies_file(s).as_deref())).kill_on_drop(true);
    let found = match tokio::time::timeout(Duration::from_secs(LOOKUP_SECS), streamlink.logged().output()).await {
        Ok(out) => {
            let out = out?;
            stream_url(out.status.success(), &String::from_utf8_lossy(&out.stdout))
        }
        Err(_) => Err(format!("streamlink didn't answer within {LOOKUP_SECS} s")),
    };
    let url = match found {
        Ok(fresh) => {
            s.youtube.playlists.lock().unwrap().insert(video.to_string(), fresh.clone());
            fresh
        }
        Err(why) => {
            let seen = s.youtube.playlists.lock().unwrap().get(video).cloned();
            seen.ok_or_else(|| format!("no playlist was seen before, and streamlink found none: {why}"))?
        }
    };
    // the address is signed, and the error goes to the log
    let text = async { s.http.get(url).send().await?.error_for_status()?.text().await }.await.map_err(reqwest::Error::without_url)?;
    Ok(segment_template(&text).ok_or("no segments in the playlist")?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::youtube_fixture as fixture;
    use axum::{
        body::Bytes,
        http::{StatusCode, Uri},
        response::IntoResponse,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn parses_inputs() {
        let channel = |id: &str| Some(Input::Channel(id.to_string()));
        let video = |id: &str| Some(Input::Video(id.to_string()));
        let url = |u: &str| Some(Input::Url(u.to_string()));
        assert_eq!(parse_input("yt:UCSJ4gkVC6NrvII8umztf0Ow"), channel("UCSJ4gkVC6NrvII8umztf0Ow"));
        assert_eq!(parse_input("https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow/streams"), channel("UCSJ4gkVC6NrvII8umztf0Ow"));
        assert_eq!(parse_input("@LofiGirl"), url("https://www.youtube.com/@LofiGirl"));
        assert_eq!(parse_input("youtube.com/@LofiGirl/live"), url("https://www.youtube.com/@LofiGirl"));
        assert_eq!(parse_input("https://www.youtube.com/c/LofiGirl"), url("https://www.youtube.com/c/LofiGirl"));
        assert_eq!(parse_input("https://www.youtube.com/watch?v=jfKfPfyJRdk&t=10"), video("jfKfPfyJRdk"));
        assert_eq!(parse_input("https://m.youtube.com/watch?feature=share&v=jfKfPfyJRdk"), video("jfKfPfyJRdk"));
        assert_eq!(parse_input("https://youtu.be/jfKfPfyJRdk?si=abc"), video("jfKfPfyJRdk"));
        assert_eq!(parse_input("https://www.youtube.com/live/jfKfPfyJRdk"), video("jfKfPfyJRdk"));
        // Twitch and nonsense stay out
        assert_eq!(parse_input("shroud"), None);
        assert_eq!(parse_input("twitch.tv/shroud"), None);
        assert_eq!(parse_input("yt:uc123"), None);
        assert_eq!(parse_input("https://www.youtube.com/watch?v=short"), None);
        assert_eq!(parse_input("@"), None);
    }

    #[test]
    fn reads_video_states() {
        let (channel, live) = parse_player(&fixture("player_live.json")).unwrap();
        assert_eq!(channel, "UCSJ4gkVC6NrvII8umztf0Ow");
        let Video::Live(st) = live else { panic!("not live: {live:?}") };
        assert_eq!(
            (st.id.as_str(), st.user_login.as_str(), st.user_name.as_str()),
            ("rFZHOHl-L8A", "yt:UCSJ4gkVC6NrvII8umztf0Ow", "@LofiGirl")
        );
        assert_eq!((st.game_name.as_str(), st.started_at.as_str()), ("Music", "2026-08-19T07:43:43+00:00"));
        assert!(st.title.starts_with("lofi hip hop radio"));

        let (_, upcoming) = parse_player(&fixture("player_upcoming.json")).unwrap();
        assert_eq!(upcoming, Video::Upcoming { at: 1793743200, title: "US midterms 2026 | Full Sky News coverage and analysis".into() });
        let mut members = fixture("player_members.json");
        assert!(matches!(parse_player(&members).unwrap().1, Video::Members { live: None, .. }));
        members["microformat"]["playerMicroformatRenderer"]["liveBroadcastDetails"]["isLiveNow"] = json!(true);
        let Video::Members { live: Some(st), .. } = parse_player(&members).unwrap().1 else { panic!("not live") };
        assert_eq!((st.id.as_str(), st.started_at.as_str()), ("Pw0wchRQJac", "2026-10-31T09:03:03+00:00"));
        assert_eq!(parse_player(&fixture("player_postlive.json")).unwrap().1, Video::Over);
        assert_eq!(parse_player(&fixture("player_ended.json")).unwrap().1, Video::Over);
        assert_eq!(parse_player(&fixture("player_removed.json")), None);
        assert!(removed(&fixture("player_removed.json")));
        assert!(!removed(&fixture("player_ended.json")));
        assert!(!removed(&fixture("player_members.json")));
        let bot_check = json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "Sign in to confirm you’re not a bot" } });
        assert!(!removed(&bot_check));
        assert_eq!(parse_player(&json!({})), None);
    }

    #[test]
    fn reads_a_channels_live_tab() {
        let channel = parse_streams_tab(&fixture("browse_streams.json")).unwrap();
        assert_eq!((channel.id.as_str(), channel.title.as_str()), ("UCoMdktPbSTixAyNGwb-UYkQ", "Sky News"));
        assert_eq!(channel.handle.as_deref(), Some("@SkyNews"));
        assert_eq!(channel.live, ["umLWFz4izTM"]);
        assert_eq!(channel.upcoming, ["WUTDiO_fXdE", "uUlaGqAOmIc", "lhETyqyCY5Q"]);
    }

    #[test]
    fn reads_a_channels_past_streams() {
        let now = 1_000_000_000;
        let past = parse_past_streams(&fixture("browse_streams.json"), now);
        // the ended ones only, newest first as the tab lists them; the live and the announced ones aren't past
        let rows: Vec<_> = past.iter().map(|p| (p.id.as_str(), p.secs, p.started_at)).collect();
        assert_eq!(rows, [("qL0wnGz_-wg", 2187, now - 3 * 3600), ("l-z5wPukE48", 2275, now - 3 * 3600)]);
        assert!(past[0].title.starts_with("Unrest sweeps across European cities"));
        assert_eq!(past[0].thumbnail, "https://i.ytimg.com/vi/qL0wnGz_-wg/hqdefault.jpg");
        assert_eq!(ago("Streamed 1 day ago", now), Some(now - 86400));
        assert_eq!(ago("Streamed 2 weeks ago", now), Some(now - 14 * 86400));
        assert_eq!(ago("40K views", now), None);
        assert_eq!(ago(&format!("Streamed {} hours ago", i64::MAX), now), None);
        assert_eq!(length(&["9"; 13].join(":")), None);
        assert_eq!(length("1:02:03"), Some(3723));
        assert_eq!(length("LIVE"), None);
    }

    #[test]
    fn reads_a_past_stream() {
        let ended = parse_past(&fixture("player_ended.json")).unwrap();
        assert_eq!((ended.channel.as_str(), ended.author.as_str(), ended.members), ("UCoMdktPbSTixAyNGwb-UYkQ", "Sky News", false));
        assert_eq!((ended.stream.id.as_str(), ended.stream.secs, ended.stream.started_at), ("qL0wnGz_-wg", 2186, 1793453853));
        assert!(parse_past(&fixture("player_postlive.json")).is_some());
        assert!(parse_past(&fixture("player_members.json")).unwrap().members);
        for still in ["player_live.json", "player_upcoming.json", "player_removed.json"] {
            assert!(parse_past(&fixture(still)).is_none(), "{still}");
        }
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn cuts_a_downloaded_video_into_a_part() {
        let part = crate::test_path("past-cut");
        crate::test_video(8, &part, &["-movflags", "+faststart", "source.mp4"]);
        cut(&part, "source.mp4").await.unwrap();
        let got: f64 = crate::finalize::read_segments(vec![(part.clone(), 0, true)]).await.unwrap().iter().map(|seg| seg.duration).sum();
        assert!((7.5..=8.5).contains(&got), "{got}");
        assert!(!part.join("source.mp4").exists());
    }

    #[tokio::test]
    async fn a_download_that_is_given_up_takes_what_it_started_along() {
        use tokio::io::AsyncReadExt;
        // a shell whose child holds its stdout open for a minute
        #[cfg(windows)]
        let mut shell = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        shell.args(["/C", "ping -n 60 127.0.0.1 & rem"]);
        #[cfg(unix)]
        let mut shell = tokio::process::Command::new("sh");
        #[cfg(unix)]
        shell.args(["-c", "echo on; sleep 60; true"]).process_group(0);
        let mut tool = shell.stdout(std::process::Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let mut out = tool.stdout.take().unwrap();
        out.read_u8().await.unwrap();
        drop(super::Group(tool.id()));
        drop(tool);
        let rest = tokio::time::timeout(Duration::from_secs(10), out.read_to_end(&mut Vec::new())).await;
        assert!(rest.is_ok(), "its child runs on");
    }

    #[test]
    fn builds_yt_dlp_arguments() {
        let args = past_args("qL0wnGz_-wg", "720p", None, None);
        // a config of the server's user mustn't send the file elsewhere or run anything
        assert_eq!(args[0], "--ignore-config");
        assert_eq!(args.last().unwrap(), "https://www.youtube.com/watch?v=qL0wnGz_-wg");
        assert!(args.windows(2).any(|w| w == ["-S", "res:720"]), "{args:?}");
        assert!(!args.contains(&"--cookies".to_string()));
        assert!(!args.contains(&"--limit-rate".to_string()));
        assert!(!past_args("qL0wnGz_-wg", "best", None, None).contains(&"-S".to_string()));
        assert!(past_args("qL0wnGz_-wg", "worst", None, None).windows(2).any(|w| w == ["-S", "+res"]));
        let with = past_args("qL0wnGz_-wg", "best", Some(Path::new("c.txt")), None);
        assert!(with.windows(2).any(|w| w == ["--cookies", "c.txt"]));
        // 1.5 MB/s
        let limited = past_args("qL0wnGz_-wg", "best", None, Some(1_500_000));
        assert!(limited.windows(2).any(|w| w == ["--limit-rate", "1500000"]), "{limited:?}");
        // the video first, then its sound
        assert_eq!((past_percent(0, 50.0), past_percent(1, 0.0), past_percent(1, 100.0)), (45, 90, 100));
        // what yt-dlp prints of its progress: the percent alone ("download:" picks the kind of line, it isn't printed)
        assert_eq!((progress_line(" 73.1%"), progress_line("100.0%")), (Some(73.1), Some(100.0)));
        assert_eq!(progress_line("[youtube] qL0wnGz_-wg: Downloading webpage"), None);
        // YouTube refuses a download now and then and serves the next try
        assert!(refused("ERROR: unable to download video data: HTTP Error 403: Forbidden"));
        assert!(!refused("ERROR: [youtube] qL0wnGz_-wg: Private video"));
    }

    #[test]
    fn addresses_segments_by_number() {
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:196064\n#EXTINF:5.0,\n\
                        https://rr4.googlevideo.com/videoplayback/id/x.3/itag/91/sq/196064/goap/a/file/seg.ts\n\
                        #EXTINF:5.0,\nhttps://rr4.googlevideo.com/videoplayback/id/x.3/itag/91/sq/196065/goap/a/file/seg.ts\n";
        let template = segment_template(playlist).unwrap();
        assert!(template.contains("/sq/196065/")); // the last one
        assert_eq!(segment_url(&template, 7).unwrap(), "https://rr4.googlevideo.com/videoplayback/id/x.3/itag/91/sq/7/goap/a/file/seg.ts");
        assert_eq!(segment_template("#EXTM3U\n"), None);
        assert_eq!(segment_url("https://example.com/seg.ts", 7), None);
    }

    #[test]
    fn counts_fetched_segments() {
        assert_eq!((fetch_percent(0, 300), fetch_percent(150, 300), fetch_percent(300, 300)), (0, 50, 99)); // saved after the last
        assert_eq!(fetch_percent(0, 0), 0);
    }

    #[test]
    fn reads_when_cookies_expire() {
        let line = |domain: &str, name: &str, expires: i64| format!("{domain}\tTRUE\t/\tTRUE\t{expires}\t{name}\tvalue");
        let file = [
            "# Netscape HTTP Cookie File".to_string(),
            line(".youtube.com", "PREF", 1700000000),
            format!("#HttpOnly_{}", line(".youtube.com", "LOGIN_INFO", 1900000000)),
            line(".youtube.com", "SAPISID", 1850000000),
            line(".google.com", "SID", 1600000000), // another site's
        ]
        .join("\r\n");
        assert_eq!(cookies_expire(&file), Ok(Some(1850000000)));
        assert_eq!(cookies_expire(&line(".youtube.com", "SID", 0)), Ok(None)); // a session cookie
        assert!(cookies_expire(&line(".youtube.com", "PREF", 1700000000)).is_err()); // signed out
        assert!(cookies_expire("not a cookies file").is_err());
    }

    /// A state whose InnerTube requests `reply` answers from the endpoint and request body; `None` fails it.
    pub(crate) async fn mock(reply: impl Fn(&str, &Value) -> Option<Value> + Clone + Send + Sync + 'static) -> St {
        let app = axum::Router::new().fallback(move |uri: Uri, body: Bytes| {
            let reply = reply.clone();
            async move {
                let body = serde_json::from_slice(&body).unwrap_or_default();
                match reply(uri.path().trim_start_matches("/youtubei/v1/"), &body) {
                    Some(v) => axum::Json(v).into_response(),
                    // as YouTube does for an address that leads nowhere
                    None if uri.path().ends_with("navigation/resolve_url") => StatusCode::NOT_FOUND.into_response(),
                    None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                }
            }
        });
        crate::mock_state(&crate::test_serve(app).await)
    }

    /// `player` for the fixtures' videos, by id; `removed0000` is a deleted one.
    pub(crate) fn player(body: &Value) -> Option<Value> {
        if body["videoId"] == "removed0000" {
            return Some(fixture("player_removed.json"));
        }
        ["live", "upcoming", "members", "ended", "postlive"]
            .iter()
            .map(|f| fixture(&format!("player_{f}.json")))
            .find(|v| v["videoDetails"]["videoId"] == body["videoId"])
    }

    pub(crate) fn watch(id: &str) -> Option<Value> {
        Some(json!({ "endpoint": { "watchEndpoint": { "videoId": id } } }))
    }

    fn viewer_count() -> Option<Value> {
        Some(json!({ "actions": [
            { "updateDateTextAction": {} },
            { "updateViewershipAction": { "viewCount": { "videoViewCountRenderer": { "originalViewCount": "6188" } } } }
        ] }))
    }

    #[tokio::test]
    async fn reports_failed_innertube_requests() {
        let s = mock(|endpoint, body| match endpoint {
            "player" => player(body),
            "browse" => Some(json!({})),
            _ => None,
        })
        .await;
        assert!(matches!(video(&s, "rFZHOHl-L8A").await, Ok((_, Video::Live(_)))));
        let failed = video(&s, "unknown0000").await.unwrap_err();
        // what failed, without the InnerTube address the UI would show
        assert!(failed.starts_with("YouTube didn't answer: ") && !failed.contains("youtubei"), "{failed}");
        assert_eq!(video(&s, "removed0000").await.unwrap_err(), "YouTube video removed0000 not found");
        assert_eq!(channel(&s, "UCnone").await.unwrap_err(), "YouTube channel UCnone not found");
    }

    #[tokio::test]
    async fn resolves_channels_and_videos() {
        let s = mock(|endpoint, body| match (endpoint, body["url"].as_str()) {
            ("player", _) => player(body),
            ("navigation/resolve_url", Some("https://www.youtube.com/@LofiGirl")) => Some(fixture("resolve_handle.json")),
            ("navigation/resolve_url", Some("https://www.youtube.com/@live")) => watch("rFZHOHl-L8A"),
            ("navigation/resolve_url", Some("https://www.youtube.com/@elsewhere")) => Some(json!({ "endpoint": { "urlEndpoint": {} } })),
            // a handle nobody has: YouTube answers 404
            _ => None,
        })
        .await;
        let lofi = || "UCSJ4gkVC6NrvII8umztf0Ow".to_string();
        let url = |u: &str| Input::Url(format!("https://www.youtube.com/{u}"));
        assert_eq!(resolve(&s, Input::Channel("UCx".into())).await, Ok(("UCx".into(), None)));
        assert_eq!(resolve(&s, Input::Video("rFZHOHl-L8A".into())).await, Ok((lofi(), Some("rFZHOHl-L8A".into()))));
        assert_eq!(resolve(&s, url("@LofiGirl")).await, Ok((lofi(), None)));
        assert_eq!(resolve(&s, url("@live")).await, Ok((lofi(), Some("rFZHOHl-L8A".into()))));
        let nobody = resolve(&s, url("@nobody")).await.unwrap_err();
        assert_eq!(nobody, Error::NoChannel("https://www.youtube.com/@nobody".into()));
        assert_eq!(nobody.to_string(), "No YouTube channel at https://www.youtube.com/@nobody");
        assert!(matches!(resolve(&s, url("@elsewhere")).await, Err(Error::NoChannel(_))));
    }

    #[tokio::test]
    async fn polls_live_upcoming_and_members_only_streams() {
        let s = mock(|endpoint, body| match endpoint {
            "player" => player(body),
            "updated_metadata" => viewer_count(),
            "navigation/resolve_url" => match body["url"].as_str()?.trim_start_matches("https://www.youtube.com/channel/") {
                "lofi/live" => watch("rFZHOHl-L8A"),
                "sky/live" => watch("WUTDiO_fXdE"),
                "members/live" => watch("Pw0wchRQJac"),
                "offline/live" => Some(fixture("resolve_handle.json")),
                _ => None,
            },
            _ => None,
        })
        .await;
        let keys = ["yt:lofi", "yt:sky", "yt:members", "yt:offline", "yt:down"].map(String::from);
        let known = [("yt:lofi", "rFZHOHl-L8A"), ("yt:old", "qL0wnGz_-wg"), ("yt:removed", "removed0000"), ("yt:gone", "unknown0000")]
            .map(|(k, v)| (k.to_string(), v.to_string()));
        let out = status(&s, &keys, &known).await;
        let live: Vec<(&str, &str, u64)> =
            out.live.iter().flat_map(|(k, v)| v.iter().map(move |st| (k.as_str(), st.id.as_str(), st.viewer_count))).collect();
        assert_eq!(live, [("yt:lofi", "rFZHOHl-L8A", 6188)]); // found and known: there once
        assert_eq!(out.upcoming, HashSet::from(["WUTDiO_fXdE".to_string()]));
        assert_eq!(out.members.iter().map(|m| (m.0.as_str(), m.1.as_str())).collect::<Vec<_>>(), [("yt:members", "Pw0wchRQJac")]);
        // a request that failed leaves its channel unknown; a video that was removed is over, like the one that ended
        assert_eq!(out.failed, HashSet::from(["yt:down".to_string(), "yt:gone".to_string()]));
        // the others answered, so nothing is wrong with YouTube itself
        assert_eq!(out.error, None);
        assert!(status(&s, &keys[4..], &[]).await.error.is_some_and(|e| e.starts_with("YouTube ")));
    }

    #[tokio::test]
    async fn records_members_only_streams_with_cookies() {
        let s = mock(|endpoint, body| match endpoint {
            "player" => {
                let mut v = player(body)?;
                v["microformat"]["playerMicroformatRenderer"]["liveBroadcastDetails"]["isLiveNow"] = json!(true);
                Some(v)
            }
            "updated_metadata" => viewer_count(),
            _ => None,
        })
        .await;
        let known = [("yt:members".to_string(), "Pw0wchRQJac".to_string())];
        let out = status(&s, &[], &known).await;
        assert_eq!((out.members.len(), out.live.len()), (1, 0));
        save_cookies(&s, "cookies").unwrap();
        let out = status(&s, &[], &known).await;
        assert_eq!((out.members.len(), out.live["yt:members"][0].id.as_str()), (0, "Pw0wchRQJac"));
    }

    #[tokio::test]
    async fn refreshes_viewers_every_few_minutes() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        // only the first request is answered
        let s = mock(move |_, _| if counted.fetch_add(1, Ordering::SeqCst) == 0 { viewer_count() } else { None }).await;
        assert_eq!(viewers(&s, "v").await, 6188);
        assert_eq!(viewers(&s, "v").await, 6188);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        s.youtube.viewers.lock().unwrap().get_mut("v").unwrap().1 -= VIEWERS_SECS;
        assert_eq!(viewers(&s, "v").await, 6188); // the refresh failed: the last count stays
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(viewers(&s, "w").await, 0);
    }

    #[tokio::test]
    async fn looks_up_channels_and_their_announced_streams() {
        let soon = now() + 3600;
        let s = mock(move |endpoint, body| match (endpoint, body["videoId"].as_str()) {
            ("browse", _) if body["browseId"] == "UCoMdktPbSTixAyNGwb-UYkQ" => Some(fixture("browse_streams.json")),
            ("player", Some("umLWFz4izTM")) => Some(fixture("player_live.json")),
            // removed since the tab was read
            ("player", Some("lhETyqyCY5Q")) => Some(fixture("player_removed.json")),
            ("player", Some(id @ ("WUTDiO_fXdE" | "uUlaGqAOmIc"))) => {
                let mut v = fixture("player_upcoming.json");
                let at = if id == "WUTDiO_fXdE" { soon } else { soon + 30 * 86400 }; // a far-off placeholder
                let slate = &mut v["playabilityStatus"]["liveStreamability"]["liveStreamabilityRenderer"]["offlineSlate"];
                slate["liveStreamOfflineSlateRenderer"]["scheduledStartTime"] = json!(at.to_string());
                Some(v)
            }
            _ => None,
        })
        .await;
        let sky = "yt:UCoMdktPbSTixAyNGwb-UYkQ".to_string();
        let (channel, stream) = lookup(&s, &sky).await.unwrap();
        assert_eq!((channel.title.as_str(), stream.unwrap().id.as_str()), ("Sky News", "rFZHOHl-L8A"));
        assert!(lookup(&s, "yt:UCnone").await.is_err());
        let title = "US midterms 2026 | Full Sky News coverage and analysis".to_string();
        let stream = Announced { start: soon, end: None, title, category: None };
        assert_eq!(announced(&s, &sky, 86400).await, Ok(vec![stream]));
        assert!(announced(&s, "yt:UCnone", 86400).await.is_err());
        // a video that couldn't be asked about: what the channel announces isn't known, rather than one stream fewer
        let s = mock(|endpoint, _| (endpoint == "browse").then(|| fixture("browse_streams.json"))).await;
        assert!(announced(&s, &sky, 86400).await.is_err());
    }

    #[tokio::test]
    async fn notices_recordings_whose_video_is_gone() {
        let s = mock(|endpoint, body| if endpoint == "player" { player(body) } else { None }).await;
        crate::seed(
            &s,
            "INSERT INTO history(id, login, stream_id, title, started_at, status) VALUES
                    (1, 'yt:sky', 'removed0000', 'Election night', 0, 'done'),
                    (2, 'yt:sky', 'qL0wnGz_-wg', 'Morning news', 0, 'done'),
                    (3, 'yt:sky', 'unknown0000', 'Unreachable', 0, 'done'),
                    (4, 'chan', 'removed0000', 'On Twitch', 0, 'done');",
        );
        check_sources(&s).await;
        let db = s.db.lock().unwrap();
        let checked: Vec<(i64, bool, bool)> = db
            .prepare("SELECT id, source_checked_at IS NOT NULL, source_gone_at IS NOT NULL FROM history ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(checked, [(1, true, true), (2, true, false), (3, false, false), (4, false, false)]);
        let text: String =
            db.query_row("SELECT text FROM activity WHERE kind = 'source_gone' AND history_id = 1", [], |r| r.get(0)).unwrap();
        assert!(text.contains("\"Election night\" is no longer available on YouTube"));
    }

    #[test]
    fn a_fetched_part_takes_its_number_when_it_is_saved() {
        let db = crate::db::test_db();
        // the capture started again (p2) while the gap before it was fetched into v2
        db.execute_batch(
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, 'p1', 1000, 1100);
             INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 2, 'p2', 1110), (2, 7, 'p7', 0);",
        )
        .unwrap();
        save_part(&db, 1, Path::new("v2"), (1100, 1104), (20, 21)).unwrap();
        let part = |dir: &str, column: &str| {
            let sql = format!("SELECT {column} FROM recording_parts WHERE history_id = 1 AND dir = ?1");
            db.query_row(&sql, [dir], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!((part("p2", "idx"), part("v2", "idx")), (2, 3));
        assert_eq!((part("v2", "started_at"), part("v2", "ended_at"), part("v2", "from_vod")), (1100, 1104, 1));
        assert_eq!((part("v2", "first_seq"), part("v2", "last_seq")), (20, 21));
    }

    #[test]
    fn asks_streamlink_for_the_playlist_as_the_capture_does() {
        let args = playlist_args("qL0wnGz_-wg", "720p", None);
        assert_eq!(args, ["--stream-url", "https://www.youtube.com/watch?v=qL0wnGz_-wg", "720p60,720p30,720p,best"]);
        // a members-only stream is found only with the member's cookies
        let member = playlist_args("qL0wnGz_-wg", "best", Some(Path::new("c.txt")));
        assert_eq!(member[..2], ["--http-cookies-file", "c.txt"]);
        assert_eq!(stream_url(true, "https://a.example/index.m3u8\n").unwrap(), "https://a.example/index.m3u8");
        // what it says instead is why nothing was fetched
        assert_eq!(stream_url(false, "error: No playable streams found\n").unwrap_err(), "error: No playable streams found");
        assert_eq!(stream_url(true, "").unwrap_err(), "streamlink said nothing");
        // but without the signed address, which streamlink repeats as a path
        let refused =
            "error: Unable to open URL: https://a.example/sig/abc (Max retries exceeded with url: /sig/abc (Caused by a timeout))";
        let why = "error: Unable to open URL: (Max retries exceeded with url: (Caused by a timeout))";
        assert_eq!(stream_url(false, refused).unwrap_err(), why);
    }

    #[tokio::test]
    async fn fetches_gaps_once_per_recording() {
        let s = crate::test_state();
        s.youtube.filling.lock().unwrap().insert(1);
        s.set_progress(1, crate::Step::Fetching, 40);
        fill_gaps(s.clone(), 1).await; // another fetch is running
        assert!(s.progress.lock().unwrap().contains_key(&1));
        s.youtube.filling.lock().unwrap().remove(&1);
        fill_gaps(s.clone(), 1).await; // no such recording: nothing to fetch, and the progress ends
        assert!(s.progress.lock().unwrap().is_empty());
        assert!(s.youtube.filling.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_recording_too_short_to_keep_goes_once_its_fetch_has_stopped() {
        let s = crate::test_state();
        let dir = crate::test_path("short-fetching");
        std::fs::create_dir_all(dir.join("p1")).unwrap();
        crate::seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, file, started_at, ended_at, status) VALUES (1, 'yt:sky', '{d}', 1000, 1060, 'processing');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, '{d}/p1', 1000, 1060);",
                d = dir.display()
            ),
        );
        let rules = crate::channels::Rules { min_minutes: Some(5), ..Default::default() };
        crate::set_rules(&s, "yt:sky", &rules);
        // still running, it would save its part for the next recording, which gets the id 1
        s.youtube.filling.lock().unwrap().insert(1);
        let thrown_away = tokio::spawn({
            let s = s.clone();
            async move { crate::finalize::finalize(&s, 1).await }
        });
        crate::until(|| s.skip_fetch.lock().unwrap().contains(&1)).await;
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM history"), 1);
        s.youtube.filling.lock().unwrap().remove(&1);
        thrown_away.await.unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM history"), 0);
        assert!(!dir.exists() && s.skip_fetch.lock().unwrap().is_empty());
    }

    #[test]
    fn a_gap_is_filled_only_where_youtube_served_it() {
        let gap = |cause: &str| Gap { id: 1, from_at: 1000, to_at: 1040, from_seq: 10, to_seq: 20, cause: cause.into() };
        // all of it: the gap as it was, though its video is a little shorter
        assert_eq!(gap("interrupted").place((10, 20), 38.0), (1000, 1000, 1040));
        // a missed start ends where the capture began, whenever the stream is said to have started
        assert_eq!(gap("head").place((10, 20), 38.0), (1002, 1000, 1040));
        // each with a viewer who stands 50 s after the gap, and one who marked it as unwatched
        for (cause, started_at, position) in [("interrupted", 900, 150), ("head", 1040, 50)] {
            let db = crate::db::test_db();
            db.execute_batch(&format!(
                "INSERT INTO history(id, login, started_at, status) VALUES (1, 'yt:sky', {started_at}, 'recording');
                 INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, {position}, 0), ('viewer', 1, 0, 0);
                 INSERT INTO gaps(id, history_id, from_at, to_at, cause, from_seq, to_seq) VALUES (1, 1, 1000, 1040, '{cause}', 10, 20)"
            ))
            .unwrap();
            // the first segments have left the rewind window, and the last ones failed
            save_run(&db, 1, &gap(cause), Path::new("v1"), (13, 18), 20.0).unwrap();
            let rows = |sql: &str| -> Vec<(i64, i64, Option<i64>, Option<i64>)> {
                let mut rows = db.prepare(sql).unwrap();
                let rows = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
                rows.map(Result::unwrap).collect()
            };
            let gaps =
                |filled: i64| rows(&format!("SELECT from_at, to_at, from_seq, to_seq FROM gaps WHERE filled = {filled} ORDER BY from_at"));
            assert_eq!(gaps(1), [(1012, 1032, Some(13), Some(18))]);
            assert_eq!(gaps(0), [(1000, 1012, None, None), (1032, 1040, Some(18), Some(20))]);
            assert_eq!(rows("SELECT started_at, ended_at, first_seq, last_seq FROM recording_parts"), [(1012, 1032, Some(13), Some(17))]);
            let place = |viewer: &str| {
                db.query_row("SELECT position FROM watch_progress WHERE viewer = ?1", [viewer], |r| r.get::<_, f64>(0)).unwrap() as i64
            };
            assert_eq!((place("admin"), place("viewer")), (position + 20, 0), "{cause}");
        }
    }

    /// Recording 1 in `dir`, which began at 1000, of a video whose segments answer as `segment` says.
    async fn recording_to_fill(dir: &Path, segment: impl Fn(&str) -> axum::response::Response + Clone + Send + Sync + 'static) -> St {
        std::fs::create_dir_all(dir).unwrap();
        let app = axum::Router::new().fallback(move |uri: Uri, headers: axum::http::HeaderMap| {
            let segment = segment.clone();
            async move {
                match uri.path() {
                    "/playlist.m3u8" => {
                        format!("#EXTM3U\n#EXTINF:4.0,\nhttp://{}/sq/20/seg.ts\n", headers["host"].to_str().unwrap()).into_response()
                    }
                    path => segment(path),
                }
            }
        });
        let base = crate::test_serve(app).await;
        let s = crate::test_state();
        // not a video id, so streamlink finds nothing without asking YouTube and the playlist seen before is used
        s.youtube.playlists.lock().unwrap().insert("x".into(), format!("{base}/playlist.m3u8"));
        crate::exec(
            &s,
            "INSERT INTO history(id, login, display_name, stream_id, file, started_at, status)
                 VALUES (1, 'yt:sky', 'Sky News', 'x', ?1, 1000, 'recording')",
            [dir.to_string_lossy()],
        );
        s
    }

    /// 4 s of video as one MPEG-TS segment.
    fn four_seconds(name: &str) -> Bytes {
        let dir = crate::test_path(name);
        crate::test_video(4, &dir, &["-f", "mpegts", "source.ts"]);
        Bytes::from(std::fs::read(dir.join("source.ts")).unwrap())
    }

    #[tokio::test]
    #[ignore = "runs streamlink"]
    async fn a_failed_playlist_doesnt_tell_its_signed_address() {
        let app = axum::Router::new().fallback(|| async { StatusCode::FORBIDDEN });
        let s = crate::test_state();
        let address = format!("{}/ip/203.0.113.7/sig/abc", crate::test_serve(app).await);
        // not a video id: as in `recording_to_fill`
        s.youtube.playlists.lock().unwrap().insert("x".into(), address);
        let why = playlist(&s, "x", "best").await.unwrap_err().to_string();
        assert!(why.contains("403") && !why.contains("http://"), "{why}");
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg and streamlink"]
    async fn a_fetch_never_takes_a_saved_parts_folder() {
        let dir = crate::test_path("yt-fill-folder");
        let video = four_seconds("yt-folder-source");
        let s = recording_to_fill(&dir, move |_| video.clone().into_response()).await;
        // the capture's part 2 was dropped while this was fetched, so the number of a part doesn't tell its folder
        crate::seed(
            &s,
            &format!(
                "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod)
                    VALUES (1, 1, 'p1', 1000, 1100, 0), (1, 2, '{}', 900, 1000, 1);
                 INSERT INTO gaps(id, history_id, from_at, to_at, cause, from_seq, to_seq) VALUES (7, 1, 1100, 1104, 'interrupted', 10, 11);",
                dir.join("v1").display()
            ),
        );
        std::fs::create_dir_all(dir.join("v1")).unwrap();
        std::fs::write(dir.join("v1/seg00000.ts"), "saved").unwrap();
        fill(&s, 1, |_| false).await.unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT filled FROM gaps"), 1);
        assert_eq!(std::fs::read(dir.join("v1/seg00000.ts")).unwrap(), b"saved");
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg and streamlink"]
    async fn a_fetch_that_breaks_off_leaves_no_segments_for_the_next() {
        let dir = crate::test_path("yt-fill-again");
        let video = four_seconds("yt-again-source");
        let s = recording_to_fill(&dir, move |path| match path {
            "/sq/10/seg.ts" => video.clone().into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        })
        .await;
        crate::seed(
            &s,
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, 'p1', 1000, 1100);
             INSERT INTO gaps(id, history_id, from_at, to_at, cause, from_seq, to_seq) VALUES (1, 1, 1100, 1104, 'interrupted', 10, 11);",
        );
        // Tapedeck stopped in the middle of an earlier try, which had got further
        std::fs::create_dir_all(dir.join("v1")).unwrap();
        std::fs::write(dir.join("v1/seg00007.ts"), "from the earlier try").unwrap();
        // too little room: it stops, and what it wrote goes
        assert!(fill(&s, 1, |_| true).await.is_err());
        assert!(!dir.join("v1").exists());
        assert_eq!(crate::one::<i64>(&s, "SELECT filled FROM gaps"), 0);
        std::fs::create_dir_all(dir.join("v1")).unwrap();
        std::fs::write(dir.join("v1/seg00007.ts"), "from the earlier try").unwrap();
        fill(&s, 1, |_| false).await.unwrap();
        assert_eq!(crate::one::<i64>(&s, "SELECT filled FROM gaps"), 1);
        assert!(dir.join("v1/seg00000.ts").exists() && !dir.join("v1/seg00007.ts").exists());
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg and streamlink"]
    async fn fills_gaps_from_the_rewind_window() {
        let dir = crate::test_path("yt-fill");
        let (video, asked) = (four_seconds("yt-fill-source"), Arc::new(AtomicUsize::new(0)));
        let count = asked.clone();
        // segments 10 and 20 are still in the rewind window
        let s = recording_to_fill(&dir, move |path| match path {
            // busy twice, then there
            "/sq/10/seg.ts" if count.fetch_add(1, Ordering::SeqCst) < 2 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            "/sq/10/seg.ts" | "/sq/20/seg.ts" => video.clone().into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        })
        .await;
        {
            let db = s.db.lock().unwrap();
            db.execute_batch(
                "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, 'p1', 1000, 1100);
                 INSERT INTO gaps(id, history_id, from_at, to_at, cause, from_seq, to_seq) VALUES
                    (1, 1, 900, 1000, 'head', 10, 12), (2, 1, 1100, 1110, 'interrupted', 20, 22), (3, 1, 1200, 1210, 'interrupted', 30, 31);",
            )
            .unwrap();
        }
        s.youtube.filling.lock().unwrap().insert(1); // a fetch still running, which finishes soon
        let running = s.clone();
        tokio::spawn(async move {
            running.youtube.filling.lock().unwrap().remove(&1);
        });
        finish_fill(&s, 1).await;

        assert_eq!(asked.load(Ordering::SeqCst), 3, "a busy segment is asked for again");
        let db = s.db.lock().unwrap();
        let parts: Vec<(i64, i64, i64, i64, i64, i64)> = db
            .prepare("SELECT idx, started_at, ended_at, from_vod, first_seq, last_seq FROM recording_parts WHERE idx > 1 ORDER BY idx")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // segment 11 of the missed start is gone, so segment 10 ends its 4 s before the capture began
        assert_eq!(parts, [(2, 992, 996, 1, 10, 10), (3, 1100, 1104, 1, 20, 20)]);
        let gaps: Vec<(i64, i64, i64, i64, i64)> = db
            .prepare("SELECT from_at, to_at, from_seq, to_seq, filled FROM gaps ORDER BY from_at")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // what wasn't served stays a gap: the end of the first two, and all of the third
        assert_eq!(
            gaps,
            [(900, 996, 10, 11, 1), (996, 1000, 11, 12, 0), (1100, 1104, 20, 21, 1), (1104, 1110, 21, 22, 0), (1200, 1210, 30, 31, 0)]
        );
        // the recording begins with the start it got
        assert_eq!(db.query_row("SELECT started_at FROM history WHERE id = 1", [], |r| r.get::<_, i64>(0)).unwrap(), 992);
        let logged: i64 = db.query_row("SELECT COUNT(*) FROM activity WHERE kind = 'backfilled'", [], |r| r.get(0)).unwrap();
        assert_eq!(logged, 2);
        assert!(dir.join("v1/index.m3u8").exists() && dir.join("v2/index.m3u8").exists() && !dir.join("v3").exists());
        assert!(s.progress.lock().unwrap().is_empty());
    }
}
