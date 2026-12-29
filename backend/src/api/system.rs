use super::*;
use crate::logs::Logged;
use crate::services::extension::Text;
use axum::response::sse::{Event, KeepAlive, Sse};
use std::convert::Infallible;
use std::path::{Path as FilePath, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio_stream::{Stream, StreamExt, wrappers::BroadcastStream};

/// Prometheus metrics: counts and sizes only (no channel names or titles), so it is served without login.
pub async fn metrics(State(s): State<St>) -> Result<String, ApiError> {
    let recording = s.recordings.lock().unwrap().len();
    let disks = disks(&s).await?;
    // "download", "download2" … and "archive": the disks told apart without their folders, which are the admin's
    let names: Vec<String> = (0..disks.len())
        .map(|i| match disks[..i].iter().filter(|d| d.kind == disks[i].kind).count() {
            0 => disks[i].kind.to_string(),
            before => format!("{}{}", disks[i].kind, before + 1),
        })
        .collect();
    let per_disk = |value: fn(&DiskOut) -> Option<i64>| -> Vec<(String, i64)> {
        disks.iter().zip(&names).filter_map(|(d, name)| Some((format!("{{disk=\"{name}\"}}"), value(d)?))).collect()
    };
    let db = s.db.lock().unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    let mut out = String::new();
    let mut gauge = |name: &str, help: &str, values: &[(String, i64)]| {
        out.push_str(&format!("# HELP tapedeck_{name} {help}\n# TYPE tapedeck_{name} gauge\n"));
        for (labels, v) in values {
            out.push_str(&format!("tapedeck_{name}{labels} {v}\n"));
        }
    };
    gauge("recordings_running", "Recordings being captured now.", &[(String::new(), recording as i64)]);
    let by_status: Vec<(String, i64)> = db
        .prepare("SELECT status, COUNT(*) FROM history WHERE deleted_at IS NULL GROUP BY status")?
        .query_map([], |r| Ok((format!("{{status=\"{}\"}}", r.get::<_, String>(0)?), r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    gauge("recordings", "Recordings in the library by status.", &by_status);
    gauge("recordings_bytes", "Size of the recordings on each disk, the trash apart.", &per_disk(|d| Some(d.recordings)));
    gauge("trash_bytes", "Size of the recordings in the trash on each disk.", &per_disk(|d| Some(d.trash)));
    gauge("schedules", "Schedules of all kinds.", &[(String::new(), count("SELECT COUNT(*) FROM schedules")?)]);
    gauge(
        "gap_seconds",
        "Seconds the captures missed and couldn't fill from the VOD.",
        &[(String::new(), count("SELECT COALESCE(SUM(to_at - from_at), 0) FROM gaps WHERE filled = 0")?)],
    );
    let jobs: Vec<(String, i64)> = db
        .prepare("SELECT state, COUNT(*) FROM jobs GROUP BY state")?
        .query_map([], |r| Ok((format!("{{state=\"{}\"}}", r.get::<_, String>(0)?), r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    gauge("jobs", "Background jobs by state.", &jobs);
    gauge(
        "disk_free_bytes",
        "Free space on each disk recordings are kept on: the download path's, then other root folders' and the archive folder's.",
        &per_disk(|d| d.free.map(|f| f as i64)),
    );
    Ok(out)
}

#[derive(Serialize)]
pub(super) struct JobOut {
    id: i64,
    kind: String,
    history_id: i64,
    title: Option<String>,
    display_name: String,
    state: String,
    progress: i64,
    total: Option<i64>,
    attempts: i64,
    error: Option<String>,
    cost_usd: f64,
    not_before: i64,
    updated_at: i64,
    /// How far a running transcode is.
    encoding: Option<transcode::Encoding>,
    /// How far a running move to the archive folder is.
    percent: Option<u8>,
    /// How fast it copies, when that goes to another disk.
    bytes_per_sec: Option<u64>,
    /// The queue it waits in (`jobs::Lane::name`).
    queue: &'static str,
}

pub(super) const JOB_SELECT: &str = "SELECT j.id, j.kind, j.history_id, h.title, COALESCE(h.display_name, h.login, ''), j.state,
    j.progress, j.total, j.attempts, j.error, j.cost_usd, j.not_before, j.updated_at,
    COALESCE((SELECT value FROM settings WHERE key = 'ai_engine'), '')
    FROM jobs j LEFT JOIN history h ON h.id = j.history_id";

pub(super) fn job_row(r: &rusqlite::Row) -> rusqlite::Result<JobOut> {
    let kind: String = r.get(1)?;
    Ok(JobOut {
        id: r.get(0)?,
        queue: crate::jobs::lane(&kind, &r.get::<_, String>(13)?).name(),
        kind,
        history_id: r.get(2)?,
        title: r.get(3)?,
        display_name: r.get(4)?,
        state: r.get(5)?,
        progress: r.get(6)?,
        total: r.get(7)?,
        attempts: r.get(8)?,
        error: r.get(9)?,
        cost_usd: r.get(10)?,
        not_before: r.get(11)?,
        updated_at: r.get(12)?,
        encoding: None,
        percent: None,
        bytes_per_sec: None,
    })
}

/// Unfinished jobs and the ones done in the last week, newest first: the newest 50, and beyond them what runs and what
/// failed (the newest 200), which mustn't go unseen behind a whole Library's jobs queued after them.
pub(super) async fn list_jobs(State(s): State<St>) -> ApiResult<Vec<JobOut>> {
    let encoding = s.encoding.lock().unwrap().clone();
    let progress = s.progress.lock().unwrap().clone();
    let db = s.db.lock().unwrap();
    // routine work that went fine (previews, checks, transcodes) shows up in the activity log instead
    let rows = db
        .prepare(&format!(
            "{JOB_SELECT} WHERE j.id IN (SELECT id FROM jobs WHERE state = 'running'
                 UNION SELECT id FROM (SELECT id FROM jobs WHERE state = 'failed' ORDER BY id DESC LIMIT 200)
                 UNION SELECT id FROM (SELECT id FROM jobs WHERE state = 'queued'
                     OR (state = 'done' AND updated_at > ?1 AND kind IN ('transcribe', 'summarize', 'redownload')) ORDER BY id DESC LIMIT 50))
             ORDER BY j.id DESC"
        ))?
        .query_map([crate::now() - 7 * 86400], |r| {
            let job = job_row(r)?;
            // how far the jobs are that say so through their recording's progress
            let moving = progress.get(&job.history_id).filter(|p| {
                let its_own = match p.step {
                    crate::Step::Archiving => job.kind == "archive",
                    crate::Step::Moving => job.kind == "relayout",
                    crate::Step::Downloading => job.kind == "vod",
                    crate::Step::Trimming => matches!(job.kind.as_str(), "trim_start" | "trim_end" | "split"),
                    _ => false,
                };
                job.state == "running" && its_own
            });
            Ok(JobOut {
                encoding: encoding.get(&job.id).copied(),
                percent: moving.map(|p| p.percent),
                bytes_per_sec: moving.and_then(|p| p.bytes_per_sec),
                ..job
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json(rows))
}

/// How many jobs run and wait, for the sidebar: the list stops at 50.
#[derive(serde::Serialize)]
pub(super) struct JobCounts {
    running: i64,
    queued: i64,
}

pub(super) async fn job_counts(State(s): State<St>) -> ApiResult<JobCounts> {
    let counts = "SELECT COALESCE(SUM(state = 'running'), 0), COALESCE(SUM(state = 'queued'), 0) FROM jobs";
    Ok(Json(s.db.lock().unwrap().query_row(counts, [], |r| Ok(JobCounts { running: r.get(0)?, queued: r.get(1)? }))?))
}

/// Cancels a job that hasn't started, or removes a finished one from the list. A VOD download is cancelled while it
/// runs too, and its recording goes with it, unless it got done after all: one that never finished downloading has nothing
/// to keep. A cut whose files still have to be swapped counts as running, also between two attempts. The audio a
/// transcription left beside the video goes with the last job that could go on from it.
pub(super) async fn delete_job(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let download: Option<(i64, Option<String>)> =
        s.db.lock()
            .unwrap()
            .query_row(
                "SELECT h.id, h.file FROM jobs j JOIN history h ON h.id = j.history_id
             WHERE j.id = ?1 AND j.kind = 'vod' AND j.state IN ('queued', 'running') AND h.status = 'processing'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
    if let Some((history_id, dir)) = download {
        // stops streamlink and ffmpeg with the task
        jobs::cancel(&s, history_id).await;
        let saved = "SELECT EXISTS(SELECT 1 FROM history WHERE id = ?1 AND status = 'done')";
        let saved: bool = s.db.lock().unwrap().query_row(saved, [history_id], |r| r.get(0))?;
        if !saved {
            storage::forget(&s, history_id).map_err(storage_error)?;
            if let Some(dir) = dir.map(std::path::PathBuf::from) {
                finalize::remove_parts(&dir).await;
                let _ = std::fs::remove_file(naming::beside(&dir, "mp4"));
            }
        }
        s.changed("history");
        return Ok(StatusCode::NO_CONTENT);
    }
    let deleted = {
        let db = s.db.lock().unwrap();
        // the last transcription that could go on from the audio beside the video
        let transcribed: Option<(i64, String)> = db
            .query_row(
                "SELECT h.id, h.file FROM jobs j JOIN history h ON h.id = j.history_id
                 WHERE j.id = ?1 AND j.kind = 'transcribe' AND j.state != 'done' AND h.file LIKE '%.mp4'
                   AND NOT EXISTS(SELECT 1 FROM jobs o WHERE o.history_id = h.id AND o.kind = 'transcribe' AND o.state != 'done' AND o.id != ?1)",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((history_id, _)) = transcribed
            && let Some(why) = storage::busy(&db, history_id)?
        {
            return Err(conflict(why));
        }
        let deleted =
            db.execute("DELETE FROM jobs WHERE id = ?1 AND state != 'running' AND (state = 'done' OR arg ->> '$.swap' IS NULL)", [id])?;
        // with the lock held, so no move lists it among the files meanwhile
        if let (1.., Some((_, video))) = (deleted, transcribed) {
            crate::transcribe::remove_audio(FilePath::new(&video));
        }
        deleted
    };
    if deleted == 0 {
        return Err(if job_exists(&s, id)? { conflict("A running job can't be cancelled") } else { not_found("No such job") });
    }
    s.changed("jobs");
    Ok(StatusCode::NO_CONTENT)
}

fn job_exists(s: &St, id: i64) -> rusqlite::Result<bool> {
    s.db.lock().unwrap().query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE id = ?1)", [id], |r| r.get(0))
}

pub(super) async fn retry_job(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if !job_exists(&s, id)? {
        return Err(not_found("No such job"));
    }
    s.db.lock()
        .unwrap()
        .execute("UPDATE jobs SET state = 'queued', attempts = 0, not_before = 0, error = NULL WHERE id = ?1 AND state = 'failed'", [id])?;
    s.changed("jobs");
    s.jobs_wake.notify_waiters();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct StorageOut {
    disks: Vec<DiskOut>,
}

#[derive(Serialize)]
pub(super) struct DiskOut {
    /// "download" (a disk with root folders on it) or "archive".
    kind: &'static str,
    /// The root folders, and the archive folder, that are on this disk.
    folders: Vec<String>,
    /// Sum of the sizes of the recorded files on this disk, those in the trash apart.
    recordings: i64,
    trash: i64,
    free: Option<u64>,
    total: Option<u64>,
    /// When the disk is full at the trend of the last 30 days; none while it isn't filling up.
    days_left: Option<f64>,
}

#[derive(Serialize, Clone)]
pub struct Tool {
    name: &'static str,
    installed: bool,
    version: Option<String>,
    /// Tapedeck can update it, see `updater`.
    updatable: bool,
}

#[derive(Serialize)]
pub(super) struct SystemOut {
    version: &'static str,
    /// Set in the Docker image (`GIT_COMMIT`).
    commit: Option<String>,
    tools: Vec<Tool>,
    backup_exported_at: Option<i64>,
    /// Logged-in browsers.
    sessions: i64,
    /// `AUTH_PROXY_HEADER`, when a reverse proxy logs people in.
    proxy_header: Option<String>,
    /// `TRUSTED_PROXIES`, the only addresses the proxy's header counts from; empty: every one.
    trusted_proxies: Vec<String>,
    config_dir: String,
    in_image: bool,
    /// The Docker image runs Tapedeck as root, which PUID/PGID change.
    root_in_image: bool,
}

/// A service as the web shows it: what it is called and what it can do.
#[derive(Serialize)]
pub(super) struct ServiceOut {
    id: &'static str,
    name: &'static str,
    /// What its channels' keys start with, the colon included; none for Twitch's.
    prefix: &'static str,
    hosts: Vec<&'static str>,
    /// A channel's page, with `{channel}` for its key without the prefix.
    channel_url: Option<&'static str>,
    qualities: Vec<&'static str>,
    built_in: bool,
    chat: bool,
    vods: bool,
    search: bool,
    announced: bool,
    from_start: bool,
    categories: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'static services::extension::Icon>,
    /// What to call the reasons a stream is on but can't be recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    held: Option<&'static std::collections::BTreeMap<String, Text>>,
    /// Why an added service's checks fail, or what of it is only partly working.
    problem: Option<Text>,
    /// The version of an added service's update that waits to be installed.
    update: Option<String>,
}

/// The services, in the order they are listed in: other sites stand for all that have no service of their own, so they come
/// after the extensions. At the end the one for channels whose service isn't installed, while there are any or recordings of
/// them.
pub(super) async fn services_list(State(s): State<St>) -> ApiResult<Vec<ServiceOut>> {
    let missing = {
        let of = super::recordings::of_services(&[Platform::Missing(None)]);
        let any = format!("SELECT EXISTS(SELECT 1 FROM schedules WHERE {of}) OR EXISTS(SELECT 1 FROM history WHERE {of})");
        s.db.lock().unwrap().query_row(&any, [], |r| r.get::<_, bool>(0))?
    };
    let oauth = has_oauth_token(&s);
    let named = Platform::BUILT_IN.into_iter().filter(|p| *p != Platform::Other).chain(services::extension::platforms(&s));
    let platforms = named.chain([Platform::Other]).chain(missing.then_some(Platform::Missing(None)));
    Ok(Json(
        platforms
            .map(|p| ServiceOut {
                id: p.id(),
                name: p.name(),
                prefix: p.prefix(),
                hosts: p.hosts(),
                channel_url: p.channel_page(),
                qualities: p.qualities().into_iter().filter(|q| p != Platform::Twitch || oauth || !needs_oauth(q)).collect(),
                built_in: Platform::BUILT_IN.contains(&p),
                chat: p.has_chat(),
                vods: p.has_vods(),
                search: p.searches(),
                announced: p.announces(),
                from_start: p.from_start(),
                categories: p.has_categories(),
                icon: p.icon(),
                held: p.held_texts(),
                problem: s.extensions.of(p.id()).and_then(|program| program.problem()),
                update: s.extensions.of(p.id()).and_then(|program| services::extension::store::waiting(&s, &program)),
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
pub(super) struct LogsQuery {
    /// Only lines after this `seq`.
    #[serde(default)]
    after: u64,
}

#[derive(Serialize)]
pub(super) struct LogsOut {
    lines: Vec<crate::logs::Line>,
    /// The newest line's `seq`: lower than `after` once the server restarted, its count starting over.
    newest: u64,
}

/// The latest lines of the server's log, for Settings › Backup and system.
pub(super) async fn recent_logs(Query(q): Query<LogsQuery>) -> Json<LogsOut> {
    let (lines, newest) = crate::logs::since(q.after);
    Json(LogsOut { lines, newest })
}

/// The log files, oldest first, as one file to attach to an issue.
pub(super) async fn download_logs() -> Result<Response, ApiError> {
    let text =
        tokio::task::spawn_blocking(|| crate::logs::files().iter().filter_map(|f| std::fs::read(f).ok()).collect::<Vec<_>>().concat())
            .await
            .map_err(|e| bad(e.to_string()))?;
    let headers =
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CONTENT_DISPOSITION, "attachment; filename=\"tapedeck.log\"")];
    Ok((headers, text).into_response())
}

/// The installed tools, asked once. Two of them are Python programs that take seconds to say their version on a small
/// machine, and Settings waits for it: so also at startup.
pub async fn tools(s: &St) -> Vec<Tool> {
    let mut tools = s.tools.lock().await;
    if tools.is_empty() {
        *tools = probe_tools(s).await;
    }
    tools.clone()
}

/// Facts for the settings overview: the installed tools, the last backup and the logins.
pub(super) async fn system(State(s): State<St>) -> ApiResult<SystemOut> {
    let tools = tools(&s).await;
    let sessions =
        s.db.lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions WHERE expires_at > ?1 AND device IS NULL", [crate::now()], |r| r.get(0))?;
    Ok(Json(SystemOut {
        version: env!("CARGO_PKG_VERSION"),
        commit: std::env::var("GIT_COMMIT").ok().filter(|c| !c.is_empty()),
        tools,
        backup_exported_at: s.setting("backup_exported_at").and_then(|v| v.parse().ok()),
        sessions,
        proxy_header: s.proxy_header.clone(),
        trusted_proxies: s.trusted_proxies.iter().map(ToString::to_string).collect(),
        config_dir: s.config_dir.display().to_string(),
        in_image: s.in_image,
        root_in_image: s.in_image && root(),
    }))
}

/// Whether Tapedeck runs as root: then whatever makes it write a file writes it as root.
fn root() -> bool {
    #[cfg(unix)]
    // SAFETY: geteuid only reads the process's own user id
    return unsafe { libc::geteuid() } == 0;
    #[cfg(not(unix))]
    false
}

async fn probe_tools(s: &St) -> Vec<Tool> {
    let probe = |name: &'static str, arg: &'static str| async move {
        let out = tokio::process::Command::new(name).arg(arg).env("PATH", &s.path).logged().output().await;
        let version = out.as_ref().ok().and_then(|o| version_of(&String::from_utf8_lossy(&o.stdout)));
        Tool { name, installed: out.is_ok(), version, updatable: updater(s, name).is_some() }
    };
    let (streamlink, ytdlp, ffmpeg, curl) = tokio::join!(
        probe("streamlink", "--version"),
        probe("yt-dlp", "--version"),
        probe("ffmpeg", "-version"),
        probe("curl", "--version")
    );
    // whisper-cli has no version flag
    let whisper = Tool { name: "whisper-cli", installed: transcribe::whisper_installed(), version: None, updatable: false };
    vec![streamlink, ytdlp, ffmpeg, curl, whisper]
}

/// The version in a tool's first output line: "streamlink 8.6.1", "ffmpeg version 7.1.1 Copyright …",
/// "curl 8.21.0 (x86_64-alpine-linux-musl) libcurl/8.21.0 …".
fn version_of(output: &str) -> Option<String> {
    let line = output.lines().next()?;
    let mut words = line.split_whitespace();
    let first = words.next()?;
    let version =
        if line.contains(" version ") { words.find(|w| *w == "version").and_then(|_| words.next()) } else { words.next().or(Some(first)) };
    version.map(str::to_string)
}

/// The tools Tapedeck updates outside the image, by the name of their program and as pip installs them (the extras are
/// what yt-dlp needs for YouTube). On PyPI they are called like their programs.
const PACKAGES: [(&str, &str); 2] = [("streamlink", "streamlink"), ("yt-dlp", "yt-dlp[default]")];
const IN_IMAGE: &str = "Streamlink and yt-dlp are updated with the image";

/// Looks at the installed tools again. The lock is held meanwhile, so what was found last is what stays.
async fn refresh(s: &St) -> Vec<Tool> {
    let mut tools = s.tools.lock().await;
    *tools = probe_tools(s).await;
    tools.clone()
}

fn version_in(tools: &[Tool], name: &str) -> Option<String> {
    tools.iter().find(|t| t.name == name).and_then(|t| t.version.clone())
}

/// Whether `latest` is newer than what is installed; a version that isn't dotted numbers never is.
pub fn newer(installed: &str, latest: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<u64>>>();
    let (Some(mut installed), Some(mut latest)) = (parts(installed), parts(latest)) else { return false };
    // 8.6 is 8.6.0
    let len = installed.len().max(latest.len());
    installed.resize(len, 0);
    latest.resize(len, 0);
    installed < latest
}

/// The Python of the environment (venv) the file of a tool lives in. A link to the tool is followed; Python's own is
/// not, since it leads out of the environment.
pub fn environment(tool: &FilePath) -> Option<PathBuf> {
    // only a link: on Windows `canonicalize` spells every path as \\?\C:\…, which pip would write into its launchers
    let tool = if tool.is_symlink() { tool.canonicalize().ok()? } else { tool.to_path_buf() };
    let bin = tool.parent()?;
    if !bin.parent()?.join("pyvenv.cfg").is_file() {
        return None;
    }
    ["python", "python3", "python.exe"].into_iter().map(|name| bin.join(name)).find(|python| python.is_file())
}

/// The Python whose pip updates `tool`: outside the image, in an environment this process may write to.
fn updater(s: &St, tool: &str) -> Option<PathBuf> {
    if s.in_image || !PACKAGES.iter().any(|(name, _)| *name == tool) {
        return None;
    }
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    let python = environment(&std::env::split_paths(&s.path).map(|dir| dir.join(&file)).find(|f| f.is_file())?)?;
    // `create_new`: a file or link that is there already is never written to
    let test = python.parent()?.parent()?.join(format!(".tapedeck-{}", std::process::id()));
    let writable = std::fs::File::create_new(&test).is_ok() && std::fs::remove_file(&test).is_ok();
    writable.then_some(python)
}

#[derive(Serialize)]
pub(super) struct Checked {
    name: &'static str,
    installed: Option<String>,
    latest: String,
    newer: bool,
}

/// Asks PyPI for the latest streamlink and yt-dlp, only ever on an admin's click. The installed versions are read
/// again too: a tool may have been updated by hand since.
pub(super) async fn check_tools(State(s): State<St>) -> ApiResult<Vec<Checked>> {
    if s.in_image {
        return Err(conflict(IN_IMAGE));
    }
    let [a, b] = PACKAGES.map(|(name, _)| latest(&s, name));
    let (a, b, tools) = tokio::join!(a, b, refresh(&s));
    let checked = |(name, _), latest: String| {
        let installed = version_in(&tools, name);
        Checked { name, newer: installed.as_ref().is_some_and(|v| newer(v, &latest)), installed, latest }
    };
    Ok(Json(vec![checked(PACKAGES[0], a?), checked(PACKAGES[1], b?)]))
}

async fn latest(s: &St, package: &str) -> Result<String, ApiError> {
    // the answer lists every file of every release, megabytes of them
    #[derive(Deserialize)]
    struct Project {
        info: Info,
    }
    #[derive(Deserialize)]
    struct Info {
        version: String,
    }
    let get = s.http.get(format!("{}/pypi/{package}/json", s.urls.pypi)).timeout(Duration::from_secs(15));
    let answer = async { get.send().await?.error_for_status()?.json::<Project>().await };
    answer.await.map(|project| project.info.version).map_err(|e| {
        warn!("PyPI: {e}");
        upstream("Can't reach PyPI to check for updates".into())
    })
}

#[derive(Deserialize)]
pub(super) struct UpdateIn {
    tool: String,
}

#[derive(Serialize)]
pub(super) struct UpdateOut {
    /// What is installed now.
    version: Option<String>,
}

pub(super) async fn update_tool(State(s): State<St>, Json(body): Json<UpdateIn>) -> ApiResult<UpdateOut> {
    let Some((tool, package)) = PACKAGES.into_iter().find(|(name, _)| *name == body.tool) else {
        return Err(bad("Only streamlink and yt-dlp can be updated"));
    };
    if s.in_image {
        return Err(conflict(IN_IMAGE));
    }
    // a task of its own: a browser that goes away doesn't stop pip halfway
    let version = tokio::spawn(async move { update(&s, tool, package).await }).await.map_err(|e| bad(e.to_string()))??;
    Ok(Json(UpdateOut { version }))
}

async fn update(s: &St, tool: &str, package: &str) -> Result<Option<String>, ApiError> {
    let Ok(_running) = s.updating.try_lock() else { return Err(conflict("An update is already running")) };
    // under the lock: two of `updater`'s tests of the folder at once would fail each other
    let python = {
        let _tools = s.tools.lock().await;
        updater(s, tool)
    };
    let Some(python) = python else {
        return Err(conflict("This tool isn't installed in a Python environment Tapedeck can update"));
    };
    let old = version_in(&refresh(s).await, tool);
    let ran = pip(&python, package, Duration::from_secs(300)).await;
    // after a failure too: pip may have got halfway
    let new = version_in(&refresh(s).await, tool);
    // open Settings pages, also one whose request a proxy gave up on
    s.changed("settings");
    if let Err(why) = ran {
        warn!("Updating {tool} failed: {why}");
        return Err(upstream(why));
    }
    if let (Some(old), Some(new)) = (&old, &new)
        && old != new
    {
        s.activity("tools", "", None, format!("Updated {tool} from {old} to {new}"));
    }
    Ok(new)
}

/// Installs the latest `package` into the environment of `python`. A failure is pip's last line.
async fn pip(python: &FilePath, package: &str, limit: Duration) -> Result<(), String> {
    let env_dir = python.parent().and_then(FilePath::parent).unwrap_or(python);
    let mut command = tokio::process::Command::new(python);
    command
        .args(["-m", "pip", "install", "--upgrade", package])
        // `-m` puts the working directory first on Python's path, where a file of that name would shadow pip
        .current_dir(env_dir)
        // its notice about a newer pip would be the last line, after the reason
        .env("PIP_DISABLE_PIP_VERSION_CHECK", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // its own process group, so what pip runs to build a package goes with it
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(target_os = "linux")]
    crate::recorder::die_with_parent(command.as_std_mut(), libc::SIGTERM);
    let child = command.logged().spawn().map_err(|e| format!("Failed to start pip: {e}"))?;
    #[cfg(unix)]
    let _group = youtube::Group(child.id());
    #[cfg(windows)]
    let pid = child.id().unwrap_or_default().to_string();
    let mut run = std::pin::pin!(child.wait_with_output());
    let Ok(out) = tokio::time::timeout(limit, &mut run).await else {
        // Windows has no process groups: while pip is still there, taskkill finds what it runs
        #[cfg(windows)]
        let _ = tokio::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid]).logged().output().await;
        return Err("The update was stopped: pip took longer than 5 minutes".into());
    };
    let out = out.map_err(|e| format!("pip: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    // the last line is often only "Check the permissions." or a hint: the reason is further up
    warn!("pip failed ({}):\n{}", out.status, tail(&said, 20));
    Err(reason(&said).unwrap_or_else(|| format!("pip: {}", out.status)))
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// What to tell of pip's complaint: its last `ERROR:` line, else its last line with text.
fn reason(stderr: &str) -> Option<String> {
    let lines = || stderr.lines().map(str::trim).rev();
    lines().find(|line| line.starts_with("ERROR:")).or_else(|| lines().find(|line| !line.is_empty())).map(str::to_string)
}

/// How much the recordings take and what is left, per disk.
pub(super) async fn storage(State(s): State<St>) -> ApiResult<StorageOut> {
    Ok(Json(StorageOut { disks: disks(&s).await? }))
}

/// The disks recordings are kept on (`storage::places`), each with the recordings whose files are on it, saved or
/// not yet. A file in none of the folders counts on the first disk.
async fn disks(s: &St) -> Result<Vec<DiskOut>, ApiError> {
    let unsaved = unsaved_bytes(s).await?;
    let places = storage::places(s);
    // every folder with the disk it is on
    let (folders, on): (Vec<std::path::PathBuf>, Vec<usize>) =
        places.iter().enumerate().flat_map(|(disk, p)| p.folders.iter().map(move |f| (f.clone(), disk))).unzip();
    let disk_of = |file: &str| storage::root_of(std::path::Path::new(file), &folders).map_or(0, |i| on[i]);
    let db = s.db.lock().unwrap();
    let mut disks = places
        .iter()
        .map(|p| {
            let days_left = storage::days_until_full(&storage::recent_samples(&db, &p.path)?);
            let folders = p.folders.iter().map(|f| f.display().to_string()).collect();
            Ok(DiskOut { kind: p.kind, folders, recordings: 0, trash: 0, free: p.free, total: p.total, days_left })
        })
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (_, file, bytes) in &unsaved {
        disks[disk_of(file)].recordings += *bytes as i64;
    }
    let mut files = db.prepare("SELECT file, bytes, deleted_at IS NOT NULL FROM history WHERE bytes IS NOT NULL")?;
    for row in files.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?)))? {
        let (file, bytes, trashed) = row?;
        let disk = &mut disks[file.as_deref().map_or(0, disk_of)];
        *if trashed { &mut disk.trash } else { &mut disk.recordings } += bytes;
    }
    Ok(disks)
}

/// What changed, as it happens. The UI reloads what it shows; a client that fell behind gets "all".
pub(super) async fn events(State(s): State<St>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let changes = BroadcastStream::new(s.events.subscribe()).map(|what| Ok(Event::default().data(what.unwrap_or("all"))));
    Sse::new(changes).keep_alive(KeepAlive::default())
}

#[derive(Serialize)]
pub(super) struct ActivityOut {
    id: i64,
    at: i64,
    kind: String,
    login: Option<String>,
    history_id: Option<i64>,
    text: String,
}

#[derive(Deserialize)]
pub(super) struct ActivityQuery {
    before: Option<i64>,
    /// Comma-separated: only entries of these kinds.
    kinds: Option<String>,
}

/// The activity log, newest first, 50 entries at a time; `before` (an id) pages back.
pub(super) async fn list_activity(State(s): State<St>, Query(q): Query<ActivityQuery>) -> ApiResult<Vec<ActivityOut>> {
    let db = s.db.lock().unwrap();
    let rows = db
        .prepare(
            "SELECT id, at, kind, login, history_id, text FROM activity
             WHERE (?1 IS NULL OR id < ?1) AND (?2 IS NULL OR instr(',' || ?2 || ',', ',' || kind || ',') > 0)
             ORDER BY id DESC LIMIT 50",
        )?
        .query_map(params![q.before, q.kinds], |r| {
            Ok(ActivityOut { id: r.get(0)?, at: r.get(1)?, kind: r.get(2)?, login: r.get(3)?, history_id: r.get(4)?, text: r.get(5)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub(super) struct FolderQuery {
    path: Option<String>,
}

#[derive(Serialize)]
struct Folder {
    name: String,
    path: String,
}

#[derive(Serialize)]
pub(super) struct FolderListing {
    path: String,
    parent: Option<String>,
    folders: Vec<Folder>,
}

/// `path` itself, or the closest folder above it that exists, as an absolute path.
fn existing_folder(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let mut dir = std::path::absolute(path)?;
    while !dir.is_dir() && dir.pop() {}
    Ok(dir)
}

/// Subfolders on the server, for picking the download path. Starts at the current download path,
/// or the nearest folder above it that exists (it is created on save).
pub(super) async fn list_folders(State(s): State<St>, Query(q): Query<FolderQuery>) -> ApiResult<FolderListing> {
    let start = q.path.filter(|p| !p.trim().is_empty()).or_else(|| s.setting("download_path"));
    let dir = existing_folder(std::path::Path::new(&start.unwrap_or_else(|| "/".into())))?;
    let mut folders: Vec<Folder> = std::fs::read_dir(&dir)
        .map_err(|e| bad(format!("Cannot open {}: {e}", dir.display())))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())))
        .map(|e| Folder { name: e.file_name().to_string_lossy().into_owned(), path: e.path().to_string_lossy().into_owned() })
        .filter(|f| !f.name.starts_with('.'))
        .collect();
    folders.sort_by_key(|f| f.name.to_lowercase());
    Ok(Json(FolderListing {
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        path: dir.to_string_lossy().into_owned(),
        folders,
    }))
}

#[cfg(test)]
mod tests {
    use super::{environment, existing_folder, newer};
    use crate::api::tests::*;
    use crate::{one, saved, seed, test_dir};
    use axum::{
        Json, Router,
        body::Body,
        http::{Request, StatusCode},
        routing::get,
    };
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use tower::ServiceExt;

    #[test]
    fn falls_back_to_the_closest_existing_folder() {
        let tmp = std::env::temp_dir();
        assert_eq!(existing_folder(&tmp).unwrap(), std::path::absolute(&tmp).unwrap());
        assert_eq!(existing_folder(&tmp.join("not-there/deeper")).unwrap(), std::path::absolute(&tmp).unwrap());
    }

    #[test]
    fn picks_pips_reason() {
        for (output, reason) in [
            (
                "Collecting x\nERROR: Could not install packages due to an OSError: [Errno 13] Permission denied\nCheck the permissions.\n",
                Some("ERROR: Could not install packages due to an OSError: [Errno 13] Permission denied"),
            ),
            (
                "  error: subprocess-exited-with-error\n\nnote: This error originates from a subprocess\nhint: See above for details.\n",
                Some("hint: See above for details."),
            ),
            (
                "ERROR: Could not find a version that satisfies the requirement x\nERROR: No matching distribution found for x\n",
                Some("ERROR: No matching distribution found for x"),
            ),
            ("", None),
            ("\n  \n", None),
        ] {
            assert_eq!(super::reason(output).as_deref(), reason, "{output}");
        }
        assert_eq!(super::tail("a\nb\nc", 2), "b\nc");
    }

    #[test]
    fn reads_tool_versions() {
        for (said, version) in [
            ("streamlink 8.6.1\n", Some("8.6.1")),
            ("curl 8.21.0 (x86_64-alpine-linux-musl) libcurl/8.21.0 OpenSSL/3.5.9", Some("8.21.0")),
            ("ffmpeg version 7.1.1 Copyright (c) 2000-2025 the FFmpeg developers\nbuilt with gcc", Some("7.1.1")),
            ("2026.10.26\n", Some("2026.10.26")), // yt-dlp says only its version
            ("", None),
        ] {
            assert_eq!(super::version_of(said).as_deref(), version, "{said}");
        }
    }

    #[tokio::test]
    async fn lists_server_folders_from_the_download_path() {
        let s = crate::test_state();
        let root = test_dir("folders");
        for name in ["b", "A", ".hidden"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("file.txt"), "").unwrap();
        // a link to a folder is one to pick too, as a disk is often mounted
        let elsewhere = test_dir("folders-elsewhere");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, root.join("linked")).unwrap();
        #[cfg(windows)] // a junction, which takes no rights of its own
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(root.join("linked"))
                .arg(&elsewhere)
                .status()
                .unwrap()
                .success()
        );
        // the download path doesn't exist yet: the closest folder above it
        s.set_setting("download_path", &root.join("new/deeper").display().to_string()).unwrap();
        let listing = call(&s, "GET", "/folders?path=%20", None, None).await.json();
        assert_eq!(listing["path"], json!(std::path::absolute(&root).unwrap()));
        let names: Vec<&str> = listing["folders"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["A", "b", "linked"]);
        assert!(listing["parent"].is_string());
    }

    #[tokio::test]
    async fn exports_metrics_without_names() {
        let s = crate::test_state();
        s.set_setting("download_path", &std::env::temp_dir().display().to_string()).unwrap();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, bytes) VALUES (1, 'vexa', 0, 'done', 100), (2, 'vexa', 0, 'done', 50);
             UPDATE history SET deleted_at = 1 WHERE id = 2;
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 10, 25, 'ad');
             INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('previews', 1, 'failed', 0, 0);",
        );
        let Ok(text) = super::metrics(axum::extract::State(s)).await else { panic!("no metrics") };
        for line in [
            "tapedeck_recordings{status=\"done\"} 1\n",
            "tapedeck_recordings_bytes{disk=\"download\"} 100\n",
            "tapedeck_trash_bytes{disk=\"download\"} 50\n",
            "tapedeck_gap_seconds 15\n",
            "tapedeck_jobs{state=\"failed\"} 1\n",
        ] {
            assert!(text.contains(line), "{line} missing in {text}");
        }
        assert!(text.contains("tapedeck_disk_free_bytes{disk=\"download\"} ") && !text.contains("vexa"));
    }

    /// Recordings in the download path, in the archive folder (one of them trashed) and without a file.
    fn seed_disks(s: &crate::St, download: &std::path::Path, archive: &std::path::Path) {
        s.set_setting("download_path", &download.display().to_string()).unwrap();
        s.set_setting("archive_path", &archive.display().to_string()).unwrap();
        let file = |dir: &std::path::Path, name: &str| dir.join("Chan").join(name).display().to_string().replace('\'', "''");
        seed(
            s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, bytes, file) VALUES
                    (1, 'vexa', 0, 'done', 100, '{}'), (2, 'vexa', 0, 'done', 200, '{}'), (3, 'vexa', 0, 'done', 50, '{}'),
                    (4, 'vexa', 0, 'done', 7, NULL);
                 UPDATE history SET deleted_at = 1 WHERE id = 3;",
                file(download, "a.mp4"),
                file(archive, "b.mp4"),
                file(archive, "c.mp4"),
            ),
        );
    }

    #[tokio::test]
    async fn an_archive_folder_on_the_same_disk_counts_with_the_download_path() {
        let s = crate::test_state();
        let (download, archive) = (test_dir("same-disk-download"), test_dir("same-disk-archive"));
        seed_disks(&s, &download, &archive);
        // the free-space trend of the download path's disk
        let at = crate::now();
        for (day, free) in [(2, 300), (1, 200), (0, 100)] {
            seed(
                &s,
                &format!(
                    "INSERT INTO storage_samples(disk, day, at, free) VALUES ('{}', 'd{day}', {}, {free})",
                    download.display().to_string().replace('\'', "''"),
                    at - day * 86400
                ),
            );
        }
        let disks = call(&s, "GET", "/storage", None, None).await.json()["disks"].clone();
        assert_eq!(disks.as_array().unwrap().len(), 1, "{disks}");
        assert_eq!((&disks[0]["kind"], &disks[0]["recordings"], &disks[0]["trash"]), (&json!("download"), &json!(307), &json!(50)));
        assert!(disks[0]["free"].is_u64() && (disks[0]["days_left"].as_f64().unwrap() - 1.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn lists_what_runs_and_what_failed_behind_many_queued_jobs() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 0, 'done');
             INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (1, 'previews', 1, 'running', 0, 0),
                (2, 'previews', 1, 'failed', 0, 0), (3, 'previews', 1, 'done', 0, 0);
             WITH RECURSIVE n(id) AS (SELECT 4 UNION ALL SELECT id + 1 FROM n WHERE id < 63)
             INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) SELECT id, 'previews', 1, 'queued', 0, 0 FROM n;",
        );
        let jobs = call(&s, "GET", "/jobs", None, None).await.json();
        let ids: Vec<i64> = jobs.as_array().unwrap().iter().map(|j| j["id"].as_i64().unwrap()).collect();
        assert_eq!((ids.len(), &ids[..2], &ids[50..]), (52, &[63, 62][..], &[2, 1][..]));
    }

    #[tokio::test]
    async fn cancelling_a_vod_download_removes_its_recording() {
        let s = crate::test_state();
        let dir = test_dir("cancelled-vod");
        std::fs::create_dir_all(dir.join("v1")).unwrap();
        std::fs::write(dir.join("v1").join("seg00000.ts"), "x").unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file, vod_id) VALUES (1, 'vexa', 0, 'processing', '{0}', 'v1'),
                    (2, 'vexa', 0, 'failed', '{0}-other', 'v2'), (3, 'vexa', 0, 'done', 'saved.mp4', NULL);
                 INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (1, 'vod', 1, 'running', 0, 0),
                    (2, 'vod', 2, 'failed', 0, 0), (3, 'previews', 3, 'running', 0, 0);",
                dir.display().to_string().replace('\'', "''")
            ),
        );
        s.set_progress(1, crate::Step::Downloading, 40);
        // while it runs the job says how far it is
        let jobs = call(&s, "GET", "/jobs", None, None).await.json();
        let running = jobs.as_array().unwrap().iter().find(|j| j["id"] == 1).unwrap();
        assert_eq!(running["percent"], json!(40));
        // which queue each waits in
        let queue = |id: i64| jobs.as_array().unwrap().iter().find(|j| j["id"] == id).unwrap()["queue"].clone();
        assert_eq!((queue(1), queue(3)), (json!("downloads"), json!("local")));
        // cancelled: the recording that never finished downloading goes with its folder
        assert_eq!(call(&s, "DELETE", "/jobs/1", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(!dir.exists());
        // nor does the next recording, which gets its id, count as downloading
        assert!(s.progress.lock().unwrap().is_empty());
        assert_eq!(one::<String>(&s, "SELECT group_concat(id) FROM (SELECT id FROM history ORDER BY id)"), "2,3");
        // a download that failed keeps its recording, which the Library can delete; any other running job still can't be cancelled
        assert_eq!(call(&s, "DELETE", "/jobs/2", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "DELETE", "/jobs/3", None, None).await.status, StatusCode::CONFLICT);
        assert_eq!(one::<String>(&s, "SELECT group_concat(id) FROM (SELECT id FROM history ORDER BY id)"), "2,3");
        // a job that isn't there
        assert_eq!(call(&s, "DELETE", "/jobs/99", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "POST", "/jobs/99/retry", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "POST", "/jobs/3/retry", None, None).await.status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn a_download_that_ends_while_it_is_cancelled_stays() {
        let s = crate::test_state();
        let dir = test_dir("cancelled-late");
        let video = dir.join("rec.mp4");
        std::fs::write(&video, "x").unwrap();
        saved(&s, 1, "vexa", 0, &dir.join("rec"));
        // it is saved between the look at it and its job's end
        seed(
            &s,
            &format!(
                "UPDATE history SET status = 'processing';
                 INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (1, 'vod', 1, 'running', 0, 0);
                 CREATE TRIGGER saved AFTER DELETE ON jobs BEGIN UPDATE history SET status = 'done', file = '{}'; END",
                video.display()
            ),
        );
        assert_eq!(call(&s, "DELETE", "/jobs/1", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(video.exists());
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "done");
    }

    // /dev/shm is a tmpfs, so a disk of its own
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_root_on_another_disk_counts_on_its_own() {
        let s = crate::test_state();
        let download = test_dir("other-disk-root-download");
        let more = std::path::Path::new("/dev/shm").join(format!("tapedeck-test-root-{}", std::process::id()));
        let parts = more.join("Chan").join("rec");
        std::fs::create_dir_all(&parts).unwrap();
        std::fs::write(parts.join("seg00000.ts"), [0u8; 1000]).unwrap();
        s.set_setting("download_path", &download.display().to_string()).unwrap();
        s.set_setting("root_folders", &json!([more]).to_string()).unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, bytes, file) VALUES (1, 'vexa', 0, 'done', 100, '{}'),
                    (2, 'vexa', 0, 'done', 200, '{}'), (3, 'vexa', 0, 'recording', NULL, '{}')",
                download.join("Chan/a.mp4").display(),
                more.join("Chan/b.mp4").display(),
                parts.display()
            ),
        );
        let disks = call(&s, "GET", "/storage", None, None).await.json()["disks"].clone();
        let Ok(metrics) = super::metrics(axum::extract::State(s)).await else { panic!("no metrics") };
        let _ = std::fs::remove_dir_all(&more);
        let sums: Vec<_> =
            disks.as_array().unwrap().iter().map(|d| (d["kind"].as_str().unwrap(), d["recordings"].as_i64().unwrap())).collect();
        // what is recording counts where it is written, not on the first disk
        assert_eq!(sums, [("download", 100), ("download", 1200)]);
        assert_eq!(disks[1]["folders"], json!([more.display().to_string()]));
        // the metrics tell the disks apart without their paths
        assert!(metrics.contains("tapedeck_recordings_bytes{disk=\"download\"} 100\n"), "{metrics}");
        assert!(metrics.contains("tapedeck_recordings_bytes{disk=\"download2\"} 1200\n") && !metrics.contains("/dev/shm"), "{metrics}");
    }

    // /dev/shm is a tmpfs, so a disk of its own
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_archive_folder_on_another_disk_counts_on_its_own() {
        let s = crate::test_state();
        let download = test_dir("other-disk-download");
        let archive = std::path::Path::new("/dev/shm").join(format!("tapedeck-test-{}", std::process::id()));
        std::fs::create_dir_all(&archive).unwrap();
        seed_disks(&s, &download, &archive);
        let disks = call(&s, "GET", "/storage", None, None).await.json()["disks"].clone();
        let _ = std::fs::remove_dir_all(&archive);
        let sums: Vec<_> =
            disks.as_array().unwrap().iter().map(|d| (d["kind"].clone(), d["recordings"].clone(), d["trash"].clone())).collect();
        assert_eq!(sums, [(json!("download"), json!(107), json!(0)), (json!("archive"), json!(200), json!(50))]);
        assert!(disks[1]["total"].is_u64());
    }

    #[tokio::test]
    async fn a_removed_transcription_takes_its_audio_along() {
        let s = crate::test_state();
        let dir = test_dir("job-audio");
        let audio = ["rec.transcribe-cloud", "rec.transcribe-local"].map(|work| dir.join(work));
        audio.iter().for_each(|work| std::fs::create_dir_all(work).unwrap());
        saved(&s, 1, "vexa", 0, &dir.join("rec.mp4"));
        seed(
            &s,
            "INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES
                (1, 'transcribe', 1, 'failed', 0, 0), (2, 'summarize', 1, 'failed', 0, 0), (3, 'transcribe', 1, 'running', 0, 0)",
        );
        let remove = async |id: i64| call(&s, "DELETE", &format!("/jobs/{id}"), None, None).await.status;
        // the one that runs now works on the audio, and one that waits to go on would
        assert_eq!((remove(1).await, remove(2).await), (StatusCode::NO_CONTENT, StatusCode::NO_CONTENT));
        assert_eq!(remove(3).await, StatusCode::CONFLICT);
        assert!(audio.iter().all(|work| work.exists()));
        // not while a move has it among the files it takes along
        seed(
            &s,
            "UPDATE jobs SET state = 'failed' WHERE id = 3;
             INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (4, 'relayout', 1, 'running', 0, 0);",
        );
        assert_eq!(remove(3).await, StatusCode::CONFLICT);
        assert!(audio.iter().all(|work| work.exists()));
        seed(&s, "DELETE FROM jobs WHERE id = 4");
        assert_eq!(remove(3).await, StatusCode::NO_CONTENT);
        assert!(!audio.iter().any(|work| work.exists()));
        // nor does it stay where the recording leaves the Library without its files
        std::fs::create_dir_all(&audio[1]).unwrap();
        seed(&s, "INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (5, 'transcribe', 1, 'failed', 0, 0)");
        assert_eq!(call(&s, "DELETE", "/history/1?delete_file=false", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(!audio[1].exists());
    }

    #[tokio::test]
    async fn lists_cancels_and_retries_jobs() {
        let s = crate::test_state();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, title) VALUES (1, 'vexa', 0, 'done', 'Boss rush'), (2, 'vexa', 0, 'done', NULL);
                 INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES
                    (1, 'transcribe', 1, 'running', 0, 0), (2, 'previews', 1, 'queued', 0, 0), (3, 'summarize', 1, 'failed', 0, 0),
                    (4, 'transcribe', 2, 'done', 0, 0), (5, 'verify', 2, 'done', 0, {0}), (6, 'summarize', 2, 'done', 0, {0}),
                    (7, 'transcode', 2, 'running', 0, 0);",
                crate::now()
            ),
        );
        let encoding = crate::transcode::Encoding {
            percent: 42,
            speed: 3.5,
            left_secs: Some(720),
            bytes: 840_000_000,
            final_bytes: Some(2_000_000_000),
        };
        s.encoding.lock().unwrap().insert(7, encoding);
        seed(&s, "INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (8, 'archive', 1, 'running', 0, 0)");
        let began = std::time::Instant::now() - std::time::Duration::from_secs(10);
        s.set_copied(1, crate::Step::Archiving, 370_000_000, 1_000_000_000, began);
        let moving = call(&s, "GET", "/jobs", None, None).await.json()[0].clone();
        assert_eq!((&moving["id"], &moving["percent"]), (&json!(8), &json!(37)));
        // the average since the copy began, a little less for each moment the test takes
        assert!((20_000_000..=37_000_000).contains(&moving["bytes_per_sec"].as_u64().unwrap()), "{moving}");
        // a cut says so too, and one whose file still has to be swapped can't be cancelled any more
        seed(&s, r#"UPDATE jobs SET kind = 'trim_start', arg = '{"at":20}' WHERE id = 8"#);
        s.progress.lock().unwrap().insert(1, crate::Progress { step: crate::Step::Trimming, percent: 41, bytes_per_sec: None });
        let cutting = call(&s, "GET", "/jobs", None, None).await.json()[0].clone();
        assert_eq!((&cutting["percent"], &cutting["queue"]), (&json!(41), &json!("files")));
        assert_eq!(cutting["bytes_per_sec"], json!(null));
        seed(&s, r#"UPDATE jobs SET state = 'queued', arg = '{"swap":{"second":null}}' WHERE id = 8"#);
        assert_eq!(call(&s, "DELETE", "/jobs/8", None, None).await.status, StatusCode::CONFLICT);
        seed(&s, "DELETE FROM jobs WHERE id = 8");
        let jobs = call(&s, "GET", "/jobs", None, None).await;
        assert_eq!(ids(&jobs), [7, 6, 3, 2, 1]); // routine and old ones that went fine aren't listed
        assert_eq!(call(&s, "GET", "/jobs/counts", None, None).await.json(), json!({ "running": 2, "queued": 1 }));
        assert_eq!((&jobs.json()[4]["title"], &jobs.json()[4]["encoding"]), (&json!("Boss rush"), &json!(null)));
        assert_eq!(
            jobs.json()[0]["encoding"],
            json!({ "percent": 42, "speed": 3.5, "left_secs": 720, "bytes": 840_000_000u64, "final_bytes": 2_000_000_000u64 })
        );
        assert_eq!(call(&s, "DELETE", "/jobs/1", None, None).await.status, StatusCode::CONFLICT);
        assert_eq!(call(&s, "DELETE", "/jobs/2", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "POST", "/jobs/3/retry", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<String>(&s, "SELECT state FROM jobs WHERE id = 3"), "queued");

        assert_eq!(call(&s, "POST", "/history/2/transcribe", None, None).await.body, "Turn on transcription in Settings first");
        s.set_setting("ai_engine", "cloud").unwrap();
        assert_eq!(call(&s, "POST", "/history/2/transcribe", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "POST", "/history/2/redownload", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE history_id = 2 AND state = 'queued'"), 2);
    }

    #[tokio::test]
    async fn reports_the_system_and_the_activity_log() {
        let s = crate::test_state();
        s.set_setting("backup_exported_at", "1234").unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO sessions(token_hash, role, expires_at) VALUES ('a', 'admin', {}), ('b', 'viewer', 0);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60)
                 INSERT INTO activity(id, at, kind, text) SELECT i, i, 'saved', 'Saved' FROM n;
                 UPDATE activity SET kind = 'raid' WHERE id % 10 = 0;",
                crate::now() + 3600
            ),
        );
        let system = call(&s, "GET", "/system", None, None).await.json();
        assert_eq!(
            (&system["tools"][4]["name"], &system["sessions"], &system["backup_exported_at"]),
            (&json!("whisper-cli"), &json!(1), &json!(1234))
        );
        let latest = call(&s, "GET", "/activity", None, None).await;
        assert_eq!((ids(&latest).len(), ids(&latest)[0]), (50, 60));
        assert_eq!(listed(&s, "/activity?before=3").await, [2, 1]);
        // only some kinds, also further back
        assert_eq!(listed(&s, "/activity?kinds=raid").await, [60, 50, 40, 30, 20, 10]);
        assert_eq!(listed(&s, "/activity?kinds=disk,raid&before=30").await, [20, 10]);
        assert_eq!(listed(&s, "/activity?kinds=saved").await[..2], [59, 58]);
        // kinds are only compared: a value that tries to be SQL or a path finds nothing
        assert_eq!(listed(&s, "/activity?kinds=%27%20OR%201%3D1--,..%2F,%25").await, [0i64; 0]);
    }

    #[tokio::test]
    async fn streams_what_changed() {
        use tokio_stream::StreamExt;
        let s = crate::test_state();
        let req = Request::get("/api/events").body(Body::empty()).unwrap();
        let res = super::guarded(&s).with_state(s.clone()).oneshot(req).await.unwrap();
        s.changed("history");
        let frame = res.into_body().into_data_stream().next().await.unwrap().unwrap();
        assert_eq!(&frame[..], b"data: history\n\n");
    }

    #[test]
    fn newer_compares_versions_part_by_part() {
        for (installed, latest) in [("8.6.3", "8.7.0"), ("2026.3.17", "2026.11.23"), ("8.9", "8.10"), ("8.6", "8.6.1")] {
            assert!(newer(installed, latest), "{installed} {latest}");
            assert!(!newer(latest, installed), "{latest} {installed}");
        }
        // yt-dlp says 2026.03.17 for what PyPI calls 2026.3.17
        for (installed, latest) in
            [("8.6", "8.6.0"), ("8.6.0", "8.6"), ("2026.03.17", "2026.3.17"), ("", "8.7.0"), ("8.6.3+4.gabc", "8.7.0")]
        {
            assert!(!newer(installed, latest), "{installed} {latest}");
        }
        assert!(!newer("8.6.3", "newest"));
    }

    /// A folder shaped like a Python environment with `tool` in it; `bin` is `Scripts` on Windows.
    fn venv(name: &str, bin: &str, files: [&str; 2]) -> PathBuf {
        let dir = test_dir(name);
        std::fs::create_dir(dir.join(bin)).unwrap();
        std::fs::write(dir.join("pyvenv.cfg"), "").unwrap();
        for file in files {
            std::fs::write(dir.join(bin).join(file), "").unwrap();
        }
        dir
    }

    /// The environment with yt-dlp this system would have.
    fn own_venv(name: &str) -> PathBuf {
        if cfg!(windows) { venv(name, "Scripts", ["yt-dlp.exe", "python.exe"]) } else { venv(name, "bin", ["yt-dlp", "python"]) }
    }

    fn bin(venv: &Path) -> PathBuf {
        venv.join(if cfg!(windows) { "Scripts" } else { "bin" })
    }

    /// `s` finding its tools in `path` alone, in the Docker image or not.
    fn running(mut s: crate::St, path: &Path, in_image: bool) -> crate::St {
        let state = std::sync::Arc::get_mut(&mut s).unwrap();
        (state.path, state.in_image) = (path.into(), in_image);
        s
    }

    #[test]
    fn finds_the_environment_a_tool_lives_in() {
        let unix = venv("venv-unix", "bin", ["streamlink", "python"]);
        assert_eq!(environment(&unix.join("bin/streamlink")), Some(unix.join("bin").join("python")));
        let windows = venv("venv-windows", "Scripts", ["yt-dlp.exe", "python.exe"]);
        assert_eq!(environment(&windows.join("Scripts/yt-dlp.exe")), Some(windows.join("Scripts").join("python.exe")));
        // the distribution's: a python beside the tool, but no environment
        std::fs::remove_file(unix.join("pyvenv.cfg")).unwrap();
        assert_eq!(environment(&unix.join("bin/streamlink")), None);
    }

    #[cfg(unix)]
    #[test]
    fn follows_a_link_to_the_tool_but_not_the_one_python_is() {
        let dir = venv("venv-linked", "bin", ["streamlink", "python3.14"]);
        std::os::unix::fs::symlink("python3.14", dir.join("bin/python")).unwrap();
        let link = test_dir("venv-link").join("streamlink");
        std::os::unix::fs::symlink(dir.join("bin/streamlink"), &link).unwrap();
        // what the link leads to is the system's Python, which knows nothing of the environment
        assert_eq!(environment(&link), Some(dir.canonicalize().unwrap().join("bin/python")));
    }

    async fn pypi() -> crate::St {
        let version = |v: &'static str| get(move || async move { Json(json!({ "info": { "version": v }, "releases": {} })) });
        let app = Router::new().route("/pypi/streamlink/json", version("8.7.0")).route("/pypi/yt-dlp/json", version("2026.11.23"));
        crate::mock_state(&crate::test_serve(app).await)
    }

    #[tokio::test]
    async fn checks_pypi_for_newer_versions() {
        let dir = own_venv("check-venv");
        #[cfg(unix)]
        script(&dir.join("bin/yt-dlp"), "echo 2026.03.17");
        let s = running(pypi().await, &bin(&dir), false);
        let answer = call(&s, "POST", "/system/tools/check", None, None).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let tools = answer.json();
        assert_eq!((&tools[0]["name"], &tools[0]["latest"]), (&json!("streamlink"), &json!("8.7.0")));
        assert_eq!((&tools[1]["name"], &tools[1]["latest"]), (&json!("yt-dlp"), &json!("2026.11.23")));
        // on Windows a script can't stand in for yt-dlp.exe
        #[cfg(unix)]
        {
            assert_eq!((&tools[1]["installed"], &tools[1]["newer"]), (&json!("2026.03.17"), &json!(true)));
            assert_eq!((&tools[0]["installed"], &tools[0]["newer"]), (&json!(null), &json!(false)));
            // updated by hand meanwhile: the next check sees it
            script(&dir.join("bin/yt-dlp"), "echo 2026.11.23");
            let tools = call(&s, "POST", "/system/tools/check", None, None).await.json();
            assert_eq!((&tools[1]["installed"], &tools[1]["newer"]), (&json!("2026.11.23"), &json!(false)));
            assert_eq!(call(&s, "GET", "/system", None, None).await.json()["tools"][1]["version"], json!("2026.11.23"));
        }
    }

    #[tokio::test]
    async fn says_when_pypi_cant_be_reached() {
        // one of the two is enough
        let app = Router::new()
            .route("/pypi/streamlink/json", get(|| async { Json(json!({ "info": { "version": "8.7.0" } })) }))
            .route("/pypi/yt-dlp/json", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }));
        let s = crate::mock_state(&crate::test_serve(app).await);
        let answer = call(&s, "POST", "/system/tools/check", None, None).await;
        assert_eq!((answer.status, answer.body.as_str()), (StatusCode::BAD_GATEWAY, "Can't reach PyPI to check for updates"));
    }

    #[tokio::test]
    async fn refuses_updates_in_the_image_and_for_other_tools() {
        let dir = own_venv("image-venv");
        let update = |tool: &str| Some(json!({ "tool": tool }));
        let s = running(crate::test_state(), &bin(&dir), true);
        for (path, body) in [("/system/tools/check", None), ("/system/tools/update", update("yt-dlp"))] {
            let answer = call(&s, "POST", path, body, None).await;
            assert_eq!((answer.status, answer.body.as_str()), (StatusCode::CONFLICT, "Streamlink and yt-dlp are updated with the image"));
        }
        let system = call(&s, "GET", "/system", None, None).await.json();
        assert_eq!(system["in_image"], json!(true));
        assert!(system["tools"].as_array().unwrap().iter().all(|t| t["updatable"] == json!(false)), "{system}");

        let s = running(crate::test_state(), &bin(&dir), false);
        for tool in ["ffmpeg", "pip", "yt-dlp[default]", "--index-url=https://evil.example", ""] {
            assert_eq!(call(&s, "POST", "/system/tools/update", update(tool), None).await.status, StatusCode::BAD_REQUEST, "{tool}");
        }
        let system = call(&s, "GET", "/system", None, None).await.json();
        assert_eq!(system["in_image"], json!(false));
        let updatable: Vec<&str> = system["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["updatable"] == json!(true))
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(updatable, ["yt-dlp"]);
        // the check leaves nothing behind
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let answer = call(&s, "POST", "/system/tools/update", update("streamlink"), None).await;
        assert_eq!(
            (answer.status, answer.body.as_str()),
            (StatusCode::CONFLICT, "This tool isn't installed in a Python environment Tapedeck can update")
        );
    }

    #[tokio::test]
    async fn one_update_at_a_time() {
        let s = running(crate::test_state(), &bin(&own_venv("busy-venv")), false);
        let update = || call(&s, "POST", "/system/tools/update", Some(json!({ "tool": "yt-dlp" })), None);
        let running = s.updating.lock().await;
        let answer = update().await;
        assert_eq!((answer.status, answer.body.as_str()), (StatusCode::CONFLICT, "An update is already running"));
        drop(running);
        // the empty file that stands in for python doesn't start, and what failed doesn't hold up the next try
        for _ in 0..2 {
            let answer = update().await;
            assert_eq!(answer.status, StatusCode::BAD_GATEWAY, "{}", answer.body);
            assert!(answer.body.starts_with("Failed to start pip: "), "{}", answer.body);
        }
    }

    /// An executable shell script at `path`. Another process puts it there: a file this one had open for writing can't
    /// be run ("text file busy") while a child another test just started still has it open too.
    #[cfg(unix)]
    fn script(path: &Path, body: &str) {
        let text = path.with_extension("txt");
        std::fs::write(&text, format!("#!/bin/sh\n{body}\n")).unwrap();
        assert!(std::process::Command::new("install").args(["-m", "755"]).args([&text, path]).status().unwrap().success());
    }

    // on Windows a script can't stand in for python.exe
    #[cfg(unix)]
    #[tokio::test]
    async fn updates_a_tool_with_pip() {
        let dir = own_venv("pip-venv");
        let (version, args) = (dir.join("version"), dir.join("args"));
        std::fs::write(&version, "2026.03.17\n").unwrap();
        script(&dir.join("bin/yt-dlp"), &format!("read -r v < '{}'; echo \"$v\"", version.display()));
        let pip = |rest: &str| script(&dir.join("bin/python"), &format!("printf '%s\\n' \"$@\" > '{}'\n{rest}", args.display()));
        let s = running(crate::test_state(), &bin(&dir), false);
        let update = || call(&s, "POST", "/system/tools/update", Some(json!({ "tool": "yt-dlp" })), None);
        let entries = || one::<String>(&s, "SELECT COALESCE(group_concat(kind || ': ' || text), '') FROM activity");

        pip(&format!("echo 2026.11.23 > '{}'", version.display()));
        // the second finds nothing newer, which is no news
        for _ in 0..2 {
            let answer = update().await;
            assert_eq!((answer.status, answer.json()), (StatusCode::OK, json!({ "version": "2026.11.23" })));
            assert_eq!(std::fs::read_to_string(&args).unwrap(), "-m\npip\ninstall\n--upgrade\nyt-dlp[default]\n");
            assert_eq!(entries(), "tools: Updated yt-dlp from 2026.03.17 to 2026.11.23");
        }

        // failed halfway: pip's last line, and the version that is there now
        pip(&format!("echo 2026.11.30 > '{}'; echo first >&2; echo 'ERROR: no space left' >&2; echo >&2; exit 1", version.display()));
        let answer = update().await;
        assert_eq!((answer.status, answer.body.as_str()), (StatusCode::BAD_GATEWAY, "ERROR: no space left"));
        assert_eq!(call(&s, "GET", "/system", None, None).await.json()["tools"][1]["version"], json!("2026.11.30"));
        assert_eq!(entries(), "tools: Updated yt-dlp from 2026.03.17 to 2026.11.23");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pip_that_takes_too_long_goes_with_its_children() {
        let dir = own_venv("slow-venv");
        let late = dir.join("late");
        script(&dir.join("bin/python"), &format!("(sleep 1; echo > '{}') & wait", late.display()));
        let stopped = super::pip(&dir.join("bin/python"), "streamlink", std::time::Duration::from_millis(300)).await;
        assert_eq!(stopped.unwrap_err(), "The update was stopped: pip took longer than 5 minutes");
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(!late.exists());
    }

    #[tokio::test]
    async fn lists_the_services_and_what_they_can_do() {
        let s = crate::test_state();
        let ids = async || {
            let list = call(&s, "GET", "/services", None, None).await.json();
            (list.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>(), list)
        };
        let (built_in, list) = ids().await;
        assert_eq!(built_in, ["twitch", "youtube", "kick", "other"]);
        let youtube = &list[1];
        assert_eq!(
            (&youtube["prefix"], &youtube["hosts"], &youtube["channel_url"]),
            (&json!("yt:"), &json!(["youtube.com", "youtu.be"]), &json!("https://www.youtube.com/channel/{channel}"))
        );
        assert_eq!(
            (&youtube["chat"], &youtube["vods"], &youtube["from_start"], &youtube["search"]),
            (&json!(true), &json!(true), &json!(true), &json!(false))
        );
        // 1440p needs a personal token
        assert!(!list[0]["qualities"].as_array().unwrap().contains(&json!("1440p")));
        s.set_setting("oauth_token", "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5").unwrap();
        assert!(ids().await.1[0]["qualities"].as_array().unwrap().contains(&json!("1440p")));

        seed(&s, "INSERT INTO history(login, started_at, status) VALUES ('zx:one', 0, 'done')");
        let (with_missing, list) = ids().await;
        assert!(crate::auth::allowed(true, Some(crate::auth::Role::Viewer), &axum::http::Method::GET, "/services").is_ok());
        assert_eq!(with_missing.last().unwrap(), "missing");
        assert_eq!(
            (&list[4]["name"], &list[4]["channel_url"], &list[4]["built_in"]),
            (&json!("Not installed"), &json!(null), &json!(false))
        );
    }
}
