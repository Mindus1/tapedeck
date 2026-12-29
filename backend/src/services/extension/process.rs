//! An extension's program while it runs as `program serve`: it stays, answers in lines of JSON, and starts again when it
//! ends. The poll goes by its last answers, so a slow one holds up nothing.

use super::{API, Kind, Manifest, Text, capture::close, store::Stopped};
use crate::{
    St, channels,
    logs::next_line,
    recorder::{Missing, Status},
    services::sites,
    twitch::{StreamInfo, User},
};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};

/// The longest line it may send.
const LINE: u64 = 1024 * 1024;
/// What it wants back when a capture or a chat starts, at most.
const BACK: usize = 8 * 1024;
/// How long someone waits for one answer.
const PATIENCE: Duration = Duration::from_secs(20);
/// It counts as stuck once it was asked something and has said nothing at all for this long.
const STUCK: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 120 });
/// How long a new version may take for its first round before it is put into service.
const TRIAL: Duration = Duration::from_secs(600);
/// How long it stays down after it ended, doubled each time up to the longest, until a round went well.
const RESTART: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 5000 });
const LONGEST: Duration = Duration::from_secs(300);
/// An answer counts at least this long; as for another site's (`sites`), it covers two default polls and a wait.
const USABLE: Duration = Duration::from_secs(130);
/// A channel added from the Record dialog is polled right after its lookup, which needn't be asked twice. Well under the
/// shortest poll interval: a poll that took the answer of the one before would skip every second one.
const JUST_ASKED: Duration = Duration::from_secs(5);
/// Channels whose last answer is kept: a lookup can name any.
const KEPT: usize = 1000;

/// What it wants back when a stream's capture or its chat starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Back {
    pub capture: String,
    pub chat: String,
}

/// What it said about a channel.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Live(Box<StreamInfo>, Back),
    Offline,
    /// On, but not to be recorded, and why.
    Held(String),
    Missing,
    Unknown(String),
}

#[derive(Clone, Debug)]
struct Answer {
    seen: Seen,
    name: String,
    picture: String,
    page: Option<String>,
}

/// A line it sent: an answer to the request `id`. The rest is read as far as it makes sense (`answer`), so that a service's odd
/// value costs one channel, not the program.
#[derive(Debug)]
struct Line {
    id: u64,
    done: bool,
    said: Value,
}

impl Line {
    fn read(line: &[u8]) -> Result<Line, String> {
        let said: Value = serde_json::from_slice(line).map_err(|e| format!("it sent a line that isn't an answer ({e})"))?;
        let id = said["id"].as_u64().ok_or("it sent an answer without the \"id\" of its request")?;
        Ok(Line { id, done: said["done"] == true, said })
    }
}

/// A text, also where a number stands for one; nothing for anything else.
pub(super) fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The address of a page or a picture.
pub(super) fn https(value: &Value) -> Option<String> {
    Some(text(value)).filter(|url| url.starts_with("https://") && url.len() <= 2000 && !url.contains(char::is_control))
}

/// A whole number, also one written with a point.
fn whole(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|number| number as i64))
}

/// What nobody sees in a text: characters without a width, and those that turn around what follows. Two without a width
/// stay: emoji are joined with one (U+200D), and Persian, for one, is written with the other (U+200C).
fn unseen(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A text from outside for one line of ours, at most `longest` bytes.
pub(super) fn clean(text: &str, longest: usize) -> String {
    let text: String = text.chars().filter(|c| !unseen(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.trim();
    let end = (0..=longest.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
    text[..end].trim_end().to_string()
}

impl Line {
    /// The channel the line is about and what it says about it.
    fn answer(&self, manifest: &Manifest) -> Result<(String, Answer), String> {
        let said = &self.said;
        let channel = Some(text(&said["channel"])).filter(|c| super::valid_channel(c));
        let channel = channel.ok_or("a channel is missing or has characters it can't have")?;
        let name = Some(clean(&text(&said["name"]), 100)).filter(|name| !name.is_empty()).unwrap_or_else(|| channel.clone());
        // the interface links to it and files carry it: only the service's own domains, and without what may be a token
        let page = https(&said["page"]).filter(|url| manifest.owns(url)).map(|url| sites::without_secrets(&url));
        let seen = match said["state"].as_str() {
            Some("offline") => Seen::Offline,
            Some("missing") => Seen::Missing,
            Some("held") => Seen::Held(clean(&text(&said["reason"]), 60)),
            Some("unknown") => Seen::Unknown(clean(&text(&said["error"]), 500)),
            Some("live") => {
                let stream = &said["stream"];
                let id = clean(&text(&stream["id"]), 200);
                let back = Back { capture: text(&stream["capture"]), chat: text(&stream["chat"]) };
                if id.is_empty() {
                    return Err(format!("{channel} is live, but its stream has no id"));
                }
                for (name, value) in [("capture", &back.capture), ("chat", &back.chat)] {
                    if value.len() > BACK {
                        return Err(format!("{channel}: \"{name}\" is longer than 8 KB"));
                    }
                }
                let started = whole(&stream["started_at"]).and_then(|at| jiff::Timestamp::from_second(at).ok());
                let info = StreamInfo {
                    id,
                    user_id: String::new(),
                    user_login: manifest.key(&channel),
                    user_name: name.clone(),
                    title: clean(&text(&stream["title"]), 500),
                    game_name: clean(&text(&stream["category"]), 200),
                    viewer_count: whole(&stream["viewers"]).unwrap_or_default().max(0) as u64,
                    started_at: started.map(|at| at.to_string()).unwrap_or_default(),
                    language: clean(&text(&stream["language"]), 20),
                };
                Seen::Live(Box::new(info), back)
            }
            _ => return Err(format!("{channel}: \"state\" has to be live, offline, held, missing or unknown")),
        };
        Ok((channel, Answer { seen, name, picture: https(&said["picture"]).unwrap_or_default(), page }))
    }
}

/// What a poll goes by of an answer: whether it is the same as before.
fn said(seen: &Seen) -> (u8, &str) {
    match seen {
        Seen::Live(stream, _) => (0, &stream.id),
        Seen::Offline => (1, ""),
        Seen::Held(_) => (2, ""),
        Seen::Missing | Seen::Unknown(_) => (3, ""),
    }
}

/// What the program's task is told.
enum Ask {
    /// A request, and where the lines that answer it go. They end with the program.
    Request(u64, String, mpsc::UnboundedSender<Line>),
    Settings(String),
    /// The extension was updated or removed.
    Stop,
}

/// An installed extension.
pub struct Program {
    pub manifest: &'static Manifest,
    pub version: String,
    pub catalog: Option<String>,
    pub(super) path: PathBuf,
    pub(super) data: PathBuf,
    asks: mpsc::UnboundedSender<Ask>,
    requests: AtomicU64,
    /// The last answer about each channel and when it came.
    answers: Mutex<HashMap<String, (Instant, Answer)>>,
    /// Whether a round is running, and how long the last one took.
    round: Mutex<(bool, Duration)>,
    /// Why its checks fail, or what is only partly working.
    problem: Arc<Mutex<Option<Text>>>,
    missing: Missing,
}

impl Program {
    pub fn new(s: &St, manifest: &'static Manifest, version: String, catalog: Option<String>, path: PathBuf, data: PathBuf) -> Program {
        let (asks, asked) = mpsc::unbounded_channel();
        let problem: Arc<Mutex<Option<Text>>> = Default::default();
        tokio::spawn(serve(s.clone(), manifest, path.clone(), data.clone(), asked, problem.clone()));
        Program {
            manifest,
            version,
            catalog,
            path,
            data,
            asks,
            requests: Default::default(),
            answers: Default::default(),
            round: Default::default(),
            problem,
            missing: Default::default(),
        }
    }

    pub fn problem(&self) -> Option<Text> {
        self.problem.lock().unwrap().clone()
    }

    /// Sends a request; the lines that answer it come out of the receiver, which ends when the program does.
    fn ask(&self, mut request: Value) -> mpsc::UnboundedReceiver<Line> {
        let id = self.requests.fetch_add(1, Relaxed) + 1;
        request["id"] = id.into();
        let (to, lines) = mpsc::unbounded_channel();
        let _ = self.asks.send(Ask::Request(id, request.to_string(), to));
        lines
    }

    /// The first line that answers a request, unless it takes too long.
    async fn one(&self, request: Value) -> Result<Line, String> {
        let mut lines = self.ask(request);
        match tokio::time::timeout(PATIENCE, lines.recv()).await {
            Ok(Some(line)) => Ok(line),
            _ => Err(format!("{} didn't answer", self.manifest.name)),
        }
    }

    /// Tells the running program of changed settings; one that starts later gets them then.
    pub fn settings_changed(&self, s: &St) {
        let _ = self.asks.send(Ask::Settings(json!({ "settings": super::settings(s, self.manifest) }).to_string()));
    }

    /// Ends the program for good. A capture that is still running keeps this alive, but asks its successor.
    pub(super) fn stop(&self) {
        let _ = self.asks.send(Ask::Stop);
    }

    /// Whether the program of a version that isn't in service yet works: it answers a check of the extension's channels to the
    /// end, with an answer that can be used about each, unless `off` comes first. Whichever it is, the program is over then.
    pub(super) async fn works(&self, s: &St, off: impl Future<Output = ()>) -> Result<(), Stopped> {
        let schedules = crate::db::schedules(&s.db.lock().unwrap(), None).map_err(|e| Stopped::NotNow(e.to_string()))?;
        let keys: BTreeSet<String> =
            schedules.into_iter().map(|sch| sch.login).filter(|key| key.starts_with(&self.manifest.key_prefix)).collect();
        let checks: Vec<Value> = keys.iter().map(|key| self.check(s, key)).collect();
        let mut open: BTreeSet<&str> = keys.iter().map(|key| self.channel(key)).collect();
        let mut lines = self.ask(json!({ "check": checks }));
        let round = async {
            while let Some(line) = lines.recv().await {
                if line.done {
                    return Some(open.first().map_or(Ok(()), |channel| Err(format!("It gave no answer about {channel}"))));
                }
                match line.answer(self.manifest) {
                    Ok((channel, _)) => open.remove(channel.as_str()),
                    Err(why) => return Some(Err(why)),
                };
            }
            None
        };
        let answered = tokio::select! {
            () = off => None,
            answered = tokio::time::timeout(TRIAL, round) => Some(answered.ok().flatten()),
        };
        self.stop();
        // only once it is over is it known why it stopped, and does Windows let go of its file
        self.over().await;
        let silent = || Err(self.problem().map_or(format!("{} didn't answer", self.manifest.name), |why| why.english().to_string()));
        answered.ok_or(Stopped::CalledOff)?.unwrap_or_else(silent).map_err(Stopped::Broken)
    }

    /// What `key` is after the prefix.
    fn channel<'a>(&self, key: &'a str) -> &'a str {
        key.strip_prefix(&self.manifest.key_prefix).unwrap_or(key)
    }

    /// The channel and what the program should know of it: a recording that is still open, whose stream id a service without
    /// start times goes on with.
    fn check(&self, s: &St, key: &str) -> Value {
        let open = "SELECT stream_id, started_at FROM history WHERE login = ?1 AND status = 'recording' AND stream_id IS NOT NULL
                    ORDER BY id DESC LIMIT 1";
        let open = s.db.lock().unwrap().query_row(open, [key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).optional();
        let mut check = json!({ "channel": self.channel(key) });
        if let Ok(Some((stream, since))) = open {
            check["recording"] = json!({ "stream": stream, "since": since });
        }
        check
    }

    fn usable(&self) -> Duration {
        USABLE.max(self.round.lock().unwrap().1 * 3)
    }

    /// The answer about a channel that came less than `age` ago.
    fn answered(&self, channel: &str, age: Duration) -> Option<Answer> {
        self.answers.lock().unwrap().get(channel).filter(|(at, _)| at.elapsed() < age).map(|(_, answer)| answer.clone())
    }

    /// Keeps what a line says about a channel, and has the poll look at it when that is news. Only a poll's answers (`polled`)
    /// tell how long a channel hasn't been found, and have its page stored: anyone can look up any channel.
    fn note(&self, s: &St, line: Line, polled: bool) -> Result<Answer, String> {
        let reached = line.said["reached"].as_bool();
        let (channel, mut answer) = line.answer(self.manifest)?;
        // a library's error text often has the whole address in it, token and all, and anyone who looks a channel up sees it
        if let Seen::Unknown(why) = &mut answer.seen {
            *why = hide(s, self.manifest, why);
        }
        let key = self.manifest.key(&channel);
        match (&answer.seen, reached) {
            (_, Some(false)) => sites::heard(s, false),
            (Seen::Unknown(_), None) => {}
            _ => sites::heard(s, true),
        }
        if polled && self.missing.note(s, &key, answer.seen == Seen::Missing) {
            answer.seen = Seen::Offline;
        }
        if polled {
            let new_page = channels::save_page(&s.db.lock().unwrap(), &key, answer.page.as_deref());
            if new_page.unwrap_or(false) {
                s.changed("schedules");
            }
        }
        if let Seen::Unknown(why) = &answer.seen {
            debug!("{key}: {why}");
        }
        let usable = self.usable();
        let news = {
            let mut answers = self.answers.lock().unwrap();
            let before = answers.get(&channel).filter(|(at, _)| at.elapsed() < usable);
            let news = before.is_none_or(|(_, before)| said(&before.seen) != said(&answer.seen));
            answers.insert(channel, (Instant::now(), answer.clone()));
            if answers.len() > KEPT {
                let oldest = answers.iter().min_by_key(|(_, (at, _))| *at).map(|(channel, _)| channel.clone());
                answers.remove(&oldest.unwrap());
            }
            news
        };
        if matches!(answer.seen, Seen::Offline | Seen::Held(_)) {
            close(s, &key);
        }
        if news {
            let s = s.clone();
            tokio::spawn(async move { crate::recorder::check(&s, &key).await });
        }
        Ok(answer)
    }

    /// Asks about all `keys` at once; their answers count one by one, as they come.
    async fn go_round(&self, s: &St, keys: &[String], began: Instant) {
        let asked = Instant::now();
        let checks: Vec<Value> = keys.iter().map(|key| self.check(s, key)).collect();
        let mut lines = self.ask(json!({ "check": checks }));
        while let Some(line) = lines.recv().await {
            if line.done {
                let problem = serde_json::from_value::<Option<Text>>(line.said["problem"].clone()).ok().flatten();
                note_problem(s, &self.problem, problem.map(|text| text.map(|text| clean(&hide(s, self.manifest, text), 500))));
                break;
            }
            // one nobody asked about isn't kept: it could name any number of them
            let channel = text(&line.said["channel"]);
            if !keys.iter().any(|key| self.channel(key) == channel) {
                warn!("extension {}: an answer about a channel that wasn't asked for", self.manifest.name);
            } else if let Err(why) = self.note(s, line, true) {
                warn!("extension {}: {why}", self.manifest.name);
            }
        }
        *self.round.lock().unwrap() = (false, asked.elapsed());
        // the poll that asked is over: only now is known whether the service could be reached
        sites::polled(s, began, false);
    }

    /// The channel's profile and its live stream: the last answer while it is fresh, else asked for now. `None` for one there
    /// isn't.
    pub async fn look_up(&self, s: &St, key: &str) -> Result<Option<(User, Option<StreamInfo>)>, String> {
        // the UI asks on every refresh, which the last poll's answer will do for
        let age = Duration::from_secs(crate::recorder::poll_interval(s).clamp(10, 30));
        let answer = match self.answered(self.channel(key), age) {
            Some(answer) => answer,
            None => {
                let line = self.one(json!({ "check": [self.check(s, key)], "urgent": true })).await?;
                self.note(s, line, false)?
            }
        };
        let stream = match answer.seen {
            Seen::Live(stream, _) => Some(*stream),
            Seen::Offline | Seen::Held(_) => None,
            Seen::Missing => return Ok(None),
            Seen::Unknown(why) if why.is_empty() => return Err(format!("{} can't check this channel", self.manifest.name)),
            Seen::Unknown(why) => return Err(why),
        };
        let user = User {
            id: String::new(),
            login: key.to_string(),
            display_name: answer.name,
            profile_image_url: answer.picture,
            url: answer.page,
        };
        Ok(Some((user, stream)))
    }

    /// The key of the channel a link or a typed name means; `None` if it means none.
    pub async fn resolve(&self, text: &str) -> Result<Option<String>, String> {
        let line = self.one(json!({ "resolve": clean(text, 2000) })).await?;
        Ok(line.said["channel"].as_str().filter(|channel| super::valid_channel(channel)).map(|channel| self.manifest.key(channel)))
    }

    /// The channel of a running capture that needs a new address, which is with its stream; `None` without an answer. For a
    /// channel that isn't live any more its capture is closed (`note`).
    pub(super) async fn renew(&self, s: &St, key: &str) -> Option<Seen> {
        let line = self.one(json!({ "renew": self.channel(key) })).await.ok()?;
        match self.note(s, line, false) {
            Ok(answer) => Some(answer.seen),
            Err(why) => {
                warn!("extension {}: {why}", self.manifest.name);
                None
            }
        }
    }

    /// The stream of `key` as of the last check, and what that wants back for it.
    pub(super) fn live(&self, key: &str) -> Option<(Box<StreamInfo>, Back)> {
        match self.answered(self.channel(key), self.usable())?.seen {
            Seen::Live(stream, back) => Some((stream, back)),
            _ => None,
        }
    }

    /// Ready once the extension was updated or removed.
    pub(super) async fn over(&self) {
        self.asks.closed().await;
    }

    /// Why a channel can't be recorded though it is on, as of the last check.
    pub fn held(&self, key: &str) -> Option<String> {
        match &self.answers.lock().unwrap().get(self.channel(key))?.1.seen {
            Seen::Held(why) => Some(why.clone()),
            _ => None,
        }
    }

    /// Makes the last check have found `channel` on but not recordable, because of `why`.
    #[cfg(test)]
    pub(crate) fn hold(&self, channel: &str, why: &str) {
        let answer = Answer { seen: Seen::Held(why.into()), name: String::new(), picture: String::new(), page: None };
        self.answers.lock().unwrap().insert(channel.into(), (Instant::now(), answer));
    }

    /// The channels the last check found on but not recordable, by key.
    pub(super) fn all_held(&self) -> Vec<(String, String)> {
        let answers = self.answers.lock().unwrap();
        let held = answers.iter().filter_map(|(channel, (_, answer))| match &answer.seen {
            Seen::Held(why) => Some((self.manifest.key(channel), why.clone())),
            _ => None,
        });
        held.collect()
    }
}

/// Which of the extension's channels are live, from its last answers. A poll of all channels (`round`) asks about them
/// again, unless the last round isn't over yet (`round`: when it began); one of a single channel asks only if nothing is known
/// about it.
pub fn status(s: &St, program: &Arc<Program>, keys: &[String], round: Option<Instant>) -> Status {
    let usable = program.usable();
    let old = |key: &&String, age| program.answered(program.channel(key), age).is_none();
    if let Some(began) = round {
        let keys: Vec<String> = keys.iter().filter(|key| old(key, JUST_ASKED)).cloned().collect();
        let mut running = program.round.lock().unwrap();
        if !running.0 && !keys.is_empty() {
            running.0 = true;
            let (s, program) = (s.clone(), program.clone());
            tokio::spawn(async move { program.go_round(&s, &keys, began).await });
        }
    } else {
        for key in keys.iter().filter(|key| old(key, usable)) {
            let (s, program, key) = (s.clone(), program.clone(), key.clone());
            tokio::spawn(async move { program.look_up(&s, &key).await });
        }
    }
    let mut out = Status::default();
    for key in keys {
        match program.answered(program.channel(key), usable).map(|answer| answer.seen) {
            Some(Seen::Live(stream, _)) => {
                out.live.insert(key.clone(), vec![*stream]);
            }
            Some(Seen::Offline) => {}
            Some(Seen::Held(_) | Seen::Missing | Seen::Unknown(_)) | None => {
                out.unknown.insert(key.clone());
            }
        }
    }
    out
}

/// Keeps why its checks fail, and has the web show it when that changed.
fn note_problem(s: &St, problem: &Mutex<Option<Text>>, now: Option<Text>) {
    let before = std::mem::replace(&mut *problem.lock().unwrap(), now.clone());
    if before != now {
        s.changed("services");
    }
}

/// A line of its log without the settings that are secret and the tokens in addresses.
pub fn hide(s: &St, manifest: &Manifest, line: &str) -> String {
    let mut line = line.to_string();
    for field in manifest.settings.iter().filter(|f| f.kind != Kind::Text) {
        let value = s.setting(&manifest.setting(&field.key)).unwrap_or_default();
        let password = value.rsplit_once('@').and_then(|(before, _)| before.rsplit_once(':')).map(|(_, password)| password.to_string());
        for secret in [Some(value), password].into_iter().flatten().filter(|secret| secret.len() > 3) {
            // as it is, and as it stands in an address
            let encoded = reqwest::Url::parse_with_params("https://x", [("", &secret)]).ok();
            let encoded = encoded.and_then(|url| url.query().map(|query| query.trim_start_matches('=').to_string()));
            line = line.replace(&secret, "****");
            if let Some(encoded) = encoded.filter(|encoded| !encoded.is_empty()) {
                line = line.replace(&encoded, "****");
            }
        }
    }
    sites::hide_secrets(&line, None)
}

/// The extension's program, about to run as `program <what>`: with its own folder to write to, and nothing of Tapedeck's
/// environment but what every program needs.
pub(super) fn command(program: &Path, data: &Path, what: &str) -> Command {
    let mut command = launcher(program);
    command.arg(what).env_clear().env("HOME", data).current_dir(data).kill_on_drop(true);
    // Windows calls it this, and Streamlink doesn't start without one
    #[cfg(windows)]
    command.env("USERPROFILE", data);
    for name in ["PATH", "TZ", "LANG", "LC_ALL", "TMPDIR", "TEMP", "TMP", "SYSTEMROOT", "SSL_CERT_FILE", "SSL_CERT_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // it may start programs of its own, which go with it
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(target_os = "linux")]
    crate::recorder::die_with_parent(command.as_std_mut(), libc::SIGTERM);
    command
}

#[cfg(not(windows))]
fn launcher(program: &Path) -> Command {
    Command::new(program)
}

/// Windows doesn't know a script by its first line (`#!/usr/bin/env python3`), so its interpreter is started here.
#[cfg(windows)]
fn launcher(program: &Path) -> Command {
    let first = std::fs::read(program).ok().and_then(|bytes| {
        let line = bytes.strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
        Some(String::from_utf8_lossy(line).trim().rsplit(['/', ' ']).next()?.to_string())
    });
    match first {
        Some(interpreter) => {
            let mut command = Command::new(if interpreter == "python3" { "python" } else { &interpreter });
            command.arg(program);
            command
        }
        None => Command::new(program),
    }
}

/// Keeps the program running while anyone asks it something, until the extension is updated or removed (`asks` ends).
async fn serve(
    s: St,
    manifest: &'static Manifest,
    path: PathBuf,
    data: PathBuf,
    mut asks: mpsc::UnboundedReceiver<Ask>,
    problem: Arc<Mutex<Option<Text>>>,
) {
    let mut pause = RESTART;
    let mut not_before = Instant::now();
    while let Some(ask) = asks.recv().await {
        // it gets the settings when it starts; a request while it is down fails at once
        let (id, line, to) = match ask {
            Ask::Request(id, line, to) if Instant::now() >= not_before => (id, line, to),
            Ask::Request(..) | Ask::Settings(_) => continue,
            Ask::Stop => return,
        };
        let _ = std::fs::create_dir_all(&data);
        let (why, went_well) = match command(&path, &data, "serve").spawn() {
            Ok(child) => {
                info!("extension {}: started", manifest.name);
                let first = (id, line, to);
                match session(&s, manifest, &data, child, first, &mut asks).await {
                    (Some(why), went_well) => (format!("The extension's program stopped: {why}"), went_well),
                    (None, _) => return,
                }
            }
            Err(e) => (format!("The extension's program can't start: {e}"), false),
        };
        warn!("extension {}: {why}", manifest.name);
        note_problem(&s, &problem, Some(Text::Any(why)));
        if went_well {
            pause = RESTART;
        }
        not_before = Instant::now() + pause;
        pause = (pause * 2).min(LONGEST);
    }
}

/// One run of the program: why it is over, `None` if it isn't needed any more, and whether it finished a round.
async fn session(
    s: &St,
    manifest: &'static Manifest,
    data: &Path,
    mut child: Child,
    first: (u64, String, mpsc::UnboundedSender<Line>),
    asks: &mut mpsc::UnboundedReceiver<Ask>,
) -> (Option<String>, bool) {
    let pid = child.id();
    let (mut stdin, stdout, stderr) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
    // tasks of their own: a program that doesn't read or write holds up only itself
    let (write, mut written) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = written.recv().await {
            if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(log(s.clone(), manifest, stderr));
    let (read, mut lines) = mpsc::channel::<std::io::Result<Vec<u8>>>(64);
    tokio::spawn(async move {
        let (mut from, mut line) = (BufReader::new(stdout), Vec::new());
        loop {
            let next = match next_line(&mut from, &mut line, LINE + 1).await {
                Ok(true) if line.len() as u64 > LINE => Err(std::io::Error::other("a line is longer than 1 MB")),
                Ok(true) => Ok(line.clone()),
                Ok(false) => return,
                Err(e) => Err(e),
            };
            let over = next.is_err();
            if read.send(next).await.is_err() || over {
                return;
            }
        }
    });
    let hello = json!({ "hello": {
        "api": API,
        "tapedeck": env!("CARGO_PKG_VERSION"),
        "settings": super::settings(s, manifest),
        "data": data.to_string_lossy(),
    }});
    let _ = write.send(hello.to_string());
    let _ = write.send(first.1);
    // the requests that aren't answered yet, and when a line about each last came: a round may never end while others are answered
    let mut waiting = HashMap::from([(first.0, (first.2, Instant::now()))]);
    let mut went_well = false;
    let why = loop {
        waiting.retain(|_, (to, _)| !to.is_closed());
        let silent = waiting.values().map(|(_, heard)| *heard).min();
        tokio::select! {
            ask = asks.recv() => match ask {
                Some(Ask::Request(id, line, to)) => {
                    waiting.insert(id, (to, Instant::now()));
                    let _ = write.send(line);
                }
                Some(Ask::Settings(line)) => drop(write.send(line)),
                Some(Ask::Stop) | None => break None,
            },
            line = lines.recv() => {
                match line {
                    Some(Ok(line)) if line.is_empty() => {}
                    Some(Ok(line)) => match Line::read(&line) {
                        Ok(line) => {
                            went_well |= line.done;
                            // one whose asker has given up is answered to nobody
                            if let Some((to, heard)) = waiting.get_mut(&line.id) {
                                *heard = Instant::now();
                                let _ = to.send(line);
                            }
                        }
                        Err(why) => break Some(why),
                    },
                    Some(Err(e)) => break Some(e.to_string()),
                    None => {
                        let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                        break Some(status.ok().and_then(Result::ok).map_or("it closed its output".into(), |status| status.to_string()));
                    }
                }
            }
            _ = tokio::time::sleep_until((silent.unwrap_or_else(Instant::now) + STUCK).into()), if silent.is_some() => {
                // an asker that got all it wanted may only now have let go
                if waiting.values().any(|(to, heard)| !to.is_closed() && heard.elapsed() >= STUCK) {
                    break Some(format!("no answer for {} s", STUCK.as_secs()));
                }
            }
        }
    };
    crate::recorder::kill_group(pid).await;
    let _ = child.kill().await;
    (why, went_well)
}

/// Its log lines, into Tapedeck's.
pub(super) async fn log(s: St, manifest: &'static Manifest, stderr: impl AsyncRead + Unpin) {
    let (mut from, mut line) = (BufReader::new(stderr), Vec::new());
    while let Ok(true) = next_line(&mut from, &mut line, 64 * 1024).await {
        info!("extension {}: {}", manifest.name, hide(&s, manifest, &clean(&String::from_utf8_lossy(&line), 2000)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        one, seed,
        services::extension::tests::{channels, demo, scripted, with_manifest},
        until,
    };

    fn read(line: Value) -> Result<(String, Answer), String> {
        let manifest =
            json!({ "api": 1, "id": "demo", "prefix": "demo", "name": "Demo", "hosts": ["demo.example"], "qualities": ["best"] });
        let manifest = serde_json::from_value(manifest).unwrap();
        Line::read(line.to_string().as_bytes())?.answer(&manifest)
    }

    #[test]
    fn reads_what_a_program_says_about_a_channel() {
        let (channel, live) = read(json!({ "id": 1, "channel": "anna", "state": "live", "name": "Anna", "picture": "https://x.test/a.jpg", "new": 1,
            "stream": { "id": "42", "title": " A\nB ", "category": "Music", "started_at": 1793548800, "viewers": 7, "capture": "https://x.test/live", "chat": 7 } }))
        .unwrap();
        let Seen::Live(stream, back) = live.seen else { panic!() };
        assert_eq!(
            (channel.as_str(), live.name.as_str(), live.picture.as_str(), back.capture.as_str(), back.chat.as_str()),
            ("anna", "Anna", "https://x.test/a.jpg", "https://x.test/live", "7")
        );
        assert_eq!((stream.user_login.as_str(), stream.id.as_str(), stream.title.as_str()), ("demo:anna", "42", "A B"));
        assert_eq!((stream.game_name.as_str(), stream.viewer_count, stream.live_since()), ("Music", 7, Some(1793548800)));

        let seen = |line: Value| read(line).unwrap().1.seen;
        assert_eq!(seen(json!({ "id": 1, "channel": "a", "state": "offline" })), Seen::Offline);
        assert_eq!(seen(json!({ "id": 1, "channel": "a", "state": "held", "reason": "private" })), Seen::Held("private".into()));
        assert_eq!(seen(json!({ "id": 1, "channel": "a", "state": "missing" })), Seen::Missing);
        assert_eq!(seen(json!({ "id": 1, "channel": "a", "state": "unknown", "error": "x\u{1b}[31m" })), Seen::Unknown("x [31m".into()));
        // without a start time and a name of its own
        let (_, plain) = read(json!({ "id": 1, "channel": "a", "state": "live", "stream": { "id": "s", "started_at": null } })).unwrap();
        let Seen::Live(stream, _) = plain.seen else { panic!() };
        assert_eq!((plain.name.as_str(), stream.live_since()), ("a", None));
        // what services send where there is nothing, or a number for a text, costs neither the channel nor the program
        let (_, odd) =
            read(json!({ "id": 1, "channel": "a", "state": "live", "name": null, "stream": { "id": 42, "title": null, "category": null,
            "viewers": 12.0, "started_at": 1793548800.5, "language": ["en"], "capture": null } }))
            .unwrap();
        let Seen::Live(stream, back) = odd.seen else { panic!() };
        assert_eq!(
            (stream.id.as_str(), stream.game_name.as_str(), stream.viewer_count, stream.live_since()),
            ("42", "", 12, Some(1793548800))
        );
        assert_eq!((stream.language.as_str(), back), ("", Back::default()));
        // a picture that isn't an https address is none
        assert_eq!(read(json!({ "id": 1, "channel": "a", "state": "offline", "picture": "javascript:x" })).unwrap().1.picture, "");
    }

    #[test]
    fn a_page_is_an_https_address_on_the_services_own_domains() {
        let page = |page: Value| read(json!({ "id": 1, "channel": "a", "state": "offline", "page": page })).unwrap().1.page;
        for good in ["https://demo.example/c/Anna", "https://www.demo.example/user/anna?tab=live"] {
            assert_eq!(page(json!(good)).as_deref(), Some(good));
        }
        // it goes into the tags of files, which may be shared
        assert_eq!(page(json!("https://demo.example/c/anna?token=abc")).as_deref(), Some("https://demo.example/c/anna"));
        for bad in [
            json!(null),
            json!(7),
            json!("/c/anna"),
            json!("http://demo.example/c/anna"),
            json!("https://elsewhere.example/c/anna"),
            json!("https://notdemo.example/c/anna"),
            json!("https://demo.example@elsewhere.example/"),
            json!("https://elsewhere.example\\@demo.example/"),
            json!("https://demo.example/c/an\nna"),
            json!(format!("https://demo.example/{}", "x".repeat(2000))),
        ] {
            assert_eq!(page(bad.clone()), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn a_poll_keeps_the_page_a_channel_has_last() {
        let s = crate::test_state();
        let program = with_manifest(&s, "mike3", json!({ "hosts": ["mike3.example"] }));
        let say = |page: Value, polled| {
            let line = json!({ "id": 1, "channel": "anna", "state": "offline", "page": page }).to_string();
            program.note(&s, Line::read(line.as_bytes()).unwrap(), polled).unwrap();
            crate::services::channel_url(&s.db.lock().unwrap(), "mike3:anna")
        };
        let mut events = s.events.subscribe();
        // anyone can look up any channel: that alone keeps nothing, and the manifest's address counts
        assert_eq!(say(json!("https://mike3.example/c/anna"), false), "https://demo.example/anna");
        assert_eq!(say(json!("https://mike3.example/c/anna"), true), "https://mike3.example/c/anna");
        assert_eq!(say(json!("https://mike3.example/user/anna"), true), "https://mike3.example/user/anna");
        for nothing_new in [json!("https://mike3.example/user/anna"), json!(null), json!("https://elsewhere.example/anna")] {
            assert_eq!(say(nothing_new, true), "https://mike3.example/user/anna");
        }
        let told = std::iter::from_fn(|| events.try_recv().ok()).filter(|what| *what == "schedules").count();
        assert_eq!(told, 2, "open pages load again only for a new address");
    }

    #[test]
    fn refuses_what_it_cant_use() {
        for (line, why) in [
            (json!({ "id": 1, "state": "offline" }), "a channel is missing or has characters it can't have"),
            (json!({ "id": 1, "channel": "../a", "state": "offline" }), "a channel is missing or has characters it can't have"),
            (json!({ "channel": "a", "state": "offline" }), "it sent an answer without the \"id\" of its request"),
            (json!({ "id": 1, "channel": "a" }), "a: \"state\" has to be live, offline, held, missing or unknown"),
            (json!({ "id": 1, "channel": "a", "state": "live" }), "a is live, but its stream has no id"),
            (json!({ "id": 1, "channel": "a", "state": "live", "stream": { "id": " " } }), "a is live, but its stream has no id"),
            (
                json!({ "id": 1, "channel": "a", "state": "live", "stream": { "id": "1", "capture": "x".repeat(9000) } }),
                "a: \"capture\" is longer than 8 KB",
            ),
        ] {
            assert_eq!(read(line).unwrap_err(), why);
        }
        assert_eq!(clean(&"ä".repeat(300), 11), "ä".repeat(5)); // cut between letters
        // what can't be seen, or turns what follows around, goes; what joins an emoji and what Persian is written with stays
        let hidden = "a\u{200b}\u{200e}\u{200f}\u{202a}\u{202e}b\u{2060}\u{2066}\u{2069}\u{feff}c";
        assert_eq!(clean(hidden, 100), "abc");
        for text in ["\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"] {
            assert_eq!(clean(text, 100), text);
        }
    }

    /// Asks about all of `keys` and waits until the round is over.
    async fn round(s: &St, program: &Arc<Program>, keys: &[&str]) -> Status {
        let keys: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
        program.answers.lock().unwrap().clear();
        status(s, program, &keys, Some(Instant::now()));
        until(|| !program.round.lock().unwrap().0).await;
        status(s, program, &keys, None)
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn records_what_goes_live_and_leaves_the_rest_alone() {
        let live = json!({ "live": true, "id": "42", "title": "Morning show", "category": "Music", "video": "https://x.test/live" });
        let (server, _) = channels(json!({ "anna": live, "bob": { "live": false }, "mia": { "live": "break" }, "tim": 500 })).await;
        let s = crate::test_state();
        let program = demo(&s, &server);
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('demo:anna', 'always', 'best'), ('demo:bob', 'always', 'best'),
                 ('demo:mia', 'always', 'best'), ('demo:tim', 'always', 'best'), ('demo:zoe', 'always', 'best')",
        );
        // the tick waits for nobody: the answer that says a channel is live starts its recording
        crate::recorder::tick(&s, None).await.unwrap();
        until(|| one::<i64>(&s, "SELECT COUNT(*) FROM history") == 1).await;
        assert_eq!(one::<String>(&s, "SELECT login || ' ' || stream_id || ' ' || title FROM history"), "demo:anna 42 Morning show");
        assert_eq!(one::<Option<i64>>(&s, "SELECT stream_started_at FROM history"), None);

        until(|| !program.round.lock().unwrap().0).await;
        let keys = ["demo:anna", "demo:bob", "demo:mia", "demo:tim", "demo:zoe"].map(String::from);
        let now = status(&s, &program, &keys, None);
        assert_eq!(now.live.keys().collect::<Vec<_>>(), ["demo:anna"]);
        let mut unknown: Vec<_> = now.unknown.iter().map(String::as_str).collect();
        unknown.sort();
        assert_eq!(unknown, ["demo:mia", "demo:tim", "demo:zoe"], "not offline: held, not answered, not found");
        assert_eq!(crate::services::held(&s)["demo:mia"], "break");
        assert_eq!(program.problem(), None);
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn looks_channels_up_and_understands_links() {
        let live = json!({ "live": true, "id": "42", "name": "Anna", "video": "https://x.test/live" });
        let (server, files) = channels(json!({ "anna": live, "tim": 503 })).await;
        let s = crate::test_state();
        let program = demo(&s, &server);
        let (user, stream) = program.look_up(&s, "demo:anna").await.unwrap().unwrap();
        assert_eq!((user.display_name.as_str(), stream.unwrap().id.as_str()), ("Anna", "42"));
        assert!(program.look_up(&s, "demo:nobody").await.unwrap().is_none());
        assert_eq!(program.look_up(&s, "demo:tim").await.err().unwrap(), "The server answered 503");
        assert_eq!(program.resolve("https://www.demo.example/Anna/about").await.unwrap().as_deref(), Some("demo:anna"));
        assert_eq!(program.resolve("https://demo.example/?x").await.unwrap(), None);

        // changed settings count from the next request on, without a restart
        s.set_setting("demo_token", "abc123").unwrap();
        program.settings_changed(&s);
        round(&s, &program, &["demo:anna"]).await;
        assert_eq!(files.lock().unwrap()["token"], "Bearer abc123");
        assert_eq!(hide(&s, program.manifest, "GET with abc123 failed"), "GET with **** failed");
        assert_eq!(hide(&s, program.manifest, "https://cdn.example/a.m3u8?token=x1 failed"), "https://cdn.example/a.m3u8 failed");
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_program_that_dies_is_started_again_and_leaves_channels_unknown() {
        let s = crate::test_state();
        // the first run answers one channel and dies, the next ones answer all
        let code = "first = not os.path.exists('ran')\nopen('ran', 'w').close()\n\
                    for line in lines:\n    for asked in line.get('check', []):\n        say(id=line['id'], channel=asked['channel'], state='offline')\n\
                    \x20       if first: sys.exit(3)\n    if 'check' in line: say(id=line['id'], done=True)\n";
        let program = scripted(&s, "tango", code);
        let seen = round(&s, &program, &["tango:a", "tango:b"]).await;
        assert_eq!(seen.unknown, std::collections::HashSet::from(["tango:b".to_string()]), "a's answer counts, b isn't offline");
        let Some(Text::Any(problem)) = program.problem() else { panic!() };
        assert!(problem.starts_with("The extension's program stopped: ") && problem.contains('3'), "{problem}");
        tokio::time::sleep(RESTART * 3).await;
        assert!(round(&s, &program, &["tango:a", "tango:b"]).await.unknown.is_empty());
        assert_eq!(program.problem(), None);
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_program_that_is_stuck_or_talks_nonsense_is_ended() {
        for (id, code, why) in [
            ("uniform", "time.sleep(60)\n", "no answer for 2 s"),
            ("victor", "print('hello', flush=True)\ntime.sleep(60)\n", "it sent a line that isn't an answer"),
            ("whiskey", "sys.stdout.write('x' * 2_000_000)\nsys.stdout.flush()\ntime.sleep(60)\n", "a line is longer than 1 MB"),
        ] {
            let s = crate::test_state();
            let program = scripted(&s, id, code);
            let key = format!("{id}:a");
            assert_eq!(round(&s, &program, &[&key]).await.unknown.len(), 1);
            let Some(Text::Any(problem)) = program.problem() else { panic!("{id}") };
            assert!(problem.starts_with("The extension's program stopped: ") && problem.contains(why), "{problem}");
            // while it is down, nobody waits
            let asked = Instant::now();
            assert!(program.look_up(&s, &key).await.is_err() && asked.elapsed() < Duration::from_secs(1));
        }
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn someone_waiting_goes_ahead_of_a_round() {
        let s = crate::test_state();
        let code = "import threading\ndef slow(line):\n    time.sleep(3)\n    say(id=line['id'], done=True)\n\
                    for line in lines:\n    if line.get('urgent'): say(id=line['id'], channel=line['check'][0]['channel'], state='offline')\n\
                    \x20   elif 'check' in line: threading.Thread(target=slow, args=(line,)).start()\n";
        let program = scripted(&s, "xray", code);
        status(&s, &program, &["xray:a".into()], Some(Instant::now()));
        let asked = Instant::now();
        assert!(program.look_up(&s, "xray:b").await.unwrap().is_some() && asked.elapsed() < Duration::from_secs(2));
        assert!(program.round.lock().unwrap().0, "the round goes on");
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_programs_home_is_its_data_folder() {
        let s = crate::test_state();
        let code = "import pathlib\nfor line in lines:\n    if 'id' in line: say(id=line['id'], channel='x' if pathlib.Path.home().samefile('.') else 'y')\n";
        let program = scripted(&s, "papa4", code);
        assert_eq!(program.resolve("x").await, Ok(Some("papa4:x".into())));
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_program_with_nothing_to_do_is_left_running() {
        let s = crate::test_state();
        let code =
            "for line in lines:\n    if 'check' in line: say(id=line['id'], channel='a', state='offline'); say(id=line['id'], done=True)\n";
        let program = scripted(&s, "alpha2", code);
        round(&s, &program, &["alpha2:a"]).await;
        tokio::time::sleep(STUCK * 2).await;
        assert_eq!(program.problem(), None);
        assert!(round(&s, &program, &["alpha2:a"]).await.unknown.is_empty());
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_round_that_never_ends_is_noticed_while_others_are_answered() {
        let s = crate::test_state();
        let code = "for line in lines:\n    if 'resolve' in line: say(id=line['id'], channel='a')\n";
        let program = scripted(&s, "charlie2", code);
        status(&s, &program, &["charlie2:a".into()], Some(Instant::now()));
        let began = Instant::now();
        while program.problem().is_none() {
            assert!(began.elapsed() < STUCK * 3, "nobody noticed");
            let _ = program.resolve("a").await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(!program.round.lock().unwrap().0);
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_secret_in_an_error_reaches_nobody() {
        let s = crate::test_state();
        s.set_setting("demo_token", "to/ken+1").unwrap();
        // the example's own manifest with a program that says too much
        demo(&s, "http://nas:9000");
        let code = "#!/usr/bin/env python3\nimport json, sys\ntoken = 'to/ken+1 to%2Fken%2B1'\nfor line in map(json.loads, sys.stdin):\n\
                    \x20   for asked in line.get('check', []):\n\
                    \x20       print(json.dumps(dict(id=line['id'], channel=asked['channel'], state='unknown', error=f'401 for {token}')), flush=True)\n\
                    \x20   if 'check' in line: print(json.dumps(dict(id=line['id'], done=True, problem=dict(en=f'no {token}'))), flush=True)\n";
        std::fs::write(s.config_dir.join("extensions/demo/1.0.0/program"), code).unwrap();
        let program = s.extensions.of("demo").unwrap();
        assert_eq!(program.look_up(&s, "demo:anna").await.err().unwrap(), "401 for **** ****");
        round(&s, &program, &["demo:anna"]).await;
        assert_eq!(program.problem(), Some(Text::ByLanguage([("en".to_string(), "no **** ****".to_string())].into())));
    }
}
