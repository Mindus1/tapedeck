//! The server's log. Each line goes to the console (warnings and errors to stderr), to
//! `CONFIG_DIR/logs/tapedeck.log` (a new file at 5 MB, the last three kept) and to the latest lines,
//! which Settings › Backup and system shows live. `log_level` in the settings decides what is written;
//! at `debug` that includes every command run, so a failure can be retraced.

use serde::Serialize;
use std::{
    collections::VecDeque,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

macro_rules! error {
    ($($arg:tt)*) => { $crate::logs::write($crate::logs::Level::Error, format!($($arg)*)) };
}
macro_rules! warn {
    ($($arg:tt)*) => { $crate::logs::write($crate::logs::Level::Warn, format!($($arg)*)) };
}
macro_rules! info {
    ($($arg:tt)*) => { $crate::logs::write($crate::logs::Level::Info, format!($($arg)*)) };
}
macro_rules! debug {
    ($($arg:tt)*) => { $crate::logs::write($crate::logs::Level::Debug, format!($($arg)*)) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    pub fn parse(name: &str) -> Option<Level> {
        [Level::Error, Level::Warn, Level::Info, Level::Debug].into_iter().find(|l| l.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Line {
    /// Counts up, so the UI asks only for what is new.
    pub seq: u64,
    pub at: i64,
    pub level: Level,
    pub text: String,
}

const KEEP_LINES: usize = 1000;
const FILE_BYTES: u64 = if cfg!(test) { 80 * 1024 } else { 5 * 1024 * 1024 };
const OLD_FILES: usize = 3;

struct Log {
    seq: u64,
    recent: VecDeque<Line>,
    /// The file being written, and how big it is.
    file: Option<(PathBuf, File, u64)>,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static LOG: Mutex<Log> = Mutex::new(Log { seq: 0, recent: VecDeque::new(), file: None });

pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
}

fn wanted(level: Level) -> bool {
    level as u8 <= LEVEL.load(Ordering::Relaxed)
}

/// Writes the log into `dir` from now on, after what an earlier run left there.
pub fn to_folder(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("tapedeck.log");
    let file = File::options().create(true).append(true).open(&path)?;
    let size = file.metadata()?.len();
    LOG.lock().unwrap().file = Some((path, file, size));
    Ok(())
}

// Messages carry outside text (a provider's error, a title): a line break in it would start a line that looks like the
// server's own, so control characters are written out the way Rust writes them in a string. Editors also break lines
// at the Unicode line and paragraph separators.
fn one_line(text: String) -> String {
    text.chars()
        .map(|c| match c {
            '\t' => c.to_string(),
            '\u{2028}' | '\u{2029}' => c.escape_unicode().to_string(),
            _ if c.is_control() => c.escape_debug().to_string(),
            _ => c.to_string(),
        })
        .collect()
}

pub fn write(level: Level, text: String) {
    if !wanted(level) {
        return;
    }
    let text = one_line(text);
    let at = crate::local(crate::now());
    let line = format!("{} {:<5} {text}", at.strftime("%Y-%m-%d %H:%M:%S"), level.name().to_uppercase());
    // not `println!`, which panics when the console is gone (a closed terminal, a broken pipe) and so ends the task that
    // logs; the file below has the line anyway
    let _ = if level <= Level::Warn { writeln!(std::io::stderr(), "{line}") } else { writeln!(std::io::stdout(), "{line}") };
    let mut log = LOG.lock().unwrap();
    log.seq += 1;
    let seq = log.seq;
    if log.recent.len() == KEEP_LINES {
        log.recent.pop_front();
    }
    log.recent.push_back(Line { seq, at: at.timestamp().as_second(), level, text });
    if let Some((path, file, size)) = &mut log.file {
        if writeln!(file, "{line}").is_ok() {
            *size += line.len() as u64 + 1;
        }
        if *size >= FILE_BYTES {
            match rotate(path) {
                Ok(new) => (*file, *size) = (new, 0),
                // nor `eprintln!` here: a panic with the log locked would end every task that logs after it
                Err(e) => drop(writeln!(std::io::stderr(), "log: cannot start a new file: {e}")),
            }
        }
    }
}

/// `tapedeck.log` becomes `tapedeck.log.1`, which becomes `.2` …; the oldest is dropped.
fn rotate(path: &Path) -> std::io::Result<File> {
    for n in (1..OLD_FILES).rev() {
        let _ = std::fs::rename(old(path, n), old(path, n + 1));
    }
    std::fs::rename(path, old(path, 1))?;
    File::create(path)
}

fn old(path: &Path, n: usize) -> PathBuf {
    path.with_extension(format!("log.{n}"))
}

/// The latest lines after `seq`, and the newest line's `seq` (lower than `seq` once the server restarted).
pub fn since(seq: u64) -> (Vec<Line>, u64) {
    let log = LOG.lock().unwrap();
    (log.recent.iter().filter(|l| l.seq > seq).cloned().collect(), log.seq)
}

/// The log files there are, oldest first.
pub fn files() -> Vec<PathBuf> {
    let Some(path) = LOG.lock().unwrap().file.as_ref().map(|(path, ..)| path.clone()) else { return Vec::new() };
    let mut all: Vec<PathBuf> = (1..=OLD_FILES).rev().map(|n| old(&path, n)).collect();
    all.push(path);
    all.into_iter().filter(|p| p.exists()).collect()
}

/// The next line a program prints into `line`, without its end; `false` once there are no more. Whatever bytes it has, and one
/// that never ends comes in pieces of `longest`.
pub async fn next_line(from: &mut (impl AsyncBufReadExt + Unpin), line: &mut Vec<u8>, longest: u64) -> std::io::Result<bool> {
    line.clear();
    let read = from.take(longest).read_until(b'\n', line).await?;
    while line.last().is_some_and(|b| b.is_ascii_whitespace()) {
        line.pop();
    }
    Ok(read > 0)
}

/// Puts a command about to run into the log at debug level: `Command::new(…).args(…).logged().spawn()`.
pub trait Logged {
    fn logged(&mut self) -> &mut Self;
}

impl Logged for tokio::process::Command {
    fn logged(&mut self) -> &mut Self {
        if wanted(Level::Debug) {
            let cmd = self.as_std();
            let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            let dir = cmd.get_current_dir().map(|d| format!(" (in {})", d.display())).unwrap_or_default();
            debug!("run: {}{dir}", shown(&cmd.get_program().to_string_lossy(), &args));
        }
        self
    }
}

/// A command line as a shell would take it, without the secrets in an address.
fn shown(program: &str, args: &[String]) -> String {
    let quote = |a: &str| {
        if a.is_empty() || a.contains(|c: char| c.is_whitespace() || "'\"$;&|".contains(c)) {
            format!("'{}'", a.replace('\'', r"'\''"))
        } else {
            a.to_string()
        }
    };
    let args = args.iter().map(|a| crate::sites::without_secrets(a));
    std::iter::once(program.to_string()).chain(args).map(|a| quote(&a)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_commands_as_a_shell_takes_them() {
        let args = ["-i", "/rec/My stream.mp4", "-vf", "format=nv12,hwupload", "it's", ""].map(String::from);
        assert_eq!(shown("ffmpeg", &args), r"ffmpeg -i '/rec/My stream.mp4' -vf format=nv12,hwupload 'it'\''s' ''");
        // another site's address without its token: the log is downloaded to attach it to an issue
        let site = ["--json", "--", "https://example.tv/live?token=S3cret&v=1"].map(String::from);
        assert_eq!(shown("streamlink", &site), "streamlink --json -- https://example.tv/live?v=1");
    }

    #[test]
    fn reads_levels() {
        assert_eq!(Level::parse("warn"), Some(Level::Warn));
        assert_eq!(Level::parse("verbose"), None);
        assert!(Level::Error < Level::Debug);
    }

    #[test]
    fn keeps_each_message_on_one_line() {
        assert_eq!(one_line("a\nb\r\nc\u{1b}[31md\te".into()), "a\\nb\\r\\nc\\u{1b}[31md\te");
        assert_eq!(one_line("plain".into()), "plain");
        // what editors take for line breaks too
        assert_eq!(one_line("a\u{2028}b\u{2029}c\u{85}d".into()), "a\\u{2028}b\\u{2029}c\\u{85}d");
        assert_eq!(one_line("Grüße 東京".into()), "Grüße 東京");
    }

    // the log is one for the whole process, so one test writes to it
    #[test]
    fn keeps_what_its_level_wants_and_starts_new_files() {
        let dir = crate::test_path("logs");
        to_folder(&dir).unwrap();
        let before = since(0).1;
        set_level(Level::Warn);
        info!("left out");
        warn!("kept {}", 1);
        set_level(Level::Info);
        // tests running beside this one log too: look at its own lines only
        let (new, _) = since(before);
        let own: Vec<_> = new.iter().filter(|l| ["left out", "kept 1"].contains(&l.text.as_str())).collect();
        assert_eq!(own.iter().map(|l| (l.level, l.text.as_str())).collect::<Vec<_>>(), [(Level::Warn, "kept 1")]);
        assert!(since(own[0].seq).0.iter().all(|l| l.seq > own[0].seq));

        let long = "x".repeat(16 * 1024);
        for _ in 0..12 {
            info!("{long}");
        }
        let names: Vec<_> = files().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["tapedeck.log.2", "tapedeck.log.1", "tapedeck.log"]);
        assert!(std::fs::metadata(dir.join("tapedeck.log.1")).unwrap().len() >= FILE_BYTES);
        assert!(since(0).0.len() <= KEEP_LINES);
        LOG.lock().unwrap().file = None;
    }
}
