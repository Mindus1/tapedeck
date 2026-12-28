//! Kick through its website's JSON API, without an account: whether a channel is live and where its HLS
//! stream is (recorded with streamlink as `hls://…`), its VODs for what a recording missed, name search,
//! and the chat over Kick's realtime socket. Kick's Cloudflare turns away the TLS handshake of our HTTP
//! client, so requests go through curl. A channel's key is `kick:<slug>`; a stream's id is its livestream id.

use crate::{
    St,
    chat::{ChatLine, HELD, pause},
    logs::Logged,
    recorder::Status,
    twitch::{ChannelResult, Followed, StreamInfo, User},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;

pub const PREFIX: &str = "kick:";
pub const SITE: &str = "https://kick.com";
/// Hands out tokens for the realtime socket.
pub const WEB: &str = "https://web.kick.com";
pub const CHAT: &str = "wss://realtime.us-west-2.platform.kick.com/connection/websocket";

/// What polls remember between ticks.
#[derive(Default)]
pub struct Cache {
    /// Where each live channel's HLS stream is, from the last check; a capture starts from it.
    pub playback: Mutex<HashMap<String, String>>,
    /// Chat room ids by key; they don't change.
    chatrooms: Mutex<HashMap<String, u64>>,
    /// Why the last poll failed, for the settings page; a poll that worked clears it.
    pub error: Mutex<Option<String>>,
    /// The channels Kick answers 404 for, which count as offline once that has lasted.
    pub missing: crate::recorder::Missing,
    /// Held while a poll asks about every channel: Kick turns away who asks too eagerly.
    pub round: tokio::sync::Mutex<()>,
}

pub fn slug(key: &str) -> &str {
    key.strip_prefix(PREFIX).unwrap_or(key)
}

fn is_slug(name: &str) -> bool {
    !name.is_empty() && name.len() <= 25 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The key of `kick:name` or of a link to a channel on kick.com (not to one of its videos or clips).
pub fn parse_input(input: &str) -> Option<String> {
    let input = input.trim().to_ascii_lowercase();
    let name = match input.strip_prefix(PREFIX) {
        Some(name) => name,
        None => {
            let rest = input.split_once("://").map_or(input.as_str(), |(_, rest)| rest);
            let (host, path) = rest.split_once('/')?;
            if !matches!(host, "kick.com" | "www.kick.com") {
                return None;
            }
            let mut parts = path.split(['?', '#']).next()?.split('/').filter(|p| !p.is_empty());
            let name = parts.next()?;
            if parts.next().is_some() || matches!(name, "video" | "categories" | "browse" | "following" | "search") {
                return None;
            }
            name
        }
    };
    is_slug(name).then(|| format!("{PREFIX}{name}"))
}

/// What Kick says about a channel.
pub struct Channel {
    pub user: User,
    pub chatroom: Option<u64>,
    /// The stream, and where its HLS playlist is if Kick says so, while it is live.
    pub live: Option<(StreamInfo, Option<String>)>,
}

/// Kick's times are UTC without a zone: `2026-11-02 21:28:33`.
fn time(text: &str) -> Option<jiff::Timestamp> {
    let utc = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", text).ok()?;
    Some(utc.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp())
}

/// An address Kick names, for streamlink, which fetches whatever it is given.
fn address(v: &Value) -> Option<String> {
    v.as_str().filter(|url| !crate::metadata_url(url)).map(str::to_string)
}

pub fn parse_channel(key: &str, v: &Value) -> Result<Channel, String> {
    let name = v["user"]["username"].as_str().ok_or("unexpected answer")?;
    let user_id = v["user_id"].as_u64().map(|id| id.to_string()).unwrap_or_default();
    let user = User {
        id: user_id.clone(),
        login: key.to_string(),
        display_name: name.to_string(),
        profile_image_url: v["user"]["profile_pic"].as_str().unwrap_or_default().to_string(),
        url: None,
    };
    let stream = &v["livestream"];
    let live = if stream["is_live"] == true {
        let stream = StreamInfo {
            id: stream["id"].as_u64().ok_or("a live stream without an id")?.to_string(),
            user_id,
            user_login: key.to_string(),
            user_name: name.to_string(),
            title: stream["session_title"].as_str().unwrap_or_default().to_string(),
            game_name: stream["categories"][0]["name"].as_str().unwrap_or_default().to_string(),
            viewer_count: stream["viewer_count"].as_u64().unwrap_or(0),
            started_at: stream["start_time"].as_str().and_then(time).map(|t| t.to_string()).unwrap_or_default(),
            language: stream["lang_iso"].as_str().unwrap_or_default().to_string(),
        };
        Some((stream, address(&v["playback_url"])))
    } else {
        None
    };
    Ok(Channel { user, chatroom: v["chatroom"]["id"].as_u64(), live })
}

/// Why a request to Kick failed: whether Kick answered at all is told apart, the rest is its message.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// curl got no answer (no connection, or none in time), and its complaint.
    NoAnswer(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoAnswer(why) => write!(f, "Kick didn't answer: {why}"),
            Error::Other(message) => f.write_str(message),
        }
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Error::Other(message)
    }
}

impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}

/// curl with `args`, given `stdin` (secrets go there, so they never show in the log): what it got, or why not.
/// Kick's Cloudflare turns away Tapedeck's own client (rustls), not curl.
pub(crate) async fn curl(args: &[&str], stdin: &str) -> Result<String, Error> {
    let mut child = tokio::process::Command::new("curl")
        .args(["-sS", "--compressed", "--connect-timeout", "10"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .logged()
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.as_bytes()).await.map_err(|e| format!("curl: {e}"))?;
    drop(input);
    let out = child.wait_with_output().await.map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(Error::NoAnswer(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A poll stops asking once this many requests in a row got no answer: each one left would wait as long for none, and
/// the poll of every platform waits with it. Two, so that one request that hangs doesn't keep the channels after it
/// from ever being asked.
pub(crate) const UNANSWERED_ENOUGH: u32 = 2;

/// Kick's answer to a GET (or a JSON POST with `body`), `None` for 404; an account's `bearer` token goes in on stdin.
async fn request(url: &str, body: Option<&Value>, bearer: Option<&str>) -> Result<Option<Value>, Error> {
    let mut args = vec!["--max-time", "20", "-w", "\n%{http_code}", "-H", "Accept: application/json", "-H", "x-app-platform: web"];
    let json = body.map(Value::to_string);
    if let Some(json) = &json {
        args.extend(["-H", "Content-Type: application/json", "--data-binary", json]);
    }
    if bearer.is_some() {
        args.extend(["-H", "@-"]);
    }
    args.push(url);
    let token = bearer.map(|t| format!("Authorization: Bearer {t}\n")).unwrap_or_default();
    let text = curl(&args, &token).await?;
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
    match status {
        "200" => serde_json::from_str(body).map(Some).map_err(|e| Error::Other(format!("Kick sent something unexpected: {e}"))),
        "404" => Ok(None),
        "401" => Err(Error::Other("Kick didn't take the account token (Settings › Kick); it may have run out".into())),
        "403" => Err(Error::Other("Kick refused the request (403); it may want a browser check from this network".into())),
        status => Err(Error::Other(format!("Kick answered with HTTP {status}"))),
    }
}

async fn channel(s: &St, key: &str) -> Result<Option<Channel>, Error> {
    let answer = request(&format!("{}/api/v2/channels/{}", s.urls.kick, slug(key)), None, None).await;
    crate::sites::heard(s, !matches!(answer, Err(Error::NoAnswer(_))));
    let Some(v) = answer? else { return Ok(None) };
    let channel = parse_channel(key, &v)?;
    if let Some(id) = channel.chatroom {
        s.kick.chatrooms.lock().unwrap().insert(key.to_string(), id);
    }
    let mut playback = s.kick.playback.lock().unwrap();
    match &channel.live {
        Some((_, Some(url))) => playback.insert(key.to_string(), url.clone()),
        Some((_, None)) | None => playback.remove(key),
    };
    Ok(Some(channel))
}

/// One poll of Kick, a channel after the other, for as long as Kick answers (`UNANSWERED_ENOUGH`): the channels that
/// aren't asked then are unknown.
pub async fn status(s: &St, keys: &[String]) -> Status {
    let mut out = Status::default();
    let mut error = None;
    let mut unanswered = 0;
    for (asked, key) in keys.iter().enumerate() {
        let found = channel(s, key).await.and_then(|c| match c {
            // read as offline, a change in what Kick answers would miss every recording without a word
            Some(Channel { live: Some((_, None)), .. }) => {
                Err(Error::Other(format!("Kick says {} is live, but not where its stream is", slug(key))))
            }
            c => Ok(c),
        });
        unanswered = if matches!(found, Err(Error::NoAnswer(_))) { unanswered + 1 } else { 0 };
        let gone = s.kick.missing.note(s, key, matches!(found, Ok(None)));
        match found {
            Ok(Some(Channel { live: Some((stream, _)), .. })) => {
                out.live.insert(key.clone(), vec![stream]);
            }
            Ok(Some(_)) => {}
            Ok(None) if gone => {}
            Ok(None) => {
                out.unknown.insert(key.clone());
            }
            Err(e) => {
                warn!("kick: {key}: {e}");
                error = Some(e.to_string());
                out.unknown.insert(key.clone());
            }
        }
        if unanswered == UNANSWERED_ENOUGH {
            for key in &keys[asked + 1..] {
                s.kick.missing.note(s, key, false);
                out.unknown.insert(key.clone());
            }
            break;
        }
    }
    *s.kick.error.lock().unwrap() = error;
    out
}

/// The channel's profile and its live stream, if any.
pub async fn lookup(s: &St, key: &str) -> Result<Option<(User, Option<StreamInfo>)>, String> {
    Ok(channel(s, key).await?.map(|c| (c.user, c.live.map(|(stream, _)| stream))))
}

/// What a channel's key alone tells about it.
pub fn user(key: &str) -> User {
    User { id: String::new(), login: key.to_string(), display_name: slug(key).to_string(), profile_image_url: String::new(), url: None }
}

/// Channels whose name matches `query`.
pub async fn search(s: &St, query: &str) -> Result<Vec<ChannelResult>, String> {
    let url =
        reqwest::Url::parse_with_params(&format!("{}/api/search", s.urls.kick), [("searched_word", query)]).map_err(|e| e.to_string())?;
    let found = request(url.as_str(), None, None).await?.unwrap_or_default();
    Ok(parse_search(&found))
}

pub fn parse_search(v: &Value) -> Vec<ChannelResult> {
    let channels = v["channels"].as_array().map(Vec::as_slice).unwrap_or_default();
    channels
        .iter()
        .filter_map(|c| {
            Some(ChannelResult {
                broadcaster_login: format!("{PREFIX}{}", c["slug"].as_str()?),
                display_name: c["user"]["username"].as_str()?.to_string(),
                is_live: c["isLive"].as_bool().unwrap_or(false),
                thumbnail_url: c["user"]["profilePic"].as_str().unwrap_or_default().to_string(),
                game_name: String::new(),
                title: String::new(),
                video_id: None,
                starts_at: None,
                past: false,
            })
        })
        .collect()
}

/// A past stream Kick keeps (a VOD): its HLS playlist, what the stream was, and the id Kick's address for the one
/// video takes (`video`).
#[derive(Debug, PartialEq)]
pub struct Vod {
    pub uuid: Option<String>,
    pub source: String,
    pub start: i64,
    /// Its stream's id, which a recording of that stream has as `history.stream_id`.
    pub stream_id: String,
    pub title: String,
    pub secs: i64,
    /// The stream is still running: the VOD isn't whole yet.
    pub live: bool,
    pub thumbnail: String,
}

pub fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// A stream as Kick's video list and its single-video answer both have it, with the `source` and `uuid` they keep
/// in different places.
fn vod(stream: &Value, source: &Value, uuid: &Value) -> Option<Vod> {
    // it goes into an address later
    let uuid = uuid.as_str().filter(|id| is_uuid(id));
    let start = stream["start_time"].as_str()?;
    // the list has Kick's zoneless UTC, the single video an offset
    let start = time(start).or_else(|| crate::rfc3339(start))?.as_second();
    Some(Vod {
        uuid: uuid.map(str::to_string),
        source: address(source)?,
        start,
        stream_id: stream["id"].as_u64()?.to_string(),
        title: stream["session_title"].as_str().unwrap_or_default().to_string(),
        secs: stream["duration"].as_i64().unwrap_or(0) / 1000,
        live: stream["is_live"].as_bool().unwrap_or(false),
        thumbnail: stream["thumbnail"]["src"].as_str().unwrap_or_default().to_string(),
    })
}

pub fn parse_videos(videos: &Value) -> Vec<Vod> {
    videos.as_array().into_iter().flatten().filter_map(|v| vod(v, &v["source"], &v["video"]["uuid"])).collect()
}

/// The VODs Kick keeps of a channel, newest first.
pub async fn videos(s: &St, key: &str) -> Result<Vec<Vod>, String> {
    let videos = request(&format!("{}/api/v2/channels/{}/videos", s.urls.kick, slug(key)), None, None).await?.unwrap_or_default();
    Ok(parse_videos(&videos))
}

/// The VOD of stream `stream_id`, if Kick keeps it.
pub async fn archive_video(s: &St, key: &str, stream_id: &str) -> Result<Option<Vod>, String> {
    Ok(videos(s, key).await?.into_iter().find(|v| v.stream_id == stream_id))
}

/// Kick's answer for the VOD `uuid`; `None` when it doesn't know it, or says it was deleted or pruned.
async fn kept_video(s: &St, uuid: &str) -> Result<Option<Value>, String> {
    let video = request(&format!("{}/api/v1/video/{uuid}", s.urls.kick), None, None).await?;
    Ok(video.filter(|v| v["deleted_at"].is_null() && v["is_pruned"] != true))
}

/// Whether Kick no longer has the VOD `uuid`. A request that fails says nothing.
pub async fn video_gone(s: &St, uuid: &str) -> Result<bool, String> {
    Ok(kept_video(s, uuid).await?.is_none())
}

/// The VOD `uuid` with its channel's key and name, if Kick has it.
pub async fn video(s: &St, uuid: &str) -> Result<Option<(String, String, Vod)>, String> {
    let Some(v) = kept_video(s, uuid).await? else { return Ok(None) };
    parse_video(&v).map(Some).ok_or_else(|| "Kick sent something unexpected for this video".into())
}

pub fn parse_video(v: &Value) -> Option<(String, String, Vod)> {
    let (stream, channel) = (&v["livestream"], &v["livestream"]["channel"]);
    let slug = channel["slug"].as_str().filter(|slug| is_slug(slug))?;
    let name = channel["user"]["username"].as_str().unwrap_or(slug);
    Some((format!("{PREFIX}{slug}"), name.to_string(), vod(stream, &v["source"], &v["uuid"])?))
}

/// The channels the account in Settings › Kick follows (at most 500).
pub async fn followed(s: &St) -> Result<Vec<Followed>, String> {
    let token = s.setting("kick_token").filter(|t| !t.is_empty()).ok_or("No Kick account token set")?;
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    while out.len() < 500 {
        let mut url = reqwest::Url::parse(&format!("{}/api/v2/channels/followed", s.urls.kick)).map_err(|e| e.to_string())?;
        if let Some(cursor) = &cursor {
            url.query_pairs_mut().append_pair("cursor", cursor);
        }
        let page = request(url.as_str(), None, Some(&token)).await?.unwrap_or_default();
        let found = parse_followed(&page);
        let empty = found.is_empty();
        out.extend(found);
        cursor = page["nextCursor"].as_str().map(str::to_string).or_else(|| page["nextCursor"].as_u64().map(|c| c.to_string()));
        if empty || cursor.is_none() {
            break;
        }
    }
    Ok(out)
}

pub fn parse_followed(v: &Value) -> Vec<Followed> {
    let channels = v["channels"].as_array().map(Vec::as_slice).unwrap_or_default();
    channels
        .iter()
        .filter_map(|c| {
            let slug = c["channel_slug"].as_str()?;
            Some(Followed {
                broadcaster_login: format!("{PREFIX}{slug}"),
                broadcaster_name: c["user_username"].as_str().unwrap_or(slug).to_string(),
            })
        })
        .collect()
}

/// The channel's chat room, which the realtime socket is subscribed to.
async fn chatroom(s: &St, key: &str) -> Result<u64, String> {
    if let Some(id) = s.kick.chatrooms.lock().unwrap().get(key) {
        return Ok(*id);
    }
    channel(s, key).await?.and_then(|c| c.chatroom).ok_or_else(|| format!("Kick channel '{}' has no chat", slug(key)))
}

/// A guest's token for the realtime socket; it lasts 45 minutes.
async fn chat_token(s: &St) -> Result<String, String> {
    let mut id = [0u8; 16];
    aws_lc_rs::rand::fill(&mut id).map_err(|_| "no randomness")?;
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let client_id = format!("{}-{}-4{}-a{}-{}", &hex[..8], &hex[8..12], &hex[13..16], &hex[17..20], &hex[20..]);
    let answer =
        request(&format!("{}/api/v1/realtime/auth/connection", s.urls.kick_web), Some(&json!({ "client_id": client_id })), None).await?;
    answer.and_then(|v| v["data"]["token"].as_str().map(str::to_string)).ok_or_else(|| "Kick gave no chat token".into())
}

/// One line from the realtime socket (Centrifugo's JSON protocol).
#[derive(Debug, PartialEq)]
pub enum Frame {
    /// The server's ping, answered with the same empty object.
    Ping,
    /// Connected, or the token renewed: it runs out in this many seconds.
    Expires(u64),
    Error(String),
    /// A chat message in a chat room.
    Message(u64, Box<ChatLine>),
    Other,
}

pub fn parse_frame(line: &str) -> Frame {
    if line.trim() == "{}" {
        return Frame::Ping;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Frame::Other };
    if let Some(error) = v["error"]["message"].as_str() {
        return Frame::Error(error.to_string());
    }
    if let Some(ttl) = v["connect"]["ttl"].as_u64().or(v["refresh"]["ttl"].as_u64()) {
        return Frame::Expires(ttl);
    }
    let data = &v["push"]["pub"]["data"];
    if data["event"] != "App\\Events\\ChatMessageEvent" {
        return Frame::Other;
    }
    let Some(m) = data["data"].as_str().and_then(|d| serde_json::from_str::<Value>(d).ok()) else { return Frame::Other };
    let (Some(room), Some(content)) = (m["chatroom_id"].as_u64(), m["content"].as_str()) else { return Frame::Other };
    let identity = &m["sender"]["identity"];
    let badges = identity["badges"].as_array().map(Vec::as_slice).unwrap_or_default();
    let (text, emoji) = emotes(content);
    Frame::Message(
        room,
        Box::new(ChatLine {
            // without a time Kick gave, the one it arrived at: 0 would put the line in 1970
            t: m["created_at"].as_str().and_then(crate::rfc3339).unwrap_or_else(jiff::Timestamp::now).as_millisecond(),
            user: m["sender"]["username"].as_str().unwrap_or_default().to_string(),
            color: identity["color"].as_str().unwrap_or_default().to_string(),
            text,
            badges: badges.iter().filter_map(|b| b["type"].as_str()).collect::<Vec<_>>().join(","),
            src: Some("kick".into()),
            emoji,
            ..Default::default()
        }),
    )
}

/// Kick writes emotes as `[emote:<id>:<name>]`; they become `:name:` with their image, as YouTube's emoji.
fn emotes(content: &str) -> (String, BTreeMap<String, String>) {
    let (mut text, mut emoji, mut rest) = (String::new(), BTreeMap::new(), content);
    while let Some(start) = rest.find("[emote:") {
        let Some(end) = rest[start..].find(']') else { break };
        text.push_str(&rest[..start]);
        match rest[start + "[emote:".len()..start + end].split_once(':') {
            Some((id, name)) if !name.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => {
                text.push_str(&format!(":{name}:"));
                emoji.insert(format!(":{name}:"), format!("https://files.kick.com/emotes/{id}/fullsize"));
            }
            _ => text.push_str(&rest[start..=start + end]),
        }
        rest = &rest[start + end + 1..];
    }
    text.push_str(rest);
    (text, emoji)
}

/// The channels whose chat room Kick didn't tell, and when each is asked for again.
#[derive(Default)]
struct Retries(HashMap<String, (u32, Instant)>);

impl Retries {
    fn due(&self, key: &str, now: Instant) -> bool {
        self.0.get(key).is_none_or(|(_, at)| now >= *at)
    }

    fn failed(&mut self, key: &str, now: Instant) {
        let failures = self.0.get(key).map_or(0, |(failures, _)| *failures) + 1;
        self.0.insert(key.to_string(), (failures, now + pause(failures)));
    }
}

/// Reads the chat of every Kick channel being recorded (or a twin of one) as a guest and saves it next to
/// the recording; subscribes and unsubscribes as recordings start and end, reconnects when dropped.
pub async fn chat_loop(s: St) {
    // connections in a row that failed: each is a websocket and a token asked of Kick
    let mut failed = 0;
    loop {
        if !crate::chat::wanted(&s, crate::Platform::Kick).is_empty() {
            let began = Instant::now();
            let ended = session(&s).await;
            failed = if ended.is_ok() || began.elapsed() >= HELD { 0 } else { failed + 1 };
            if let Err(e) = ended {
                warn!("kick chat: {e}");
            }
        }
        tokio::time::sleep(pause(failed)).await;
    }
}

async fn session(s: &St) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut ws = crate::chat::connect(&s.urls.kick_chat).await?;
    let mut ids = 0u64;
    let mut command = |name: &str, body: Value| {
        ids += 1;
        Message::text(json!({ name: body, "id": ids }).to_string())
    };
    ws.send(command("connect", json!({ "token": chat_token(s).await?, "name": "js" }))).await?;
    // chat room id → channel key
    let mut rooms: HashMap<u64, String> = HashMap::new();
    let mut wanted = HashMap::new();
    let mut retries = Retries::default();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    // a tick that waited for Kick (curl takes up to 20 s) isn't made up for with several at once
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    let mut renew_at: Option<Instant> = None;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let crate::chat::Keepalive::Dead = crate::chat::keepalive(heard.elapsed()) {
                    return Err("no answer from Kick chat for 2 minutes".into());
                }
                if renew_at.is_some_and(|at| Instant::now() >= at) {
                    renew_at = None;
                    ws.send(command("refresh", json!({ "token": chat_token(s).await? }))).await?;
                }
                wanted = crate::chat::wanted(s, crate::Platform::Kick);
                if wanted.is_empty() {
                    return Ok(()); // nothing to read: the connection can go
                }
                // a channel recorded again later is asked for at once
                retries.0.retain(|key, _| wanted.contains_key(key));
                for key in wanted.keys().filter(|k| !rooms.values().any(|r| r == *k)).cloned().collect::<Vec<_>>() {
                    if !retries.due(&key, Instant::now()) {
                        continue;
                    }
                    match chatroom(s, &key).await {
                        Ok(room) => {
                            ws.send(command("subscribe", json!({ "channel": format!("chatrooms.{room}.v2") }))).await?;
                            rooms.insert(room, key);
                        }
                        Err(e) => {
                            // a twin that doesn't exist, or Kick refusing: the poll asks the same address
                            retries.failed(&key, Instant::now());
                            warn!("[{key}] chat: {e}");
                        }
                    }
                }
                for (room, _) in rooms.extract_if(|_, key| !wanted.contains_key(key)) {
                    ws.send(command("unsubscribe", json!({ "channel": format!("chatrooms.{room}.v2") }))).await?;
                }
            }
            msg = ws.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                    None => return Err("disconnected".into()),
                };
                heard = Instant::now();
                for line in text.lines() {
                    match parse_frame(line) {
                        Frame::Ping => ws.send(Message::text("{}")).await?,
                        // a new token a minute before this one runs out
                        Frame::Expires(ttl) => renew_at = Some(Instant::now() + Duration::from_secs(ttl.saturating_sub(60))),
                        Frame::Error(e) => return Err(format!("Kick chat: {e}").into()),
                        Frame::Message(room, message) => {
                            if let Some(key) = rooms.get(&room) {
                                crate::chat::save(s, wanted.get(key), key, &message);
                            }
                        }
                        Frame::Other => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{
        Json,
        extract::Path,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::{get, post},
    };

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kick").join(name)).unwrap()
    }

    pub(crate) fn json_fixture(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).unwrap()
    }

    /// Kick's channel API: xqc live (its stream at a local address that fails at once, never at Kick's CDN),
    /// trainwreckstv offline, a refused one and no others.
    pub(crate) async fn channel_answer(Path(slug): Path<String>) -> Response {
        match slug.as_str() {
            "xqc" => {
                let mut channel = json_fixture("channel_live.json");
                channel["playback_url"] = json!("http://127.0.0.1:9/live.m3u8");
                Json(channel).into_response()
            }
            "trainwreckstv" => Json(json_fixture("channel_offline.json")).into_response(),
            "blocked" => StatusCode::FORBIDDEN.into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Kick's site: its channels, the follows of the account with the token `tok|en`, and guest chat tokens.
    pub(crate) fn site() -> axum::Router {
        axum::Router::new()
            .route(
                "/api/v2/channels/followed",
                get(|headers: HeaderMap| async move {
                    match headers.get("authorization") {
                        Some(token) if token == "Bearer tok|en" => Json(json_fixture("followed.json")).into_response(),
                        _ => StatusCode::UNAUTHORIZED.into_response(),
                    }
                }),
            )
            .route("/api/v2/channels/{slug}", get(channel_answer))
            .route(
                "/api/v1/realtime/auth/connection",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["client_id"].as_str().map(str::len), Some(36)); // a uuid
                    Json(json!({ "data": { "token": "guest" } }))
                }),
            )
    }

    #[test]
    fn parses_channel_inputs() {
        for input in ["kick:xqc", "https://kick.com/xqc", "kick.com/XQC", "https://www.kick.com/xqc?clip=1", "kick.com/xqc/"] {
            assert_eq!(parse_input(input).as_deref(), Some("kick:xqc"), "{input}");
        }
        assert_eq!(parse_input("kick.com/some-one_2").as_deref(), Some("kick:some-one_2"));
        for input in ["xqc", "kick.com/xqc/videos/0259", "kick.com/video/0259", "kick.com/categories/gta", "kickstarter.com/xqc", "kick:"] {
            assert_eq!(parse_input(input), None, "{input}");
        }
    }

    #[test]
    fn reads_live_and_offline_channels() {
        let live = parse_channel("kick:xqc", &json_fixture("channel_live.json")).unwrap();
        assert_eq!((live.user.display_name.as_str(), live.user.id.as_str(), live.chatroom), ("xQc", "676", Some(668)));
        assert!(live.user.profile_image_url.starts_with("https://files.kick.com/images/user/676/"));
        let (stream, playback) = live.live.unwrap();
        assert_eq!(
            (stream.id.as_str(), stream.game_name.as_str(), stream.language.as_str()),
            ("135685949", "Grand Theft Auto V (GTA)", "en")
        );
        assert_eq!((stream.started_at.as_str(), stream.viewer_count), ("2026-11-02T21:28:33Z", 9294));
        assert!(playback.unwrap().starts_with("https://fa723fc1b171.us-west-2.playback.live-video.net/") && stream.title.contains("GTA V"));
        let offline = parse_channel("kick:trainwreckstv", &json_fixture("channel_offline.json")).unwrap();
        assert_eq!((offline.user.display_name.as_str(), offline.live), ("Trainwreckstv", None));
        assert!(parse_channel("kick:x", &json!({})).is_err());
    }

    #[test]
    fn finds_search_results_follows_and_vods() {
        let found = parse_search(&json_fixture("search.json"));
        assert_eq!((found[0].broadcaster_login.as_str(), found[0].display_name.as_str(), found[0].is_live), ("kick:xqc", "xQc", true));
        let followed = parse_followed(&json_fixture("followed.json"));
        let names: Vec<_> = followed.iter().map(|f| (f.broadcaster_login.as_str(), f.broadcaster_name.as_str())).collect();
        assert_eq!(names, [("kick:xqc", "xQc"), ("kick:trainwreckstv", "Trainwreckstv")]);
        let videos = json_fixture("videos.json");
        let videos = parse_videos(&videos);
        let vod = &videos[0];
        assert!(vod.source.starts_with("https://stream.kick.com/") && vod.source.ends_with("/master.m3u8"));
        assert_eq!(vod.start, crate::rfc3339("2026-11-02T21:28:33Z").unwrap().as_second());
        assert_eq!(
            (vod.stream_id.as_str(), vod.uuid.as_deref(), vod.live),
            ("135685949", Some("025962f7-7936-47e4-878c-eca630ab516f"), true)
        );
        assert!(!videos[1].live && videos[1].title.contains("HALLOWEEN"));
        // an id that isn't one never becomes part of an address
        let odd =
            json!([{ "id": 7, "source": "https://x/master.m3u8", "start_time": "2026-11-02 21:28:33", "video": { "uuid": "../../x" } }]);
        assert_eq!(parse_videos(&odd)[0].uuid, None);
        // nor does an address of the host's own go to streamlink
        let mut inside = odd.clone();
        inside[0]["source"] = json!("http://169.254.169.254/latest/meta-data");
        assert!(parse_videos(&inside).is_empty());
        // one video on its own: its channel comes with it, and its start has an offset
        let (login, name, vod) = parse_video(&json_fixture("video.json")).unwrap();
        assert_eq!((login.as_str(), name.as_str(), vod.stream_id.as_str(), vod.secs), ("kick:xqc", "xQc", "136597226", 39006));
        assert_eq!(vod.start, crate::rfc3339("2026-11-07T23:00:53Z").unwrap().as_second());
        assert_eq!(vod.uuid.as_deref(), Some("b054e4a9-f252-4a42-95b9-deeaf14ecc9b"));
    }

    #[tokio::test]
    async fn tells_when_kick_no_longer_has_a_vod() {
        let (base, _) = crate::twitch::tests::serve(|req| match req {
            r if r.contains("/api/v1/video/there") => (200, json!({ "uuid": "there", "deleted_at": null, "is_pruned": false })),
            r if r.contains("/api/v1/video/deleted") => {
                (200, json!({ "uuid": "deleted", "deleted_at": "2026-11-09T10:00:00Z", "is_pruned": false }))
            }
            r if r.contains("/api/v1/video/pruned") => (200, json!({ "uuid": "pruned", "deleted_at": null, "is_pruned": true })),
            r if r.contains("/api/v1/video/unknown") => (404, json!({ "message": "No query results for model [Video]." })),
            _ => (500, json!("down")),
        })
        .await;
        let s = crate::mock_state(&base);
        assert!(!video_gone(&s, "there").await.unwrap());
        for gone in ["deleted", "pruned", "unknown"] {
            assert!(video_gone(&s, gone).await.unwrap(), "{gone}");
        }
        // a request that failed says nothing about the VOD
        assert!(video_gone(&s, "failing").await.is_err());
    }

    #[test]
    fn reads_the_realtime_socket() {
        let frames: Vec<Frame> = fixture("chat.jsonl").lines().map(parse_frame).collect();
        assert_eq!((&frames[0], &frames[1], &frames[4]), (&Frame::Expires(2699), &Frame::Other, &Frame::Ping));
        let Frame::Message(668, line) = &frames[2] else { panic!("{:?}", frames[2]) };
        assert_eq!((line.src.as_deref(), line.t > 1_793_000_000_000, line.user.is_empty()), (Some("kick"), true, false));
        assert_eq!(parse_frame(r#"{"id":1,"error":{"code":109,"message":"token expired"}}"#), Frame::Error("token expired".into()));
    }

    #[tokio::test]
    async fn polls_channels_and_reads_an_accounts_follows() {
        let s = crate::mock_state(&crate::test_serve(site()).await);
        let keys = ["kick:xqc", "kick:trainwreckstv", "kick:gone", "kick:blocked"].map(String::from);
        let polled = status(&s, &keys).await;
        assert_eq!((polled.live.len(), polled.live["kick:xqc"][0].id.as_str()), (1, "135685949"));
        let mut unknown: Vec<&String> = polled.unknown.iter().collect();
        unknown.sort();
        assert_eq!(unknown, ["kick:blocked", "kick:gone"]); // not offline: nothing is decided about them
        assert!(s.kick.error.lock().unwrap().as_deref().is_some_and(|e| e.contains("403")));
        assert_eq!(s.kick.playback.lock().unwrap()["kick:xqc"], "http://127.0.0.1:9/live.m3u8");
        // not found at every poll for longer than a recording waits: offline from then on; any other answer counts anew
        let long_ago = Instant::now().checked_sub(Duration::from_secs(301)).unwrap();
        *s.kick.missing.0.lock().unwrap() = keys.iter().map(|key| (key.clone(), long_ago)).collect();
        let polled = status(&s, &keys).await;
        assert_eq!(polled.unknown.iter().collect::<Vec<_>>(), ["kick:blocked"]);
        assert_eq!(s.kick.missing.0.lock().unwrap().keys().collect::<Vec<_>>(), ["kick:gone"]);
        assert_eq!(followed(&s).await.err().as_deref(), Some("No Kick account token set"));
        s.set_setting("kick_token", "nope").unwrap();
        assert!(followed(&s).await.err().is_some_and(|e| e.contains("account token")));
        s.set_setting("kick_token", "tok|en").unwrap();
        assert_eq!(followed(&s).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_live_channel_without_an_address_is_unknown_not_offline() {
        let (base, _) = crate::twitch::tests::serve(|req| {
            let mut channel = json_fixture("channel_live.json");
            channel["playback_url"] = match req {
                r if r.contains("/channels/renamed") => Value::Null,
                r if r.contains("/channels/metadata") => json!("http://169.254.169.254/latest/meta-data"),
                _ => json!("https://a.example/live.m3u8"),
            };
            if req.contains("/channels/idless") {
                channel["livestream"]["id"] = json!("01JC4Q");
            }
            (200, channel)
        })
        .await;
        let s = crate::mock_state(&base);
        for slug in ["renamed", "metadata", "idless"] {
            let key = format!("kick:{slug}");
            s.kick.playback.lock().unwrap().insert(key.clone(), "https://a.example/old.m3u8".into());
            let polled = status(&s, std::slice::from_ref(&key)).await;
            assert!(polled.live.is_empty() && polled.unknown.contains(&key), "{slug}");
            assert!(s.kick.error.lock().unwrap().is_some(), "{slug}: Settings says nothing");
        }
        // it is live all the same, and has its chat
        assert_eq!(lookup(&s, "kick:renamed").await.unwrap().unwrap().1.unwrap().id, "135685949");
        assert_eq!(chatroom(&s, "kick:renamed").await, Ok(668));
        assert!(s.kick.playback.lock().unwrap().get("kick:renamed").is_none());
        assert_eq!(status(&s, &["kick:fine".into()]).await.live.len(), 1);
        assert_eq!(*s.kick.error.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn an_empty_page_ends_the_follows_whatever_its_cursor() {
        let (base, log) = crate::twitch::tests::serve(|_| (200, json!({ "nextCursor": 0, "channels": [] }))).await;
        let s = crate::mock_state(&base);
        s.set_setting("kick_token", "tok|en").unwrap();
        let followed = tokio::time::timeout(Duration::from_secs(5), followed(&s)).await.expect("pages without end");
        assert!(followed.unwrap().is_empty());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stops_asking_once_kick_does_not_answer() {
        let (base, asked) = crate::hangs_up().await;
        let s = crate::mock_state(&base);
        // one request without an answer doesn't end the poll, two in a row do: the channels after them aren't asked
        let keys = ["kick:a", "kick:there", "kick:c", "kick:d", "kick:e", "kick:f"].map(String::from);
        let polled = status(&s, &keys).await;
        assert!(polled.live.is_empty() && keys.iter().all(|key| polled.unknown.contains(key)));
        assert_eq!(*asked.lock().unwrap(), ["a", "there", "c", "d"].map(|slug| format!("/api/v2/channels/{slug}")));
        // a channel that wasn't asked isn't one that still isn't found
        let long_ago = Instant::now().checked_sub(Duration::from_secs(301)).unwrap();
        s.kick.missing.0.lock().unwrap().insert("kick:f".into(), long_ago);
        assert!(status(&s, &keys).await.unknown.contains("kick:f"));
        assert_eq!(s.kick.missing.0.lock().unwrap().keys().collect::<Vec<_>>(), ["kick:there"]);
        assert!(s.kick.error.lock().unwrap().as_deref().is_some_and(|e| e.starts_with("Kick didn't answer: ")));
    }

    #[tokio::test]
    async fn saves_the_chat_of_recorded_channels() {
        use crate::chat::tests::{read, record, socket};
        let lines: Vec<String> = fixture("chat.jsonl").lines().map(str::to_string).collect();
        let url = socket(move |mut ws| async move {
            assert!(read(&mut ws).await.contains(r#""token":"guest""#));
            ws.send(Message::text(lines[0].clone())).await.unwrap();
            assert!(read(&mut ws).await.contains(r#""channel":"chatrooms.668.v2""#));
            // Centrifugo puts several replies in one message
            ws.send(Message::text(format!("{}\n{}", lines[2], lines[3]))).await.unwrap();
            ws.send(Message::text("{}")).await.unwrap();
            assert_eq!(read(&mut ws).await, "{}"); // the ping answered
        })
        .await;
        let mut s = crate::mock_state(&crate::test_serve(site()).await);
        std::sync::Arc::get_mut(&mut s).unwrap().urls.kick_chat = url;
        let dir = crate::test_path("kick-chat");
        record(&s, 1, "kick:xqc", &dir);
        assert!(session(&s).await.is_err()); // the test socket closes
        let saved = crate::chat::lines(&dir.join("chat.jsonl"));
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().all(|l| l.src.as_deref() == Some("kick") && !l.user.is_empty()));
    }

    #[test]
    fn asks_kick_again_later_after_each_failure() {
        assert_eq!([0, 1, 2, 5, 6, 40].map(|failures| pause(failures).as_secs()), [5, 10, 20, 160, 300, 300]);
        let (mut retries, now) = (Retries::default(), Instant::now());
        let after = |secs| now + Duration::from_secs(secs);
        assert!(retries.due("kick:gone", now));
        retries.failed("kick:gone", now);
        assert!(!retries.due("kick:gone", after(9)) && retries.due("kick:gone", after(10)));
        retries.failed("kick:gone", after(10));
        assert!(!retries.due("kick:gone", after(29)) && retries.due("kick:gone", after(30)));
        assert!(retries.due("kick:xqc", now)); // each channel on its own
    }

    #[test]
    fn turns_emotes_into_images() {
        let (text, emoji) = emotes("hi [emote:37226:KEKW][emote:12:x] [emote:bad] end");
        assert_eq!(text, "hi :KEKW::x: [emote:bad] end");
        assert_eq!(emoji[":KEKW:"], "https://files.kick.com/emotes/37226/fullsize");
        assert_eq!(emotes("plain").0, "plain");
    }
}
