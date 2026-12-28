//! Live streams on other sites, recorded from their address with streamlink or yt-dlp. A site's key is `web:<slug>`, the
//! slug made from its address. No chat, twins, search, schedule import or VODs.

use crate::{
    Platform, St,
    logs::Logged,
    recorder::Status,
    twitch::{StreamInfo, User},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

pub const PREFIX: &str = "web:";
const MAX_SLUG: usize = 48;
const BAD_ADDRESS: &str = "Enter an address that starts with http:// or https://";
const CREDENTIALS: &str = "An address can't contain a user name or password";

/// The address as it is kept and given to the tools: http or https, without its fragment (a place on the page, not
/// another stream), the scheme and host in lower case, the path and query as typed (they may tell streams apart by case).
/// Never empty or blank inside, at most 2000 characters.
pub fn address(input: &str) -> Result<String, &'static str> {
    let (scheme, rest) = input.trim().split_once("://").ok_or(BAD_ADDRESS)?;
    let scheme = scheme.to_ascii_lowercase();
    let rest = rest.split('#').next().unwrap_or_default();
    let (host, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    // a user name and password would end up in the key, folder names, Activity and the log
    if host.contains('@') {
        return Err(CREDENTIALS);
    }
    let out = format!("{scheme}://{}{path}", host.to_lowercase());
    let fits = matches!(scheme.as_str(), "http" | "https")
        && !host.is_empty()
        && out.chars().count() <= 2000
        && !out.chars().any(|c| c.is_whitespace() || c.is_control());
    fits.then_some(out).ok_or(BAD_ADDRESS)
}

/// `address` without the query parameters whose names say they carry a secret (`token`, `api_key`, `sig` …). The
/// stored address keeps them for the tools; what shows it goes without: the slug (in the UI's addresses, lists, folders),
/// the API (viewers read it too), a file's tags (it may be shared) and the log.
pub fn without_secrets(address: &str) -> String {
    let Some((path, query)) = address.split_once('?') else { return address.to_string() };
    let secret = |pair: &&str| {
        let name = pair.split('=').next().unwrap_or_default().to_ascii_lowercase();
        ["token", "key", "sig", "auth", "pass", "secret", "session"].iter().any(|word| name.contains(word))
    };
    let shown: Vec<&str> = query.split('&').filter(|pair| !secret(pair)).collect();
    if shown.is_empty() { path.to_string() } else { format!("{path}?{}", shown.join("&")) }
}

/// What a tool said about `address`, as the log and a recording's error may have it. The tools also name what they make of
/// it, such as a playlist beside it with the same token, and the path and query alone: each word with a query goes
/// `without_secrets`. A bracket or comma after an address goes with the secret it ends in, as they may be part of either.
pub fn hide_secrets(said: &str, address: Option<&str>) -> String {
    let said = address.map_or_else(|| said.to_string(), |address| said.replace(address, &without_secrets(address)));
    let ends = |c: char| c.is_whitespace() || "\"'<>".contains(c);
    let words = said.split_inclusive(ends).map(|word| {
        let address = word.trim_end_matches(ends);
        without_secrets(address) + &word[address.len()..]
    });
    words.collect()
}

/// The key's part after `web:`, readable in lists and folders: host, path and query (but no secret in it) in lower
/// case, without the scheme, `www.` and a trailing slash, anything but letters, digits and dots one `-`. Two addresses
/// may share one: `free_key` tells them apart.
pub fn slug(address: &str) -> String {
    let rest = without_secrets(&address.split_once("://").map_or(address, |(_, rest)| rest).to_lowercase());
    let rest = rest.strip_prefix("www.").unwrap_or(&rest).trim_end_matches('/');
    let mut out = String::new();
    for c in rest.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-');
    // only ASCII is left, so any length is a character boundary
    let out = out[..out.len().min(MAX_SLUG)].trim_end_matches('-');
    if out.is_empty() { "site".into() } else { out.into() }
}

pub fn free_key(slug: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut keys = std::iter::once(format!("{PREFIX}{slug}")).chain((2..).map(|n| format!("{PREFIX}{slug}-{n}")));
    keys.find(|key| !taken(key)).unwrap()
}

/// What records a site, and what says whether it is live.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Tool {
    #[serde(rename = "streamlink")]
    Streamlink,
    #[serde(rename = "yt-dlp")]
    YtDlp,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Streamlink => "streamlink",
            Tool::YtDlp => "yt-dlp",
        }
    }

    pub fn parse(name: &str) -> Option<Tool> {
        [Tool::Streamlink, Tool::YtDlp].into_iter().find(|tool| tool.name() == name)
    }
}

/// What a tool says about an address: live, a video that is over, or neither (offline, or announced).
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub live: bool,
    pub finished: bool,
    pub name: Option<String>,
    pub title: Option<String>,
    pub category: Option<String>,
}

/// A JSON string or number; never an empty one. Any site can be asked, and its title goes to the terminal
/// (`tapedeck list`) and the log too: control characters, which could run a terminal's commands there, become spaces.
fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.replace(char::is_control, " ")),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `streamlink --json`: its streams while live; an error that it found none, or that nothing is at the address (a playlist
/// that is only there while something is published), when offline; any other error (no plugin for the address, the site
/// refusing) as it says it.
pub fn read_streamlink(stdout: &str) -> Result<Seen, String> {
    let unreadable = || "streamlink gave no answer Tapedeck can read".to_string();
    let v: Value = serde_json::from_str(stdout).map_err(|_| unreadable())?;
    if let Some(error) = v.get("error") {
        let error = error.as_str().ok_or_else(unreadable)?;
        // with the bracket and spaces, which no address has: one with a 404 in it isn't taken for the answer
        let nothing_there = ["(404 Client Error", "(410 Client Error"].iter().any(|status| error.contains(status));
        return if error.starts_with("No playable streams found") || nothing_there { Ok(Seen::default()) } else { Err(error.to_string()) };
    }
    let streams = v["streams"].as_object().ok_or_else(unreadable)?;
    if streams.is_empty() {
        return Ok(Seen::default());
    }
    let meta = |key: &str| text(&v["metadata"][key]);
    Ok(Seen { live: true, finished: false, name: meta("author"), title: meta("title"), category: meta("category") })
}

/// yt-dlp prints one JSON object per video; `--no-playlist` leaves one.
fn first_json(stdout: &str) -> Option<Value> {
    serde_json::Deserializer::from_str(stdout).into_iter().next()?.ok()
}

/// `yt-dlp --dump-json`: live, a video that is over (one that has a length, or was live), or announced; when it fails,
/// its last error says whether the channel is offline or the address isn't one it knows (`unsupported`).
pub fn read_ytdlp(stdout: &str, stderr: &str, ok: bool) -> Result<Seen, String> {
    if !ok {
        let error = stderr.lines().rev().find_map(|line| line.strip_prefix("ERROR: ")).unwrap_or("yt-dlp failed without saying why");
        let lower = error.to_lowercase();
        return if error.starts_with("Unsupported URL") {
            Err("unsupported".into())
        } else if lower.contains("not currently live") || lower.contains("is offline") {
            Ok(Seen::default())
        } else {
            Err(error.to_string())
        };
    }
    let v = first_json(stdout).filter(Value::is_object).ok_or("yt-dlp gave no answer Tapedeck can read")?;
    let status = v["live_status"].as_str();
    let live = v["is_live"] == true || status == Some("is_live");
    let upcoming = v["is_upcoming"] == true || status == Some("is_upcoming");
    let finished = !live && (matches!(status, Some("was_live" | "not_live" | "post_live")) || v["duration"].is_number());
    if !live && !upcoming && !finished {
        return Err("yt-dlp doesn't say whether this is live".into());
    }
    Ok(Seen {
        live,
        finished,
        name: text(&v["channel"]).or_else(|| text(&v["uploader"])),
        // a live stream's `title` has the date and time added
        title: text(&v["fulltitle"]).or_else(|| text(&v["title"])),
        category: text(&v["categories"][0]),
    })
}

/// One format with video and sound, as the segmenter reads a single stream: the best up to the height asked for, else
/// the best there is.
pub fn ytdlp_format(quality: &str) -> String {
    match quality {
        "worst" => "w".into(),
        q => q.strip_suffix('p').and_then(|h| h.parse::<u32>().ok()).map_or("b".into(), |h| format!("b[height<={h}]/b")),
    }
}

/// `options`, then the address as the one argument after `--`, where nothing it starts with makes it an option.
fn then_address(options: &[&str], address: &str) -> Vec<String> {
    options.iter().copied().chain(["--", address]).map(String::from).collect()
}

/// Whether the tool knows the address; yt-dlp's answer also says what is there.
pub fn probe_args(tool: Tool, address: &str) -> Vec<String> {
    match tool {
        // the option's value is the address: after `--` it would get `--` instead, so the address is glued to it
        Tool::Streamlink => vec![format!("--can-handle-url={address}")],
        Tool::YtDlp => status_args(tool, address),
    }
}

/// Whether the address is live, and its stream's id, name, title and category.
pub fn status_args(tool: Tool, address: &str) -> Vec<String> {
    match tool {
        Tool::Streamlink => then_address(&["--json"], address),
        // an announced stream answers with its JSON instead of an error; a playlist or channel page with its first entry's
        // alone, instead of one per entry until it is killed
        Tool::YtDlp => then_address(&["--ignore-config", "--no-playlist", "-I", "1", "--dump-json", "--ignore-no-formats-error"], address),
    }
}

/// yt-dlp writing the stream to stdout for the segmenter: MPEG-TS from HLS, which can be cut anywhere, and no `.part` file;
/// of a playlist or channel page the first entry, as its status. The ffmpeg it hands a live stream to would log its
/// progress every half second for as long as the stream runs, and each segment it opens: only its warnings are kept.
pub fn ytdlp_capture_args(address: &str, quality: &str) -> Vec<String> {
    let format = ytdlp_format(quality);
    let options = ["--ignore-config", "--no-playlist", "-I", "1", "--no-part", "--hls-use-mpegts", "-f", &format, "-o", "-"];
    // its own downloader's progress would be a log line every few seconds
    let quiet = ["--no-progress", "--downloader-args", "ffmpeg:-nostats -loglevel warning"];
    then_address(&[&options[..], &quiet[..]].concat(), address)
}

/// A part of a site's recording whose capture ended: its video and the time it took, in seconds, and whether its tool
/// ended on its own with success.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ended {
    pub video: f64,
    pub wall: f64,
    pub on_its_own: bool,
    /// What its video starts with; a part without it matches no other.
    pub start: Option<Start>,
}

/// The size of a part's first segment and the hash of its beginning. Both tools pass a video on as it is and the
/// segmenter copies it, so two downloads of one video start with the same bytes; two parts of a live stream don't.
pub type Start = (u64, [u8; 32]);

impl Ended {
    fn same_start(&self, other: &Ended) -> bool {
        self.start.is_some() && self.start == other.start
    }

    /// Video more than twice as fast as time passed: downloaded, or a backlog caught up.
    fn fast(&self) -> bool {
        self.video > 2.0 * self.wall
    }

    /// Followed as it came: a live stream.
    fn real_time(&self) -> bool {
        !self.fast()
    }
}

/// What a stream turned out to be once a part of it ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// A live stream followed, or nothing says otherwise.
    Live,
    /// A finished video downloaded, not a live stream followed: its one-time schedules go, for the others it is over.
    Finished,
    /// A live stream that is over, though the site still says live (its playlist lingers): no more parts of it.
    Over,
}

/// The stream's parts with video so far, the one that just ended last; `was_live` when one before them, which a restart
/// forgot, ran at real time. Only a part whose tool ended on its own with success is judged: a live stream that starts
/// behind live looks just as fast while it catches up, and only a stop, stall or failure ends it then.
/// - Its last three parts ended on their own with the same video (the same start, lengths within 2 %, each at least
///   10 s): a finished video, at any speed; but after a part that ran at real time, before those three, a live stream's
///   ended playlist fetched again and again: over. The same length alone says nothing: a live stream may be cut on a timer.
/// - Otherwise, once any part ran at real time the stream was live and is never taken for a finished video: its tail
///   fetched again while the playlist lingers is the lesser harm.
/// - Otherwise a fast part is a finished video when it got over a minute more video than time passed, or when an
///   earlier part that ended on its own was fast too and starts the same (a clip, downloaded again).
pub fn judge(was_live: bool, parts: &[Ended]) -> Verdict {
    let Some((last, earlier)) = parts.split_last() else { return Verdict::Live };
    if !last.on_its_own {
        return Verdict::Live;
    }
    let live_among = |parts: &[Ended]| was_live || parts.iter().any(Ended::real_time);
    if let Some(from) = parts.len().checked_sub(3)
        && repeats(&parts[from..])
    {
        return if live_among(&parts[..from]) { Verdict::Over } else { Verdict::Finished };
    }
    let finished = last.fast()
        && !live_among(earlier)
        && (last.video - last.wall > 60.0 || earlier.iter().any(|p| p.on_its_own && p.fast() && p.same_start(last)));
    if finished { Verdict::Finished } else { Verdict::Live }
}

/// Parts that all ended on their own with the same start and the same length of video, at least 10 s, within 2 % of the
/// longest.
fn repeats(parts: &[Ended]) -> bool {
    let longest = parts.iter().map(|p| p.video).fold(0.0, f64::max);
    let shortest = parts.iter().map(|p| p.video).fold(f64::INFINITY, f64::min);
    parts.iter().all(|p| p.on_its_own && p.same_start(&parts[0])) && shortest >= 10.0 && longest - shortest <= 0.02 * longest
}

/// The start of a part's first segment with data; `None` when it is gone or can't be read.
fn start_of(part_dir: &Path) -> Option<Start> {
    use std::io::Read;
    let segments = crate::capture::listed(part_dir);
    let size = |name: &str| std::fs::metadata(part_dir.join(name)).map_or(0, |m| m.len());
    let (_, first) = segments.iter().find(|(_, name)| size(name) > 0)?;
    let file = std::fs::File::open(part_dir.join(first)).ok()?;
    let mut beginning = Vec::new();
    // a segment only ends at a keyframe, so one may be as large as the part
    file.take(4 * 1024 * 1024).read_to_end(&mut beginning).ok()?;
    let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &beginning);
    Some((size(first), hash.as_ref().try_into().ok()?))
}

pub fn slug_of(key: &str) -> &str {
    key.strip_prefix(PREFIX).unwrap_or(key)
}

/// Whether `input` is a site's key: a slug, with room for the `-2`, `-3` … that tells two addresses with one slug apart.
pub fn is_key(input: &str) -> bool {
    let slug = slug_of(input);
    input.starts_with(PREFIX)
        && !slug.is_empty()
        && slug.len() <= MAX_SLUG + 8
        && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}

/// The platform an `http(s)` address belongs to, by its host alone: such an address is no site.
pub fn platform_of(address: &str) -> Option<Platform> {
    let url = reqwest::Url::parse(address).ok()?;
    // a trailing dot is the same host
    let host = url.host_str()?.trim_end_matches('.');
    let on = |domain: &str| host.strip_suffix(domain).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'));
    Platform::installed().into_iter().find(|p| p.hosts().iter().any(|domain| on(domain)))
}

/// The address as `address` makes it, unless it names a cloud metadata service: what a tool may be given.
pub fn checked(input: &str) -> Result<String, &'static str> {
    let url = address(input)?;
    if crate::metadata_url(&url) { Err(crate::METADATA_REFUSED) } else { Ok(url) }
}

fn metadata_among(found: impl IntoIterator<Item = std::net::SocketAddr>) -> bool {
    found.into_iter().any(|a| crate::metadata_address(a.ip()))
}

/// Whether the address's host resolves to a cloud metadata service, as a name pointing there would make the tools
/// connect to it. A host that doesn't resolve, or not within 5 s, is the tool's to report.
pub async fn resolves_to_metadata(address: &str) -> bool {
    let url = reqwest::Url::parse(address).ok();
    let Some((host, port)) = url.as_ref().and_then(|u| Some((u.host_str()?.trim_matches(['[', ']']), u.port_or_known_default()?))) else {
        return false;
    };
    // tests resolve no name that would be asked of a server on the network
    if cfg!(test) && host != "localhost" && host.parse::<std::net::IpAddr>().is_err() {
        return false;
    }
    let lookup = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port)));
    lookup.await.is_ok_and(|found| found.is_ok_and(metadata_among))
}

/// What a tool printed (stdout, stderr) and whether it succeeded.
type Ran = (String, String, bool);

/// A site's last answer: its live stream, none, or why its judge failed.
type Answer = Result<Option<StreamInfo>, Error>;

/// A tool's answer is reused this long: polls come more often than a 30 s run may take. A little less than the default
/// poll interval, so that each of those polls asks again.
const FRESH: Duration = Duration::from_secs(55);
/// An answer older than this says nothing about now: the site is unknown until its judge has been asked again. Fixed, and
/// more than two default polls (120 s) plus a run's wait: a site asked 5 to 10 s into a poll is stale at the next one and
/// about 120 s old at the one after, which must still read it, not take the site for unknown.
const USABLE: Duration = Duration::from_secs(130);
const STATUS_SECS: u64 = 30;
const PROBE_SECS: u64 = 20;
/// The longest a run waits for its turn, apart from its own timeout: a whole round of polls (4 runs at once of some
/// 10 s each, so about 50 sites) gets through before the answers it replaces are unknown.
const TURN_WAIT: Duration = Duration::from_secs(120);

/// Why a tool gave no answer: what the poll tells apart, the rest as its message.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// No slot came free within `TURN_WAIT`, so the tool wasn't asked.
    NoTurn(Tool),
    NotInstalled(Tool),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoTurn(tool) => write!(f, "{} was still busy after {} s", tool.name(), TURN_WAIT.as_secs()),
            Error::NotInstalled(tool) => write!(f, "{} isn't installed", tool.name()),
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

/// `N` tool runs at once, each in turn.
pub struct Slots<const N: usize>(Semaphore);

impl<const N: usize> Default for Slots<N> {
    fn default() -> Self {
        Slots(Semaphore::const_new(N))
    }
}

/// A site's stream as its parts ended.
#[derive(Default)]
pub struct Stream {
    id: String,
    /// Whether it ran at real time before `parts`, which a restart empties.
    was_live: bool,
    parts: Vec<Ended>,
}

/// What requests to Twitch, YouTube and Kick show of Tapedeck's own connection.
#[derive(Default)]
struct Reach {
    /// When one last got an answer, whatever it said.
    answered: Option<Instant>,
    /// When one last got none: no connection, or none in time.
    unanswered: Option<Instant>,
    /// What the last poll of all channels showed (`cut_off`); an answer since clears it.
    cut_off: bool,
}

/// Whether Tapedeck itself seems to be offline, from the requests to the other platforms since a poll of all channels
/// `began`: one got no answer, and none got one. A poll that asked nobody (no channel there, a platform that isn't set
/// up) says nothing, so whoever records only other sites has nothing to compare with.
fn cut_off(began: Instant, answered: Option<Instant>, unanswered: Option<Instant>) -> bool {
    unanswered.is_some_and(|at| at >= began) && answered.is_none_or(|at| at < began)
}

/// Notes whether a request to Twitch, YouTube or Kick got an answer.
pub fn heard(s: &St, answered: bool) {
    let mut reach = s.sites.reach.lock().unwrap();
    if answered {
        reach.answered = Some(Instant::now());
        reach.cut_off = false;
    } else {
        reach.unanswered = Some(Instant::now());
    }
}

/// Notes what the other platforms showed of Tapedeck's connection in the poll of all channels that `began` then, before
/// that poll looks at the sites. An extension's answers come `later`, after the poll that asked for them, as Kick's may
/// (`recorder::Part`), and are counted then: if nobody else was asked, what was found last still holds until they are in.
pub fn polled(s: &St, began: Instant, later: bool) {
    let mut reach = s.sites.reach.lock().unwrap();
    let heard = |at: Option<Instant>| at.is_some_and(|at| at >= began);
    if later && !heard(reach.answered) && !heard(reach.unanswered) {
        return;
    }
    reach.cut_off = cut_off(began, reach.answered, reach.unanswered);
}

/// What polls remember between ticks.
#[derive(Default)]
pub struct Cache {
    /// Each site's last answer and when its judge was asked.
    pub answers: Mutex<HashMap<String, (Instant, Answer)>>,
    /// Sites whose judge is being asked, so a tick meanwhile doesn't ask again.
    asking: Mutex<HashSet<String>>,
    /// Since when a site's judge has failed, for `or_given_up`; a restart of Tapedeck counts anew.
    failing: Mutex<HashMap<String, Instant>>,
    /// Whether a failing judge may be Tapedeck's own connection, for `or_given_up`.
    reach: Mutex<Reach>,
    /// The polls' runs; requests from the UI (a probe, an add) have slots of their own, so they never wait behind a round.
    polls: Slots<4>,
    /// A probe runs both tools at once.
    requests: Slots<2>,
    /// Each site's current stream, with its parts so far, for `judge`. Forgotten when the site is seen offline or removed;
    /// lost on a restart, which costs a finished video up to three more downloads. What protects a live stream is in the
    /// database (`sites.live_real_time`, `sites.live_over`).
    pub streams: Mutex<HashMap<String, Stream>>,
    /// Tests' tools in place of the real ones: what each answers; one that isn't listed isn't installed.
    #[cfg(test)]
    pub tools: Mutex<Option<HashMap<&'static str, Ran>>>,
    /// The tools tests asked, in order.
    #[cfg(test)]
    pub ran: Mutex<Vec<&'static str>>,
    /// How long tests' tools take.
    #[cfg(test)]
    pub slow: Mutex<Duration>,
}

impl Cache {
    /// `tool` with `args` once one of `slots` is free, given up after `secs`; an error when no slot was free in time, it
    /// isn't installed or took too long. Also when it was asked: when its turn came, else when it began to wait.
    async fn run(&self, slots: &Semaphore, tool: Tool, args: Vec<String>, secs: u64) -> (Instant, Result<Ran, Error>) {
        let waiting = Instant::now();
        let Ok(Ok(_turn)) = tokio::time::timeout(TURN_WAIT, slots.acquire()).await else {
            return (waiting, Err(Error::NoTurn(tool)));
        };
        let asked = Instant::now();
        let ran = match tokio::time::timeout(Duration::from_secs(secs), self.output(tool, args)).await {
            Err(_) => Err(Error::Other(format!("{} gave no answer within {secs} s", tool.name()))),
            Ok(ran) => ran,
        };
        (asked, ran)
    }

    async fn output(&self, tool: Tool, args: Vec<String>) -> Result<Ran, Error> {
        #[cfg(test)]
        {
            let answer = self.tools.lock().unwrap().as_ref().map(|tools| tools.get(tool.name()).cloned());
            if let Some(answer) = answer {
                self.ran.lock().unwrap().push(tool.name());
                let slow = *self.slow.lock().unwrap();
                tokio::time::sleep(slow).await;
                return answer.ok_or(Error::NotInstalled(tool));
            }
        }
        let mut command = tokio::process::Command::new(tool.name());
        command.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).logged();
        match command.output().await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::NotInstalled(tool)),
            Err(e) => Err(Error::Other(format!("{}: {e}", tool.name()))),
            Ok(out) => {
                let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                Ok((text(&out.stdout), text(&out.stderr), out.status.success()))
            }
        }
    }
}

/// What the probe before adding a site found: which tools know the address, and what yt-dlp says is there.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
pub struct Probe {
    pub streamlink: bool,
    pub ytdlp: bool,
    pub live: bool,
    pub finished: bool,
    /// The channel's name, else the address's host and path.
    pub name: String,
    pub title: Option<String>,
    /// What yt-dlp said, when it can record the address: as its judge, what the lookup after adding goes by.
    #[serde(skip)]
    pub seen: Option<Seen>,
}

/// Both tools on `address` (a `checked` one) at once; one that isn't installed or fails can't.
pub async fn probe(s: &St, address: &str) -> Probe {
    let slots = &s.sites.requests.0;
    let ((_, streamlink), (_, ytdlp)) = tokio::join!(
        s.sites.run(slots, Tool::Streamlink, probe_args(Tool::Streamlink, address), PROBE_SECS),
        s.sites.run(slots, Tool::YtDlp, probe_args(Tool::YtDlp, address), PROBE_SECS),
    );
    // a live stream without a format to capture (members only, DRM, video and sound apart) is one yt-dlp knows but can't record
    let seen = ytdlp.ok().and_then(|(out, err, ok)| read_ytdlp(&out, &err, ok).ok().filter(|seen| !seen.live || has_format(&out)));
    Probe {
        streamlink: streamlink.is_ok_and(|(_, _, ok)| ok),
        ytdlp: seen.is_some(),
        live: seen.as_ref().is_some_and(|seen| seen.live),
        finished: seen.as_ref().is_some_and(|seen| seen.finished),
        name: seen.as_ref().and_then(|seen| seen.name.clone()).unwrap_or_else(|| host_and_path(address)),
        title: seen.as_ref().and_then(|seen| seen.title.clone()),
        seen,
    }
}

/// Whether yt-dlp's answer lists a format `ytdlp_format` selects, as yt-dlp does it: one with video and sound (a codec it
/// doesn't know counts as there), or any when nothing on the page has sound, or nothing video.
fn has_format(stdout: &str) -> bool {
    let first = first_json(stdout);
    let Some(formats) = first.as_ref().and_then(|v| v["formats"].as_array()) else { return false };
    let video = |f: &Value| f["vcodec"] != "none";
    let sound = |f: &Value| f["acodec"] != "none";
    formats.iter().any(|f| video(f) && sound(f)) || formats.iter().any(video) != formats.iter().any(sound)
}

fn host_and_path(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.split('?').next().unwrap_or_default().trim_end_matches('/').to_string()
}

/// What two addresses of one site have in common: one may end its path with a slash. A query's is part of its value.
fn without_slash(address: &str) -> (&str, &str) {
    let (path, query) = address.split_at(address.find('?').unwrap_or(address.len()));
    (path.trim_end_matches('/'), query)
}

/// The key of the site at `address`, if it is one, and the tool that records it.
pub fn key_of(db: &Connection, address: &str) -> rusqlite::Result<Option<(String, String)>> {
    let mut sites = db.prepare("SELECT url, login, tool FROM sites ORDER BY login")?;
    let mut rows = sites.query([])?;
    while let Some(r) = rows.next()? {
        if without_slash(&r.get::<_, String>(0)?) == without_slash(address) {
            return Ok(Some((r.get(1)?, r.get(2)?)));
        }
    }
    Ok(None)
}

/// The key of the site at `address`, stored now unless it is already (it is recorded with `tool` from then on), and whether
/// it was. Called under one lock over looking and storing: two requests adding the same address at once get the same key,
/// two whose slugs collide a key each.
pub fn store(db: &Connection, address: &str, tool: Tool, judge: Tool, name: &str) -> rusqlite::Result<(String, bool)> {
    if let Some((key, _)) = key_of(db, address)? {
        db.execute("UPDATE sites SET tool = ?2 WHERE login = ?1", [key.as_str(), tool.name()])?;
        return Ok((key, false));
    }
    // a removed channel's recordings keep its key: another address would take them over with it
    let recorded = |key: &str| db.query_row("SELECT 1 FROM history WHERE login = ?1", [key], |_| Ok(())).is_ok();
    let key = free_key(&slug(address), |key| exists(db, key) || recorded(key));
    db.execute(
        "INSERT INTO sites(login, url, tool, judge, name) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![key, address, tool.name(), judge.name(), name],
    )?;
    Ok((key, true))
}

pub fn exists(db: &Connection, key: &str) -> bool {
    db.query_row("SELECT 1 FROM sites WHERE login = ?1", [key], |_| Ok(())).is_ok()
}

/// Removes a site no schedule records, and its last answer.
pub fn forget(s: &St, key: &str) -> rusqlite::Result<()> {
    s.db.lock().unwrap().execute("DELETE FROM sites WHERE login = ?1 AND NOT EXISTS(SELECT 1 FROM schedules WHERE login = ?1)", [key])?;
    forget_seen(s, key);
    Ok(())
}

/// Clears a finished-video or over verdict that a user asked to record anyway: the stream goes on as the same one, with
/// no parts remembered, and the next poll that says live starts a capture.
pub fn clear_over(s: &St, key: &str) -> rusqlite::Result<()> {
    s.db.lock().unwrap().execute("UPDATE sites SET live_real_time = 0, live_over = 0 WHERE login = ?1", [key])?;
    s.sites.streams.lock().unwrap().remove(key);
    Ok(())
}

/// Forgets what polls and parts showed of a site: its last answer and its stream's parts.
pub fn forget_seen(s: &St, key: &str) {
    s.sites.answers.lock().unwrap().remove(key);
    s.sites.failing.lock().unwrap().remove(key);
    s.sites.streams.lock().unwrap().remove(key);
}

/// A site's address, its judge and its name.
fn site(s: &St, key: &str) -> rusqlite::Result<Option<(String, String, String)>> {
    let db = s.db.lock().unwrap();
    db.query_row("SELECT url, judge, name FROM sites WHERE login = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()
}

/// Notes that the site's stream ran at real time. Whichever it is now: a capture follows the site from one to the next.
fn note_real_time(db: &Connection, login: &str) -> rusqlite::Result<()> {
    db.execute("UPDATE sites SET live_real_time = 1 WHERE login = ?1 AND live_id IS NOT NULL", [login])?;
    Ok(())
}

/// A part that was being captured when Tapedeck ended never gets to `end_if_finished`, but may be all that shows its
/// stream was live.
pub fn note_interrupted(db: &Connection, history_id: i64, part_dir: &Path, wall_secs: i64) -> rusqlite::Result<()> {
    let login: String = db.query_row("SELECT login FROM history WHERE id = ?1", [history_id], |r| r.get(0))?;
    if !login.starts_with(PREFIX) {
        return Ok(());
    }
    let part = Ended { video: crate::capture::listed_secs(part_dir), wall: wall_secs as f64, on_its_own: false, start: None };
    if part.video > 0.0 && part.real_time() { note_real_time(db, &login) } else { Ok(()) }
}

/// Judges a site's stream once a part of its recording ended now. A stream that is over gets no more parts until the site
/// is seen offline (`status`, and the claim in `recorder::start_within_limit`), and is saved once it isn't live; its
/// schedules stay for the next stream. A finished video is done for `current` and `next` schedules, which go; the rule
/// may be wrong, so an `always` or `planned` one never does: for it the stream is over too. Called while the capture still
/// counts as running, so no tick claims the stream again in between.
pub fn end_if_finished(s: &St, login: &str, history_id: i64, part_dir: &Path, on_its_own: bool) -> rusqlite::Result<()> {
    // a part without video is dropped: it never was one
    let video = crate::capture::listed_secs(part_dir);
    if video == 0.0 {
        return Ok(());
    }
    let start = on_its_own.then(|| start_of(part_dir)).flatten();
    let (part, id, name, was_live) = {
        let db = s.db.lock().unwrap();
        let recorded: Option<(i64, Option<String>, String)> = db
            .query_row(
                "SELECT p.started_at, h.stream_id, COALESCE(h.display_name, h.login)
                 FROM recording_parts p JOIN history h ON h.id = p.history_id WHERE h.id = ?1 AND p.dir = ?2",
                params![history_id, part_dir.to_string_lossy()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        // deleted while it was stopping
        let Some((started, Some(id), name)) = recorded else { return Ok(()) };
        let part = Ended { video, wall: (crate::now() - started) as f64, on_its_own, start };
        // whether earlier parts ran at real time: read before this one is noted
        let current = "SELECT live_real_time FROM sites WHERE login = ?1 AND live_id = ?2";
        let was_live: Option<bool> = db.query_row(current, [login, &id], |r| r.get(0)).optional()?;
        if part.real_time() {
            note_real_time(&db, login)?;
        }
        // seen offline since, or another stream by now: what showed this one was live is forgotten, so it isn't judged
        let Some(was_live) = was_live else { return Ok(()) };
        (part, id, name, was_live)
    };
    let verdict = {
        let mut streams = s.sites.streams.lock().unwrap();
        let stream = streams.entry(login.to_string()).or_default();
        if stream.id != id {
            *stream = Stream { id: id.clone(), was_live, parts: Vec::new() };
        }
        stream.parts.push(part);
        judge(stream.was_live, &stream.parts)
    };
    let mark_over = |db: &Connection| -> rusqlite::Result<bool> {
        Ok(db.execute("UPDATE sites SET live_over = 1 WHERE login = ?1 AND live_id = ?2 AND live_over = 0", [login, &id])? > 0)
    };
    match verdict {
        Verdict::Live => {}
        Verdict::Over => {
            let marked = mark_over(&s.db.lock().unwrap())?;
            if marked {
                info!("[{login}] the stream is over, its parts repeat: no more until the site is offline");
                s.activity(
                    "recording_paused",
                    login,
                    Some(history_id),
                    format!("{name}: the stream is over but its site still shows it, so nothing more is recorded until it goes offline"),
                );
            }
        }
        Verdict::Finished => {
            let (removed, stays, marked) = {
                let db = s.db.lock().unwrap();
                let removed = db.execute("DELETE FROM schedules WHERE login = ?1 AND kind IN ('current', 'next')", [login])? > 0;
                let stays: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM schedules WHERE login = ?1)", [login], |r| r.get(0))?;
                (removed, stays, stays && mark_over(&db)?)
            };
            let text = if stays {
                format!("{name} looks like a finished video: saved, and nothing more is recorded until its site goes offline")
            } else {
                format!("{name} is a finished video, not a live stream: saved once, schedule removed")
            };
            if removed || marked {
                info!("[{login}] {text}");
                s.activity("finished_video", login, Some(history_id), text);
                s.changed("schedules");
            }
        }
    }
    Ok(())
}

/// The tool a site is recorded with, and its address.
pub fn capture(s: &St, key: &str) -> Option<(Tool, String)> {
    let db = s.db.lock().unwrap();
    let (tool, url): (String, String) =
        db.query_row("SELECT tool, url FROM sites WHERE login = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    Some((Tool::parse(&tool)?, url))
}

/// What a site's key alone tells about it: its stored name.
pub fn user(s: &St, key: &str) -> User {
    let name = site(s, key).ok().flatten().map(|(_, _, name)| name).filter(|name| !name.trim().is_empty());
    User {
        id: String::new(),
        login: key.to_string(),
        display_name: name.unwrap_or_else(|| slug_of(key).into()),
        profile_image_url: String::new(),
        url: None,
    }
}

/// Since when the site is live (unix seconds), kept across restarts: when it was first seen live, until it is seen offline.
/// It is the stream's id too: the tools' own ids often name the room or address, the same for every broadcast.
fn note_live(db: &Connection, key: &str, live: bool, now: i64) -> rusqlite::Result<Option<i64>> {
    if !live {
        db.execute("UPDATE sites SET live_id = NULL, live_real_time = 0, live_over = 0 WHERE login = ?1", [key])?;
        return Ok(None);
    }
    let since: String = db.query_row(
        "UPDATE sites SET live_id = COALESCE(live_id, ?2) WHERE login = ?1 RETURNING live_id",
        params![key, now.to_string()],
        |r| r.get(0),
    )?;
    Ok(Some(since.parse().unwrap_or(now)))
}

/// Asks the site's judge whether it is live, in one of `slots`; also when it was asked.
async fn ask(s: &St, key: &str, slots: &Semaphore) -> (Instant, Answer) {
    let (url, judge, name) = match site(s, key) {
        Ok(Some(site)) => site,
        Ok(None) => return (Instant::now(), Err(Error::Other("Tapedeck has no address for this channel".into()))),
        Err(e) => return (Instant::now(), Err(Error::Other(e.to_string()))),
    };
    let Some(judge) = Tool::parse(&judge) else {
        return (Instant::now(), Err(Error::Other(format!("unknown tool {judge}"))));
    };
    let (asked, ran) = s.sites.run(slots, judge, status_args(judge, &url), STATUS_SECS).await;
    let answer = ran.and_then(|(stdout, stderr, ok)| {
        let seen = match judge {
            Tool::Streamlink => read_streamlink(&stdout)?,
            Tool::YtDlp => read_ytdlp(&stdout, &stderr, ok)?,
        };
        stream_of(s, key, name, seen)
    });
    let answer = answer.map_err(|e| match e {
        Error::Other(said) => Error::Other(hide_secrets(&said, Some(&url))),
        e => e,
    });
    (asked, answer)
}

/// The site's live stream, from what its judge said.
fn stream_of(s: &St, key: &str, name: String, seen: Seen) -> Answer {
    let since = note_live(&s.db.lock().unwrap(), key, seen.live, crate::now()).map_err(|e| e.to_string())?;
    let Some(since) = since else {
        s.sites.streams.lock().unwrap().remove(key);
        return Ok(None);
    };
    Ok(Some(StreamInfo {
        id: since.to_string(),
        user_login: key.to_string(),
        user_name: name,
        title: seen.title.unwrap_or_default(),
        game_name: seen.category.unwrap_or_default(),
        started_at: jiff::Timestamp::from_second(since).map(|t| t.to_string()).unwrap_or_default(),
        ..StreamInfo::default()
    }))
}

/// What the poll goes by: live, offline, or unknown (failed).
fn said(answer: &Answer) -> Option<Option<&str>> {
    answer.as_ref().ok().map(|stream| stream.as_ref().map(|st| st.id.as_str()))
}

/// The judge's `answer`, or offline once it has failed for so long that the site counts as `recorder::gone`. A failure while
/// Tapedeck itself seems to be offline (`cut_off`), or of a tool that isn't installed, says nothing about the site: it stays
/// unknown, and has to fail that long again. Logs when the judge begins to fail and when it answers again, not each failure
/// between.
fn or_given_up(s: &St, db: &Connection, key: &str, at: Instant, capturing: bool, answer: Answer) -> Answer {
    let mut failing = s.sites.failing.lock().unwrap();
    let Err(e) = &answer else {
        if failing.remove(key).is_some() {
            info!("{key}: answers again");
        }
        return answer;
    };
    let since = match failing.get(key) {
        Some(since) => *since,
        None => {
            warn!("{key}: {e}");
            // never asked: that says nothing about the site
            if matches!(e, Error::NoTurn(_)) {
                return answer;
            }
            failing.insert(key.to_string(), at);
            at
        }
    };
    if s.sites.reach.lock().unwrap().cut_off || matches!(e, Error::NotInstalled(_)) {
        failing.insert(key.to_string(), at);
        return answer;
    }
    if !crate::recorder::gone(at.saturating_duration_since(since), crate::channels::rules(db, key).resume_secs(), capturing) {
        return answer;
    }
    note_live(db, key, false, crate::now()).map_err(|e| e.to_string())?;
    s.sites.streams.lock().unwrap().remove(key);
    Ok(None)
}

/// Keeps a site's answer, and says whether the poll has to look at it: it changed what the poll goes by, or the answer
/// before is too old for that, so no poll since could decide anything (they are further apart than that). Not for a key
/// that is no longer a site (removed while its judge was asked): adding the address again within a minute would go by it.
/// The key is looked up under the answers' lock, so a removal either comes first or drops what is kept here after.
fn keep(s: &St, key: &str, at: Instant, answer: Answer) -> bool {
    let capturing = s.recordings.lock().unwrap().values().any(|r| r.login == key);
    let mut answers = s.sites.answers.lock().unwrap();
    let db = s.db.lock().unwrap();
    if !exists(&db, key) {
        return false;
    }
    let answer = or_given_up(s, &db, key, at, capturing, answer);
    let before = answers.get(key).filter(|(at, _)| at.elapsed() < USABLE);
    let changed = before.is_none_or(|(_, before)| said(before) != said(&answer));
    answers.insert(key.to_string(), (at, answer));
    changed
}

/// Asks each site's judge, four at a time in the order given, and keeps each answer as it comes; a site whose answer
/// changed is checked then, without waiting for slower ones.
async fn refresh(s: &St, keys: &[String]) {
    futures_util::future::join_all(keys.iter().map(|key| async move {
        let (at, answer) = ask(s, key, &s.sites.polls.0).await;
        let changed = keep(s, key, at, answer);
        s.sites.asking.lock().unwrap().remove(key);
        if changed {
            crate::recorder::check(s, key).await;
        }
    }))
    .await;
}

/// The streams that are over though their site still says live (`Verdict::Over`), by key.
fn over(db: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    db.prepare("SELECT login, live_id FROM sites WHERE live_over = 1 AND live_id IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Which sites are live, from their last answers: never waits for a tool, so a slow site can't hold up the poll of every
/// platform. Answers older than `FRESH` are asked for again in the background, and a site whose answer changed is checked
/// as soon as it is in, rather than at the next poll. One no longer `USABLE` (the polls are further apart, or its new run
/// is stuck) is unknown until then.
pub fn status(s: &St, keys: &[String]) -> Status {
    let stale: Vec<String> = {
        let answers = s.sites.answers.lock().unwrap();
        let mut asking = s.sites.asking.lock().unwrap();
        let old = |key: &String| answers.get(key).is_none_or(|(at, _)| at.elapsed() >= FRESH);
        let mut stale: Vec<String> = keys.iter().filter(|key| old(key) && asking.insert((*key).clone())).cloned().collect();
        // the longest unasked first: a site whose turn didn't come in time (its answer dated from its wait) isn't last again
        stale.sort_by_key(|key| answers.get(key).map(|(at, _)| *at));
        stale
    };
    if !stale.is_empty() {
        let s = s.clone();
        tokio::spawn(async move { refresh(&s, &stale).await });
    }
    let over = over(&s.db.lock().unwrap()).unwrap_or_else(|e| {
        error!("sites: {e}");
        HashMap::new()
    });
    let answers = s.sites.answers.lock().unwrap();
    let mut out = Status::default();
    for key in keys {
        match answers.get(key).filter(|(at, _)| at.elapsed() < USABLE) {
            // over, though the site still says live: offline until it is, so its recording is saved and no part starts
            Some((_, Ok(Some(stream)))) if over.get(key) == Some(&stream.id) => {}
            Some((_, Ok(Some(stream)))) => {
                out.live.insert(key.clone(), vec![stream.clone()]);
            }
            Some((_, Ok(None))) => {}
            _ => {
                out.unknown.insert(key.clone());
            }
        }
    }
    out
}

/// What the site's judge last said, unless it failed or that was longer ago than `within`.
fn answered(s: &St, key: &str, within: Duration) -> Option<Option<StreamInfo>> {
    match s.sites.answers.lock().unwrap().get(key) {
        Some((at, Ok(stream))) if at.elapsed() < within => Some(stream.clone()),
        _ => None,
    }
}

/// A site's profile and its live stream: the answer the poll goes by while it is fresh, else asked of its judge now;
/// `None` for a key no site has.
pub async fn lookup(s: &St, key: &str) -> Result<Option<(User, Option<StreamInfo>)>, String> {
    if site(s, key).map_err(|e| e.to_string())?.is_none() {
        return Ok(None);
    }
    if let Some(stream) = answered(s, key, FRESH) {
        return Ok(Some((user(s, key), stream)));
    }
    let (at, stream) = ask(s, key, &s.sites.requests.0).await;
    let stream = stream?;
    // the check that follows adding it goes by this answer instead of asking again
    keep(s, key, at, Ok(stream.clone()));
    Ok(Some((user(s, key), stream)))
}

/// A site's profile, and whether it is live as the polls last heard (`None`: not known), without asking its judge;
/// `None` for a key no site has. For whoever looks at its page: viewers run no tools.
pub fn last_known(s: &St, key: &str) -> rusqlite::Result<Option<(User, Option<Option<StreamInfo>>)>> {
    if site(s, key)?.is_none() {
        return Ok(None);
    }
    Ok(Some((user(s, key), answered(s, key, USABLE))))
}

/// `lookup` of a site just added, from its probe instead of another run: what yt-dlp said then is what it says now as
/// the judge. `None` when yt-dlp isn't its judge.
pub fn probed(s: &St, key: &str, probe: Probe) -> Option<(User, Option<StreamInfo>)> {
    let stream = stream_of(s, key, probe.name, probe.seen?).ok()?;
    s.sites.answers.lock().unwrap().insert(key.to_string(), (Instant::now(), Ok(stream.clone())));
    Some((user(s, key), stream))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{one, seed};

    /// The tools as tests have them: `(name, stdout, stderr, success)`; one not listed isn't installed.
    pub fn with_tools(s: &St, tools: &[(&'static str, &str, &str, bool)]) {
        let tools = tools.iter().map(|&(name, out, err, ok)| (name, (out.to_string(), err.to_string(), ok))).collect();
        *s.sites.tools.lock().unwrap() = Some(tools);
    }

    const KEY: &str = "web:example.tv-news";

    fn seed_site(s: &St, judge: &str) {
        seed(
            s,
            &format!(
                "INSERT INTO sites(login, url, tool, judge, name) VALUES ('{KEY}', 'https://example.tv/news', 'streamlink', '{judge}', 'Example News')"
            ),
        );
    }

    #[tokio::test]
    async fn probes_an_address_with_both_tools() {
        let s = crate::test_state();
        let url = "https://example.tv/news";
        let live = r#"{"id": "Qx7", "fulltitle": "Morning news", "channel": "Example News", "live_status": "is_live", "formats": [{"format_id": "hls"}]}"#;
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", live, "", true)]);
        let found = Probe {
            streamlink: true,
            ytdlp: true,
            live: true,
            finished: false,
            name: "Example News".into(),
            title: Some("Morning news".into()),
            seen: read_ytdlp(live, "", true).ok(),
        };
        assert_eq!(probe(&s, url).await, found);
        // live without anything to download (members only, DRM): yt-dlp can't record it; neither can streamlink here
        with_tools(&s, &[("streamlink", "", "", false), ("yt-dlp", &fixture("ytdlp-live.json"), "", true)]);
        assert_eq!(probe(&s, url).await, Probe { name: "example.tv/news".into(), ..Probe::default() });
        // a finished video, with streamlink not installed
        with_tools(&s, &[("yt-dlp", &fixture("ytdlp-finished.json"), "", true)]);
        let finished = probe(&s, url).await;
        assert!(finished.ytdlp && finished.finished && !finished.live && !finished.streamlink);
        assert_eq!(finished.title.as_deref(), Some("A walk in the park"));
        // an address only streamlink knows; a channel yt-dlp knows that is offline
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", "", &fixture("ytdlp-unsupported.txt"), false)]);
        assert_eq!(probe(&s, url).await, Probe { streamlink: true, name: "example.tv/news".into(), ..Probe::default() });
        with_tools(&s, &[("yt-dlp", "", &fixture("ytdlp-offline.txt"), false)]);
        let offline = probe(&s, "https://example.tv/somebody/?ref=x").await;
        assert!(offline.ytdlp && !offline.live && !offline.finished);
        assert_eq!(offline.name, "example.tv/somebody");
    }

    #[tokio::test]
    async fn a_site_keeps_its_stream_id_until_it_is_offline() {
        let s = crate::test_state();
        seed_site(&s, "streamlink");
        let keys = [KEY.to_string()];
        let live_without_id = r#"{"plugin": "hls", "streams": {"live": {}}}"#;
        let stream = async || {
            refresh(&s, &keys).await;
            status(&s, &keys).live.remove(KEY).map(|mut streams| streams.remove(0))
        };
        with_tools(&s, &[("streamlink", live_without_id, "", true)]);
        let first = stream().await.unwrap();
        assert_eq!(first.id, one::<String>(&s, "SELECT live_id FROM sites"));
        assert_eq!((first.user_login.as_str(), first.user_name.as_str()), (KEY, "Example News"));
        // a restart forgets the answers, not since when it is live
        s.sites.answers.lock().unwrap().clear();
        seed(&s, "UPDATE sites SET live_id = '1000'");
        let again = stream().await.unwrap();
        assert_eq!((again.id.as_str(), again.started_at.as_str()), ("1000", "1970-01-01T00:16:40Z"));
        // a tool's own id isn't the stream's: many give every broadcast of a room or address the same one
        with_tools(&s, &[("streamlink", &fixture("streamlink-live.json"), "", true)]);
        let own = stream().await.unwrap();
        assert_eq!(
            (own.id.as_str(), own.title.as_str(), own.started_at.as_str()),
            ("1000", "Morning news, live", again.started_at.as_str())
        );
        // offline: forgotten, with whether a part of it was downloaded fast, and live again it is another stream, whatever
        // id the tool gives
        s.sites.streams.lock().unwrap().insert(KEY.into(), Stream { id: "1000".into(), ..Stream::default() });
        with_tools(&s, &[("streamlink", &fixture("streamlink-offline.json"), "", true)]);
        assert_eq!(stream().await, None);
        assert_eq!(one::<Option<String>>(&s, "SELECT live_id FROM sites"), None);
        assert!(s.sites.streams.lock().unwrap().is_empty());
        with_tools(&s, &[("streamlink", &fixture("streamlink-live.json"), "", true)]);
        assert_ne!(stream().await.unwrap().id, "1000");
    }

    #[tokio::test]
    async fn an_old_answer_is_unknown_and_a_fresh_one_is_the_lookup() {
        let s = crate::test_state();
        seed_site(&s, "yt-dlp");
        let keys = [KEY.to_string()];
        let live = StreamInfo { id: "1000".into(), ..StreamInfo::default() };
        let answer = |age: u64| (Instant::now().checked_sub(Duration::from_secs(age)).unwrap(), Ok(Some(live.clone())));
        // stuck asking: the last answer no longer counts once it is twice as old as a fresh one, and nobody who looks at the
        // page has the judge run
        with_tools(&s, &[]);
        let known = || last_known(&s, KEY).unwrap().unwrap().1.map(|stream| stream.is_some());
        s.sites.asking.lock().unwrap().insert(KEY.into());
        s.sites.answers.lock().unwrap().insert(KEY.into(), answer(100));
        assert!(status(&s, &keys).live.contains_key(KEY));
        assert_eq!(known(), Some(true));
        s.sites.answers.lock().unwrap().insert(KEY.into(), answer(131));
        assert!(status(&s, &keys).unknown.contains(KEY));
        assert_eq!(known(), None);
        s.sites.answers.lock().unwrap().insert(KEY.into(), (Instant::now(), Ok(None)));
        assert_eq!(known(), Some(false));
        assert!(last_known(&s, "web:nothing").unwrap().is_none() && s.sites.ran.lock().unwrap().is_empty());
        // a lookup goes by a fresh answer instead of running the judge; an older one asks
        s.sites.answers.lock().unwrap().insert(KEY.into(), answer(10));
        assert_eq!(lookup(&s, KEY).await.unwrap().unwrap().1.unwrap().id, "1000");
        assert!(s.sites.ran.lock().unwrap().is_empty());
        s.sites.answers.lock().unwrap().insert(KEY.into(), answer(56));
        assert_eq!(lookup(&s, KEY).await.err().as_deref(), Some("yt-dlp isn't installed"));
    }

    #[tokio::test]
    async fn an_answer_after_one_too_old_to_go_by_is_looked_at_though_it_is_the_same() {
        let s = crate::test_state();
        seed_site(&s, "yt-dlp");
        let live = || Ok(Some(StreamInfo { id: "1000".into(), ..StreamInfo::default() }));
        let asked = |age: u64| Instant::now().checked_sub(Duration::from_secs(age)).unwrap();
        assert!(keep(&s, KEY, asked(60), live()), "the first");
        assert!(!keep(&s, KEY, asked(131), live()), "the same as one still usable");
        assert!(keep(&s, KEY, asked(0), live()), "the same as one too old");
        assert!(!keep(&s, KEY, asked(0), live()));
        assert!(keep(&s, KEY, asked(0), Ok(None)), "another");
    }

    #[tokio::test]
    async fn a_judge_that_keeps_failing_is_offline_until_it_answers_again() {
        let s = crate::test_state();
        let key = "web:keeps-failing"; // in the log, only this test's
        seed(
            &s,
            &format!(
                "INSERT INTO sites(login, url, tool, judge, name, live_id, live_real_time, live_over)
                 VALUES ('{key}', 'https://example.tv/', 'streamlink', 'streamlink', 'N', '1000', 1, 1)"
            ),
        );
        let start = Instant::now();
        let unknown = |secs: u64, error: &Error| {
            keep(&s, key, start + Duration::from_secs(secs), Err(error.clone()));
            s.sites.answers.lock().unwrap()[key].1.is_err()
        };
        let (turn, down, no_route) = (Error::NoTurn(Tool::Streamlink), Error::Other("503".into()), Error::Other("no route".into()));
        assert!(unknown(0, &turn) && unknown(1000, &turn), "never asked: not a failure of the site's");
        assert!(unknown(1000, &down) && unknown(1060, &down) && unknown(1300, &no_route));
        let stopped = crate::recorder::tests::capturing_as(&s, key, 1, "1000", 0);
        assert!(unknown(2000, &down), "while its capture runs");
        assert_eq!(one::<String>(&s, "SELECT live_id FROM sites"), "1000");
        s.recordings.lock().unwrap().clear();
        drop(stopped);
        // offline, as if the site had said so: its next stream is another one
        assert!(!unknown(2060, &down) && !unknown(2120, &turn));
        assert_eq!(one::<i64>(&s, "SELECT live_id IS NULL AND live_real_time + live_over = 0 FROM sites"), 1);
        assert!(status(&s, &[key.to_string()]).unknown.is_empty());
        keep(&s, key, start + Duration::from_secs(2180), Ok(None));
        assert!(unknown(2240, &down), "counted anew");
        // each time it begins to fail (that it answers again is said at info level, which another test turns off for a moment)
        let warned = crate::logs::since(0).0.into_iter().filter(|l| l.level == crate::logs::Level::Warn && l.text.starts_with(key));
        let line = |text: &str| format!("{key}: {text}");
        let turn = "streamlink was still busy after 120 s";
        assert_eq!(warned.map(|l| l.text).collect::<Vec<_>>(), [line(turn), line(turn), line("503"), line("503")]);
    }

    #[test]
    fn tapedeck_seems_offline_when_a_poll_got_no_answer_from_any_platform() {
        let before = Instant::now();
        let began = before + Duration::from_secs(60);
        let (before, since) = (Some(before), Some(began + Duration::from_secs(5)));
        for (answered, unanswered, offline) in [
            // nobody was asked, ever or in this poll: nothing to compare with
            (None, None, false),
            (before, None, false),
            (before, before, false),
            (since, before, false),
            (None, since, true),
            (before, since, true),
            (None, Some(began), true),
            // one platform answered
            (since, since, false),
            (Some(began), since, false),
        ] {
            assert_eq!(cut_off(began, answered, unanswered), offline, "{answered:?} {unanswered:?}");
        }
    }

    #[tokio::test]
    async fn a_judge_that_fails_while_tapedeck_seems_offline_is_not_given_up_on() {
        let s = crate::test_state();
        let key = "web:cut-off";
        seed(
            &s,
            &format!(
                "INSERT INTO sites(login, url, tool, judge, name, live_id)
                 VALUES ('{key}', 'https://example.tv/', 'streamlink', 'streamlink', 'N', '1000')"
            ),
        );
        let start = Instant::now();
        let unknown = |secs: u64, error: &Error| {
            keep(&s, key, start + Duration::from_secs(secs), Err(error.clone()));
            s.sites.answers.lock().unwrap()[key].1.is_err()
        };
        let no_route = Error::Other("no route".into());
        assert!(unknown(0, &no_route));
        // a poll in which a platform didn't answer and none did
        let began = Instant::now();
        heard(&s, false);
        polled(&s, began, false);
        assert!(unknown(301, &no_route) && unknown(900, &no_route));
        assert_eq!(one::<String>(&s, "SELECT live_id FROM sites"), "1000");
        // a platform answers again: the site's failures count from then on, and it has to fail as long as any other
        heard(&s, true);
        assert!(unknown(1200, &no_route) && !unknown(1201, &no_route));
        assert_eq!(one::<Option<String>>(&s, "SELECT live_id FROM sites"), None);
        // a poll in which one platform didn't answer and another did: the site's failure is its own
        keep(&s, key, start + Duration::from_secs(1260), Ok(None));
        let began = Instant::now();
        heard(&s, true);
        heard(&s, false);
        polled(&s, began, false);
        assert!(unknown(1320, &no_route) && !unknown(1621, &no_route));
        // a tool that isn't installed says nothing about the site either
        keep(&s, key, start + Duration::from_secs(1680), Ok(None));
        let gone = Error::NotInstalled(Tool::Streamlink);
        assert!(unknown(1740, &no_route) && unknown(2100, &gone) && unknown(2400, &no_route) && !unknown(2401, &no_route));
    }

    #[tokio::test]
    async fn a_poll_of_all_channels_tells_whether_a_platform_answered() {
        let (base, _) = crate::hangs_up().await;
        let s = crate::mock_state(&base);
        let cut_off = || s.sites.reach.lock().unwrap().cut_off;
        // Kick hangs up on the only channel there is; a poll of that channel alone says nothing about the others
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kick:a', 'always', 'best')");
        crate::recorder::tick(&s, Some("kick:a")).await.unwrap();
        assert!(!cut_off());
        crate::recorder::tick(&s, None).await.unwrap();
        assert!(cut_off());
        // `there` gets an answer, if only a 404
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kick:there', 'always', 'best')");
        crate::recorder::tick(&s, None).await.unwrap();
        assert!(!cut_off());
        // Kick polled beside the others: what was found last holds until its answers are in, and they count with the others'
        use crate::recorder::{Part, tick_part};
        let alone = |offline: bool| {
            let slug = if offline { "kick:a" } else { "kick:there" };
            seed(
                &s,
                &format!(
                    "DELETE FROM schedules; INSERT INTO schedules(login, kind, quality) VALUES ('{slug}', 'always', 'best'), ('web:nothing', 'always', 'best')"
                ),
            );
        };
        for offline in [true, false] {
            alone(offline);
            let began = Instant::now();
            tick_part(&s, None, Part::AllButKick).await.unwrap();
            assert_eq!(cut_off(), !offline, "Kick hasn't answered yet");
            tick_part(&s, None, Part::Kick(began)).await.unwrap();
            assert_eq!(cut_off(), offline);
        }
        alone(true);
        let began = Instant::now();
        heard(&s, true);
        tick_part(&s, None, Part::Kick(began)).await.unwrap();
        assert!(!cut_off(), "another platform answered");
        // without a channel on another platform nobody is asked
        s.sites.reach.lock().unwrap().cut_off = true;
        seed(&s, "DELETE FROM schedules; INSERT INTO schedules(login, kind, quality) VALUES ('web:nothing', 'always', 'best')");
        crate::recorder::tick(&s, None).await.unwrap();
        assert!(!cut_off());
    }

    #[test]
    fn an_extension_tells_after_the_poll_whether_it_was_reached() {
        let s = crate::test_state();
        let cut_off = || s.sites.reach.lock().unwrap().cut_off;
        for reached in [false, true, false] {
            let before = cut_off();
            let began = Instant::now();
            polled(&s, began, true);
            assert_eq!(cut_off(), before, "nothing is known yet");
            heard(&s, reached);
            polled(&s, began, false);
            assert_eq!(cut_off(), !reached);
        }
    }

    #[tokio::test]
    async fn a_new_site_takes_no_key_its_recordings_still_have() {
        let s = crate::test_state();
        seed(&s, "INSERT INTO history(login, display_name, started_at, status) VALUES ('web:example.tv-news', 'Old', 0, 'done')");
        let (key, new) = store(&s.db.lock().unwrap(), "https://example.tv/news/", Tool::Streamlink, Tool::Streamlink, "News").unwrap();
        assert_eq!((key.as_str(), new), ("web:example.tv-news-2", true));
    }

    #[tokio::test]
    async fn refuses_a_name_that_leads_to_a_metadata_service() {
        assert!(metadata_among(["169.254.169.254:80".parse().unwrap(), "10.0.0.5:80".parse().unwrap()]));
        assert!(!metadata_among(["10.0.0.5:80".parse().unwrap()]));
        // a name that resolves elsewhere
        assert!(!resolves_to_metadata("http://localhost:8080/live").await);
        assert!(resolves_to_metadata("http://169.254.169.254/latest").await);
    }

    #[test]
    fn knows_the_platforms_addresses_by_their_host() {
        // the same table as `isSiteAddress` in the UI (web/tests/unit/services.test.ts)
        let table: Vec<(String, Option<String>)> = serde_json::from_str(&fixture("hosts.json")).unwrap();
        for (address, platform) in table {
            assert_eq!(platform_of(&address).map(Platform::name), platform.as_deref(), "{address}");
        }
    }

    #[test]
    fn counts_the_formats_a_capture_can_take() {
        let has = |formats: &str| has_format(&format!(r#"{{"formats": [{formats}]}}"#));
        let (video, sound) = (r#"{"vcodec": "avc1", "acodec": "none"}"#, r#"{"vcodec": "none", "acodec": "mp4a"}"#);
        let picture = r#"{"vcodec": "none", "acodec": "none"}"#;
        // both in one, also when the codecs aren't known
        assert!(has(r#"{"vcodec": "avc1", "acodec": "mp4a"}"#) && has(&format!("{video}, {{}}")));
        // video and sound apart
        assert!(!has(&format!("{video}, {sound}")) && !has(&format!("{video}, {sound}, {picture}")));
        // a silent camera, a radio station: yt-dlp takes what there is
        assert!(has(video) && has(sound) && has(&format!("{video}, {picture}")));
        assert!(!has("") && !has(picture) && !has_format("{}") && !has_format(""));
    }

    #[tokio::test]
    async fn a_trailing_slash_makes_no_other_site() {
        let s = crate::test_state();
        seed_site(&s, "yt-dlp"); // https://example.tv/news
        seed(
            &s,
            "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:w', 'https://example.tv/watch/?to=/', 'streamlink', 'yt-dlp', '')",
        );
        let key = |address: &str| key_of(&s.db.lock().unwrap(), address).unwrap().map(|(key, _)| key);
        assert_eq!(key("https://example.tv/news/").as_deref(), Some(KEY));
        assert_eq!(key("https://example.tv/watch?to=/").as_deref(), Some("web:w"));
        for other in ["https://example.tv/watch?to=", "https://example.tv/News", "https://example.tv/news?", "https://example.tv/"] {
            assert_eq!(key(other), None, "{other}");
        }
        assert_eq!(one::<String>(&s, &format!("SELECT url FROM sites WHERE login = '{KEY}'")), "https://example.tv/news");
    }

    #[tokio::test]
    async fn a_failing_tool_makes_the_site_unknown() {
        let s = crate::test_state();
        seed_site(&s, "yt-dlp");
        let keys = [KEY.to_string()];
        // not asked yet: unknown, and asked in the background instead of waited for; yt-dlp isn't installed
        with_tools(&s, &[]);
        let first = status(&s, &keys);
        assert!(first.unknown.contains(KEY) && first.live.is_empty());
        crate::until(|| s.sites.answers.lock().unwrap().contains_key(KEY) && s.sites.asking.lock().unwrap().is_empty()).await;
        assert!(status(&s, &keys).unknown.contains(KEY));
        // an error it doesn't explain, an answer nobody can read: unknown, not offline, and since when it is live stays
        seed(&s, "UPDATE sites SET live_id = '1000'");
        for (out, err, ok) in [("", "ERROR: [generic] Unable to download webpage: HTTP Error 503\n", false), ("not json", "", true)] {
            with_tools(&s, &[("yt-dlp", out, err, ok)]);
            refresh(&s, &keys).await;
            assert!(status(&s, &keys).unknown.contains(KEY), "{out:?} {err:?}");
        }
        assert_eq!(one::<String>(&s, "SELECT live_id FROM sites"), "1000");
        // a fresh answer isn't asked for again
        with_tools(&s, &[("yt-dlp", "", &fixture("ytdlp-offline.txt"), false)]);
        refresh(&s, &keys).await;
        let offline = status(&s, &keys);
        assert!(offline.unknown.is_empty() && offline.live.is_empty() && s.sites.asking.lock().unwrap().is_empty());
    }

    #[test]
    fn knows_a_key() {
        assert!(is_key("web:example.tv-somebody") && is_key("web:example.tv-somebody-2"));
        for not in ["web:", "web:Example.tv", "web:a/b", "web:a:b", "example.tv", &format!("web:{}", "a".repeat(57))] {
            assert!(!is_key(not), "{not}");
        }
    }

    pub(crate) fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites").join(name)).unwrap()
    }

    #[test]
    fn normalizes_an_address() {
        assert_eq!(address("  HTTPS://Example.TV/a#frag "), Ok("https://example.tv/a".into()));
        assert_eq!(address("http://Example.tv:8080/Path?Q=1"), Ok("http://example.tv:8080/Path?Q=1".into())); // path and query as typed
        for bad in
            ["ftp://x", "javascript:alert(1)", "example.tv", "-o /etc/passwd", "https://", "https:///a", "https://x/a b", "https://x/\na"]
        {
            assert_eq!(address(bad), Err("Enter an address that starts with http:// or https://"), "{bad:?}");
        }
        for with_credentials in ["https://user:pass@example.tv/", "https://user@example.tv/x"] {
            assert_eq!(address(with_credentials), Err("An address can't contain a user name or password"), "{with_credentials}");
        }
        // an `@` in the path or query is no user name
        assert_eq!(address("https://example.tv/@handle"), Ok("https://example.tv/@handle".into()));
        assert_eq!(address("https://example.tv/x?mail=a@b.c"), Ok("https://example.tv/x?mail=a@b.c".into()));
        assert!(address(&format!("https://x.tv/{}", "a".repeat(1987))).is_ok()); // 2000 characters
        assert!(address(&format!("https://x.tv/{}", "a".repeat(1988))).is_err());
    }

    #[test]
    fn makes_a_slug_of_an_address() {
        assert_eq!(slug("https://www.Example.tv/Somebody/"), "example.tv-somebody");
        assert_eq!(slug("https://example.tv/watch?v=AbC_1"), "example.tv-watch-v-abc-1");
        assert_eq!(slug("https://example.tv/watch?v=AbC_2"), "example.tv-watch-v-abc-2"); // another stream, another slug
        assert_eq!(slug("https://example.tv:8080//live//"), "example.tv-8080-live");
        // a token stays in the address and out of the key
        assert_eq!(slug("https://example.tv/live?Token=AbC123&v=7&api_key=x"), "example.tv-live-v-7");
        assert_eq!(slug("https://example.tv/live?sig=1f"), "example.tv-live");
        assert_eq!(slug(&format!("https://example.tv/{}", "a".repeat(100))).len(), 48);
        assert_eq!(slug(&format!("https://example.tv/{}-b", "a".repeat(36))), format!("example.tv-{}", "a".repeat(36))); // no `-` left at the end
        assert_eq!(slug("https://ü/"), "site");
        assert!(is_key(&format!("{PREFIX}{}", slug("https://example.tv/watch?v=AbC_1"))));
    }

    #[test]
    fn a_title_has_no_control_characters() {
        let seen = read_ytdlp(r#"{"is_live": true, "title": "Live\u001b]52;c;eA==\u0007\n2 fake row"}"#, "", true).unwrap();
        assert_eq!(seen.title.as_deref(), Some("Live ]52;c;eA==  2 fake row"));
    }

    #[test]
    fn hides_the_secrets_in_an_address() {
        let address = "https://example.tv/Live?v=AbC&Token=S3cret&sig=1f";
        assert_eq!(without_secrets(address), "https://example.tv/Live?v=AbC");
        assert_eq!(without_secrets("https://example.tv/Live?token=S3cret"), "https://example.tv/Live");
        assert_eq!(
            hide_secrets(&format!("error: No playable streams found on this URL: {address}"), Some(address)),
            "error: No playable streams found on this URL: https://example.tv/Live?v=AbC"
        );
        // what a tool makes of the address: another file beside it, and the path alone, as requests says it
        let derived = "[stream.hls][error] Unable to open URL: http://host/live/chunklist_b2000000.m3u8?token=S3cret&sid=1 (403 Client Error: \
                       Forbidden for url: http://host/live/chunklist_b2000000.m3u8?sid=1&token=S3cret)";
        let refused = "(HTTPConnectionPool(host='host', port=80): Max retries exceeded with url: /live/a.m3u8?list=1,2&token=S3cret (Caused by \
                       url='http://host/k?key=S3cret', b))";
        for address in [Some("http://host/live/index.m3u8?token=S3cret"), None] {
            assert_eq!(
                hide_secrets(derived, address),
                "[stream.hls][error] Unable to open URL: http://host/live/chunklist_b2000000.m3u8?sid=1 (403 Client Error: \
                 Forbidden for url: http://host/live/chunklist_b2000000.m3u8?sid=1"
            );
            assert_eq!(
                hide_secrets(refused, address),
                "(HTTPConnectionPool(host='host', port=80): Max retries exceeded with url: /live/a.m3u8?list=1,2 (Caused by url='http://host/k', b))"
            );
        }
    }

    #[tokio::test]
    async fn a_judges_error_keeps_the_addresss_token_to_itself() {
        let s = crate::test_state();
        seed_site(&s, "streamlink");
        seed(&s, "UPDATE sites SET url = 'https://example.tv/news?token=S3cret'");
        with_tools(&s, &[("streamlink", r#"{"error": "Unable to open URL: https://example.tv/news?token=S3cret (503)"}"#, "", true)]);
        let (_, answer) = ask(&s, KEY, &Semaphore::new(1)).await;
        assert_eq!(answer.unwrap_err().to_string(), "Unable to open URL: https://example.tv/news (503)");
    }

    #[test]
    fn finds_a_free_key() {
        assert_eq!(free_key("example.tv-somebody", |_| false), "web:example.tv-somebody");
        assert_eq!(free_key("example.tv-somebody", |k| k == "web:example.tv-somebody"), "web:example.tv-somebody-2");
        let taken = ["web:example.tv-somebody", "web:example.tv-somebody-2"];
        assert_eq!(free_key("example.tv-somebody", |k| taken.contains(&k)), "web:example.tv-somebody-3");
    }

    #[test]
    fn reads_streamlink() {
        let live = read_streamlink(&fixture("streamlink-live.json")).unwrap();
        assert!(live.live && !live.finished);
        assert_eq!(
            (live.name.as_deref(), live.title.as_deref(), live.category.as_deref()),
            (Some("Example News"), Some("Morning news, live"), Some("News & Politics"))
        );
        assert_eq!(read_streamlink(&fixture("streamlink-offline.json")), Ok(Seen::default()));
        assert_eq!(read_streamlink(&fixture("streamlink-error.json")), Err("No plugin can handle URL: https://example.tv/".into()));
        // nothing at the address: a playlist that is only there while something is published
        let cannot_open =
            |why: &str| read_streamlink(&format!(r#"{{"error": "Unable to open URL: https://example.tv/404.m3u8 ({why})"}}"#));
        for gone in ["404 Client Error: Not Found for url: https://example.tv/404.m3u8", "410 Client Error: Gone for url: https://x/"] {
            assert_eq!(cannot_open(gone), Ok(Seen::default()), "{gone}");
        }
        // the site is down or refuses: not offline
        for down in [
            "503 Server Error: Service Unavailable for url: https://example.tv/404.m3u8",
            "403 Client Error: Forbidden",
            "Max retries exceeded",
        ] {
            assert!(cannot_open(down).is_err(), "{down}");
        }
        // a plugin that knows nothing about the stream, or finds none
        assert_eq!(
            read_streamlink(r#"{"plugin": "hls", "metadata": {"id": null}, "streams": {"live": {}}}"#),
            Ok(Seen { live: true, ..Seen::default() })
        );
        assert_eq!(read_streamlink(r#"{"plugin": "x", "streams": {}}"#), Ok(Seen::default()));
        for nonsense in ["", "not json", "[]", "{}", r#"{"error": 5}"#, r#"{"streams": []}"#] {
            assert!(read_streamlink(nonsense).is_err(), "{nonsense:?}");
        }
    }

    #[test]
    fn reads_yt_dlp() {
        let live = read_ytdlp(&fixture("ytdlp-live.json"), "", true).unwrap();
        assert!(live.live && !live.finished);
        assert_eq!(
            (live.name.as_deref(), live.title.as_deref(), live.category.as_deref()),
            (Some("Example News"), Some("Morning news, live"), Some("News & Politics"))
        );
        let finished = read_ytdlp(&fixture("ytdlp-finished.json"), "", true).unwrap();
        assert!(finished.finished && !finished.live);
        assert_eq!(finished.title.as_deref(), Some("A walk in the park"));
        for status in ["was_live", "post_live"] {
            assert!(read_ytdlp(&format!(r#"{{"live_status": "{status}"}}"#), "", true).unwrap().finished);
        }
        assert!(read_ytdlp(r#"{"is_live": false, "duration": 3600.5}"#, "", true).unwrap().finished);
        let upcoming = read_ytdlp(&fixture("ytdlp-upcoming.json"), "", true).unwrap();
        assert!(!upcoming.live && !upcoming.finished);
        assert!(!read_ytdlp(r#"{"is_upcoming": true}"#, "", true).unwrap().live);
        assert_eq!(read_ytdlp("", &fixture("ytdlp-offline.txt"), false), Ok(Seen::default()));
        assert_eq!(read_ytdlp("", "ERROR: [kick:live] somebody: Somebody is offline\n", false), Ok(Seen::default()));
        assert_eq!(read_ytdlp("", &fixture("ytdlp-unsupported.txt"), false), Err("unsupported".into()));
        assert_eq!(
            read_ytdlp("", "WARNING: slow\nERROR: [generic] Unable to download webpage: HTTP Error 503\n", false),
            Err("[generic] Unable to download webpage: HTTP Error 503".into())
        );
        for (stdout, stderr, ok) in
            [("", "", false), ("", "", true), ("not json", "", true), ("[]", "", true), (r#"{"is_live": false}"#, "", true)]
        {
            assert!(read_ytdlp(stdout, stderr, ok).is_err(), "{stdout:?} {stderr:?}");
        }
    }

    #[test]
    fn picks_one_muxed_format() {
        assert_eq!((ytdlp_format("best"), ytdlp_format("worst")), ("b".into(), "w".into()));
        assert_eq!(ytdlp_format("720p"), "b[height<=720]/b");
    }

    #[test]
    fn passes_the_address_last_as_one_argument() {
        let checked = address("https://example.tv/live").unwrap();
        // what `address` refuses never reaches a tool, and anything else stays one argument after `--`
        assert!(address("-o /etc/passwd").is_err());
        for a in [checked.as_str(), "-o /etc/passwd", "https://x/?a=b c"] {
            for args in
                [status_args(Tool::Streamlink, a), probe_args(Tool::YtDlp, a), status_args(Tool::YtDlp, a), ytdlp_capture_args(a, "720p")]
            {
                assert_eq!(args[args.len() - 2..], ["--".to_string(), a.to_string()], "{args:?}");
                assert_eq!(args.iter().filter(|arg| arg.contains(a)).count(), 1);
            }
            // streamlink can't take `--` after this option: the address is glued to it instead
            assert_eq!(probe_args(Tool::Streamlink, a), [format!("--can-handle-url={a}")]);
        }
        // a playlist or channel page: only its first entry, not one JSON per entry until it is killed
        assert_eq!(
            status_args(Tool::YtDlp, &checked).join(" "),
            "--ignore-config --no-playlist -I 1 --dump-json --ignore-no-formats-error -- https://example.tv/live"
        );
        assert_eq!(
            ytdlp_capture_args(&checked, "720p").join(" "),
            "--ignore-config --no-playlist -I 1 --no-part --hls-use-mpegts -f b[height<=720]/b -o - --no-progress --downloader-args ffmpeg:-nostats -loglevel warning -- https://example.tv/live"
        );
    }

    /// What `judge` says as each of `parts` ends.
    fn verdicts(parts: &[Ended]) -> Vec<Verdict> {
        (1..=parts.len()).map(|n| judge(false, &parts[..n])).collect()
    }

    fn content(n: u64) -> Option<Start> {
        Some((n, [0; 32]))
    }

    /// Parts made with it all hold the same content.
    fn ended(video: f64, wall: f64) -> Ended {
        Ended { video, wall, on_its_own: true, start: content(0) }
    }

    #[test]
    fn tells_a_finished_video_by_its_speed() {
        use Verdict::*;
        // A live stream that starts with a backlog of `backlog` s, fetched at 10x until it is caught up, then followed.
        let live = |backlog: f64, wall: f64| (10.0 * wall).min(backlog + wall);
        for backlog in [120.0, 600.0, 7200.0] {
            for wall in [30.0, 300.0, 3600.0] {
                // stopped (by the user, the limit, a title pause, the watchdog), stalled or failed: never judged, even
                // after a fast part that ended on its own
                let stopped = Ended { on_its_own: false, ..ended(live(backlog, wall), wall) };
                assert_eq!(judge(false, &[stopped]), Live, "stopped: {backlog} {wall}");
                assert_eq!(judge(false, &[ended(30.0, 1.0), stopped]), Live, "stopped after a fast part: {backlog} {wall}");
            }
        }
        // The same streams ending on their own: those whose backlog was more than the part's time look like a finished
        // video, and are taken for one (the schedule goes, the recording is saved whole).
        for (backlog, wall, part) in [
            (120.0, 30.0, Finished),
            (120.0, 300.0, Live),
            (120.0, 3600.0, Live),
            (600.0, 30.0, Finished),
            (600.0, 300.0, Finished),
            (600.0, 3600.0, Live),
            (7200.0, 30.0, Finished),
            (7200.0, 300.0, Finished),
            (7200.0, 3600.0, Finished),
        ] {
            assert_eq!(judge(false, &[ended(live(backlog, wall), wall)]), part, "ended: {backlog} {wall}");
        }
        // Finished videos of `length` s downloaded at `speed`, three parts of one stream: at 2x or slower, the same
        // length three times; faster, at once when that is over a minute more than time passed, else at the second.
        for (length, speed, judged) in [
            (30.0, 1.5, [Live, Live, Finished]),
            (300.0, 1.5, [Live, Live, Finished]),
            (3600.0, 1.5, [Live, Live, Finished]),
            (21600.0, 1.5, [Live, Live, Finished]),
            (300.0, 1.0, [Live, Live, Finished]),
            (30.0, 5.0, [Live, Finished, Finished]),
            (300.0, 5.0, [Finished; 3]),
            (3600.0, 5.0, [Finished; 3]),
            (21600.0, 5.0, [Finished; 3]),
            (30.0, 50.0, [Live, Finished, Finished]),
            (300.0, 50.0, [Finished; 3]),
            (3600.0, 50.0, [Finished; 3]),
            (21600.0, 50.0, [Finished; 3]),
        ] {
            assert_eq!(verdicts(&[ended(length, length / speed); 3]), judged, "{length} {speed}");
            let stopped = Ended { on_its_own: false, ..ended(length, length / speed) };
            assert_eq!(verdicts(&[stopped; 3]), [Live, Live, Live], "stopped: {length} {speed}");
        }
        // Live streams: an hour followed, then its ended playlist fetched again while the site still says live (60 s
        // tails, or 40 s ones until they repeat: over, the schedule stays); parts that ended at real time with lengths
        // more than 2 % apart; and a clip shorter than 10 s, three times at real time.
        let hour = Ended { start: content(1), ..ended(3600.0, 3600.0) };
        assert_eq!(verdicts(&[hour, ended(60.0, 1.0), ended(60.0, 1.0)]), [Live, Live, Live]);
        assert_eq!(verdicts(&[hour, ended(40.0, 1.0), ended(40.0, 1.0), ended(40.0, 1.0)]), [Live, Live, Live, Over]);
        // the hour before a restart: only that it was live is left of it
        let tail = ended(40.0, 1.0);
        assert_eq!([judge(true, &[tail]), judge(true, &[tail; 2]), judge(true, &[tail; 3])], [Live, Live, Over]);
        assert_eq!(judge(true, &[ended(7200.0, 60.0)]), Live);
        // cut on a timer (every 6 hours, every 5 minutes), each part with other content: live, forever
        for length in [21600.0, 300.0] {
            let parts: Vec<Ended> = (0..20).map(|n| Ended { start: content(n), ..ended(length, length) }).collect();
            assert_eq!(verdicts(&parts), [Live; 20], "{length}");
        }
        // fast parts with other content, or whose start can't be read, match nothing
        let short = |start| Ended { start, ..ended(30.0, 1.0) };
        assert_eq!(verdicts(&[short(content(1)), short(content(2)), short(content(3))]), [Live; 3]);
        assert_eq!(verdicts(&[short(None); 4]), [Live; 4]);
        assert_eq!(verdicts(&[Ended { start: None, ..ended(300.0, 300.0) }; 4]), [Live; 4]);
        assert_eq!(verdicts(&[ended(300.0, 300.0), ended(310.0, 310.0), ended(300.0, 300.0)]), [Live, Live, Live]);
        assert_eq!(verdicts(&[ended(9.0, 9.0); 3]), [Live, Live, Live]);
        // a stop between breaks a repetition
        let stopped = Ended { on_its_own: false, ..ended(300.0, 300.0) };
        assert_eq!(verdicts(&[ended(300.0, 300.0), stopped, ended(300.0, 300.0)]), [Live, Live, Live]);
    }

    #[tokio::test]
    async fn a_stream_that_is_over_is_offline_until_the_site_is() {
        let s = crate::test_state();
        seed_site(&s, "streamlink");
        let keys = [KEY.to_string()];
        let dir = recording_of_site(&s, "site-over");
        let live = [("streamlink", r#"{"plugin": "hls", "streams": {"live": {}}}"#, "", true)];
        with_tools(&s, &live);
        // an hour followed, then its ended playlist's last 40 s, again and again
        part_ends(&s, &dir, 3600.0, 3600, "hour");
        for _ in 0..3 {
            refresh(&s, &keys).await;
            assert!(status(&s, &keys).live.contains_key(KEY));
            part_ends(&s, &dir, 40.0, 1, "tail");
        }
        let nothing_live = || {
            let status = status(&s, &keys);
            status.live.is_empty() && status.unknown.is_empty()
        };
        assert!(nothing_live());
        // a restart forgets what is in memory
        forget_seen(&s, KEY);
        refresh(&s, &keys).await;
        assert!(nothing_live());
        // a part that was still being captured says nothing new
        part_ends(&s, &dir, 40.0, 1, "tail");
        assert_eq!(
            crate::recorder::tests::texts(&s, "recording_paused"),
            ["News: the stream is over but its site still shows it, so nothing more is recorded until it goes offline"]
        );
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        // seen offline and live again: another stream
        with_tools(&s, &[("streamlink", &fixture("streamlink-offline.json"), "", true)]);
        refresh(&s, &keys).await;
        assert_eq!(one::<i64>(&s, "SELECT live_over + live_real_time FROM sites"), 0);
        with_tools(&s, &live);
        refresh(&s, &keys).await;
        assert!(status(&s, &keys).live.contains_key(KEY));
    }

    /// A recording of the seeded site's stream 1000, wanted by a schedule, and the folder for its parts.
    fn recording_of_site(s: &St, name: &str) -> std::path::PathBuf {
        seed(
            s,
            &format!(
                "UPDATE sites SET live_id = '1000';
                 INSERT INTO schedules(login, kind, quality) VALUES ('{KEY}', 'always', 'best');
                 INSERT INTO history(id, login, stream_id, display_name, started_at, status) VALUES (1, '{KEY}', '1000', 'News', 0, 'recording')"
            ),
        );
        crate::test_path(name)
    }

    /// Writes the next part of that recording, begun `wall` s ago: one segment of `video` s that holds `content`.
    fn write_part(s: &St, dir: &Path, video: f64, wall: i64, content: &str) -> std::path::PathBuf {
        let n: i64 = one(s, "SELECT COUNT(*) + 1 FROM recording_parts");
        let part = dir.join(format!("p{n}"));
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("index.m3u8"), format!("#EXTM3U\n#EXTINF:{video},\nseg00000.ts\n")).unwrap();
        std::fs::write(part.join("seg00000.ts"), content).unwrap();
        let opened = "INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, ?1, ?2, ?3)";
        crate::exec(s, opened, params![n, part.to_string_lossy(), crate::now() - wall]);
        part
    }

    /// The same, its tool ended on its own with success.
    fn part_ends(s: &St, dir: &Path, video: f64, wall: i64, content: &str) {
        let part = write_part(s, dir, video, wall, content);
        end_if_finished(s, KEY, 1, &part, true).unwrap();
    }

    #[tokio::test]
    async fn a_stream_that_was_live_stays_live_across_a_restart() {
        // the hour ended before the restart, was stopped, or was cut short by the restart itself
        for hour in ["ended", "stopped", "cut short"] {
            let s = crate::test_state();
            seed_site(&s, "streamlink");
            let dir = recording_of_site(&s, &format!("site-restart-{}", hour.replace(' ', "-")));
            let part = write_part(&s, &dir, 3600.0, 3600, "hour");
            match hour {
                "cut short" => drop(crate::finalize::leftovers(&s)),
                _ => end_if_finished(&s, KEY, 1, &part, hour == "ended").unwrap(),
            }
            s.sites.streams.lock().unwrap().clear();
            // two fast tails, then one as long as a DVR window
            for (video, content) in [(40.0, "tail"), (40.0, "tail"), (7200.0, "window")] {
                part_ends(&s, &dir, video, 1, content);
            }
            assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1, "{hour}");
            assert_eq!(one::<i64>(&s, "SELECT live_over FROM sites"), 0, "{hour}");
        }
    }

    #[tokio::test]
    async fn a_part_of_a_stream_seen_offline_is_not_judged() {
        let s = crate::test_state();
        seed_site(&s, "streamlink");
        let dir = recording_of_site(&s, "site-offline-part");
        seed(&s, "UPDATE sites SET live_id = '2000'");
        // a DVR window of the stream before: nothing remembers that it was live
        part_ends(&s, &dir, 7200.0, 1, "window");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        assert!(s.sites.streams.lock().unwrap().is_empty());
        // its capture followed the site into the next stream at real time: that one is live
        part_ends(&s, &dir, 3600.0, 3600, "hour");
        assert_eq!(one::<i64>(&s, "SELECT live_real_time FROM sites"), 1);
    }

    #[test]
    fn knows_a_part_by_its_first_segment() {
        let dir = crate::test_dir("site-start");
        assert_eq!(start_of(&dir), None); // no playlist
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXTINF:6,\na.ts\n#EXTINF:6,\nb.ts\n").unwrap();
        assert_eq!(start_of(&dir), None); // no segments
        std::fs::write(dir.join("a.ts"), "").unwrap();
        std::fs::write(dir.join("b.ts"), "one").unwrap();
        let one = start_of(&dir);
        assert!(one.is_some_and(|(size, _)| size == 3)); // the first with data
        std::fs::write(dir.join("b.ts"), "two").unwrap();
        assert_ne!(start_of(&dir), one);
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_waits_for_its_turn_apart_from_its_own_timeout() {
        let s = crate::test_state();
        with_tools(&s, &[("streamlink", "", "", true)]);
        let slots = Semaphore::new(1);
        let held = slots.acquire().await.unwrap();
        let release = async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let released = Instant::now();
            drop(held);
            released
        };
        // a 1 s run that waited 1.5 s for its turn: answered, and asked when its turn came
        let ((asked, ran), released) = tokio::join!(s.sites.run(&slots, Tool::Streamlink, vec![], 1), release);
        assert!(ran.is_ok(), "{ran:?}");
        assert!(asked >= released);
    }

    #[tokio::test]
    async fn every_site_gets_its_turn_and_a_probe_waits_for_none() {
        let s = crate::test_state();
        let keys: Vec<String> = (0..16).map(|n| format!("web:example.tv-{n}")).collect();
        for key in &keys {
            seed(
                &s,
                &format!(
                    "INSERT INTO sites(login, url, tool, judge, name) VALUES ('{key}', 'https://example.tv/{key}', 'streamlink', 'streamlink', 'N')"
                ),
            );
        }
        with_tools(
            &s,
            &[("streamlink", &fixture("streamlink-offline.json"), "", true), ("yt-dlp", "", &fixture("ytdlp-offline.txt"), false)],
        );
        let run = Duration::from_millis(50);
        *s.sites.slow.lock().unwrap() = run;
        // every slot of the polls taken, as by runs that hang, and 16 sites waiting for one
        let hanging = s.sites.polls.0.acquire_many(4).await.unwrap();
        let round = Instant::now();
        assert_eq!(status(&s, &keys).unknown.len(), 16);
        let found = tokio::time::timeout(Duration::from_secs(30), probe(&s, "https://example.tv/new")).await.expect("waits for the polls");
        assert!(found.streamlink && found.ytdlp && s.sites.answers.lock().unwrap().is_empty());
        // 16 sites, 4 runs at a time: four turns
        drop(hanging);
        crate::until(|| s.sites.asking.lock().unwrap().is_empty()).await;
        assert!(round.elapsed() >= 4 * run);
        let answers = s.sites.answers.lock().unwrap();
        for key in &keys {
            assert!(matches!(answers.get(key), Some((at, Ok(None))) if at.duration_since(round) < USABLE), "{key}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn keeps_no_answer_for_a_site_removed_while_it_was_asked() {
        let s = crate::test_state();
        seed_site(&s, "streamlink");
        with_tools(&s, &[("streamlink", &fixture("streamlink-live.json"), "", true)]);
        *s.sites.slow.lock().unwrap() = Duration::from_millis(300);
        let keys = [KEY.to_string()];
        let asking = refresh(&s, &keys);
        let remove = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            // as `remove_channel` does
            seed(&s, &format!("DELETE FROM sites WHERE login = '{KEY}'"));
            s.sites.answers.lock().unwrap().remove(KEY);
        };
        tokio::join!(asking, remove);
        assert!(s.sites.answers.lock().unwrap().is_empty());
    }
}
