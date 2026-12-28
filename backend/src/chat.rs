use crate::St;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

/// One chat message as saved, one JSON object per line of `chat.jsonl` in the recording's folder.
/// The YouTube fields are left out when empty, so Twitch lines look as they always did.
#[derive(Serialize, Deserialize, Debug, PartialEq, Default)]
pub struct ChatLine {
    /// When the platform received it, milliseconds since the epoch.
    pub t: i64,
    pub user: String,
    pub color: String,
    pub text: String,
    /// Twitch's own emotes as `id:start-end,…/…`; third-party emotes are matched by name when shown.
    pub emotes: String,
    /// `name/version,…` as Twitch sends them; YouTube's are `broadcaster`, `moderator`, `verified`, `member`, and an
    /// extension's are those the web knows (`BADGES` there).
    pub badges: String,
    /// Where it came from: `yt` for YouTube, `kick` for Kick, an extension's prefix (`src_of`); Twitch's lines have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// `superchat`, `sticker`, `member` or `gift`; a plain message has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// What a Super Chat or sticker cost, as YouTube writes it ("CA$10.00").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<String>,
    /// YouTube's custom emoji, written `:name:` in the text, and their images.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub emoji: BTreeMap<String, String>,
    /// The channel's own picture for a YouTube member's badge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<Badge>,
}

/// A badge's picture and what it says ("6-Month Subscriber").
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Badge {
    pub url: String,
    pub title: String,
}

/// IRC tag values escape spaces, semicolons and backslashes.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some(':') => out.push(';'),
            Some('r') => out.push('\r'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// `(channel, message)` from a `PRIVMSG` line with tags, as Twitch chat sends them.
pub fn parse_privmsg(line: &str) -> Option<(String, ChatLine)> {
    let (tags, rest) = line.strip_prefix('@')?.split_once(' ')?;
    let (prefix, rest) = rest.strip_prefix(':')?.split_once(' ')?;
    let (channel, text) = rest.strip_prefix("PRIVMSG #")?.split_once(" :")?;
    let text = text.trim_end_matches(['\r', '\n']);
    // a /me message comes as `\x01ACTION …\x01`
    let text = text.strip_prefix("\u{1}ACTION ").map_or(text, |t| t.trim_end_matches('\u{1}'));
    let tags: HashMap<&str, String> = tags.split(';').filter_map(|t| t.split_once('=')).map(|(k, v)| (k, unescape(v))).collect();
    let tag = |k: &str| tags.get(k).cloned().unwrap_or_default();
    let login = prefix.split('!').next().unwrap_or_default();
    let user = Some(tag("display-name")).filter(|n| !n.is_empty()).unwrap_or_else(|| login.to_string());
    Some((
        channel.to_string(),
        ChatLine {
            t: tag("tmi-sent-ts").parse().unwrap_or_default(),
            user,
            color: tag("color"),
            text: text.to_string(),
            emotes: tag("emotes"),
            badges: tag("badges"),
            ..Default::default()
        },
    ))
}

/// Adds messages to a chat file.
pub fn append(file: &Path, lines: &[ChatLine]) -> std::io::Result<()> {
    let text: String = lines.iter().map(|l| serde_json::to_string(l).unwrap_or_default() + "\n").collect();
    std::fs::OpenOptions::new().create(true).append(true).open(file)?.write_all(text.as_bytes())
}

/// A chat file's text, empty when there is no file. A line that a full disk cut off within a character costs that line, not
/// the whole chat.
pub fn text(file: &Path) -> String {
    let bytes = std::fs::read(file).unwrap_or_default();
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// The messages in a chat file, in the order they were saved; none when there is no file.
pub fn lines(file: &Path) -> Vec<ChatLine> {
    text(file).lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// What the lines of a channel's chat are marked with (`ChatLine::src`): what its key starts with, also when its service isn't
/// installed. Twitch's have none.
pub fn src_of(login: &str) -> Option<&str> {
    login.split_once(':').map(|(prefix, _)| prefix)
}

/// When the last saved message from `src` in a chat file was sent.
pub fn last_time(file: &Path, src: Option<&str>) -> Option<i64> {
    text(file).lines().rev().filter_map(|l| serde_json::from_str::<ChatLine>(l).ok()).find(|l| l.src.as_deref() == src).map(|l| l.t)
}

/// How many seconds `b` runs behind `a`, both messages per second: the shift (up to `max_lag` either
/// way) at which they correlate best, if they clearly do.
pub fn lag(a: &[f64], b: &[f64], max_lag: isize) -> Option<isize> {
    let correlation = |k: isize| {
        let pairs: Vec<(f64, f64)> = (0..a.len()).filter_map(|i| Some((a[i], *b.get(usize::try_from(i as isize + k).ok()?)?))).collect();
        pearson(&pairs)
    };
    let (k, r) = (-max_lag..=max_lag).map(|k| (k, correlation(k))).max_by(|x, y| x.1.total_cmp(&y.1))?;
    (r > 0.2).then_some(k)
}

fn pearson(pairs: &[(f64, f64)]) -> f64 {
    let n = pairs.len() as f64;
    let (ma, mb) = (pairs.iter().map(|p| p.0).sum::<f64>() / n, pairs.iter().map(|p| p.1).sum::<f64>() / n);
    let cov: f64 = pairs.iter().map(|(x, y)| (x - ma) * (y - mb)).sum();
    let va: f64 = pairs.iter().map(|p| (p.0 - ma).powi(2)).sum();
    let vb: f64 = pairs.iter().map(|p| (p.1 - mb).powi(2)).sum();
    if va > 0.0 && vb > 0.0 { cov / (va * vb).sqrt() } else { 0.0 }
}

/// Moves each simulcast twin's messages (those not from `own_src`) by how much later its viewers saw the
/// stream than the recording's, measured from when both chats react to the same moments.
pub fn align_twins(file: &Path, own_src: Option<&str>) -> std::io::Result<()> {
    let text = std::fs::read_to_string(file)?;
    let lines: Vec<Head> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    // a counter per second from the first line to the last: one line with a time far before the others (none at all, 0)
    // would make that billions, so the lines count from at most `LONGEST` before the last
    const LONGEST: i64 = 14 * 86400;
    let end = lines.iter().map(|l| l.t / 1000).max().unwrap_or_default();
    let start = lines.iter().map(|l| l.t / 1000).filter(|t| end - t < LONGEST).min().unwrap_or(end);
    let len = (end - start + 1) as usize;
    let rate = |src: Option<&str>| {
        let mut counts = vec![0.0; len];
        for l in lines.iter().filter(|l| l.src.as_deref() == src && l.t / 1000 >= start) {
            counts[(l.t / 1000 - start) as usize] += 1.0;
        }
        counts
    };
    let own = rate(own_src);
    let twins: BTreeSet<Option<&str>> = lines.iter().map(|l| l.src.as_deref()).filter(|src| *src != own_src).collect();
    let lags: Vec<(Option<&str>, isize)> = twins
        .into_iter()
        .filter_map(|src| {
            let twin = rate(src);
            // ponytail: with few messages the twin's lines stay at their sent times
            if own.iter().sum::<f64>() < 50.0 || twin.iter().sum::<f64>() < 50.0 {
                return None;
            }
            Some((src, lag(&own, &twin, 60)?))
        })
        .collect();
    if lags.is_empty() {
        return Ok(());
    }
    let mut lines: Vec<ChatLine> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    for l in &mut lines {
        if let Some((_, lag)) = lags.iter().find(|(src, _)| *src == l.src.as_deref()) {
            l.t -= *lag as i64 * 1000;
        }
    }
    std::fs::write(file, lines.iter().map(|l| serde_json::to_string(l).unwrap_or_default() + "\n").collect::<String>())
}

/// Where a recording's chat is: in its folder while it isn't joined, next to the MP4 afterwards.
pub fn chat_file(recording: &Path) -> PathBuf {
    if recording.is_dir() { recording.join("chat.jsonl") } else { recording.with_extension("chat.jsonl") }
}

/// A saved message as far as its place in the chat and its author go, the rest still in its file's text: a long stream has
/// hundreds of thousands, which take several times that text's memory as whole `ChatLine`s, and an answer shows few of them.
pub struct Placed<'a> {
    /// Seconds into the video.
    pub at: f64,
    pub head: Head<'a>,
    line: &'a str,
}

#[derive(Deserialize)]
pub struct Head<'a> {
    pub t: i64,
    #[serde(borrow)]
    pub user: Cow<'a, str>,
    #[serde(borrow)]
    color: Cow<'a, str>,
    #[serde(default)]
    src: Option<Cow<'a, str>>,
    #[serde(default)]
    pub amount: Option<Cow<'a, str>>,
}

impl Placed<'_> {
    /// All of it; none for a line that isn't a whole message.
    pub fn whole(&self) -> Option<ChatLine> {
        serde_json::from_str(self.line).ok()
    }
}

/// The messages in a chat file's `text`, in time order: `started_at` is when the recording started, `gaps` the unfilled
/// stretches the video leaves out (see `capture::video_offset`).
pub fn read_chat<'a>(text: &'a str, started_at: i64, gaps: &[crate::capture::Gap]) -> Vec<Placed<'a>> {
    let message = |line| {
        let head: Head = serde_json::from_str(line).ok()?;
        Some(Placed { at: video_at(head.t, started_at, gaps), head, line })
    };
    let mut messages: Vec<Placed> = text.lines().filter_map(message).collect();
    // a simulcast's two chats are saved as they arrive, YouTube's a few seconds at a time
    messages.sort_by_key(|m| m.head.t);
    messages
}

/// Where in the video (seconds) a message written at `t` (milliseconds since the epoch) is.
pub fn video_at(t: i64, started_at: i64, gaps: &[crate::capture::Gap]) -> f64 {
    crate::capture::video_offset(t / 1000 - started_at, gaps) as f64 + (t % 1000) as f64 / 1000.0
}

/// When (milliseconds since the epoch) the video shows the moment `at` seconds in: `video_at`'s inverse.
pub fn wall_at(at: f64, started_at: i64, gaps: &[crate::capture::Gap]) -> i64 {
    let second = at.floor();
    // rounded up to a whole second it would land on the next one, which may lie after a cut
    let millis = (((at - second) * 1000.0).round() as i64).min(999);
    // saturating: `at` comes from a request, and may be far past any video
    started_at.saturating_add(crate::capture::wall_offset(second as i64, gaps)).saturating_mul(1000).saturating_add(millis)
}

/// For each message (in time order), its author's number among those without a color of their own, counted in the order
/// they first wrote; `None` for one with a color. The UI gives each number a color of its palette, so the first
/// people of a recording all get different ones.
pub fn slots(messages: &[Placed]) -> Vec<Option<u32>> {
    let mut seen: HashMap<(Option<&str>, &str), u32> = HashMap::new();
    messages
        .iter()
        .map(|Placed { head, .. }| {
            let next = seen.len() as u32;
            head.color.is_empty().then(|| *seen.entry((head.src.as_deref(), &head.user)).or_insert(next))
        })
        .collect()
}

/// Messages per `bucket` seconds of video, the chat activity graph.
pub fn heatmap(times: &[f64], bucket: f64) -> Vec<u32> {
    let len = times.iter().fold(0.0f64, |m, t| m.max(*t));
    let mut counts = vec![0; (len / bucket) as usize + 1];
    for t in times.iter().filter(|t| **t >= 0.0) {
        counts[(t / bucket) as usize] += 1;
    }
    if times.is_empty() { Vec::new() } else { counts }
}

/// A moment when clearly more people than usual wrote at once: the burst is `from`–`to` in the video, `at` where to start
/// watching to see what set it off, `strength` how many times busier than usual chat was.
#[derive(Serialize, Debug, PartialEq)]
pub struct Highlight {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub strength: u32,
}

/// Chat is counted in steps of this many seconds.
const STEP: f64 = 10.0;
/// What is usual at a step: the median of this many steps before and after it, so a chat that grows over the evening
/// is measured against its own level at the time.
const AROUND: usize = 30;
/// A step is part of a burst with this many times the usual chatters.
const BURST: f64 = 2.5;
/// A burst's busiest step has at least this many chatters: in a near-silent chat three people answering each other
/// are no highlight.
const CROWD: f64 = 5.0;
/// Chat reacts after the moment, and its viewers see the stream late: a highlight starts this long before its burst.
const LEAD: f64 = 15.0;
/// Highlights are at least this far apart, at most `MOST`, and at most one per `EVERY` seconds of video.
const APART: f64 = 120.0;
const MOST: usize = 12;
const EVERY: f64 = 600.0;

/// The highlights of a chat, from `(seconds into the video, author)` of each message, in time order. Chatters count,
/// not messages, so one person's spam is none. A chat under 300 messages or 10 minutes has none, and neither do the
/// greetings of the first minute.
pub fn highlights(messages: &[(f64, &str)]) -> Vec<Highlight> {
    let length = messages.iter().fold(0.0f64, |m, (at, _)| m.max(*at));
    if messages.len() < 300 || length < EVERY {
        return Vec::new();
    }
    let steps = (length / STEP) as usize + 1;
    let mut people: Vec<HashSet<&str>> = vec![HashSet::new(); steps];
    for (at, user) in messages.iter().filter(|(at, _)| *at >= 0.0) {
        people[(at / STEP) as usize].insert(user);
    }
    let chatters: Vec<f64> = people.iter().map(|p| p.len() as f64).collect();
    let busier: Vec<f64> = (0..steps)
        .map(|i| {
            let mut around = chatters[i.saturating_sub(AROUND)..(i + AROUND + 1).min(steps)].to_vec();
            around.sort_by(f64::total_cmp);
            chatters[i] / around[around.len() / 2].max(1.0)
        })
        .collect();
    // the first and last step of each burst; steps up to two quiet ones apart are the same burst
    let mut bursts: Vec<(usize, usize)> = Vec::new();
    for i in (6..steps).filter(|&i| busier[i] >= BURST) {
        match bursts.last_mut() {
            Some((_, last)) if i - *last <= 3 => *last = i,
            _ => bursts.push((i, i)),
        }
    }
    let mut found: Vec<(f64, Highlight)> = bursts
        .into_iter()
        .filter(|&(first, last)| chatters[first..=last].iter().any(|n| *n >= CROWD))
        .map(|(first, last)| {
            let strength = busier[first..=last].iter().copied().fold(0.0, f64::max);
            let from = first as f64 * STEP;
            (strength, Highlight { at: from - LEAD, from, to: (last + 1) as f64 * STEP, strength: strength.round() as u32 })
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let most = ((length / EVERY) as usize).min(MOST);
    let mut kept: Vec<Highlight> = Vec::new();
    for (_, h) in found {
        if kept.len() < most && kept.iter().all(|k| (k.from - h.from).abs() >= APART) {
            kept.push(h);
        }
    }
    kept.sort_by(|a, b| a.from.total_cmp(&b.from));
    kept
}

/// The channels whose chat a recording of `login` saves: its own and its simulcast twins'.
pub fn sources(login: &str, rules: &crate::channels::Rules) -> Vec<String> {
    if rules.chat() && crate::Platform::of(login).has_chat() {
        std::iter::once(login.to_string()).chain(rules.twins.iter().cloned()).collect()
    } else {
        Vec::new()
    }
}

/// Adds what a saved recording's chat lacks from its platform's chat replay (the `chat` job).
pub async fn replay(s: &St, job: &crate::jobs::Job) -> Result<(), crate::jobs::JobError> {
    let login: String = s.db.lock().unwrap().query_row("SELECT login FROM history WHERE id = ?1", [job.history_id], |r| r.get(0))?;
    match crate::Platform::of(&login) {
        crate::Platform::YouTube => crate::youtube::chat::backfill_chat(s, job).await,
        crate::Platform::Twitch => crate::twitch::chat::backfill_chat(s, job).await,
        crate::Platform::Kick | crate::Platform::Other | crate::Platform::Extension(_) | crate::Platform::Missing(_) => Ok(()),
    }
}

/// A page of a chat replay, asked for up to three times: a long stream has thousands of them, and all that was read is
/// lost with the one that fails.
pub async fn replay_page<T, Asked: Future<Output = Result<T, String>>>(ask: impl Fn() -> Asked) -> Result<T, crate::jobs::JobError> {
    for tries in 1..3 {
        if let Ok(page) = ask().await {
            return Ok(page);
        }
        tokio::time::sleep(Duration::from_secs(if cfg!(test) { 0 } else { 2 }) * tries).await;
    }
    ask().await.map_err(crate::jobs::JobError::Retry)
}

/// The channels on `platform` whose chat is wanted, and the folders of the recordings it goes to: the
/// channel's own, and those of channels it is the simulcast twin of.
pub fn wanted(s: &St, platform: crate::Platform) -> HashMap<String, Vec<PathBuf>> {
    let recording: Vec<(String, PathBuf)> = s.recordings.lock().unwrap().values().map(|r| (r.login.clone(), r.dir.clone())).collect();
    let db = s.db.lock().unwrap();
    let mut wanted: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for (login, dir) in recording {
        let sources = sources(&login, &crate::channels::rules(&db, &login));
        for key in sources.into_iter().filter(|k| crate::Platform::of(k) == platform) {
            wanted.entry(key).or_default().push(dir.clone());
        }
    }
    wanted
}

#[derive(Debug, PartialEq)]
pub enum Keepalive {
    Fine,
    Ping,
    Dead,
}

/// What to do after `idle` without any message from Twitch. A connection can die without a close
/// (a router dropping it, a network change), and reading would then wait forever: after a minute of
/// silence we ping, and with no answer a minute later it counts as dead.
pub fn keepalive(idle: Duration) -> Keepalive {
    match idle.as_secs() {
        0..60 => Keepalive::Fine,
        60..120 => Keepalive::Ping,
        _ => Keepalive::Dead,
    }
}

/// How long a chat is left alone after `failures` in a row: 10 s, then twice as long each time, up to 5 minutes.
pub fn pause(failures: u32) -> Duration {
    Duration::from_secs((5u64 << failures.min(6)).min(300))
}

/// A chat connection that held this long worked; one that ended sooner counts as failed.
pub const HELD: Duration = Duration::from_secs(60);

/// Reads chat anonymously (no account needed) for every channel being recorded and saves it next to
/// the recording. Joins and leaves channels as recordings start and end; reconnects when dropped.
pub async fn chat_loop(s: St) {
    loop {
        if !wanted(&s, crate::Platform::Twitch).is_empty()
            && let Err(e) = session(&s, IRC).await
        {
            warn!("chat: {e}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// How long a server has to open a WebSocket.
const CONNECT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Opens a WebSocket, or fails: a server that takes the connection and then says nothing would hold the loop that
/// reconnects for good, since the keepalives only count on an open one.
pub async fn connect(url: &str) -> Result<Socket, Box<dyn std::error::Error + Send + Sync>> {
    let opened = tokio::time::timeout(CONNECT, tokio_tungstenite::connect_async(url)).await;
    Ok(opened.map_err(|_| "the server didn't answer")??.0)
}

const IRC: &str = "wss://irc-ws.chat.twitch.tv:443";

/// Twitch takes 20 joins in 10 seconds from one connection and drops the rest without an answer, so after a restart
/// with many recordings their chats would stay empty. A session joins every 5 seconds.
const JOINS_AT_ONCE: usize = 8;

/// The wanted channels to join now; the others wait for the next round.
fn joins_now<'a>(wanted: impl Iterator<Item = &'a String>, joined: &HashSet<String>) -> Vec<String> {
    wanted.filter(|login| !joined.contains(*login)).take(JOINS_AT_ONCE).cloned().collect()
}

async fn session(s: &St, irc: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut ws = connect(irc).await?;
    ws.send(Message::text("CAP REQ :twitch.tv/tags")).await?;
    ws.send(Message::text(format!("NICK justinfan{}", rand_suffix()))).await?;
    let mut joined: HashSet<String> = HashSet::new();
    let mut wanted = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                match keepalive(heard.elapsed()) {
                    Keepalive::Fine => {}
                    Keepalive::Ping => ws.send(Message::text("PING :tapedeck")).await?,
                    Keepalive::Dead => return Err("no answer from Twitch chat for 2 minutes".into()),
                }
                wanted = self::wanted(s, crate::Platform::Twitch);
                if wanted.is_empty() {
                    return Ok(()); // nothing to read: the connection can go
                }
                let joining = joins_now(wanted.keys(), &joined);
                for login in &joining {
                    ws.send(Message::text(format!("JOIN #{login}"))).await?;
                }
                for login in joined.iter().filter(|l| !wanted.contains_key(*l)) {
                    ws.send(Message::text(format!("PART #{login}"))).await?;
                }
                joined.retain(|login| wanted.contains_key(login));
                joined.extend(joining);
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
                    if let Some(server) = line.strip_prefix("PING ") {
                        ws.send(Message::text(format!("PONG {server}"))).await?;
                    } else if line == ":tmi.twitch.tv RECONNECT" {
                        return Err("Twitch asked to reconnect".into());
                    } else if let Some((channel, message)) = parse_privmsg(line) {
                        save(s, wanted.get(&channel), &channel, &message);
                    }
                }
            }
        }
    }
}

pub fn save(s: &St, dirs: Option<&Vec<PathBuf>>, channel: &str, message: &ChatLine) {
    // `wanted` is a few seconds old: skip recordings that ended since
    let running: Vec<PathBuf> = s.recordings.lock().unwrap().values().map(|r| r.dir.clone()).collect();
    for dir in dirs.into_iter().flatten().filter(|d| running.contains(d)) {
        if let Err(e) = append(&dir.join("chat.jsonl"), std::slice::from_ref(message)) {
            warn!("[{channel}] chat: {e}");
        }
    }
}

// Anonymous chat logins are justinfan plus any number.
fn rand_suffix() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos() % 90_000 + 10_000
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{ChatLine, Keepalive, keepalive, parse_privmsg, slots};
    use futures_util::{SinkExt, StreamExt};
    use std::{
        path::Path,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::net::TcpStream;
    use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

    /// A WebSocket server for one connection, which `script` talks to; its `ws://` address.
    pub(crate) async fn socket<F, Fut>(script: F) -> String
    where
        F: FnOnce(WebSocketStream<TcpStream>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            script(tokio_tungstenite::accept_async(tcp).await.unwrap()).await;
        });
        url
    }

    pub(crate) async fn read(ws: &mut WebSocketStream<TcpStream>) -> String {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => t.to_string(),
            other => panic!("not a text message: {other:?}"),
        }
    }

    pub(crate) fn record(s: &crate::St, id: i64, login: &str, dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        crate::capturing_into(s, login, id, "", 0, dir.to_path_buf());
    }

    /// Adds these messages, `(milliseconds, author, text)`, to the chat of `video` (or of a recording's folder).
    pub(crate) fn write_chat(video: &Path, lines: &[(i64, &str, &str)]) {
        let line = |&(t, user, text): &(i64, &str, &str)| ChatLine { t, user: user.into(), text: text.into(), ..Default::default() };
        super::append(&super::chat_file(video), &lines.iter().map(line).collect::<Vec<_>>()).unwrap();
    }

    fn saved(dir: &Path) -> Vec<ChatLine> {
        super::lines(&dir.join("chat.jsonl"))
    }

    #[tokio::test]
    async fn saves_the_chat_of_recorded_channels_and_their_twins() {
        let s = crate::test_state();
        let dirs = ["vexa", "twin", "quiet", "lonely"].map(|d| crate::test_path(&format!("chat-session-{d}")));
        record(&s, 1, "vexa", &dirs[0]);
        record(&s, 2, "yt:UCtwin", &dirs[1]);
        record(&s, 3, "quiet", &dirs[2]);
        record(&s, 4, "yt:UClonely", &dirs[3]); // no twin: no Twitch chat to read
        let rules = r#"INSERT INTO channel_rules(login, rules) VALUES ('yt:UCtwin', '{"twins":["vexa"]}'), ('quiet', '{"chat":false}')"#;
        crate::seed(&s, rules);
        let heard: Arc<Mutex<Vec<String>>> = Default::default();
        let log = heard.clone();
        let url = socket(|mut ws| async move {
            for _ in 0..3 {
                let line = read(&mut ws).await; // CAP, NICK, JOIN
                log.lock().unwrap().push(line);
            }
            ws.send(Message::text("PING :tmi.twitch.tv")).await.unwrap();
            let pong = read(&mut ws).await;
            log.lock().unwrap().push(pong);
            let msg = "@color=#FF4500;display-name=;tmi-sent-ts=1700000000123 :mossbeard!mossbeard@mossbeard.tmi.twitch.tv PRIVMSG #vexa";
            // what a viewer writes ends nothing
            ws.send(Message::text(format!("{msg} :please RECONNECT\r\n{msg} :hi\r\n:tmi.twitch.tv RECONNECT\r\n"))).await.unwrap();
            while ws.next().await.is_some() {}
        })
        .await;
        assert_eq!(super::session(&s, &url).await.unwrap_err().to_string(), "Twitch asked to reconnect");
        let heard = heard.lock().unwrap();
        assert_eq!(
            (heard[0].as_str(), heard[2].as_str(), heard[3].as_str()),
            ("CAP REQ :twitch.tv/tags", "JOIN #vexa", "PONG :tmi.twitch.tv")
        );
        assert!(heard[1].starts_with("NICK justinfan"));
        let line = |text: &str| ChatLine {
            t: 1_700_000_000_123,
            user: "mossbeard".into(),
            color: "#FF4500".into(),
            text: text.into(),
            ..Default::default()
        };
        assert_eq!((saved(&dirs[0]), saved(&dirs[1])), (vec![line("please RECONNECT"), line("hi")], saved(&dirs[0])));
    }

    #[tokio::test]
    async fn gives_up_on_a_server_that_takes_the_connection_and_says_nothing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let s = crate::test_state();
        let ended = tokio::time::timeout(Duration::from_secs(5), super::session(&s, &url)).await;
        assert_eq!(ended.expect("still connecting").unwrap_err().to_string(), "the server didn't answer");
    }

    #[tokio::test]
    async fn leaves_chat_once_nothing_is_recorded() {
        let url = socket(|mut ws| async move { while ws.next().await.is_some() {} }).await;
        assert!(super::session(&crate::test_state(), &url).await.is_ok());
    }

    #[test]
    fn joins_a_few_channels_at_a_time() {
        let wanted: Vec<String> = (0..20).map(|n| format!("chan{n}")).collect();
        let mut joined: std::collections::HashSet<String> = wanted[..3].iter().cloned().collect();
        let first = super::joins_now(wanted.iter(), &joined);
        assert_eq!((first.len(), first.iter().any(|login| joined.contains(login))), (super::JOINS_AT_ONCE, false));
        joined.extend(first);
        joined.extend(super::joins_now(wanted.iter(), &joined));
        assert_eq!((joined.len(), super::joins_now(wanted.iter(), &joined).len()), (19, 1));
    }

    #[test]
    fn wall_at_undoes_video_at() {
        let g = [(-30, 0, false), (100, 160, false), (300, 320, true), (400, 430, false)];
        let at = super::video_at(super::wall_at(123.456, 1_700_000_000, &g), 1_700_000_000, &g);
        assert!((at - 123.456).abs() < 0.001, "{at}");
    }

    #[test]
    fn unescapes_tag_values() {
        assert_eq!(super::unescape(r"a\sb\:c\\d\re\nf\x\"), "a b;c\\d\re\nfx");
    }

    #[test]
    fn finds_the_last_message_per_platform() {
        let file = crate::test_path("last.jsonl");
        let line =
            |t: i64, src: Option<&str>| serde_json::to_string(&ChatLine { t, src: src.map(String::from), ..Default::default() }).unwrap();
        std::fs::write(&file, [line(1, None), line(2, Some("yt")), line(3, None), "garbage".into()].join("\n")).unwrap();
        assert_eq!((super::last_time(&file, None), super::last_time(&file, Some("yt"))), (Some(3), Some(2)));
        assert_eq!(super::last_time(&crate::test_path("missing.jsonl"), None), None);
    }

    #[test]
    fn leaves_a_twins_chat_as_sent_where_nothing_tells_its_lag() {
        let file = crate::test_path("few.jsonl");
        for (why, lines) in [
            ("few messages", vec![(1_000_000_000, None), (1_000_005_000, Some("yt"))]),
            (
                "a line without a time doesn't span the years",
                vec![(0, Some("kick")), (1_700_000_000_000, None), (1_700_000_005_000, Some("kick"))],
            ),
        ] {
            let line = |&(t, src): &(i64, Option<&str>)| {
                serde_json::to_string(&ChatLine { t, src: src.map(String::from), ..Default::default() }).unwrap()
            };
            let text = lines.iter().map(line).collect::<Vec<_>>().join("\n");
            std::fs::write(&file, &text).unwrap();
            super::align_twins(&file, None).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{why}");
        }
    }

    #[test]
    fn finds_a_recordings_chat_file() {
        let dir = crate::test_dir("chat-file");
        assert_eq!(super::chat_file(&dir), dir.join("chat.jsonl"));
        assert_eq!(super::chat_file(Path::new("rec/Vexa.mp4")), Path::new("rec/Vexa.chat.jsonl"));
    }

    #[test]
    fn notices_a_silently_dead_connection() {
        assert_eq!(keepalive(Duration::from_secs(5)), Keepalive::Fine);
        assert_eq!(keepalive(Duration::from_secs(75)), Keepalive::Ping);
        assert_eq!(keepalive(Duration::from_secs(120)), Keepalive::Dead);
    }

    #[test]
    fn reads_lines_saved_before_youtube() {
        let old = r#"{"t":1700000000123,"user":"Moss Beard","color":"","text":"hi","emotes":"","badges":""}"#;
        let line: ChatLine = serde_json::from_str(old).unwrap();
        assert_eq!((line.text.as_str(), line.src.as_deref(), line.emoji.len()), ("hi", None, 0));
        assert_eq!(serde_json::to_string(&line).unwrap(), old); // Twitch lines gain no new keys
    }

    #[test]
    fn counts_chat_per_stretch_of_video() {
        assert_eq!(super::heatmap(&[0.5, 10.0, 31.0, 31.5, 95.0], 30.0), [2, 2, 0, 1]);
        assert!(super::heatmap(&[], 30.0).is_empty());
    }

    /// A chat of `secs` seconds in which `chatters(step)` people write once in every 10 s step.
    fn chat(secs: usize, chatters: impl Fn(usize) -> usize) -> Vec<(f64, String)> {
        (0..secs / 10).flat_map(|step| (0..chatters(step)).map(move |who| (step as f64 * 10.0 + 1.0, format!("viewer{who}")))).collect()
    }

    fn highlights(chat: &[(f64, String)]) -> Vec<super::Highlight> {
        super::highlights(&chat.iter().map(|(at, user)| (*at, user.as_str())).collect::<Vec<_>>())
    }

    #[test]
    fn finds_the_moments_a_crowd_wrote() {
        // two people write all through the hour; at 30:00, twenty do
        let burst = chat(3600, |step| if step == 180 { 20 } else { 2 });
        // it starts before the burst, on what chat reacted to
        assert_eq!(highlights(&burst), [super::Highlight { at: 1785.0, from: 1800.0, to: 1810.0, strength: 10 }]);
        let mut spam = chat(3600, |_| 2);
        spam.extend((0..200).map(|i| (1800.0 + i as f64 / 20.0, "bot".to_string())));
        for (why, chat, found) in [
            ("bursts close together are one", chat(3600, |step| if step == 180 || step == 182 { 20 } else { 2 }), &[(1800.0, 1830.0)][..]),
            ("one person spamming is none", spam, &[]),
            // from 1 chatter per step to 30 over two hours: busy at the end, but no busier than usual for then
            ("a chat that grows is not one long highlight", chat(7200, |step| 1 + step / 25), &[]),
        ] {
            assert_eq!(highlights(&chat).iter().map(|h| (h.from, h.to)).collect::<Vec<_>>(), found, "{why}");
        }
    }

    #[test]
    fn the_strongest_are_kept_apart_and_capped() {
        // an hour has room for 6: of the two strongest, a minute apart, only the stronger stays, and then the next five
        let size = |step: usize| match step {
            60 => 30,
            66 => 28,
            90 => 10,
            120 => 14,
            150 => 16,
            180 => 18,
            210 => 20,
            240 => 22,
            270 => 24,
            _ => 2,
        };
        let found = highlights(&chat(3610, size));
        assert_eq!(found.iter().map(|h| h.from).collect::<Vec<_>>(), [600.0, 1500.0, 1800.0, 2100.0, 2400.0, 2700.0]);
    }

    #[test]
    fn the_greetings_and_a_short_or_quiet_chat_give_none() {
        assert!(highlights(&chat(3600, |step| if step == 3 { 20 } else { 2 })).is_empty(), "everyone says hello in the first minute");
        assert!(highlights(&chat(500, |step| if step == 30 { 40 } else { 8 })).is_empty(), "under 10 minutes");
        assert!(highlights(&chat(1200, |step| if step == 60 { 20 } else { 1 })).is_empty(), "under 300 messages");
        // four people at once in a chat that is silent otherwise are a conversation, not a crowd
        let mut quiet = chat(3600, |step| usize::from(step % 2 == 0));
        quiet.extend((0..4).map(|who| (1810.0, format!("friend{who}"))));
        quiet.extend((0..200).map(|i| (3000.0 + i as f64, "viewer0".to_string())));
        assert!(highlights(&quiet).is_empty());
    }

    #[test]
    fn a_line_cut_off_within_a_character_costs_only_itself() {
        let file = crate::test_path("cut-off.chat.jsonl");
        let line = r#"{"t":1000,"user":"ann","color":"","text":"hi 😀","emotes":"","badges":""}"#;
        let mut bytes = format!("{line}\n{line}").into_bytes();
        bytes.truncate(line.len() + 1 + line.find('😀').unwrap() + 2);
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(super::lines(&file).iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["hi 😀"]);
        assert_eq!(super::last_time(&file, None), Some(1000));
        assert!(super::lines(&crate::test_path("no.chat.jsonl")).is_empty());
    }

    #[test]
    fn times_chat_in_video_time() {
        let line = |t: i64| format!(r#"{{"t":{t},"user":"u","color":"","text":"hi","emotes":"","badges":""}}"#);
        let text = [line(1_000_100_000), line(1_000_010_500), "garbage".into()].join("\n");
        // started at 1_000_000; an unfilled 60 s gap from 30 s in
        let times: Vec<f64> = super::read_chat(&text, 1_000_000, &[(30, 90, false)]).iter().map(|m| m.at).collect();
        assert_eq!(times, [10.5, 40.0]);
    }

    #[test]
    fn parses_chat_messages() {
        let line = "@badge-info=;badges=moderator/1;color=#FF4500;display-name=Moss\\sBeard;emotes=25:0-4;tmi-sent-ts=1700000000123;user-id=1 \
                    :mossbeard!mossbeard@mossbeard.tmi.twitch.tv PRIVMSG #vexaplays :Kappa he's at 5%";
        assert_eq!(
            parse_privmsg(line),
            Some((
                "vexaplays".to_string(),
                ChatLine {
                    t: 1_700_000_000_123,
                    user: "Moss Beard".into(),
                    color: "#FF4500".into(),
                    text: "Kappa he's at 5%".into(),
                    emotes: "25:0-4".into(),
                    badges: "moderator/1".into(),
                    ..Default::default()
                }
            ))
        );
        // a /me message: the emotes count from after its wrapper
        let me = "@emotes=25:0-4 :mossbeard!mossbeard@mossbeard.tmi.twitch.tv PRIVMSG #vexaplays :\u{1}ACTION Kappa hi\u{1}\r\n";
        let (_, line) = parse_privmsg(me).unwrap();
        assert_eq!((line.text.as_str(), line.emotes.as_str()), ("Kappa hi", "25:0-4"));
        assert_eq!(parse_privmsg(":tmi.twitch.tv 001 justinfan12345 :Welcome, GLHF!"), None);
        assert_eq!(parse_privmsg("PING :tmi.twitch.tv"), None);
    }

    // Messages per second of a chat that reacts to a few moments, from a fixed seed.
    fn chat_rate(seed: u64, len: usize) -> Vec<f64> {
        let mut x = seed;
        (0..len)
            .map(|i| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (x >> 61) as f64 + if i % 97 < 4 { 12.0 } else { 0.0 }
            })
            .collect()
    }

    #[test]
    fn finds_how_far_a_chat_runs_behind() {
        let a = chat_rate(1, 600);
        let mut b = vec![0.0; 7];
        b.extend(chat_rate(2, 600).iter().zip(&a).map(|(noise, a)| a * 0.5 + noise));
        assert_eq!(super::lag(&a, &b, 60), Some(7));
        assert_eq!(super::lag(&b, &a, 60), Some(-7));
        assert_eq!(super::lag(&a, &chat_rate(3, 600).iter().map(|x| x % 2.0).collect::<Vec<_>>(), 60), None); // unrelated
        assert_eq!(super::lag(&a, &[0.0; 600], 60), None); // silence
    }

    #[test]
    fn aligns_each_twins_chat_by_its_own_lag() {
        let file = crate::test_path("twin.jsonl");
        let line = |t: i64, src: Option<&str>| ChatLine { t, src: src.map(String::from), ..Default::default() };
        let mut lines = Vec::new();
        for (sec, n) in chat_rate(1, 600).iter().enumerate() {
            for _ in 0..*n as i64 {
                let t = 1_000_000_000 + sec as i64 * 1000;
                // a YouTube recording; its Twitch twin's viewers see each moment 3 s later, its Kick twin's 8 s
                lines.extend([line(t, Some("yt")), line(t + 3000, None), line(t + 8000, Some("kick"))]);
            }
        }
        super::append(&file, &lines).unwrap();
        super::align_twins(&file, Some("yt")).unwrap();
        let after = super::lines(&file);
        assert_eq!(after.len(), lines.len());
        for src in [None, Some("kick")] {
            let twin: Vec<i64> = after.iter().filter(|l| l.src.as_deref() == src).map(|l| l.t).collect();
            assert_eq!(twin.iter().min(), Some(&1_000_000_000), "{src:?}");
            assert!(twin.iter().all(|t| (t - 1_000_000_000) % 1000 == 0 && *t < 1_000_600_000), "{src:?}");
        }
    }

    #[test]
    fn numbers_the_people_without_a_color_in_the_order_they_first_wrote() {
        let line = |user: &str, color: &str, src: Option<&str>| {
            let line = ChatLine { user: user.into(), color: color.into(), src: src.map(str::to_string), ..Default::default() };
            serde_json::to_string(&line).unwrap()
        };
        let lines = [
            line("@ann", "", Some("yt")),
            line("vexa", "#ff0000", None), // a color of her own: no number
            line("@bob", "", Some("yt")),
            line("@ann", "", Some("yt")),
            line("@ann", "", None), // the same name on another platform is someone else
            line("cid", "", None),
        ];
        assert_eq!(slots(&super::read_chat(&lines.join("\n"), 0, &[])), [Some(0), None, Some(1), Some(0), Some(2), Some(3)]);
    }
}
