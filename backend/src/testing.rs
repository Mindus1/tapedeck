//! What the tests of several modules share: `crate::test_state()`, `crate::seed(…)`, for `lib.rs` has it all in its root.
//! The API's own are in `api::tests`, Twitch's mock in `twitch::tests`.

use crate::{AppState, Recording, St, Urls, channels::Rules, chat_index, db, jobs::Job};
use rusqlite::{Connection, types::FromSql};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::sync::oneshot;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    /// Where the running test's files go. Each test has a thread of its own, so the folder goes once the test is over and
    /// has let go of everything in it, also when it failed.
    static FOLDER: Folder = {
        static TESTS: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("tapedeck-{}-{}", std::process::id(), TESTS.fetch_add(1, Relaxed)));
        // a test run that was killed may have had this process id
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    };
}

/// A path of the running test's own, where nothing is yet. What the test puts there is removed after it.
pub fn test_path(name: &str) -> PathBuf {
    FOLDER.with(|folder| folder.0.join(name))
}

/// A folder of the running test's own, removed after it.
pub fn test_dir(name: &str) -> PathBuf {
    let dir = test_path(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A recorded InnerTube answer from `tests/fixtures/youtube/`.
pub fn youtube_fixture(name: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/youtube").join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The steps SQLite takes for a query.
pub fn plan_of(db: &Connection, sql: &str) -> Vec<String> {
    let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    plan.raw_query().mapped(|r| r.get("detail")).collect::<Result<_, _>>().unwrap()
}

/// A state with an empty in-memory database and a config folder of its own.
pub fn test_state() -> St {
    static STATES: AtomicUsize = AtomicUsize::new(0);
    let config_dir = test_dir(&format!("config{}", STATES.fetch_add(1, Relaxed)));
    // a file, not a folder: a test that reaches `recorder::start` can't launch a real capture
    let not_a_folder = config_dir.join("not-a-folder");
    std::fs::write(&not_a_folder, "").unwrap();
    let db = db::test_db();
    db.execute("INSERT INTO settings(key, value) VALUES ('download_path', ?1)", [not_a_folder.to_string_lossy()]).unwrap();
    let mut state = AppState::new(db, chat_index::open(None), config_dir);
    // which tools this machine has mustn't matter; whoever needs one puts it there (`api::system::tests::running`)
    state.path = state.config_dir.clone().into();
    Arc::new(state)
}

/// A test state and its download path, a folder of the running test's own.
pub fn test_library(name: &str) -> (St, PathBuf) {
    let (s, root) = (test_state(), test_dir(name));
    s.set_setting("download_path", &root.to_string_lossy()).unwrap();
    (s, root)
}

/// A test state whose requests go to the mock server at `base` (see `test_serve`): Twitch's OAuth under `/twitch-id`,
/// Helix under `/helix`, GraphQL under `/gql`, InnerTube under `/youtubei/v1`, Kick and PyPI at its root.
pub fn mock_state(base: &str) -> St {
    let mut s = test_state();
    Arc::get_mut(&mut s).unwrap().urls = Urls {
        twitch_id: format!("{base}/twitch-id"),
        helix: format!("{base}/helix"),
        gql: format!("{base}/gql"),
        youtube: format!("{base}/youtubei/v1"),
        kick: base.to_string(),
        kick_web: base.to_string(),
        kick_chat: base.replacen("http", "ws", 1),
        pypi: base.to_string(),
    };
    s
}

/// Serves `app` on a free local port; its address without a trailing slash.
pub async fn test_serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// A site that hangs up on a request without an answer, unless its address has `there`, which it answers with 404;
/// its address, and the paths it was asked for.
pub async fn hangs_up() -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let read = socket.read(&mut request).await.unwrap_or(0);
            let path = String::from_utf8_lossy(&request[..read]).split(' ').nth(1).unwrap_or_default().to_string();
            let there = path.contains("there");
            seen.lock().unwrap().push(path);
            if there {
                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n").await;
            }
        }
    });
    (base, asked)
}

/// The address of a download that breaks off after a few bytes.
pub async fn breaks_off() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.read(&mut [0; 4096]).await;
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\n#!/bin/sh").await;
        }
    });
    base
}

/// Runs `sql`, one or more statements without parameters.
pub fn seed(s: &St, sql: &str) {
    s.db.lock().unwrap().execute_batch(sql).unwrap();
}

/// Runs one statement with `params`: a path, say, which would need its quotes doubled in `seed`.
pub fn exec(s: &St, sql: &str, params: impl rusqlite::Params) {
    s.db.lock().unwrap().execute(sql, params).unwrap();
}

/// The first column of the row `sql` finds.
pub fn one<T: FromSql>(s: &St, sql: &str) -> T {
    s.db.lock().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The first column of every row `sql` finds, in its order. Several columns are joined in the SQL: `login || ' ' || kind`.
pub fn all<T: FromSql>(s: &St, sql: &str) -> Vec<T> {
    rows(&s.db.lock().unwrap(), sql)
}

/// `all` for a test that has a database without a state.
pub fn rows<T: FromSql>(db: &Connection, sql: &str) -> Vec<T> {
    db.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// A saved recording `id` of `login` that began at `started_at` and whose video is `file`.
pub fn saved(s: &St, id: i64, login: &str, started_at: i64, file: &Path) {
    let row = "INSERT INTO history(id, login, started_at, status, file) VALUES (?1, ?2, ?3, 'done', ?4)";
    exec(s, row, rusqlite::params![id, login, started_at, file.to_string_lossy()]);
}

/// Gives the channel `login` its own `rules`.
pub fn set_rules(s: &St, login: &str, rules: &Rules) {
    crate::channels::save_rules(&s.db.lock().unwrap(), login, rules).unwrap();
}

/// Job 1 of its `kind`, on the recording `history_id`; for another id or an `arg`, `Job { arg, ..job(…) }`.
pub fn job(kind: &str, history_id: i64) -> Job {
    Job { id: 1, kind: kind.into(), history_id, progress: 0, arg: None }
}

/// A capture of `login`'s stream `stream_id` into `dir`, running as history entry `id` since `since`; the receiver hears
/// when it is stopped.
pub fn capturing_into(s: &St, login: &str, id: i64, stream_id: &str, since: i64, dir: PathBuf) -> oneshot::Receiver<()> {
    let (kill, stopped) = oneshot::channel();
    let recording = Recording {
        kill: Some(kill),
        pausing: None,
        login: login.into(),
        history_id: id,
        started_at: since,
        stream_id: stream_id.into(),
        quality: "best".into(),
        display_name: login.into(),
        dir,
    };
    s.recordings.lock().unwrap().insert(id, recording);
    stopped
}

/// A test picture with sound, `secs` long, encoded like a stream (a keyframe every 2 s); `out` are the
/// output options and file, relative to `dir`. Needs ffmpeg.
pub fn test_video(secs: u32, dir: &Path, out: &[&str]) {
    std::fs::create_dir_all(dir).unwrap();
    let made = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s=320x180:r=30:d={secs}")])
        .args(["-f", "lavfi", "-i", &format!("sine=d={secs}"), "-c:v", "libx264", "-g", "60", "-pix_fmt", "yuv420p", "-c:a", "aac"])
        .args(out)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(made.success());
}

/// What ffprobe finds in `file`, one line of comma-separated values per stream, packet or chapter. `args` are the entries,
/// as `-show_entries` takes them (`stream=width,height`), and any options after them.
pub fn ffprobe(file: &Path, args: &[&str]) -> String {
    let mut probe = std::process::Command::new("ffprobe");
    let out = probe.args(["-v", "error", "-of", "csv=p=0", "-show_entries"]).args(args).arg(file).output().unwrap();
    let found = String::from_utf8_lossy(&out.stdout);
    found.lines().map(|line| line.trim().trim_end_matches(',')).collect::<Vec<_>>().join("\n")
}

/// Waits up to a minute for `done`, in tests of what runs in the background.
pub async fn until(done: impl Fn() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), wait).await.expect("timed out");
}
