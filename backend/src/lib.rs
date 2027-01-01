// first, so its macros (error!, warn!, info!, debug!) reach every module after it
#[macro_use]
mod logs;
// second, so its SQL macros (missing!, watched! …) reach every module after it
#[macro_use]
mod db;
mod ai;
mod api;
mod auth;
mod backup;
mod capture;
mod channels;
mod chat;
mod chat_index;
mod cli;
mod cut;
mod finalize;
#[cfg(fuzzing)]
pub mod fuzzing;
mod jobs;
mod library;
mod naming;
mod notify;
mod plan;
mod push;
mod recorder;
mod relayout;
mod services;
mod storage;
#[cfg(test)]
mod testing;
mod transcode;
mod transcribe;

use rusqlite::{Connection, OptionalExtension};
pub use services::{Platform, display_name, kick, sites, twitch, youtube};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Notify, broadcast, oneshot};
use tower::ServiceExt;
use tower_http::{
    compression::{CompressionLayer, Predicate},
    services::{ServeDir, ServeFile},
};

#[cfg(test)]
pub use testing::*;

pub struct Recording {
    /// Taken by whatever stops the capture: a pause leaves the entry, which the capture's task removes once the capture
    /// has ended (Stop removes it at once).
    pub kill: Option<oneshot::Sender<()>>,
    /// While the title has a word the channel's rules pause for: when the capture stops, and that word.
    pub pausing: Option<(i64, String)>,
    pub login: String,
    pub history_id: i64,
    pub started_at: i64,
    pub stream_id: String,
    pub quality: String,
    pub display_name: String,
    /// The recording's folder (see capture.rs).
    pub dir: PathBuf,
}

/// One of the requests `asking` counts; its place is free again when it ends, also when its request was dropped.
pub struct Asking<'a>(&'a Mutex<usize>);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap() -= 1;
    }
}

/// A place among at most `limit` requests that ask or wait at once, or none while all are taken: more are refused, so
/// one that is let in never waits long.
pub fn asking(count: &Mutex<usize>, limit: usize) -> Option<Asking<'_>> {
    let mut taken = count.lock().unwrap();
    (*taken < limit).then(|| {
        *taken += 1;
        Asking(count)
    })
}

pub const SET_SETTING: &str = "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value";

/// A setting, for whoever holds the database already; `AppState::setting` locks it.
pub fn setting_in(db: &Connection, key: &str) -> Option<String> {
    db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

// ponytail: single conn mutex, fine for a handful of rows
pub struct AppState {
    pub db: Mutex<Connection>,
    /// The saved chats, to search them (`chat_index`): a database of its own, so its work never holds `db`.
    pub chat_db: Mutex<Connection>,
    /// One recording's chat is indexed at a time. Never taken while holding `db` or `chat_db`.
    pub chat_indexing: Mutex<()>,
    /// The time saved recordings spent in each category, by history id, as the statistics read it (`api::stats`).
    pub categories: Mutex<HashMap<i64, Vec<(String, i64)>>>,
    pub http: reqwest::Client,
    pub token: tokio::sync::Mutex<Option<(String, Instant)>>,
    /// Held while the Twitch account's token is read and refreshed: its refresh token is good only once.
    pub refreshing: tokio::sync::Mutex<()>,
    /// Running captures by history id.
    pub recordings: Mutex<HashMap<i64, Recording>>,
    /// Where the platforms and PyPI are reached; tests point them at a mock server.
    pub urls: Urls,
    /// What a recording's files are going through right now, keyed by history id. Locked while `db` is held (a clip against
    /// the trash), so never lock `db` while holding this one.
    pub progress: Mutex<HashMap<i64, Progress>>,
    /// How far the running transcode is, keyed by job id.
    pub encoding: Mutex<HashMap<i64, transcode::Encoding>>,
    /// Recordings whose missed parts the user chose not to fetch, see `recorder::unless_skipped`.
    pub skip_fetch: Mutex<HashSet<i64>>,
    /// Recordings whose files are being moved into or out of the trash, or deleted (`storage::hold`).
    pub trashing: Mutex<HashSet<i64>>,
    /// How far emptying the trash is, see `storage::empty`.
    pub emptying: Mutex<storage::Emptying>,
    /// Channels being removed, by login, and how far it is (`storage::remove_channel`).
    pub removing: Mutex<HashMap<String, storage::Removing>>,
    /// Recordings whose join into one file the user stopped.
    pub stop_join: Mutex<HashSet<i64>>,
    /// Held while a recording is joined into one file: one at a time (`finalize::join`).
    pub joining: tokio::sync::Mutex<()>,
    pub skipped: Notify,
    pub wake: Notify,
    /// One poll decides at a time: a channel checked right after it is added (`recorder::check`) runs beside
    /// the regular poll. Never held across an `.await`.
    pub deciding: Mutex<()>,
    /// `(login, stream id)` of the streams the recording limit holds back that Activity was told of, once per stream, and
    /// when each was last held back. One goes once it has been over for as long as a recording waits for its stream.
    pub limited: Mutex<HashMap<(String, String), i64>>,
    /// What changed ("recordings", "history", "schedules", "activity", "settings"), streamed to the UI.
    pub events: broadcast::Sender<&'static str>,
    /// `AUTH_PROXY_HEADER`: a reverse proxy's user header that counts as logged in as admin.
    pub proxy_header: Option<String>,
    /// `ALLOWED_HOSTS`: names the API answers on besides local ones, see `auth::trusted_host`.
    pub allowed_hosts: Vec<String>,
    /// `TRUSTED_PROXIES`: the reverse proxies whose `AUTH_PROXY_HEADER` and `X-Forwarded-For` count.
    pub trusted_proxies: Vec<auth::Net>,
    /// Failed logins in a row and when the last one was, per client (`auth::client`), see `auth::locked`.
    pub login_failures: Mutex<HashMap<std::net::IpAddr, (u32, i64)>>,
    /// Signs what a browser shows for a share link's password it gave (`api/shares.rs`); a new one with each start.
    pub share_key: aws_lc_rs::hmac::Key,
    /// The same for single sign-on, whose failures only stop being logged: they lock nobody out of the password login,
    /// which is the way in while the provider is down.
    pub sso_failures: Mutex<HashMap<std::net::IpAddr, (u32, i64)>>,
    /// Streams EventSub announced before Helix lists them, by login, see `twitch::eventsub::merge_pending`.
    pub pending_live: Mutex<HashMap<String, (twitch::StreamInfo, i64)>>,
    /// `CONFIG_DIR`: the database, downloaded whisper models in `models/`, the log in `logs/`.
    pub config_dir: PathBuf,
    /// Wakes the job workers when a job is queued.
    pub jobs_wake: Notify,
    /// Running jobs' tasks by job id, with their recording's id, so a recording going to the trash can stop them.
    pub job_tasks: Mutex<HashMap<i64, (i64, tokio::task::JoinHandle<()>)>>,
    /// Recent sizes of unsaved recordings' folders, see `AppState::folder_size`.
    pub sizes: Mutex<HashMap<PathBuf, FolderSize>>,
    /// How many channel lookups that viewers can start are asking a platform right now (`asking`).
    pub lookups: Mutex<usize>,
    /// The parts of segments a live playlist lists (`capture::ts_parts`), by file and whether it is closed, with the
    /// size they were read at.
    pub ts_parts: Mutex<capture::PartsCache>,
    pub youtube: youtube::Cache,
    pub kick: kick::Cache,
    pub poll_errors: Mutex<PollErrors>,
    /// `TAPEDECK_IMAGE`: the Docker image, whose tools are updated with it.
    pub in_image: bool,
    /// The image comes from where it was before Tapedeck moved to ferrichrome: release.yml marks the copies it puts there.
    /// What hangs on this can go a few versions after 0.6.0, together with those copies.
    pub old_image: bool,
    /// `PATH`, where `tools` are found; tests have folders of their own.
    pub path: std::ffi::OsString,
    /// The installed tools, empty until something asks; `api::system::refresh` looks again.
    pub tools: tokio::sync::Mutex<Vec<api::system::Tool>>,
    /// Held while pip updates a tool.
    pub updating: tokio::sync::Mutex<()>,
    pub sites: sites::Cache,
    pub extensions: services::extension::Extensions,
}

pub type St = Arc<AppState>;

/// Why the last poll of all channels couldn't check any of a platform's, for Settings and the pages that say what is recorded
/// next. Kick notes its own (`kick::Cache`).
#[derive(Default, Clone, PartialEq)]
pub struct PollErrors {
    pub twitch: Option<String>,
    pub youtube: Option<String>,
}

/// When a folder was last measured and what it held; locked while it is measured.
type FolderSize = Arc<tokio::sync::Mutex<Option<(Instant, u64)>>>;

pub struct Urls {
    /// Twitch's OAuth (`/oauth2/token`, `/oauth2/device`).
    pub twitch_id: String,
    pub helix: String,
    /// Twitch's GraphQL API, for what Helix doesn't have.
    pub gql: String,
    /// InnerTube, the YouTube web player's API.
    pub youtube: String,
    pub kick: String,
    /// Kick's tokens for the realtime socket.
    pub kick_web: String,
    pub kick_chat: String,
    /// The Python package index, asked for newer versions of streamlink and yt-dlp.
    pub pypi: String,
}

impl Default for Urls {
    fn default() -> Self {
        Urls {
            twitch_id: "https://id.twitch.tv".into(),
            helix: "https://api.twitch.tv/helix".into(),
            gql: "https://gql.twitch.tv/gql".into(),
            youtube: "https://www.youtube.com/youtubei/v1".into(),
            kick: kick::SITE.into(),
            kick_web: kick::WEB.into(),
            kick_chat: kick::CHAT.into(),
            pypi: "https://pypi.org".into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    /// What the capture missed, from YouTube's rewind window; while recording too.
    Fetching,
    /// The parts into the MP4 (`processing`).
    Joining,
    /// A clip out of the saved video.
    Clipping,
    /// The saved recording to the archive folder.
    Archiving,
    /// The saved recording to where the current folders and names put it (`relayout`).
    Moving,
    /// The start or end off the saved recording, or the recording in two (`cut`).
    Trimming,
    /// A past stream's VOD, as a recording of its own (`finalize::download_vod`).
    Downloading,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Progress {
    pub step: Step,
    pub percent: u8,
    /// How fast a copy to another disk goes, on average so far; only the job list tells it.
    #[serde(skip)]
    pub bytes_per_sec: Option<u64>,
}

impl AppState {
    /// A state with nothing running yet and nothing of the environment but `PATH`, as tests take it.
    fn new(db: Connection, chat_db: Connection, config_dir: PathBuf) -> Self {
        AppState {
            db: Mutex::new(db),
            chat_db: Mutex::new(chat_db),
            chat_indexing: Mutex::new(()),
            categories: Default::default(),
            http: http_client(),
            token: Default::default(),
            refreshing: Default::default(),
            recordings: Default::default(),
            urls: Urls::default(),
            progress: Default::default(),
            encoding: Default::default(),
            skip_fetch: Default::default(),
            trashing: Default::default(),
            emptying: Default::default(),
            removing: Default::default(),
            stop_join: Default::default(),
            joining: Default::default(),
            skipped: Notify::new(),
            wake: Notify::new(),
            deciding: Mutex::new(()),
            limited: Default::default(),
            events: broadcast::channel(64).0,
            proxy_header: None,
            allowed_hosts: Vec::new(),
            trusted_proxies: Vec::new(),
            login_failures: Default::default(),
            share_key: aws_lc_rs::hmac::Key::generate(aws_lc_rs::hmac::HMAC_SHA256, &aws_lc_rs::rand::SystemRandom::new())
                .expect("no randomness"),
            sso_failures: Default::default(),
            pending_live: Default::default(),
            config_dir,
            jobs_wake: Notify::new(),
            job_tasks: Default::default(),
            sizes: Default::default(),
            lookups: Default::default(),
            ts_parts: Default::default(),
            youtube: Default::default(),
            kick: Default::default(),
            poll_errors: Default::default(),
            in_image: false,
            old_image: false,
            path: std::env::var_os("PATH").unwrap_or_default(),
            tools: Default::default(),
            updating: Default::default(),
            sites: Default::default(),
            extensions: Default::default(),
        }
    }

    /// Records how far `step` is for a recording; the UI hears of it every few percent, since each event
    /// makes every open page fetch its lists again.
    pub fn set_progress(&self, id: i64, step: Step, percent: u8) {
        self.note_progress(id, Progress { step, percent, bytes_per_sec: None });
    }

    /// `set_progress` for files being copied since `began`, with how fast that goes.
    pub fn set_copied(&self, id: i64, step: Step, done: u64, total: u64, began: Instant) {
        let percent = (done * 100 / total.max(1)) as u8;
        let bytes_per_sec = Some((done as f64 / began.elapsed().as_secs_f64()) as u64);
        self.note_progress(id, Progress { step, percent, bytes_per_sec });
    }

    fn note_progress(&self, id: i64, now: Progress) {
        let before = self.progress.lock().unwrap().insert(id, now);
        if worth_telling(before, now.step, now.percent) {
            self.changed("history");
        }
    }

    /// Starts `step` for a recording unless its files are busy (a clip being cut, a move to the archive folder), so that
    /// no two steps touch them at once, nor the end of one passes for the other's.
    pub fn begin_progress(&self, id: i64, step: Step) -> bool {
        let mut progress = self.progress.lock().unwrap();
        if progress.contains_key(&id) {
            return false;
        }
        progress.insert(id, Progress { step, percent: 0, bytes_per_sec: None });
        drop(progress);
        self.changed("history");
        true
    }

    /// The size of a recording's folder of parts so far. Every open page asks for it on each change, and walking
    /// thousands of segments on a network share takes seconds, so the walk runs off the async threads and its
    /// result is reused for a while.
    pub async fn folder_size(&self, dir: &Path) -> u64 {
        // ponytail: a fixed 15 s cache; sizes shown lag by that much
        let fresh = |size: &Option<(Instant, u64)>| size.filter(|(at, _)| at.elapsed() < Duration::from_secs(15));
        let size = {
            let mut sizes = self.sizes.lock().unwrap();
            sizes.retain(|_, size| size.try_lock().map_or(true, |size| fresh(&size).is_some()));
            sizes.entry(dir.to_path_buf()).or_default().clone()
        };
        // a page asks for it in several requests at once: one walks, the others wait for what it finds
        let mut size = size.lock().await;
        if let Some((_, bytes)) = fresh(&size) {
            return bytes;
        }
        let dir = dir.to_path_buf();
        let bytes = tokio::task::spawn_blocking(move || capture::folder_size(&dir)).await.unwrap_or(0);
        *size = Some((Instant::now(), bytes));
        bytes
    }

    pub fn end_progress(&self, id: i64, step: Step) {
        let mut progress = self.progress.lock().unwrap();
        if progress.get(&id).is_some_and(|p| p.step == step) {
            progress.remove(&id);
            drop(progress);
            self.changed("history");
        }
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        setting_in(&self.db.lock().unwrap(), key)
    }

    fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<usize> {
        self.db.lock().unwrap().execute(SET_SETTING, [key, value])
    }

    /// Saves all of these settings, or none when one can't be saved.
    fn set_settings(&self, rows: &[(impl AsRef<str>, String)]) -> rusqlite::Result<()> {
        let db = self.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        for (key, value) in rows {
            tx.execute(SET_SETTING, [key.as_ref(), value])?;
        }
        tx.commit()
    }

    /// Kills the recordings of `login` that are running. The recorder task still remuxes the files.
    fn kill(&self, login: &str) {
        self.kill_unwanted(login, |_| false);
    }

    /// `kill`, but for the captures whose stream (its id) is still `wanted`: a YouTube channel can have two.
    fn kill_unwanted(&self, login: &str, wanted: impl Fn(&str) -> bool) {
        let unwanted = |_: &i64, r: &mut Recording| r.login == login && !wanted(&r.stream_id);
        for kill in self.recordings.lock().unwrap().extract_if(unwanted).filter_map(|(_, r)| r.kill) {
            let _ = kill.send(());
        }
    }

    pub fn changed(&self, what: &'static str) {
        let _ = self.events.send(what); // no UI open: nobody to tell
    }

    /// An entry in the activity log. Must not be called while holding the db lock.
    pub fn activity(self: &Arc<Self>, kind: &str, login: &str, history_id: Option<i64>, text: String) {
        let res = self.db.lock().unwrap().execute(
            "INSERT INTO activity(at, kind, login, history_id, text) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![now(), kind, login, history_id, text],
        );
        if let Err(e) = res {
            error!("activity: {e}");
        }
        self.changed("activity");
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(push::notify(self.clone(), kind.into(), login.into(), history_id));
        let targets = notify::targets(self.setting("notify_targets"));
        if !targets.is_empty() {
            rt.spawn(notify::notify(self.http.clone(), targets, kind.into(), login.into(), text));
        }
    }
}

/// What every answer gets: how long it may be cached (pages are checked with the server on every load, so an update
/// reaches the browser at once; Next's hashed scripts never change under their names, but one that isn't there yet,
/// asked for in the middle of an update, will be), the security headers, and for a page the policy that lets only its
/// own inline scripts run.
async fn response_headers(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::http::{HeaderValue, StatusCode, header};
    let hashed = req.uri().path().starts_with("/_next/static/");
    let res = next.run(req).await;
    let (mut parts, body) = res.into_parts();
    let failed = parts.status.is_client_error() || parts.status.is_server_error();
    let cache = if hashed && !failed { "public, max-age=31536000, immutable" } else { "no-cache" };
    parts.headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static(cache));
    parts.headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    parts.headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // play links and recording ids stay off the emote CDNs' logs
    parts.headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    let page = parts.headers.get(header::CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"text/html"));
    // a 304's headers replace the cached page's, and its empty body has no scripts to allow
    if !page || parts.status == StatusCode::NOT_MODIFIED {
        return axum::response::Response::from_parts(parts, body);
    }
    // the page for an address that doesn't exist: asked for again with these, it would come without its body
    if failed {
        parts.headers.remove(header::ETAG);
        parts.headers.remove(header::LAST_MODIFIED);
    }
    // ponytail: hashed on every load (a few KB); a map built at startup if pages ever get big
    let Ok(html) = axum::body::to_bytes(body, 16 << 20).await else {
        return axum::response::IntoResponse::into_response(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if let Ok(policy) = HeaderValue::from_str(&page_policy(&html)) {
        parts.headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    axum::response::Response::from_parts(parts, axum::body::Body::from(html))
}

/// Gzips text for whoever takes it: the scripts and a large Library's lists are megabytes otherwise, which a phone away from
/// home waits for. Only these types: a gzipped video has neither a length nor ranges to seek in, pictures and fonts are
/// compressed as they are, and the event stream has to go out as it is written.
fn gzip() -> CompressionLayer<impl Predicate> {
    use axum::http::{Extensions, HeaderMap, StatusCode, Version, header::CONTENT_TYPE};
    const TEXT: [&str; 7] =
        ["application/json", "application/vnd.apple.mpegurl", "text/css", "text/html", "text/javascript", "text/plain", "text/vtt"];
    let text = |_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions| {
        let kind = headers.get(CONTENT_TYPE).and_then(|kind| kind.to_str().ok()?.split(';').next());
        kind.is_some_and(|kind| TEXT.contains(&kind))
    };
    CompressionLayer::new().compress_when(text)
}

/// The Content-Security-Policy of a page: its inline scripts by their hashes (the static export writes them; a
/// nonce would need a server rendering each page), pictures and emotes from anywhere over HTTPS, the emote services'
/// APIs the chat replay asks, video and hls.js's worker from blobs.
fn page_policy(html: &[u8]) -> String {
    use aws_lc_rs::digest::{SHA256, digest};
    use base64::{Engine, engine::general_purpose::STANDARD};
    let hashes: String = inline_scripts(&String::from_utf8_lossy(html))
        .iter()
        .map(|s| format!(" 'sha256-{}'", STANDARD.encode(digest(&SHA256, s.as_bytes()))))
        .collect();
    format!(
        "default-src 'self'; script-src 'self'{hashes}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; \
         media-src 'self' blob:; worker-src 'self' blob:; connect-src 'self' https://7tv.io https://api.betterttv.net \
         https://api.frankerfacez.com; frame-ancestors 'none'; object-src 'none'; base-uri 'self'; form-action 'self'"
    )
}

/// The contents of a page's `<script>` elements without a `src`.
fn inline_scripts(html: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        let Some((tag, after)) = rest[start..].split_once('>') else { break };
        let Some((script, next)) = after.split_once("</script>") else { break };
        if !tag.contains(" src=") {
            found.push(script);
        }
        rest = next;
    }
    found
}

/// The UI's pages besides `/`: the static export writes each as `<page>.html`, which the file server alone serves only
/// under that name.
const PAGES: [&str; 13] = [
    "activity",
    "calendar",
    "channel",
    "channels",
    "library",
    "library/moments",
    "library/stats",
    "link",
    "login",
    "settings",
    "share",
    "shares",
    "watch",
];

/// Next's client asks for a page's prefetch data as `<page>/__next.<page>.__PAGE__.txt`; the static
/// export writes it under that name on Linux but to `<page>/__next.<page>/__PAGE__.txt` on Windows, where a page below
/// another (`library.stats`) is a folder in a folder.
fn prefetch_path(path: &str) -> Option<String> {
    let (dir, file) = path.rsplit_once('/')?;
    let (segment, rest) = file.strip_prefix("__next.")?.split_once(".__")?;
    Some(format!("{dir}/__next.{}/__{rest}", segment.replace('.', "/")))
}

/// Whether `path`, joined to a folder, is a file in it. On Windows `\\host\share` or `C:\x` replaces the folder, and asking for
/// it has the server connect to a host the request names.
fn stays_inside(path: &str) -> bool {
    Path::new(path).components().all(|part| matches!(part, std::path::Component::Normal(_)))
}

/// Whether a progress change is worth an event: a new step, or 5 more percent.
fn worth_telling(before: Option<Progress>, step: Step, percent: u8) -> bool {
    before.is_none_or(|p| p.step != step || p.percent / 5 != percent / 5)
}

/// Cloud metadata services, which hand out the host's credentials: 169.254.169.254 (AWS, GCP, Azure, OpenStack),
/// 169.254.170.2 (ECS tasks), fd00:ec2::254 (AWS over IPv6). An address an admin enters is refused when it names one or
/// its host resolves to one, so a way into the admin role is no easy way to the cloud account. Not airtight for what
/// streamlink and yt-dlp fetch: they follow redirects and resolve the name again themselves (though no response body
/// comes back from them). The rest of link-local stays: rootless Podman's host is 169.254.1.2.
pub const METADATA_REFUSED: &str = "Cloud metadata addresses aren't allowed";

fn metadata_address(ip: std::net::IpAddr) -> bool {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    const METADATA: [IpAddr; 3] = [
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 170, 2)),
        IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)),
    ];
    METADATA.contains(&ip.to_canonical())
}

/// Whether `url` names a metadata service by its address; a name that resolves to one is refused when connecting.
pub fn metadata_url(url: &str) -> bool {
    let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_string()));
    host.and_then(|h| h.parse().ok()).is_some_and(metadata_address)
}

/// DNS for the shared client, without the metadata services' addresses.
struct NoMetadata;

impl reqwest::dns::Resolve for NoMetadata {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| !metadata_address(a.ip())).collect();
            if found.is_empty() {
                return Err(format!("{} has no address but a cloud metadata service's", name.as_str()).into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Keeps a client away from the metadata services: no name resolves to one, and no redirect leads to one. The resolver
/// never sees an address in a URL, so a redirect to one is checked on its own.
pub fn no_metadata(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if metadata_url(attempt.url().as_str()) {
            attempt.error(METADATA_REFUSED)
        } else if attempt.previous().len() >= 10 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    });
    builder.dns_resolver(Arc::new(NoMetadata)).redirect(redirects)
}

/// The client for every request Tapedeck makes. Every request ends:
/// one that never got an answer held up the poll, and with it every platform. A download that takes longer sets its
/// own timeout.
fn http_client() -> reqwest::Client {
    no_metadata(reqwest::Client::builder())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("an HTTP client")
}

/// Why a request failed, without its URL. reqwest's own text is "error sending request"; the reason is at the end of its chain.
pub fn cause(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut reason: &dyn std::error::Error = &e;
    while let Some(inner) = reason.source() {
        reason = inner;
    }
    reason.to_string()
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

/// A time as platforms and HLS playlists write it, with its offset: `2026-11-02T21:28:33Z`.
pub fn rfc3339(text: &str) -> Option<jiff::Timestamp> {
    text.parse().ok()
}

/// A moment (seconds since the epoch) on this server's clock (`TZ`).
pub fn local(secs: i64) -> jiff::ZonedDateTime {
    jiff::Timestamp::from_second(secs).unwrap_or_default().to_zoned_datetime(jiff::tz::TimeZone::system())
}

/// Opens the database for its owner alone, also one an earlier version left readable by everyone: it holds every token,
/// session and password hash. SQLite gives the journal the database's mode.
fn open_db(file: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(file)?;
    only_ours(file);
    Ok(db)
}

fn only_ours(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)) {
            warn!("{} may be readable by other users of this machine: {e}", file.display());
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// The whole program: the server, or one command of the CLI (`main.rs` only calls it).
#[tokio::main]
pub async fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        if let Err(e) = cli::run(&args).await {
            eprintln!("{}", e.trim_end());
            std::process::exit(1);
        }
        return;
    }
    let env = |k: &str, default: &str| std::env::var(k).unwrap_or_else(|_| default.into());

    let config_dir = PathBuf::from(env("CONFIG_DIR", "."));
    std::fs::create_dir_all(&config_dir).expect("cannot create CONFIG_DIR");
    if let Err(e) = logs::to_folder(&config_dir.join("logs")) {
        warn!("no log file in {}: {e}", config_dir.join("logs").display());
    }
    let db = open_db(&config_dir.join("tapedeck.db")).expect("cannot open database");
    // A commit is the journal's removal, and the default (FULL) doesn't wait until the folder has that on the disk: a power
    // cut could undo the commit, but not the rename of a video that followed it (`cut::finish`).
    db.execute_batch("PRAGMA synchronous = EXTRA").expect("cannot set up the database");
    if db::is_newer(&db).expect("cannot read the database") {
        error!(
            "a newer version of Tapedeck has changed the database: install that one again, or put back a copy from before, such as {}",
            db::BEFORE_UPDATE
        );
        std::process::exit(1);
    }
    if let Err(e) = db::copy_before_update(&db, &config_dir) {
        warn!("the database couldn't be copied before this version changes it: {e}");
    }
    db::migrate(&db).expect("cannot create or migrate schema");
    services::load_links(&db).expect("cannot read which service is whose");
    db.execute(
        "INSERT OR IGNORE INTO settings(key, value) VALUES ('poll_interval_secs', '60'), ('download_path', ?1)",
        [env("RECORDINGS_DIR", "recordings")],
    )
    .expect("cannot seed settings");

    let chat_db = chat_index::open(Some(&config_dir.join(chat_index::FILE)));
    let state: St = Arc::new(AppState {
        proxy_header: std::env::var("AUTH_PROXY_HEADER").ok().filter(|h| !h.is_empty()),
        allowed_hosts: auth::allowed_hosts(&std::env::var("ALLOWED_HOSTS").unwrap_or_default()),
        trusted_proxies: auth::trusted_proxies(&std::env::var("TRUSTED_PROXIES").unwrap_or_default()),
        in_image: std::env::var_os("TAPEDECK_IMAGE").is_some(),
        old_image: std::env::var_os("TAPEDECK_IMAGE").is_some_and(|image| image == "old-address"),
        ..AppState::new(db, chat_db, config_dir)
    });
    if let Some(level) = state.setting("log_level").as_deref().and_then(logs::Level::parse) {
        logs::set_level(level);
    }
    if state.proxy_header.is_some() && state.trusted_proxies.is_empty() {
        warn!("AUTH_PROXY_HEADER counts from every address: set TRUSTED_PROXIES to the proxy's");
    }

    services::extension::load(&state);
    services::extension::tell_missing(&state);

    // Collect leftovers before the poller can insert new 'recording' rows.
    let leftovers = finalize::leftovers(&state);
    tokio::spawn(finalize::recover(state.clone(), leftovers));
    tokio::spawn(recorder::poll_loop(state.clone()));
    tokio::spawn(chat::chat_loop(state.clone()));
    tokio::spawn(youtube::chat::chat_loop(state.clone()));
    tokio::spawn(kick::chat_loop(state.clone()));
    tokio::spawn(services::extension::chat_loop(state.clone()));
    tokio::spawn(twitch::eventsub::eventsub_loop(state.clone()));
    jobs::recover(&state);
    tokio::spawn(storage::maintenance_loop(state.clone()));
    // chats saved before there was an index, or while it was off
    tokio::task::spawn_blocking({
        let s = state.clone();
        move || chat_index::sweep(&s)
    });
    tokio::spawn(channels::schedule_loop(state.clone()));
    tokio::spawn({
        let s = state.clone();
        async move { api::system::tools(&s).await }
    });
    for lane in [jobs::Lane::Heavy, jobs::Lane::Network, jobs::Lane::Network, jobs::Lane::Night, jobs::Lane::Download] {
        tokio::spawn(jobs::worker(state.clone(), lane));
    }

    let web = PathBuf::from(env("WEB_DIR", "../web/out"));
    let app = api::guarded(&state).route("/metrics", axum::routing::get(api::system::metrics)).merge(ui(&state, &web));
    let app = app.with_state(state).layer(axum::middleware::from_fn(response_headers)).layer(gzip());

    let bind = env("BIND", "127.0.0.1:8080");
    let listener = tokio::net::TcpListener::bind(&bind).await.expect("cannot bind");
    info!("Tapedeck {} listening on http://{bind}", env!("CARGO_PKG_VERSION"));
    serve(listener, app, Duration::from_secs(30)).await;
}

/// The web UI: its pages, for whoever is logged in, and the files they load.
fn ui(s: &St, web: &Path) -> axum::Router<St> {
    let mut ui = axum::Router::new();
    for page in PAGES {
        ui = ui.route_service(&format!("/{page}"), ServeFile::new(web.join(format!("{page}.html"))));
    }
    let root = web.to_path_buf();
    let files = ServeDir::new(web).not_found_service(ServeFile::new(web.join("404.html")));
    let files = files.map_request(move |mut req: axum::extract::Request| {
        let file = req.uri().path().trim_start_matches('/');
        let missing = stays_inside(file) && !root.join(file).exists();
        if let Some(path) = prefetch_path(req.uri().path()).filter(|_| missing) {
            let uri = match req.uri().query() {
                Some(q) => format!("{path}?{q}"),
                None => path,
            };
            if let Ok(uri) = uri.parse() {
                *req.uri_mut() = uri;
            }
        }
        req
    });
    ui = ui.fallback_service(files).layer(axum::middleware::from_fn_with_state(s.clone(), auth::guard_pages));
    // what people make of a share link's address; the browser keeps its token, which is in the fragment
    for path in ["/share/", "/share.html"] {
        ui = ui.route(path, axum::routing::get(|| async { axum::response::Redirect::permanent("/share") }));
    }
    ui
}

/// How many connections are open at once; the next ones wait. Each takes a file descriptor or two, of which a process often has
/// 1024, and a capture that gets none can't start: whoever reaches the port could otherwise stop the recording.
const MAX_CONNECTIONS: usize = if cfg!(test) { 4 } else { 256 };

/// Serves `app` over HTTP/1.1, with the client's address (`ConnectInfo`), which failed logins are counted by. A
/// connection that hasn't sent a whole request's headers within `idle` is closed: one that sends them slowly
/// (slowloris), and one kept open between requests. A response that takes long (the event stream, a video) has no
/// limit. `axum::serve` has neither; and since browsers speak HTTP/2 only over TLS, which a reverse proxy does, it
/// isn't offered.
async fn serve(listener: tokio::net::TcpListener, app: axum::Router, idle: Duration) {
    use hyper_util::rt::{TokioIo, TokioTimer};
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        let slot = slots.clone().acquire_owned().await;
        let (socket, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            // e.g. out of file descriptors: others may close meanwhile
            Err(e) => {
                warn!("Can't accept a connection: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let app = app.clone().map_request(move |mut req: hyper::Request<hyper::body::Incoming>| {
            req.extensions_mut().insert(axum::extract::ConnectInfo(from));
            req.map(axum::body::Body::new)
        });
        tokio::spawn(async move {
            let _slot = slot;
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(idle)
                .serve_connection(TokioIo::new(socket), hyper_util::service::TowerToHyperService::new(app));
            if let Err(e) = connection.await {
                debug!("Connection from {from}: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Platform, Step, display_name, prefetch_path, stays_inside, test_path, test_serve, test_state};

    #[tokio::test]
    async fn folder_sizes_are_reused_for_a_while() {
        let s = test_state();
        let dir = test_path("sized");
        std::fs::create_dir_all(dir.join("p1")).unwrap();
        std::fs::write(dir.join("p1/0.ts"), [0; 10]).unwrap();
        assert_eq!(s.folder_size(&dir).await, 10);
        std::fs::write(dir.join("p1/1.ts"), [0; 10]).unwrap();
        assert_eq!(s.folder_size(&dir).await, 10);
        s.sizes.lock().unwrap().clear();
        assert_eq!(s.folder_size(&dir).await, 20);

        // while one request measures it, another waits for that; other folders don't
        let measured = s.sizes.lock().unwrap()[&dir].clone();
        let mut measuring = measured.lock().await;
        *measuring = None;
        let mut second = Box::pin(s.folder_size(&dir));
        assert!(tokio::time::timeout(std::time::Duration::from_millis(50), &mut second).await.is_err());
        assert_eq!(s.folder_size(&dir.join("p1")).await, 20);
        *measuring = Some((std::time::Instant::now(), 30));
        drop(measuring);
        assert_eq!(second.await, 30);
    }

    #[tokio::test]
    async fn keeps_away_from_cloud_metadata_services() {
        assert!(super::metadata_url("http://169.254.169.254/latest/meta-data/"));
        assert!(super::metadata_url("http://[fd00:ec2::254]/"));
        assert!(super::metadata_url("http://[::ffff:169.254.169.254]/"));
        assert!(!super::metadata_url("http://169.254.1.2:11434/")); // rootless Podman's host
        assert!(!super::metadata_url("http://192.168.1.5/") && !super::metadata_url("https://ntfy.sh/x"));
        // names still resolve (one pointing at a metadata service needs DNS a test can't count on)
        let resolver = super::NoMetadata;
        let found = reqwest::dns::Resolve::resolve(&resolver, "localhost".parse().unwrap()).await.unwrap();
        assert!(found.count() > 0);
        // a redirect there isn't followed
        let to_metadata = axum::Router::new()
            .route("/", axum::routing::post(|| async { axum::response::Redirect::temporary("http://169.254.169.254/latest/meta-data/") }));
        let url = super::test_serve(to_metadata).await;
        let refused = super::http_client().post(&url).send().await.unwrap_err();
        assert!(refused.is_redirect() && format!("{refused:?}").contains(super::METADATA_REFUSED), "{refused:?}");
    }

    #[test]
    fn asks_the_disk_only_for_what_is_in_the_folder_it_serves() {
        // as a request can have it: neither the parser nor `Uri::path` changes a backslash
        assert_eq!("/\\\\host\\share\\x".parse::<axum::http::Uri>().unwrap().path(), "/\\\\host\\share\\x");
        for inside in ["", "index.html", "_next/static/chunks/a.js", "channel/__next.channel.__PAGE__.txt", "a//b"] {
            assert!(stays_inside(inside), "{inside}");
        }
        for outside in ["../x", "a/../../x"] {
            assert!(!stays_inside(outside), "{outside}");
        }
        #[cfg(windows)]
        for outside in [r"\\host\share\x", r"\\?\UNC\host\share", r"\??\UNC\host\share", r"\x", r"C:\x", "C:/x", "C:x", r"a\..\..\x"] {
            assert!(!stays_inside(outside), "{outside}");
        }
    }

    #[tokio::test]
    async fn closes_idle_and_unfinished_connections_but_not_long_answers() {
        use axum::routing::get;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_stream::StreamExt;
        let app =
            axum::Router::new()
                .route(
                    "/",
                    get(|axum::extract::ConnectInfo(from): axum::extract::ConnectInfo<std::net::SocketAddr>| async move {
                        from.ip().to_string()
                    }),
                )
                // like /api/events: a chunk now and then, for longer than the timeout
                .route(
                    "/events",
                    get(|| async {
                        let ticks = tokio_stream::wrappers::IntervalStream::new(tokio::time::interval(Duration::from_millis(100)));
                        axum::body::Body::from_stream(ticks.take(6).map(|_| Ok::<_, std::convert::Infallible>("tick\n")))
                    }),
                );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(super::serve(listener, app, Duration::from_millis(300)));
        let until_closed = async |socket: &mut tokio::net::TcpStream| {
            let mut all = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut all)).await;
            assert!(read.is_ok(), "still open");
            String::from_utf8_lossy(&all).into_owned()
        };

        let mut slow = tokio::net::TcpStream::connect(address).await.unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
        assert!(!until_closed(&mut slow).await.contains("200 OK"));

        let mut kept = tokio::net::TcpStream::connect(address).await.unwrap();
        kept.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let answer = until_closed(&mut kept).await;
        assert!(answer.starts_with("HTTP/1.1 200 OK") && answer.ends_with("127.0.0.1"), "{answer}");

        let mut events = tokio::net::TcpStream::connect(address).await.unwrap();
        events.write_all(b"GET /events HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        assert_eq!(until_closed(&mut events).await.matches("tick").count(), 6);
    }

    #[tokio::test]
    async fn one_connection_too_many_waits_for_another_to_end() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "there" }));
        tokio::spawn(super::serve(listener, app, Duration::from_secs(60)));
        let mut held = Vec::new();
        for _ in 0..super::MAX_CONNECTIONS {
            held.push(tokio::net::TcpStream::connect(address).await.unwrap());
        }
        let mut last = tokio::net::TcpStream::connect(address).await.unwrap();
        last.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        assert!(tokio::time::timeout(Duration::from_millis(300), last.read_to_string(&mut answer)).await.is_err(), "{answer}");
        held.pop();
        tokio::time::timeout(Duration::from_secs(5), last.read_to_string(&mut answer)).await.unwrap().unwrap();
        assert!(answer.ends_with("there"), "{answer}");
    }

    #[test]
    fn serves_every_page() {
        fn pages(dir: &std::path::Path, route: &str, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
                let name = entry.file_name().into_string().unwrap();
                if entry.path().is_dir() && !name.starts_with('_') {
                    let route = if route.is_empty() { name } else { format!("{route}/{name}") };
                    if entry.path().join("page.tsx").exists() {
                        found.push(route.clone());
                    }
                    pages(&entry.path(), &route, found);
                }
            }
        }
        let mut found = Vec::new();
        pages(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/app"), "", &mut found);
        found.sort();
        assert_eq!(found, super::PAGES);
    }

    /// The app's frame is in every page's HTML: whoever isn't logged in gets the login page instead.
    #[tokio::test]
    async fn pages_need_a_login_once_there_is_one() {
        use axum::http::{Request, StatusCode, header};
        use tower::ServiceExt;
        let web = crate::test_dir("ui");
        for file in ["index.html", "library.html", "login.html", "share.html", "404.html", "sw.js"] {
            std::fs::write(web.join(file), file).unwrap();
        }
        let s = test_state();
        let app = super::ui(&s, &web).with_state(s.clone());
        let ask = async |path: &str, session: &str| {
            let request = Request::get(path).header(header::COOKIE, format!("session={session}"));
            let res = app.clone().oneshot(request.body(axum::body::Body::empty()).unwrap()).await.unwrap();
            let to = res.headers().get(header::LOCATION).map(|to| to.to_str().unwrap().to_string());
            (res.status(), to.unwrap_or_default())
        };
        let shown = (StatusCode::OK, String::new());
        assert_eq!(ask("/", "").await, shown);
        assert_eq!(ask("/library?q=a", "").await, shown);

        s.set_setting("admin_password", "x").unwrap();
        for (path, next) in [
            ("/", "%2F"),
            ("/library?q=a%26b", "%2Flibrary%3Fq%3Da%2526b"),
            ("/library.html", "%2Flibrary.html"),
            ("/nowhere", "%2Fnowhere"),
        ] {
            assert_eq!(ask(path, "").await, (StatusCode::SEE_OTHER, format!("/login?next={next}")), "{path}");
        }
        for path in ["/login", "/login.html", "/share", "/sw.js"] {
            assert_eq!(ask(path, "").await, shown, "{path}");
        }
        for path in ["/share/", "/share.html"] {
            assert_eq!(ask(path, "").await, (StatusCode::PERMANENT_REDIRECT, "/share".into()), "{path}");
        }
        let session = crate::auth::cli_session(&s.db.lock().unwrap()).unwrap();
        assert_eq!(ask("/", &session).await, shown);
        assert_eq!(ask("/nowhere", &session).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn pages_are_revalidated_and_hashed_scripts_kept() {
        use axum::{http::header::CACHE_CONTROL, routing::get};
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route("/watch", get(|| async { "page" }))
            .route("/_next/static/chunks/a.js", get(|| async { "script" }))
            .route("/_next/static/chunks/gone.js", get(|| async { axum::http::StatusCode::NOT_FOUND }))
            .route("/own", get(|| async { ([(CACHE_CONTROL, "max-age=5")], "") }))
            .layer(axum::middleware::from_fn(super::response_headers));
        let header = |path: &'static str| {
            let app = app.clone();
            async move {
                let res = app.oneshot(axum::http::Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
                res.headers()[CACHE_CONTROL].to_str().unwrap().to_string()
            }
        };
        assert_eq!(header("/watch").await, "no-cache");
        assert_eq!(header("/_next/static/chunks/a.js").await, "public, max-age=31536000, immutable");
        assert_eq!(header("/_next/static/chunks/gone.js").await, "no-cache");
        assert_eq!(header("/own").await, "max-age=5");
    }

    #[tokio::test]
    async fn gzips_text_and_nothing_else() {
        use axum::http::{Method, StatusCode, header};
        use axum::{Json, routing::get};
        use tower::ServiceExt;
        let (dir, text) = (crate::test_dir("gzipped"), "let answer = 42;\n".repeat(200));
        for name in ["a.js", "a.css", "a.html", "a.mp4", "a.woff2", "a.jpg"] {
            std::fs::write(dir.join(name), &text).unwrap();
        }
        let app = axum::Router::new()
            .route("/api/list", get(|| async { Json(vec!["the same again"; 200]) }))
            .route("/live.m3u8", get(|| async { ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], "#EXTM3U\n".repeat(200)) }))
            .route("/events", get(|| async { ([(header::CONTENT_TYPE, "text/event-stream")], "data: x\n\n".repeat(200)) }))
            .route("/packed", get(|| async { ([(header::CONTENT_TYPE, "text/css"), (header::CONTENT_ENCODING, "br")], "packed") }))
            .fallback_service(super::ServeDir::new(&dir))
            .layer(axum::middleware::from_fn(super::response_headers))
            .layer(super::gzip());
        let ask = async |method: Method, path: &str, more: &[&(header::HeaderName, &str)]| {
            let mut request = axum::http::Request::builder().method(method).uri(path);
            for (name, value) in more {
                request = request.header(name, *value);
            }
            let res = app.clone().oneshot(request.body(axum::body::Body::empty()).unwrap()).await.unwrap();
            let (parts, body) = res.into_parts();
            (parts.status, parts.headers, axum::body::to_bytes(body, usize::MAX).await.unwrap())
        };
        // as Chrome and Firefox ask for a script, a list or a download
        let takes = (header::ACCEPT_ENCODING, "gzip, deflate, br, zstd");
        for path in ["/a.js", "/a.css", "/a.html", "/api/list", "/live.m3u8"] {
            let (status, headers, body) = ask(Method::GET, path, &[&takes]).await;
            assert_eq!((status, &headers[header::CONTENT_ENCODING]), (StatusCode::OK, &"gzip".parse().unwrap()), "{path}");
            assert!(body.starts_with(&[0x1f, 0x8b]) && body.len() < 400, "{path}: {}", body.len());
            // the length and ranges are those of the plain one, and a cache keeps the two apart
            assert!(!headers.contains_key(header::CONTENT_LENGTH) && !headers.contains_key(header::ACCEPT_RANGES), "{path}");
            assert_eq!(headers[header::VARY], "accept-encoding", "{path}");
            let (_, plain, body) = ask(Method::GET, path, &[]).await;
            assert!(!plain.contains_key(header::CONTENT_ENCODING) && body.len() > 1000, "{path}");
            // what a HEAD says is what a GET would send
            let (_, head, _) = ask(Method::HEAD, path, &[&takes]).await;
            assert_eq!(head.get(header::CONTENT_ENCODING), headers.get(header::CONTENT_ENCODING), "{path}");
            assert!(!head.contains_key(header::CONTENT_LENGTH), "{path}");
        }
        for path in ["/a.mp4", "/a.woff2", "/a.jpg", "/events", "/packed"] {
            let (_, headers, body) = ask(Method::GET, path, &[&takes]).await;
            assert!(headers.get(header::CONTENT_ENCODING).is_none_or(|encoding| encoding == "br"), "{path}");
            assert!(!body.starts_with(&[0x1f, 0x8b]), "{path}");
        }
        assert_eq!(ask(Method::HEAD, "/a.mp4", &[&takes]).await.1[header::CONTENT_LENGTH], "3400");

        // as Chrome asks for a video
        let media = (header::ACCEPT_ENCODING, "identity;q=1, *;q=0");
        assert_eq!(ask(Method::GET, "/a.mp4", &[&media]).await.0, StatusCode::OK);

        // a piece of a file is a piece of the plain one
        for path in ["/a.js", "/a.mp4"] {
            let (status, headers, body) = ask(Method::GET, path, &[&takes, &(header::RANGE, "bytes=4-9")]).await;
            assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &b"answer"[..]), "{path}");
            assert_eq!(
                (&headers[header::CONTENT_RANGE], &headers[header::CONTENT_LENGTH]),
                (&"bytes 4-9/3400".parse().unwrap(), &"6".parse().unwrap())
            );
        }
        // and one the browser still has isn't sent again
        let (_, headers, _) = ask(Method::GET, "/a.js", &[&takes]).await;
        let etag = headers[header::ETAG].to_str().unwrap();
        let (status, headers, body) = ask(Method::GET, "/a.js", &[&takes, &(header::IF_NONE_MATCH, etag)]).await;
        assert_eq!((status, headers.get(header::CONTENT_ENCODING), body.len()), (StatusCode::NOT_MODIFIED, None, 0));
    }

    /// A browser asks for the worker again now and then: a cached one would go on showing an old version's titles.
    #[tokio::test]
    async fn the_service_worker_is_a_script_that_is_revalidated() {
        use axum::http::header;
        use tower::ServiceExt;
        let public = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/public");
        let app =
            axum::Router::new().fallback_service(super::ServeDir::new(public)).layer(axum::middleware::from_fn(super::response_headers));
        let res = app.oneshot(axum::http::Request::get("/sw.js").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!((res.status(), &res.headers()[header::CACHE_CONTROL]), (axum::http::StatusCode::OK, &"no-cache".parse().unwrap()));
        assert_eq!(res.headers()[header::CONTENT_TYPE], "text/javascript");
    }

    #[tokio::test]
    async fn pages_allow_only_their_own_inline_scripts() {
        use axum::http::{StatusCode, header};
        use axum::routing::get;
        use tower::ServiceExt;
        let page = "<html><script>a()</script><script src=\"/x.js\" async=\"\"></script><script id=\"_R_\">b()</script></html>";
        let app = axum::Router::new()
            .route("/watch", get(move || async move { axum::response::Html(page) }))
            .route("/cached", get(|| async { (StatusCode::NOT_MODIFIED, [(header::CONTENT_TYPE, "text/html")]) }))
            .route("/api/x", get(|| async { axum::Json(1) }))
            .layer(axum::middleware::from_fn(super::response_headers));
        let get = |path: &'static str| {
            let app = app.clone();
            async move { app.oneshot(axum::http::Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap() }
        };
        let res = get("/watch").await;
        let policy = res.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        let sha = |s: &str| {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, s.as_bytes()))
        };
        assert!(policy.contains(&format!("script-src 'self' 'sha256-{}' 'sha256-{}';", sha("a()"), sha("b()"))), "{policy}");
        assert!(policy.contains("frame-ancestors 'none'"));
        assert_eq!(axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap(), page.as_bytes());
        // a 304 would replace the cached page's policy with one that allows none of its scripts
        assert!(get("/cached").await.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
        let api = get("/api/x").await;
        assert!(api.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
        assert_eq!(
            (&api.headers()[header::X_CONTENT_TYPE_OPTIONS], &api.headers()[header::X_FRAME_OPTIONS]),
            (&"nosniff".parse().unwrap(), &"DENY".parse().unwrap())
        );
        assert_eq!(api.headers()[header::REFERRER_POLICY], "same-origin");
    }

    #[test]
    fn tells_progress_every_five_percent_and_on_a_new_step() {
        let s = test_state();
        let mut events = s.events.subscribe();
        s.set_progress(1, Step::Joining, 10);
        s.set_progress(1, Step::Joining, 14); // not told
        s.set_progress(1, Step::Joining, 15);
        s.set_progress(1, Step::Fetching, 15);
        s.end_progress(1, Step::Joining); // another step's end leaves it
        assert_eq!(s.progress.lock().unwrap()[&1].percent, 15);
        s.end_progress(1, Step::Fetching);
        assert!(s.progress.lock().unwrap().is_empty());
        let heard: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert_eq!(heard, ["history"; 4]);
    }

    #[cfg(unix)]
    #[test]
    fn only_its_owner_reads_the_database() {
        use std::os::unix::fs::PermissionsExt;
        let file = test_path("owned.db");
        let mode = |file: &std::path::Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        drop(super::open_db(&file).unwrap());
        assert_eq!(mode(&file), 0o600);
        // one that an earlier version made
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let db = super::open_db(&file).unwrap();
        assert_eq!(mode(&file), 0o600);
        // the journal, which has the rows before a change, takes the database's mode
        db.execute_batch("BEGIN; CREATE TABLE secrets(value)").unwrap();
        assert_eq!(mode(&test_path("owned.db-journal")), 0o600);
        db.execute_batch("COMMIT").unwrap();
    }

    #[tokio::test]
    async fn logs_activity_and_notifies_targets() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let hook = axum::Router::new().route(
            "/hook",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| async move { tx.send(body).unwrap() }),
        );
        let url = test_serve(hook).await;
        let s = test_state();
        let targets = serde_json::json!([{ "kind": "webhook", "url": format!("{url}/hook"), "events": ["saved"] }]);
        s.set_setting("notify_targets", &targets.to_string()).unwrap();
        let mut events = s.events.subscribe();
        s.activity("recording_saved", "vexa", Some(7), "Vexa: recording saved".into());
        let (kind, history_id): (String, i64) =
            s.db.lock().unwrap().query_row("SELECT kind, history_id FROM activity", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((kind.as_str(), history_id), ("recording_saved", 7));
        assert_eq!(events.try_recv().unwrap(), "activity");
        let sent = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert_eq!((sent["login"].as_str(), sent["text"].as_str()), (Some("vexa"), Some("Vexa: recording saved")));
    }

    #[test]
    fn kills_only_the_channels_recordings() {
        let s = test_state();
        let [mut a, mut b] = [("a", 1), ("b", 2)].map(|(login, id)| super::capturing_into(&s, login, id, "s1", 0, Default::default()));
        s.kill("a");
        assert_eq!(s.recordings.lock().unwrap().keys().collect::<Vec<_>>(), [&2]);
        assert!(a.try_recv().is_ok() && b.try_recv().is_err());
    }

    #[test]
    fn tells_platforms_apart() {
        assert_eq!(Platform::of("vexa").name(), "Twitch");
        assert_eq!(Platform::of("yt:UCSJ4gkVC6NrvII8umztf0Ow").name(), "YouTube");
        assert_eq!(Platform::of("kick:xqc").name(), "Kick");
        assert_eq!(Platform::of("web:example.tv-somebody"), Platform::Other);
        assert_eq!((Platform::Other.prefix(), Platform::Other.name()), ("web:", "Other"));
        // what their chat lines are marked with, also for a service that was removed
        assert_eq!(["vexa", "yt:UCx", "kick:xqc", "zx:anna"].map(crate::chat::src_of), [None, Some("yt"), Some("kick"), Some("zx")]);
        assert!(Platform::BUILT_IN.contains(&Platform::Other));
        assert_eq!(Platform::of("webby"), Platform::Twitch); // a login, not the prefix
    }

    #[test]
    fn maps_prefetch_requests_to_exported_files() {
        assert_eq!(prefetch_path("/library/__next.library.__PAGE__.txt").as_deref(), Some("/library/__next.library/__PAGE__.txt"));
        let nested = prefetch_path("/library/stats/__next.library.stats.__PAGE__.txt");
        assert_eq!(nested.as_deref(), Some("/library/stats/__next.library/stats/__PAGE__.txt"));
        assert_eq!(prefetch_path("/__next.__PAGE__.txt"), None); // the home page's file has this name
        assert_eq!(prefetch_path("/library/__next._tree.txt"), None);
        assert_eq!(prefetch_path("/_next/static/chunks/app.js"), None);
    }

    #[test]
    fn uses_display_name_only_for_capitalization() {
        let (yt, site) = ("yt:UCSJ4gkVC6NrvII8umztf0Ow", "web:example.tv-somebody");
        for (login, name, shown) in [
            ("annitheduck", "AnniTheDuck", "AnniTheDuck"),
            ("some_one", "Some_One", "Some_One"),
            ("hanryang1125", "풍월량", "hanryang1125"),
            ("kick:xqc", "xQc", "xQc"),
            ("kick:some-one", "Other", "some-one"),
            (yt, "@LofiGirl", "@LofiGirl"),
            (yt, "@한국어", "@UCSJ4gkVC6NrvII8umztf0Ow"),
            (yt, "@foo.", "@UCSJ4gkVC6NrvII8umztf0Ow"),
            (yt, "Lofi Girl", "@UCSJ4gkVC6NrvII8umztf0Ow"),
            // the name it was added with, if any
            (site, "", "example.tv-somebody"),
            (site, "Some Body", "Some Body"),
        ] {
            assert_eq!(display_name(login, name), shown, "{login} {name}");
        }
    }
}
