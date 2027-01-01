use super::*;
use crate::chat::Placed;
use crate::cut::Cut;
use std::collections::HashMap;
use tower::ServiceExt;

/// Fills in the size so far of entries that aren't saved yet; reads the disk, so call it without the DB lock.
async fn fill_unsaved_bytes(s: &St, entries: &mut [HistoryOut]) {
    for h in entries.iter_mut().filter(|h| h.bytes.is_none() && matches!(h.status.as_str(), "recording" | "processing")) {
        if let Some(file) = &h.file {
            h.bytes = Some(s.folder_size(std::path::Path::new(file)).await as i64);
        }
    }
}

/// How a recording that isn't saved yet is getting on.
#[derive(Serialize)]
struct LiveState {
    /// False between two parts (a crash, a private show), while the recording goes on.
    capturing: bool,
    /// Why its stream is on but can't be recorded, as of the last check (`services::held`).
    held: Option<String>,
    /// While nothing is captured: since when, its last part's end. The video so far ends there.
    idle_since: Option<i64>,
    /// When it is saved unless its stream comes back: its last end (`last_end!`) plus the channel's wait.
    saved_at: Option<i64>,
    /// The recording limit holds it back: it goes on when a slot is free.
    limited: bool,
    /// `limited`, and its disk is too full for a part: no slot helps until there is room.
    disk_full: bool,
    /// The word in its title that its channel's rules pause it for: while it runs out (`pause_at`) and while paused.
    pause_word: Option<String>,
    /// While it runs out: when its capture pauses.
    pause_at: Option<i64>,
}

/// What the captures and held streams are doing, taken before the database is locked: each capture's run-out,
/// if it has one, by history id, and the channels the recording limit holds back whose disk is full.
struct Running {
    capturing: std::collections::HashMap<i64, Option<(i64, String)>>,
    held: std::collections::HashMap<String, String>,
    full: std::collections::HashSet<String>,
}

impl Running {
    fn now(s: &St) -> Self {
        let capturing = s.recordings.lock().unwrap().iter().map(|(id, r)| (*id, r.pausing.clone())).collect();
        Running { capturing, held: services::held(s), full: recorder::limited_without_room(s) }
    }

    fn state(&self, db: &rusqlite::Connection, id: i64, login: &str) -> rusqlite::Result<LiveState> {
        let capturing = self.capturing.contains_key(&id);
        let held = self.held.get(login).cloned();
        let (pause_at, pause_word, limited) = match self.capturing.get(&id) {
            Some(pausing) => {
                let (at, word) = pausing.clone().unzip();
                (at, word, false)
            }
            None => db.query_row("SELECT paused_for, limited_at IS NOT NULL FROM history WHERE id = ?1", [id], |r| {
                Ok((None, r.get(0)?, r.get(1)?))
            })?,
        };
        let (idle_since, last_end): (Option<i64>, Option<i64>) = if capturing {
            (None, None)
        } else {
            let ended = concat!("SELECT MAX(ended_at), ", last_end!("?1"), " FROM recording_parts WHERE history_id = ?1");
            db.query_row(ended, [id], |r| Ok((r.get(0)?, r.get(1)?)))?
        };
        // a stream that is on but can't be recorded, a recording paused for its title or held back by the limit, isn't waited for
        let saved_at = if held.is_some() || pause_word.is_some() || limited {
            None
        } else {
            last_end.map(|end| end + channels::rules(db, login).resume_secs())
        };
        let disk_full = limited && self.full.contains(login);
        Ok(LiveState { capturing, held, idle_since, saved_at, limited, disk_full, pause_word, pause_at })
    }

    fn fill(&self, db: &rusqlite::Connection, entries: &mut [HistoryOut]) -> rusqlite::Result<()> {
        for h in entries.iter_mut().filter(|h| h.status == "recording") {
            h.live = Some(self.state(db, h.id, &h.login)?);
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(super) struct RecordingOut {
    login: String,
    /// The Twitch stream or YouTube video being captured.
    stream_id: String,
    display_name: String,
    quality: String,
    started_at: i64,
    history_id: i64,
    /// Size of the file so far.
    bytes: Option<u64>,
    /// What the stream shows now (title, game, viewers) as of the last poll.
    title: Option<String>,
    game_name: Option<String>,
    viewer_count: Option<i64>,
    /// When the stream went live, where that can be trusted.
    stream_started_at: Option<i64>,
    /// Seconds the video lacks so far: gaps that weren't filled.
    missing: i64,
    /// Whether the asking viewer starred it.
    starred: bool,
    chapters: Vec<finalize::Chapter>,
    #[serde(flatten)]
    live: LiveState,
    /// Fetching what it missed, while it records (YouTube).
    progress: Option<crate::Progress>,
    profile_image_url: Option<String>,
}

pub(super) async fn list_recordings(State(s): State<St>, headers: axum::http::HeaderMap) -> ApiResult<Vec<RecordingOut>> {
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let mut recs: Vec<_> = s
        .recordings
        .lock()
        .unwrap()
        .values()
        .map(|r| {
            (r.login.clone(), r.stream_id.clone(), r.history_id, r.started_at, r.display_name.clone(), r.quality.clone(), r.dir.clone())
        })
        .collect();
    let progress = s.progress.lock().unwrap().clone();
    let running = Running::now(&s);
    let (mut out, dirs) = {
        let db = s.db.lock().unwrap();
        let waiting: Vec<_> = db
            .prepare(
                "SELECT login, COALESCE(stream_id, ''), id, started_at, COALESCE(display_name, login), COALESCE(quality, 'best'), file
                 FROM history WHERE status = 'recording'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    std::path::PathBuf::from(r.get::<_, Option<String>>(6)?.unwrap_or_default()),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for w in waiting {
            if !recs.iter().any(|r| r.2 == w.2) {
                recs.push(w);
            }
        }
        let (mut out, mut dirs) = (Vec::new(), Vec::new());
        for (login, stream_id, history_id, started_at, display_name, quality, dir) in recs {
            let (title, game_name, viewer_count) = db
                .query_row(
                    "SELECT title, game_name, viewer_count FROM stream_events WHERE history_id = ?1 ORDER BY at DESC LIMIT 1",
                    [history_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?
                .unwrap_or_default();
            let (stream_started_at, profile_image_url, missing, starred) = db
                .query_row(
                    concat!(
                        "SELECT ",
                        stream_start!(),
                        ", ",
                        picture!("history.login"),
                        ", ",
                        missing!(),
                        ", EXISTS(SELECT 1 FROM stars WHERE history_id = history.id AND viewer = ?2) FROM history WHERE id = ?1"
                    ),
                    params![history_id, viewer],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?
                .unwrap_or_default();
            out.push(RecordingOut {
                live: running.state(&db, history_id, &login)?,
                chapters: finalize::history_chapters(&db, history_id, started_at, crate::now())?,
                bytes: None,
                login,
                stream_id,
                display_name,
                quality,
                started_at,
                history_id,
                title,
                game_name,
                viewer_count,
                stream_started_at,
                missing,
                starred,
                progress: progress.get(&history_id).copied(),
                profile_image_url,
            });
            dirs.push(dir);
        }
        (out, dirs)
    };
    for (r, dir) in out.iter_mut().zip(dirs) {
        r.bytes = Some(s.folder_size(&dir).await);
    }
    out.sort_by(|a, b| a.login.cmp(&b.login));
    Ok(Json(out))
}

#[derive(Serialize)]
pub(super) struct HistoryOut {
    id: i64,
    login: String,
    display_name: String,
    stream_id: Option<String>,
    title: Option<String>,
    quality: Option<String>,
    file: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
    bytes: Option<i64>,
    status: String,
    error: Option<String>,
    /// What its files are going through: fetching what the capture missed, or joining (`processing`).
    progress: Option<crate::Progress>,
    /// When the stream went live, where that can be trusted.
    stream_started_at: Option<i64>,
    /// Twitch's id of the channel (its emotes are looked up by it).
    user_id: Option<String>,
    /// Whether the asking viewer starred it.
    starred: bool,
    /// Whether anyone did, which keeps it from cleanup. Admins only: with two people it would tell one what the other
    /// starred.
    #[serde(skip_serializing_if = "Option::is_none")]
    starred_by_anyone: Option<bool>,
    /// Whether someone other than the asking admin did, so removing everyone's stars changes more than their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    starred_by_others: Option<bool>,
    /// How many share links open it or one of its clips. Admins only: what was shared is theirs to know.
    #[serde(skip_serializing_if = "Option::is_none")]
    shares: Option<i64>,
    /// In the trash since.
    deleted_at: Option<i64>,
    /// When its original turned out to be gone (a video removed from YouTube, a Twitch or Kick VOD that ran out):
    /// this is the only copy.
    source_gone_at: Option<i64>,
    profile_image_url: Option<String>,
    /// Whether it has a transcript, so its menu offers to make one only when not.
    transcript: bool,
    /// While it records.
    live: Option<LiveState>,
    /// Transcoded, or found not to get smaller (or to be in that codec already).
    transcoded: bool,
    /// What the transcode that replaced its file did.
    transcode: Option<TranscodeOut>,
    /// Seconds between start and end that the video lacks: gaps that weren't filled.
    missing: i64,
    /// The saved video's, like 1080p60.
    resolution: Option<String>,
    /// Scrub preview sheets (`library::PREVIEW_*` describes them); 0 while there are none.
    previews: i64,
    /// When they were made: the sheets' URLs carry it, so they can be cached for good.
    previews_at: i64,
    /// When its thumbnail was last thrown away to be made again (0: never): its URL carries it for the same reason.
    thumbnail_at: i64,
    /// Whether its file is below the archive folder; left out while none is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
    /// Where the asking viewer stopped watching, in seconds.
    position: Option<f64>,
    /// When the asking viewer last stopped past 90 % of its video, while its position is there.
    watched_at: Option<i64>,
    /// With `category`: where its video gets to that category, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    category_at: Option<i64>,
    /// Its channel's own address, while that is kept: another site's, or the page its extension names.
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

#[derive(Serialize)]
struct TranscodeOut {
    encoder: String,
    /// The quality arguments it ran with.
    args: String,
    /// The size before.
    original_bytes: i64,
    /// The resolution before, like 1080p60; unknown for older transcodes.
    original_resolution: Option<String>,
}

const HISTORY_COLUMNS: &str = concat!(
    "id, login, COALESCE(display_name, login), stream_id, title, quality, file, started_at,
    ended_at, bytes, status, error, ",
    stream_start!(),
    ", user_id, deleted_at, source_gone_at, ",
    picture!("history.login"),
    ", EXISTS(SELECT 1 FROM transcript_segments WHERE history_id = history.id), transcoded, transcode_encoder, transcode_args, original_bytes, ",
    missing!(),
    ", resolution, previews, previews_at, (SELECT url FROM sites WHERE login = history.login
        UNION ALL SELECT url FROM channel_pages WHERE login = history.login), original_resolution, thumbnail_at"
);

/// What `history_row` needs besides the row, read before the database is locked for the rows.
struct Known {
    /// Whose progress and stars the rows show (`auth::viewer`).
    viewer: String,
    progress: std::collections::HashMap<i64, crate::Progress>,
    folders: storage::Folders,
    /// The viewer's positions: recording → (position, watched_at).
    watching: std::collections::HashMap<i64, (f64, Option<i64>)>,
    /// The recordings the viewer starred.
    starred: std::collections::HashSet<i64>,
    /// How many people starred each recording, for admins only.
    stars: Option<std::collections::HashMap<i64, i64>>,
    /// How many share links each has, for admins only.
    shares: Option<std::collections::HashMap<i64, i64>>,
}

impl Known {
    fn now(s: &St, headers: &axum::http::HeaderMap) -> rusqlite::Result<Self> {
        // both lock the db: not while holding it below
        let viewer = auth::viewer(s, headers);
        let admin = auth::role_of(s, headers) == auth::Role::Admin;
        let (watching, starred, stars, shares) = {
            let db = s.db.lock().unwrap();
            let watching = db
                .prepare(concat!(
                    "SELECT w.history_id, w.position, CASE WHEN ",
                    watched!(),
                    " THEN w.updated_at END FROM watch_progress w JOIN history ON history.id = w.history_id WHERE w.viewer = ?1"
                ))?
                .query_map([&viewer], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
                .collect::<rusqlite::Result<_>>()?;
            let starred = db
                .prepare("SELECT history_id FROM stars WHERE viewer = ?1")?
                .query_map([&viewer], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let counts = |sql: &str| -> rusqlite::Result<_> {
                db.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()
            };
            let stars = admin.then(|| counts("SELECT history_id, COUNT(*) FROM stars GROUP BY history_id")).transpose()?;
            let shares = admin.then(|| counts(super::shares::PER_RECORDING)).transpose()?;
            (watching, starred, stars, shares)
        };
        let progress = s.progress.lock().unwrap().clone(); // let go before `Folders::read` locks the db
        Ok(Known { viewer, progress, folders: storage::Folders::read(s), watching, starred, stars, shares })
    }
}

fn history_row(r: &rusqlite::Row, known: &Known) -> rusqlite::Result<HistoryOut> {
    let id = r.get(0)?;
    let file: Option<String> = r.get(6)?;
    let (position, watched_at) = known.watching.get(&id).map_or((None, None), |&(p, w)| (Some(p), w));
    let starred = known.starred.contains(&id);
    let stars = known.stars.as_ref().map(|all| all.get(&id).copied().unwrap_or(0));
    Ok(HistoryOut {
        position,
        watched_at,
        category_at: None,
        archived: known.folders.archived(file.as_deref().map(std::path::Path::new)),
        id,
        login: r.get(1)?,
        display_name: r.get(2)?,
        stream_id: r.get(3)?,
        title: r.get(4)?,
        quality: r.get(5)?,
        file,
        started_at: r.get(7)?,
        ended_at: r.get(8)?,
        bytes: r.get(9)?,
        status: r.get(10)?,
        error: r.get(11)?,
        progress: known.progress.get(&id).copied(),
        stream_started_at: r.get(12)?,
        user_id: r.get(13)?,
        starred,
        starred_by_anyone: stars.map(|n| n > 0),
        starred_by_others: stars.map(|n| n > i64::from(starred)),
        shares: known.shares.as_ref().map(|all| all.get(&id).copied().unwrap_or(0)),
        deleted_at: r.get(14)?,
        source_gone_at: r.get(15)?,
        profile_image_url: r.get(16)?,
        transcript: r.get(17)?,
        live: None,
        transcoded: r.get(18)?,
        transcode: match (r.get(19)?, r.get(20)?, r.get(21)?) {
            (Some(encoder), Some(args), Some(original_bytes)) => {
                Some(TranscodeOut { encoder, args, original_bytes, original_resolution: r.get(27)? })
            }
            _ => None,
        },
        missing: r.get(22)?,
        resolution: r.get(23)?,
        previews: r.get(24)?,
        previews_at: r.get(25)?,
        thumbnail_at: r.get(28)?,
        url: r.get::<_, Option<String>>(26)?.map(|url| crate::sites::without_secrets(&url)),
    })
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    login: Option<String>,
    /// Comma-separated: only recordings with one of these statuses.
    status: Option<String>,
    /// Part of the title or channel name.
    q: Option<String>,
    /// Only entries older than this id, for paging.
    before: Option<i64>,
    limit: Option<i64>,
    /// Only starred ones.
    #[serde(default)]
    starred: bool,
    /// Started in this range (unix seconds), for the calendar.
    from: Option<i64>,
    to: Option<i64>,
    /// The ones in the trash instead of the others.
    #[serde(default)]
    trashed: bool,
    /// Only those whose original is no longer online (`source_gone_at`).
    #[serde(default)]
    only_copy: bool,
    /// Comma-separated: only recordings of these services (`twitch`, `youtube` …).
    services: Option<String>,
    /// Only those the asking viewer has (not) watched or started.
    watched: Option<Watched>,
    /// Only those that were in this category at some point; empty: any.
    category: Option<String>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Watched {
    No,
    Started,
    Yes,
}

impl Watched {
    fn name(self) -> &'static str {
        match self {
            Watched::No => "no",
            Watched::Started => "started",
            Watched::Yes => "yes",
        }
    }
}

/// SQL for "`login` is a channel of one of `services`", telling them apart by prefix as `Platform::of` does. Made of
/// the platforms' own prefixes alone, never of what a request sent.
pub(super) fn of_services(services: &[Platform]) -> String {
    let has = |prefix: &str| format!("login LIKE '{prefix}%'");
    let is = |platform: &Platform| match platform {
        Platform::Twitch => "instr(login, ':') = 0".to_string(),
        Platform::Missing(_) => {
            let installed: Vec<String> = Platform::installed().iter().map(|p| p.prefix()).filter(|p| !p.is_empty()).map(has).collect();
            format!("(instr(login, ':') > 0 AND NOT ({}))", installed.join(" OR "))
        }
        installed => has(installed.prefix()),
    };
    if services.is_empty() { "0".into() } else { format!("({})", services.iter().map(is).collect::<Vec<_>>().join(" OR ")) }
}

/// Recordings by when they started, newest first (a VOD downloaded later sorts in at its stream's day): 100 by
/// default, all of one channel with `?login=`, or `limit` (max. 500); `before` pages on from the entry with that id, and
/// from the ids below it once that entry is removed: its start is gone with it, and an empty page would end the list.
pub(super) async fn list_history(
    State(s): State<St>,
    Query(q): Query<HistoryQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Vec<HistoryOut>> {
    let known = Known::now(&s, &headers)?;
    let limit = match (q.limit, &q.login) {
        (Some(n), _) => n.clamp(1, 500),
        (None, Some(_)) => -1, // -1: no limit in SQLite
        (None, None) => 100,
    };
    // SQLite's lower() folds only ASCII, so the term must not fold more: "Über" then finds "Über" at least
    let search = q.q.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_ascii_lowercase);
    // names that aren't a service are left out, so a list of only those shows nothing
    let services = q.services.as_deref().map_or("1".into(), |names| {
        of_services(&names.split(',').filter_map(|name| super::schedules::service(name).ok()).collect::<Vec<_>>())
    });
    let category = q.category.filter(|name| !name.is_empty());
    let in_category = match &category {
        Some(name) => {
            let ids = by_category(&s, q.trashed).await?.remove(name).unwrap_or_default();
            format!("id IN ({})", ids.iter().map(i64::to_string).collect::<Vec<_>>().join(","))
        }
        None => "1".into(),
    };
    let running = Running::now(&s);
    let mut rows = {
        let db = s.db.lock().unwrap();
        let mut rows: Vec<HistoryOut> = db
            .prepare(&format!(
                "SELECT {HISTORY_COLUMNS} FROM history
                 WHERE (?1 IS NULL OR login = ?1) AND (?2 IS NULL OR instr(',' || ?2 || ',', ',' || status || ',') > 0)
                   AND (?3 IS NULL OR (started_at, id) < (SELECT started_at, id FROM history WHERE id = ?3)
                     OR (id < ?3 AND NOT EXISTS(SELECT 1 FROM history WHERE id = ?3)))
                   AND (?4 IS NULL OR instr(lower(COALESCE(title, '') || ' ' || COALESCE(display_name, login)), ?4) > 0)
                   AND (?6 = 0 OR EXISTS(SELECT 1 FROM stars WHERE stars.history_id = history.id AND stars.viewer = ?12)) AND (?7 IS NULL OR started_at >= ?7) AND (?8 IS NULL OR started_at < ?8)
                   AND (deleted_at IS NOT NULL) = ?9 AND (?10 = 0 OR source_gone_at IS NOT NULL) AND {services} AND {in_category}
                   AND (?11 IS NULL
                     OR (?11 = 'yes' AND EXISTS(SELECT 1 FROM watch_progress w WHERE w.history_id = history.id AND w.viewer = ?12 AND {watched}))
                     OR (?11 = 'started' AND EXISTS(SELECT 1 FROM watch_progress w WHERE w.history_id = history.id AND w.viewer = ?12 AND {started}))
                     OR (?11 = 'no' AND NOT EXISTS(SELECT 1 FROM watch_progress w WHERE w.history_id = history.id AND w.viewer = ?12 AND {watched})))
                 ORDER BY started_at DESC, id DESC LIMIT ?5",
                watched = watched!(),
                started = started!(),
            ))?
            .query_map(
                params![q.login, q.status, q.before, search, limit, q.starred, q.from, q.to, q.trashed, q.only_copy, q.watched.map(Watched::name), known.viewer],
                |r| history_row(r, &known),
            )?
            .collect::<rusqlite::Result<_>>()?;
        running.fill(&db, &mut rows)?;
        rows
    };
    if let Some(name) = &category {
        for h in &mut rows {
            h.category_at = category_at(&s.db.lock().unwrap(), h, name)?;
            // each reads all of a recording's polls: others get their turn with the database in between
            tokio::task::yield_now().await;
        }
    }
    fill_unsaved_bytes(&s, &mut rows).await;
    Ok(Json(rows))
}

/// Where the video of `h` first gets to `category`, in seconds, by its chapters: none for one that only showed while
/// nothing was captured.
fn category_at(db: &rusqlite::Connection, h: &HistoryOut, category: &str) -> rusqlite::Result<Option<i64>> {
    let gaps = gaps_of(db, h.id, h.started_at)?;
    let chapters = finalize::history_chapters(db, h.id, h.started_at, h.ended_at.unwrap_or_else(crate::now))?;
    if chapters.is_empty() {
        return Ok(Some(0)); // it is the only one
    }
    let chapters = finalize::into_video(chapters, |offset| capture::video_offset(offset, &gaps));
    Ok(chapters.iter().find(|c| c.title == category).map(|c| c.start))
}

#[derive(Deserialize)]
pub(super) struct CategoriesQuery {
    /// Those of the trash instead of the others.
    #[serde(default)]
    trashed: bool,
}

/// The categories `/history?category=` finds something for.
pub(super) async fn list_categories(State(s): State<St>, Query(q): Query<CategoriesQuery>) -> ApiResult<Vec<String>> {
    Ok(Json(by_category(&s, q.trashed).await?.into_keys().collect()))
}

#[derive(Serialize)]
pub(super) struct HistoryDetail {
    #[serde(flatten)]
    entry: HistoryOut,
    #[serde(flatten)]
    beside: Beside,
    /// The latest transcript or summary job that isn't done.
    job: Option<JobOut>,
    /// What the last integrity check found wrong with the file.
    damaged: Option<String>,
    /// Whether its Twitch VOD can replace the file (`transcode::redownload`).
    redownloadable: bool,
    /// Whether its file isn't yet what the rest says, after a cut (`storage::cut_pending`).
    cut_pending: bool,
}

/// What is known of a recording beside its video.
#[derive(Serialize)]
pub(super) struct Beside {
    pub chapters: Vec<finalize::Chapter>,
    /// The stream's titles, when its channel keeps track of them (`Rules::track_titles`).
    pub titles: Vec<finalize::Chapter>,
    /// `[seconds from the start of the recording, viewers]` per poll: stream time, like the gaps, so a
    /// gap the video leaves out keeps its viewers.
    pub viewers: Vec<(i64, i64)>,
    pub gaps: Vec<GapOut>,
    /// `{summary, moments: [{at, text}]}` once summarized.
    pub summary: Option<Value>,
}

/// A stretch of the stream that the capture missed; times in seconds from the start of the recording.
#[derive(Serialize)]
pub(super) struct GapOut {
    pub from: i64,
    pub to: i64,
    pub cause: String,
    /// Why the stream couldn't be recorded, for a `held` gap.
    pub held: Option<String>,
    pub filled: bool,
    /// Where it is in the video, which leaves out the gaps that weren't filled.
    pub at: i64,
}

pub(super) async fn history_detail(State(s): State<St>, Path(id): Path<i64>, headers: axum::http::HeaderMap) -> ApiResult<HistoryDetail> {
    let mut detail = load_detail(&s, id, &headers)?;
    fill_unsaved_bytes(&s, std::slice::from_mut(&mut detail.entry)).await;
    let entry = &detail.entry;
    // recordings from before previews get them the first time they're opened
    if entry.previews == 0
        && entry.status == "done"
        && entry.deleted_at.is_none()
        && entry.file.as_deref().is_some_and(|f| f.ends_with(".mp4"))
    {
        // one that failed (a file without video, say) isn't queued on every reload; Retry on the Jobs page still runs it
        let failed: bool = s.db.lock().unwrap().query_row(
            "SELECT COALESCE((SELECT state = 'failed' FROM jobs WHERE kind = 'previews' AND history_id = ?1 ORDER BY id DESC LIMIT 1), 0)",
            [id],
            |r| r.get(0),
        )?;
        if !failed {
            jobs::enqueue(&s, "previews", id)?;
        }
    }
    Ok(Json(detail))
}

fn load_detail(s: &St, id: i64, headers: &axum::http::HeaderMap) -> Result<HistoryDetail, ApiError> {
    let known = Known::now(s, headers)?;
    let running = Running::now(s);
    let db = s.db.lock().unwrap();
    let mut entry = db
        .query_row(&format!("SELECT {HISTORY_COLUMNS} FROM history WHERE id = ?1"), [id], |r| history_row(r, &known))
        .optional()?
        .ok_or_else(|| not_found("Recording not found"))?;
    running.fill(&db, std::slice::from_mut(&mut entry))?;
    let beside = beside(&db, id, &entry.login, entry.started_at, entry.ended_at.unwrap_or_else(crate::now))?;
    let damaged: Option<String> = db.query_row("SELECT damaged FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    let job = db
        .query_row(&format!("{JOB_SELECT} WHERE j.history_id = ?1 AND j.kind IN ('transcribe', 'summarize') AND j.state != 'done' ORDER BY j.id DESC LIMIT 1"), [id], job_row)
        .optional()?;
    let redownloadable = crate::transcode::redownloadable(&db, &entry.login, id)?;
    let cut_pending = storage::cut_pending(&db, id)?;
    Ok(HistoryDetail { entry, beside, job, damaged, redownloadable, cut_pending })
}

pub(super) fn beside(db: &rusqlite::Connection, id: i64, login: &str, started_at: i64, ended_at: i64) -> rusqlite::Result<Beside> {
    let mut gaps: Vec<GapOut> = db
        .prepare("SELECT from_at - ?2, to_at - ?2, cause, held, filled FROM gaps WHERE history_id = ?1 ORDER BY from_at")?
        .query_map([id, started_at], |r| {
            Ok(GapOut { from: r.get(0)?, to: r.get(1)?, cause: r.get(2)?, held: r.get(3)?, filled: r.get(4)?, at: 0 })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let spans: Vec<capture::Gap> = gaps.iter().map(|g| (g.from, g.to, g.filled)).collect();
    for g in &mut gaps {
        g.at = capture::video_offset(g.from.max(0), &spans);
    }
    // up to the end only: a stream that went on while its recording was paused for a word in the title keeps logging viewers after it
    let viewers = db
        .prepare(
            "SELECT at - ?2, viewer_count FROM stream_events WHERE history_id = ?1 AND viewer_count IS NOT NULL AND at <= ?3 ORDER BY at",
        )?
        .query_map([id, started_at, ended_at], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let at = |offset| capture::video_offset(offset, &spans);
    let chapters = finalize::without_lone_chapter(finalize::into_video(finalize::history_chapters(db, id, started_at, ended_at)?, at));
    let titles = if crate::channels::rules(db, login).track_titles() {
        finalize::into_video(finalize::history_titles(db, id, login, started_at, ended_at)?, at)
    } else {
        Vec::new()
    };
    let summary: Option<String> = db.query_row("SELECT summary FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    Ok(Beside { chapters, titles, viewers, gaps, summary: summary.and_then(|s| serde_json::from_str(&s).ok()) })
}

#[derive(Deserialize)]
pub(super) struct MediaQuery {
    #[serde(default)]
    pub download: bool,
}

/// The recorded file, with Range support for seeking. Looked up by id, so no path comes from the client.
pub(super) async fn history_media(
    State(s): State<St>,
    Path(id): Path<i64>,
    Query(q): Query<MediaQuery>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let file: String =
        s.db.lock()
            .unwrap()
            .query_row("SELECT file FROM history WHERE id = ?1 AND status IN ('done', 'failed')", [id], |r| r.get(0))
            .optional()?
            .flatten()
            // one that couldn't be joined keeps its parts, and their folder is no video
            .filter(|file| !std::path::Path::new(file).is_dir())
            .ok_or_else(|| not_found("No finished recording"))?;
    serve_file(std::path::PathBuf::from(file), q.download, None, req).await
}

/// A file with Range support (for seeking), as an attachment when `download`, saved as `name` if given.
pub(super) async fn serve_file(
    path: std::path::PathBuf,
    download: bool,
    name: Option<&str>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let Ok(res) = tower_http::services::ServeFile::new(&path).oneshot(req).await;
    let mut res = res.into_response();
    let name = name.map(str::to_string).or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()));
    if let (true, Some(value)) = (download, name.and_then(|n| header::HeaderValue::from_str(&attachment(&n)).ok())) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(res)
}

/// `Content-Disposition` for saving as `name`. A name beyond ASCII also goes percent-encoded in `filename*`
/// (RFC 6266), since browsers read a plain `filename` as Latin-1.
fn attachment(name: &str) -> String {
    // without what a header or a path can't hold
    let name: String = name.chars().map(|c| if matches!(c, '"' | '/' | '\\') || c.is_control() { '_' } else { c }).collect();
    if name.is_ascii() {
        return format!("attachment; filename=\"{name}\"");
    }
    let fallback: String = name.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
    let encoded: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[derive(Deserialize)]
pub(super) struct LiveQuery {
    /// LL-HLS: the segment, and the part of it, a player wants next.
    #[serde(rename = "_HLS_msn")]
    msn: Option<usize>,
    #[serde(rename = "_HLS_part")]
    part: Option<usize>,
    /// `YES` from a player that has the playlist already: only what is new and a little before it.
    #[serde(rename = "_HLS_skip")]
    skip: Option<String>,
}

/// A recording that isn't joined yet as an HLS playlist (`capture::live_playlist`), so it can be watched from the start
/// while it runs. Asked for a segment or part that isn't there yet, it
/// answers once it is, the recording ends or 4 s went by: hls.js stops waiting after 0.8 target durations.
pub(super) async fn live_playlist(State(s): State<St>, Path(id): Path<i64>, Query(q): Query<LiveQuery>) -> Result<Response, ApiError> {
    let give_up = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        let live = read_live(&s, id).await?;
        let segments: usize = live.parts.iter().map(|(_, entries)| entries.len()).sum();
        let parts = live.edge.as_ref().map_or(0, |e| e.open_parts.len());
        // two past the last one is as far as a player asks (RFC 8216bis, 6.2.5.2): each request waiting for one that is
        // nowhere near reads the files for 4 s. No segments at all may be a share that doesn't answer.
        if segments > 0 && q.msn.is_some_and(|msn| msn > segments + 1) {
            return Err(bad("This recording is nowhere near that segment"));
        }
        let there = match (q.msn, q.part) {
            (None, _) => true,
            (Some(msn), None) => segments > msn,
            (Some(msn), Some(part)) => segments > msn || (segments == msn && parts > part),
        };
        if there || live.ended || tokio::time::Instant::now() >= give_up {
            let body = capture::live_playlist(&live.parts, live.edge.as_ref(), live.ended, q.skip.as_deref() == Some("YES"));
            return Ok(
                ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl"), (header::CACHE_CONTROL, "no-store")], body).into_response()
            );
        }
        // ponytail: looks at the part's files every 100 ms; word from the capture would answer sooner and read less
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// A running recording's parts, each with its closed segments; the edge of the one still being captured.
struct Live {
    parts: Vec<(String, Vec<(f64, String)>)>,
    edge: Option<capture::Edge>,
    ended: bool,
}

async fn read_live(s: &St, id: i64) -> Result<Live, ApiError> {
    let (status, dirs): (String, Vec<(String, bool)>) = {
        let db = s.db.lock().unwrap();
        let status = db
            .query_row("SELECT status FROM history WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
        let dirs = db
            .prepare("SELECT dir, ended_at IS NULL FROM recording_parts WHERE history_id = ?1 ORDER BY started_at")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        (status, dirs)
    };
    if dirs.is_empty() || !matches!(status.as_str(), "recording" | "processing") {
        return Err(not_found("Not being recorded"));
    }
    let capturing = status == "recording" && dirs.last().is_some_and(|(_, running)| *running);
    // segments of a few MB to read through
    let s = s.clone();
    let live = tokio::task::spawn_blocking(move || {
        let parts: Vec<(String, Vec<(f64, String)>)> = dirs
            .iter()
            .map(|(dir, _)| {
                let dir = std::path::Path::new(dir);
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (name, capture::listed(dir))
            })
            .collect();
        let edge = match (capturing, dirs.last(), parts.last()) {
            (true, Some((dir, _)), Some((_, entries))) => Some(edge_of(&s, std::path::Path::new(dir), entries)),
            _ => None,
        };
        Live { parts, edge, ended: status == "processing" }
    });
    Ok(live.await?)
}

/// The newest of a part being captured: its last two closed segments in parts, and the one ffmpeg is writing (the
/// next number after the closed ones).
fn edge_of(s: &St, dir: &std::path::Path, entries: &[(f64, String)]) -> capture::Edge {
    let open = format!("seg{:05}.ts", entries.len());
    capture::Edge {
        closed: entries[entries.len().saturating_sub(2)..]
            .iter()
            .map(|(length, name)| (name.clone(), ts_parts_of(s, dir.join(name), Some(*length))))
            .collect(),
        open_parts: ts_parts_of(s, dir.join(&open), None),
        open,
    }
}

/// A segment's parts (with `length` once closed), read again only once the file has grown: a player asks a few
/// times a second, and a closed segment never changes.
fn ts_parts_of(s: &St, file: std::path::PathBuf, length: Option<f64>) -> Vec<capture::TsPart> {
    let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    let key = (file, length.is_some());
    if let Some((known, parts)) = s.ts_parts.lock().unwrap().get(&key)
        && *known == size
    {
        return parts.clone();
    }
    let parts = capture::ts_parts(&std::fs::read(&key.0).unwrap_or_default(), length);
    let mut cache = s.ts_parts.lock().unwrap();
    // ponytail: forgets them all once it holds more than a few recordings' newest segments
    if cache.len() > 64 {
        cache.clear();
    }
    cache.insert(key, (size, parts.clone()));
    parts
}

/// One segment of a recording that isn't joined yet, for `live_playlist`. Only names like `p2` and
/// `seg00041.ts` are accepted, so nothing outside the recording's folder can be read.
pub(super) async fn segment(
    State(s): State<St>,
    Path((id, part, name)): Path<(i64, String, String)>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let digits = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
    let part_ok = part.strip_prefix('p').or_else(|| part.strip_prefix('v')).is_some_and(digits);
    let name_ok = name.strip_prefix("seg").and_then(|n| n.strip_suffix(".ts")).is_some_and(digits);
    if !part_ok || !name_ok {
        return Err(bad("Not a segment"));
    }
    let dir: String =
        s.db.lock()
            .unwrap()
            .query_row("SELECT file FROM history WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
    let file = std::path::Path::new(&dir).join(part).join(name);
    // the guessed type for .ts differs per system; HLS players expect this one
    let Ok(res) = tower_http::services::ServeFile::new_with_mime(file, &"video/mp2t".parse().unwrap()).oneshot(req).await;
    let mut res = res.into_response();
    // the segment being written grows between two parts of it: a cached piece of it would cut the next one short
    res.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(res)
}

/// A link that plays this recording in a player without our login, like mpv (`auth::play_link`).
pub(super) async fn create_play_link(State(s): State<St>, headers: axum::http::HeaderMap, Path(id): Path<i64>) -> ApiResult<Value> {
    history_status(&s, id)?;
    let db = s.db.lock().unwrap();
    // it waits for `db` while a password change ends the links: none is made after that with an ended session
    auth::still_allowed(&s, &db, &headers, auth::Role::Viewer)?;
    Ok(Json(json!({ "token": auth::play_link(&db, id)? })))
}

/// What `answer` makes of a recording's chat, its start and its gaps. A chat is read whole, a long stream's takes a lot of
/// memory, and viewers may ask too: two are read at a time, the others wait their turn.
// ponytail: reads the whole chat file per request; an index by time if replays of huge chats get slow
async fn from_chat<T: Send + 'static>(
    s: &St,
    id: i64,
    answer: impl FnOnce(&[Placed], i64, &[capture::Gap]) -> T + Send + 'static,
) -> Result<T, ApiError> {
    static READING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let (file, started_at, gaps) = {
        let db = s.db.lock().unwrap();
        let (file, started_at): (Option<String>, i64) = db
            .query_row("SELECT file, started_at FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
        (file.ok_or_else(|| not_found("No file"))?, started_at, gaps_of(&db, id, started_at)?)
    };
    let turn = READING.acquire().await.unwrap();
    let read = tokio::task::spawn_blocking(move || {
        // kept until the chat is out of memory again, also when nobody waits for the answer any more
        let _turn = turn;
        let text = crate::chat::text(&crate::chat::chat_file(std::path::Path::new(&file)));
        answer(&crate::chat::read_chat(&text, started_at, &gaps), started_at, &gaps)
    });
    Ok(read.await?)
}

/// A recording's gaps in seconds from its start, to place a moment in its video (`capture::video_offset`).
pub fn gaps_of(db: &rusqlite::Connection, id: i64, started_at: i64) -> rusqlite::Result<Vec<capture::Gap>> {
    db.prepare_cached("SELECT from_at - ?2, to_at - ?2, filled FROM gaps WHERE history_id = ?1")?
        .query_map([id, started_at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}

#[derive(Deserialize)]
pub(super) struct ChatQuery {
    from: f64,
    to: f64,
    /// Also up to this many messages from before `from`, to fill the list after a jump.
    #[serde(default)]
    earlier: usize,
}

#[derive(Serialize)]
pub(super) struct ChatOut {
    /// Seconds into the video.
    at: f64,
    /// Its author's number in the recording, for a name without a color of its own (`chat::slots`).
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<u32>,
    #[serde(flatten)]
    line: crate::chat::ChatLine,
}

/// The messages with each one's `slot`, numbered across the whole chat so that a window or a search gives a person the
/// same number.
fn numbered<'a, 'm>(messages: &'a [Placed<'m>]) -> impl Iterator<Item = (&'a Placed<'m>, Option<u32>)> {
    messages.iter().zip(crate::chat::slots(messages))
}

/// The part of a recording's video that is shown, in its seconds: all of it, or a clip's. What is in it counts from its start.
#[derive(Clone, Copy)]
pub(super) struct Stretch {
    pub from: f64,
    pub to: f64,
}

impl Stretch {
    pub const ALL: Stretch = Stretch { from: 0.0, to: f64::INFINITY };

    pub fn has(&self, at: f64) -> bool {
        (self.from..self.to).contains(&at)
    }

    fn chat_out(&self, (m, slot): (&Placed, Option<u32>)) -> Option<ChatOut> {
        Some(ChatOut { at: m.at - self.from, slot, line: m.whole()? })
    }
}

/// The chat between two times of the video, at most 1000 messages, after the last `earlier` (at most 1000) before it.
pub(super) async fn chat_replay(State(s): State<St>, Path(id): Path<i64>, Query(q): Query<ChatQuery>) -> ApiResult<Vec<ChatOut>> {
    replay(&s, id, q, Stretch::ALL).await
}

pub(super) async fn replay(s: &St, id: i64, q: ChatQuery, part: Stretch) -> ApiResult<Vec<ChatOut>> {
    let (from, to) = (q.from + part.from, q.to + part.from);
    let shown = from_chat(s, id, move |messages, _, _| {
        // split, not cut at a sorted position: messages in a cut the video leaves out share its second, each with its own
        // milliseconds, so `at` can step back a little
        // a twin's messages, moved earlier to line up with the video, can fall before its start
        let there = numbered(messages).filter(|(m, _)| part.has(m.at) && m.at < to);
        let (before, window): (Vec<_>, Vec<_>) = there.partition(|(m, _)| m.at < from);
        let skipped = before.len().saturating_sub(q.earlier.min(1000));
        before.into_iter().skip(skipped).chain(window.into_iter().take(1000)).filter_map(|m| part.chat_out(m)).collect()
    });
    Ok(Json(shown.await?))
}

const HEATMAP_BUCKET: f64 = 30.0;

/// Chat messages per 30 s of video, when Super Chats and stickers were paid for (`[at, amount]`), and the moments chat
/// was busiest (`chat::highlights`).
pub(super) async fn chat_heatmap(State(s): State<St>, Path(id): Path<i64>) -> ApiResult<Heatmap> {
    heatmap(&s, id, Stretch::ALL).await
}

#[derive(Serialize)]
pub(super) struct Heatmap {
    bucket: f64,
    pub counts: Vec<u32>,
    pub paid: Vec<(f64, String)>,
    pub highlights: Vec<crate::chat::Highlight>,
}

pub(super) async fn heatmap(s: &St, id: i64, part: Stretch) -> ApiResult<Heatmap> {
    let heatmap = from_chat(s, id, move |messages, started_at, gaps| {
        let shown = || messages.iter().filter(|m| part.has(m.at));
        let times: Vec<f64> = shown().map(|m| m.at - part.from).collect();
        let paid = shown().filter_map(|m| Some((m.at - part.from, m.head.amount.as_deref()?.to_string()))).collect();
        // what was written while the video has a cut all lands on the cut, which would make it the busiest moment of all
        let there = messages.iter().filter(|m| !capture::in_cut(m.head.t / 1000 - started_at, gaps));
        let seen: Vec<(f64, &str)> = there.map(|m| (m.at, &*m.head.user)).collect();
        // of the whole chat, as a clip has too little of it to tell what is busier than usual
        let mut highlights = crate::chat::highlights(&seen);
        highlights.retain(|h| part.has(h.at));
        for h in &mut highlights {
            (h.at, h.from, h.to) = (h.at - part.from, h.from.max(part.from) - part.from, h.to.min(part.to) - part.from);
        }
        Heatmap { bucket: HEATMAP_BUCKET, counts: crate::chat::heatmap(&times, HEATMAP_BUCKET), paid, highlights }
    });
    Ok(Json(heatmap.await?))
}

/// A recording's own search returns this many messages at most.
const CHAT_FOUND: usize = 500;

/// The messages of one recording's chat that have every word of `q` (`chat_index::matches`), in time order. Read from
/// its chat file, so it also finds what a running recording has so far and needs no index.
pub(super) async fn chat_find(State(s): State<St>, Path(id): Path<i64>, Query(q): Query<SearchQuery>) -> ApiResult<Vec<ChatOut>> {
    find(&s, id, q, Stretch::ALL).await
}

pub(super) async fn find(s: &St, id: i64, q: SearchQuery, part: Stretch) -> ApiResult<Vec<ChatOut>> {
    let words = crate::chat_index::words(&q.q);
    if words.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let found = from_chat(s, id, move |messages, _, _| {
        // a twin's messages, moved earlier to line up with the video, can fall before its start
        let there = numbered(messages).filter(|(m, _)| part.has(m.at)).filter_map(|m| part.chat_out(m));
        there.filter(|m| crate::chat_index::matches(&m.line, &words)).take(CHAT_FOUND).collect()
    });
    Ok(Json(found.await?))
}

/// The pictures of the Twitch badges in a recording's chat, by `set/version`: its channel's or its Twitch twin's, and
/// Twitch's own. Empty without Twitch in it, and when Twitch can't be asked: the chat then names the badges.
pub(super) async fn chat_badges(State(s): State<St>, Path(id): Path<i64>) -> ApiResult<HashMap<String, crate::chat::Badge>> {
    let (channel, user_id) = {
        let db = s.db.lock().unwrap();
        let (login, user_id): (String, Option<String>) = db
            .query_row("SELECT login, user_id FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
        match Platform::of(&login) {
            Platform::Twitch => (Some(login), user_id),
            _ => (channels::rules(&db, &login).twins.into_iter().find(|t| Platform::of(t) == Platform::Twitch), None),
        }
    };
    let Some(channel) = channel else { return Ok(Json(HashMap::new())) };
    let _asking = asking(&s)?;
    let badges = async {
        let user_id = match user_id {
            Some(id) => id,
            None => twitch::user(&s, &channel).await?.ok_or("no such channel")?.id,
        };
        twitch::badges(&s, &user_id).await
    };
    Ok(Json(badges.await.unwrap_or_else(|e: String| {
        debug!("No badge pictures for {channel}: {e}");
        HashMap::new()
    })))
}

#[derive(Serialize)]
pub(super) struct ChatHit {
    history_id: i64,
    title: Option<String>,
    display_name: String,
    /// Where the message is in the video, seconds.
    at: f64,
    user: String,
    /// The message, the words found wrapped in `[[` `]]`.
    snippet: String,
    /// How many more messages of this recording have the words, 99 at most.
    more: u32,
}

/// A chat search shows this many recordings.
const CHAT_HITS: usize = 5;

/// What was written in chat, across the saved recordings: the newest recordings whose chat has every word of `q`, each
/// with its first such message. From the chat index, so it finds nothing while that is off or of a recording that
/// isn't saved yet.
pub(super) async fn search_chat(State(s): State<St>, Query(q): Query<SearchQuery>) -> ApiResult<Vec<ChatHit>> {
    let index = s.clone();
    // the index still has their chats, for when they are restored
    let trashed: std::collections::HashSet<i64> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT id FROM history WHERE deleted_at IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
    let found = tokio::task::spawn_blocking(move || crate::chat_index::search(&index.chat_db.lock().unwrap(), &q.q, &trashed));
    let found = found.await?.map_err(|e| {
        warn!("chat search: {e}");
        bad("Search term not understood")
    })?;
    let db = s.db.lock().unwrap();
    let mut hits: Vec<(i64, ChatHit)> = Vec::new();
    // the index lists them as they were added; a past stream downloaded later belongs where its date puts it
    for f in found {
        let recording = db
            .query_row(
                "SELECT title, COALESCE(display_name, login), started_at FROM history WHERE id = ?1 AND deleted_at IS NULL",
                [f.history_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?)),
            )
            .optional()?;
        let Some((title, display_name, started_at)) = recording else { continue };
        let at = crate::chat::video_at(f.t, started_at, &gaps_of(&db, f.history_id, started_at)?);
        hits.push((
            started_at,
            ChatHit { history_id: f.history_id, title, display_name, at: at.max(0.0), user: f.user, snippet: f.snippet, more: f.more },
        ));
    }
    hits.sort_by_key(|(started_at, _)| std::cmp::Reverse(*started_at));
    Ok(Json(hits.into_iter().take(CHAT_HITS).map(|(_, hit)| hit).collect()))
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum MomentKind {
    Clip,
    Bookmark,
}

#[derive(Serialize)]
pub(super) struct Moment {
    kind: MomentKind,
    history_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    clip_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bookmark_id: Option<i64>,
    /// Seconds into the recording's video.
    at: f64,
    text: String,
    login: String,
    display_name: String,
    title: Option<String>,
    started_at: i64,
}

/// A moment with what its card shows besides: a clip's end, and what the picture of its recording goes by.
#[derive(Serialize)]
pub(super) struct MomentCard {
    #[serde(flatten)]
    moment: Moment,
    end: Option<f64>,
    /// Its recording's video in seconds, `None` while it records: a clip can lie past the end a trim left.
    length: Option<f64>,
    status: String,
    ended_at: Option<i64>,
    previews: i64,
    previews_at: i64,
    thumbnail_at: i64,
}

/// All clips and the viewer's bookmarks with `q` in their name or note, or with `anywhere` in their recording's title or
/// channel too, outside the trash: the newest recording first, each one's in video order. Bookmarks before their
/// recording's start are left out, as on the watch page.
fn moments(db: &rusqlite::Connection, viewer: &str, q: &str, anywhere: bool) -> rusqlite::Result<Vec<MomentCard>> {
    let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let found: Vec<(MomentCard, Option<i64>)> = db
        .prepare(concat!(
            "SELECT history.id, m.id, m.start, m.end, m.text, m.t, login, COALESCE(display_name, login), title, started_at, status,
                ended_at, previews, previews_at, thumbnail_at, iif(ended_at IS NULL, NULL, ",
            video_secs!(),
            ")
             FROM (SELECT id, history_id, start, end, name AS text, NULL AS t FROM clips
                   UNION ALL SELECT id, history_id, 0.0, NULL, note, t FROM bookmarks WHERE viewer = ?1) m
             JOIN history ON history.id = m.history_id
             WHERE deleted_at IS NULL AND (m.text LIKE ?2 ESCAPE '\\'
                OR (?3 AND (title LIKE ?2 ESCAPE '\\' OR COALESCE(display_name, login) LIKE ?2 ESCAPE '\\')))
             ORDER BY started_at DESC, history.id DESC"
        ))?
        .query_map(params![viewer, like, anywhere], |r| {
            let (id, t): (i64, Option<i64>) = (r.get(1)?, r.get(5)?);
            let moment = Moment {
                kind: if t.is_none() { MomentKind::Clip } else { MomentKind::Bookmark },
                history_id: r.get(0)?,
                clip_id: t.is_none().then_some(id),
                bookmark_id: t.is_some().then_some(id),
                at: r.get(2)?,
                text: r.get(4)?,
                login: r.get(6)?,
                display_name: r.get(7)?,
                title: r.get(8)?,
                started_at: r.get(9)?,
            };
            let card = MomentCard {
                moment,
                end: r.get(3)?,
                length: r.get(15)?,
                status: r.get(10)?,
                ended_at: r.get(11)?,
                previews: r.get(12)?,
                previews_at: r.get(13)?,
                thumbnail_at: r.get(14)?,
            };
            Ok((card, t))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut cards = Vec::new();
    let mut gaps = (0, Vec::new()); // of the recording whose moments are being placed
    for (mut card, t) in found {
        let m = &mut card.moment;
        if let Some(t) = t {
            if gaps.0 != m.history_id {
                gaps = (m.history_id, gaps_of(db, m.history_id, m.started_at)?);
            }
            let Some(at) = bookmark_at(t, m.started_at, &gaps.1) else { continue };
            m.at = at;
        }
        cards.push(card);
    }
    let order = |m: &Moment| (std::cmp::Reverse(m.started_at), std::cmp::Reverse(m.history_id));
    cards.sort_by(|a, b| order(&a.moment).cmp(&order(&b.moment)).then(a.moment.at.total_cmp(&b.moment.at)));
    Ok(cards)
}

#[derive(Deserialize)]
pub(super) struct MomentsQuery {
    #[serde(default)]
    q: String,
    kind: Option<MomentKind>,
    limit: Option<usize>,
}

/// Every clip and the asking viewer's bookmarks, named or not, to browse: 100 by default, or `limit`.
pub(super) async fn list_moments(
    State(s): State<St>,
    Query(q): Query<MomentsQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Vec<MomentCard>> {
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let mut cards = moments(&s.db.lock().unwrap(), &viewer, q.q.trim(), true)?;
    cards.retain(|c| q.kind.is_none_or(|kind| kind == c.moment.kind));
    cards.truncate(q.limit.unwrap_or(100));
    Ok(Json(cards))
}

/// A moments search shows this many of each kind.
const MOMENTS: usize = 8;

/// The moments someone named, across the recordings not in the trash: the clips whose name has `q` in it and the asking
/// viewer's bookmarks whose note has it, newest recording first. One character would match nearly everything.
pub(super) async fn search_moments(
    State(s): State<St>,
    Query(q): Query<SearchQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Vec<Moment>> {
    let q = q.q.trim();
    if q.chars().count() < 2 {
        return Ok(Json(Vec::new()));
    }
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let found = moments(&s.db.lock().unwrap(), &viewer, q, false)?;
    let (mut clips, mut bookmarks) = (0, 0);
    let first = found.into_iter().map(|c| c.moment).filter(|m| {
        let of_kind = if m.kind == MomentKind::Clip { &mut clips } else { &mut bookmarks };
        *of_kind += 1;
        *of_kind <= MOMENTS
    });
    Ok(Json(first.collect()))
}

/// Where a bookmark made at `t` (wall-clock milliseconds) is in its recording's video, unless it lies before the start.
/// One in a gap that wasn't filled is at the cut, where the video goes on: a running recording's gap is written after
/// the fact, so a bookmark at the end of what it had may end up in one, and hiding it would lose it for good.
fn bookmark_at(t: i64, started_at: i64, gaps: &[capture::Gap]) -> Option<f64> {
    (t.div_euclid(1000) >= started_at).then(|| crate::chat::video_at(t, started_at, gaps))
}

/// A recording's start and gaps, to place a bookmark in its video; 404 for one that doesn't exist or is in the trash.
fn bookmark_base(db: &rusqlite::Connection, id: i64) -> Result<(i64, Vec<capture::Gap>), ApiError> {
    let started_at: i64 = db
        .query_row("SELECT started_at FROM history WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| not_found("Recording not found"))?;
    Ok((started_at, gaps_of(db, id, started_at)?))
}

/// How many bookmarks one viewer has in one recording.
const MAX_BOOKMARKS: i64 = 500;

/// A note as it is kept: trimmed, one line, at most 500 characters (empty is fine: the moment alone).
fn bookmark_note(note: &str) -> Result<String, ApiError> {
    let note = note.trim();
    if note.chars().count() > 500 {
        return Err(bad("A note is at most 500 characters"));
    }
    if note.chars().any(char::is_control) {
        return Err(bad("A note can't contain line breaks or control characters"));
    }
    Ok(note.to_string())
}

#[derive(Serialize)]
pub(super) struct BookmarkOut {
    id: i64,
    /// Seconds into the recording's video.
    at: f64,
    note: String,
}

/// The asking viewer's bookmarks of a recording, in video order; those before its start are left out (`bookmark_at`).
pub(super) async fn list_bookmarks(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Vec<BookmarkOut>> {
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let db = s.db.lock().unwrap();
    let (started_at, gaps) = bookmark_base(&db, id)?;
    let rows: Vec<(i64, i64, String)> = db
        .prepare_cached("SELECT id, t, note FROM bookmarks WHERE history_id = ?1 AND viewer = ?2")?
        .query_map(params![id, viewer], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out: Vec<BookmarkOut> =
        rows.into_iter().filter_map(|(id, t, note)| Some(BookmarkOut { id, at: bookmark_at(t, started_at, &gaps)?, note })).collect();
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(Json(out))
}

#[derive(Deserialize)]
pub(super) struct BookmarkIn {
    at: f64,
    note: String,
}

/// Marks a moment (`at` seconds into the video) for the asking viewer, also while the recording goes on. Kept as the
/// wall-clock time the video shows there, which a gap filled later doesn't move.
pub(super) async fn add_bookmark(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<BookmarkIn>,
) -> ApiResult<Value> {
    if !b.at.is_finite() || b.at < 0.0 {
        return Err(bad("The position must be 0 or more seconds"));
    }
    let note = bookmark_note(&b.note)?;
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let db = s.db.lock().unwrap();
    let (started_at, gaps) = bookmark_base(&db, id)?;
    // viewers add bookmarks too: without a limit, one of them could grow the database as far as they like
    let mine = "SELECT COUNT(*) FROM bookmarks WHERE viewer = ?1 AND history_id = ?2";
    if db.query_row(mine, params![viewer, id], |r| r.get::<_, i64>(0))? >= MAX_BOOKMARKS {
        return Err(bad("A recording takes at most 500 bookmarks"));
    }
    db.execute(
        "INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![viewer, id, crate::chat::wall_at(b.at, started_at, &gaps), note, crate::now()],
    )?;
    Ok(Json(json!({ "id": db.last_insert_rowid() })))
}

#[derive(Deserialize)]
pub(super) struct BookmarkEdit {
    note: String,
}

/// Changes the note of one of the asking viewer's bookmarks; anyone else's is not found.
pub(super) async fn edit_bookmark(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<BookmarkEdit>,
) -> Result<StatusCode, ApiError> {
    let note = bookmark_note(&b.note)?;
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    if s.db.lock().unwrap().execute("UPDATE bookmarks SET note = ?3 WHERE id = ?1 AND viewer = ?2", params![id, viewer, note])? == 0 {
        return Err(not_found("Bookmark not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes one of the asking viewer's bookmarks; anyone else's is not found.
pub(super) async fn delete_bookmark(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
) -> Result<StatusCode, ApiError> {
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    if s.db.lock().unwrap().execute("DELETE FROM bookmarks WHERE id = ?1 AND viewer = ?2", params![id, viewer])? == 0 {
        return Err(not_found("Bookmark not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct StarIn {
    starred: bool,
}

/// Stars a recording for the asking viewer, or takes their star back.
pub(super) async fn star(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<StarIn>,
) -> Result<StatusCode, ApiError> {
    let viewer = auth::viewer(&s, &headers); // locks the db: not while holding it below
    let sql = if b.starred {
        // only for a recording that is there, so none outlives it
        "INSERT OR IGNORE INTO stars(viewer, history_id) SELECT ?1, id FROM history WHERE id = ?2"
    } else {
        "DELETE FROM stars WHERE viewer = ?1 AND history_id = ?2"
    };
    s.db.lock().unwrap().execute(sql, params![viewer, id])?;
    stars_changed(&s, id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes everyone's star off a recording (admins): a star its owner no longer takes back would keep it from cleanup
/// for good.
pub(super) async fn unstar_all(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    s.db.lock().unwrap().execute("DELETE FROM stars WHERE history_id = ?1", [id])?;
    stars_changed(&s, id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// A running recording is in `/recordings` as well, with its star.
fn stars_changed(s: &St, id: i64) -> rusqlite::Result<()> {
    let running = "SELECT EXISTS(SELECT 1 FROM history WHERE id = ?1 AND status = 'recording')";
    let running = s.db.lock().unwrap().query_row(running, [id], |r| r.get(0))?;
    s.changed("history");
    if running {
        s.changed("recordings");
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct ProgressIn {
    position: f64,
}

/// Where the asking viewer stopped watching (sent by the player every few seconds).
pub(super) async fn save_progress(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<ProgressIn>,
) -> Result<StatusCode, ApiError> {
    if !b.position.is_finite() || b.position < 0.0 {
        return Err(bad("The position must be 0 or more seconds"));
    }
    let viewer = auth::viewer(&s, &headers); // reads settings: not while holding the db lock below
    let db = s.db.lock().unwrap();
    let Some(length) = video_length(&db, id)? else { return Err(not_found("Recording not found")) };
    stand_at(&db, &viewer, id, length.map_or(b.position, |l| b.position.min(l.max(0.0))))?;
    Ok(StatusCode::NO_CONTENT)
}

/// How long the video of a recording outside the trash is, for where a viewer stands in it; `None` inside for one still
/// going, which has no length yet (`video_secs!` counts it as 0).
fn video_length(db: &rusqlite::Connection, id: i64) -> rusqlite::Result<Option<Option<f64>>> {
    db.query_row(
        concat!("SELECT iif(ended_at IS NULL, NULL, ", video_secs!(), ") FROM history WHERE id = ?1 AND deleted_at IS NULL"),
        [id],
        |r| r.get(0),
    )
    .optional()
}

fn stand_at(db: &rusqlite::Connection, viewer: &str, id: i64, position: f64) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(viewer, history_id) DO UPDATE SET position = excluded.position, updated_at = excluded.updated_at",
        params![viewer, id, position, crate::now()],
    )
}

#[derive(Deserialize)]
pub(super) struct WatchedIn {
    watched: bool,
}

/// Marks a saved recording watched or not for the asking viewer, without playing it: they stand at its end, which counts
/// as watched, or at its start. Either way it leaves Continue watching.
pub(super) async fn mark_watched(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<WatchedIn>,
) -> Result<StatusCode, ApiError> {
    let viewer = auth::viewer(&s, &headers); // reads settings: not while holding the db lock below
    {
        let db = s.db.lock().unwrap();
        let Some(length) = video_length(&db, id)? else { return Err(not_found("Recording not found")) };
        // one still recording has no end to stand at
        let Some(length) = length else { return Err(conflict("Recording is still in progress")) };
        stand_at(&db, &viewer, id, if b.watched { length.max(0.0) } else { 0.0 })?;
    }
    // the lists show it: the Watched badge, Continue watching, the filter by what was watched
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

/// Saved recordings the asking viewer started (past the first minute) but hasn't watched, latest first.
pub(super) async fn continue_watching(State(s): State<St>, headers: axum::http::HeaderMap) -> ApiResult<Vec<HistoryOut>> {
    let known = Known::now(&s, &headers)?;
    let db = s.db.lock().unwrap();
    // watch_progress shares no column names with history, so HISTORY_COLUMNS needs no table prefix
    let rows = db
        .prepare(&format!(
            "SELECT {HISTORY_COLUMNS} FROM watch_progress w JOIN history ON history.id = w.history_id
             WHERE w.viewer = ?1 AND status = 'done' AND deleted_at IS NULL AND {}
             ORDER BY w.updated_at DESC LIMIT 5",
            started!()
        ))?
        .query_map([&known.viewer], |r| history_row(r, &known))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json(rows))
}

/// A recording that tonight's cleanup lets go.
#[derive(Serialize)]
pub(super) struct LetGo {
    #[serde(flatten)]
    entry: HistoryOut,
    /// `why` and `limit`: the rule that lets it go, by its name in `/channels/{login}/retention`, and its number.
    #[serde(flatten)]
    reason: storage::Reason,
    /// Its file isn't there, so it stays unless its disk is back by then.
    away: bool,
}

/// What tonight's cleanup lets go, over all channels, the oldest first.
pub(super) async fn cleanup_preview(State(s): State<St>, headers: axum::http::HeaderMap) -> ApiResult<Vec<LetGo>> {
    let known = Known::now(&s, &headers)?;
    let mut out = Vec::new();
    {
        let db = s.db.lock().unwrap();
        let mut one = db.prepare(&format!("SELECT {HISTORY_COLUMNS} FROM history WHERE id = ?1"))?;
        for login in storage::recorded_channels(&db)? {
            for (id, reason) in storage::tonight(&db, &login)? {
                out.push(LetGo { entry: one.query_row([id], |r| history_row(r, &known))?, reason, away: false });
            }
        }
    }
    out.sort_by_key(|r| (r.entry.started_at, r.entry.id));
    // the files may be on a slow disk: off the runtime's threads
    let looking = tokio::task::spawn_blocking(move || {
        for r in &mut out {
            r.away = !storage::there(&s, r.entry.id);
        }
        out
    });
    Ok(Json(looking.await?))
}

/// How the asking person arranged the Now page: its sections by the names the UI gives them, in order, and the hidden
/// ones. The UI puts what is missing or unknown in order itself (`_lib/now-layout.ts`); empty until they arrange it.
#[derive(Serialize, Deserialize, Default)]
pub(super) struct NowLayout {
    order: Vec<String>,
    hidden: Vec<String>,
}

pub(super) async fn now_layout(State(s): State<St>, headers: axum::http::HeaderMap) -> ApiResult<Option<NowLayout>> {
    // the viewer password's is in the browser
    let Some(person) = auth::person(&s, &headers) else { return Ok(Json(None)) };
    let stored: Option<String> =
        s.db.lock().unwrap().query_row("SELECT layout FROM now_layouts WHERE viewer = ?1", [&person], |r| r.get(0)).optional()?;
    Ok(Json(Some(stored.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default())))
}

pub(super) async fn save_now_layout(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<NowLayout>,
) -> Result<StatusCode, ApiError> {
    // a few short names, so a viewer can't fill the database through it
    let name = |n: &String| (1..=20).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_lowercase());
    if b.order.len() > 10 || b.hidden.len() > 10 || !b.order.iter().chain(&b.hidden).all(name) {
        return Err(bad("Not a layout of the Now page"));
    }
    let person = only_a_person(&s, &headers)?;
    s.db.lock().unwrap().execute(
        "INSERT INTO now_layouts(viewer, layout) VALUES (?1, ?2) ON CONFLICT(viewer) DO UPDATE SET layout = excluded.layout",
        params![person, json!(b).to_string()],
    )?;
    // their other browsers show it
    s.changed("layout");
    Ok(StatusCode::NO_CONTENT)
}

/// The person to save something of Appearance for. Locks `db`.
fn only_a_person(s: &St, headers: &axum::http::HeaderMap) -> Result<String, ApiError> {
    auth::person(s, headers).ok_or_else(|| ApiError(StatusCode::FORBIDDEN, auth::ONLY_WATCH.into()))
}

/// What can be picked under Settings › Appearance beside the Now page's layout, or some of it: a change has only what
/// changes, and what was never picked isn't saved.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Appearance {
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<Theme>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accent: Option<Accent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<Language>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<Length>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume_boost: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    player_keys: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Language {
    Auto,
    En,
    De,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Length {
    Stream,
    Recorded,
}

/// A color as `#rrggbb`.
#[derive(Serialize, Deserialize)]
#[serde(try_from = "String")]
struct Accent(String);

impl TryFrom<String> for Accent {
    type Error = &'static str;

    fn try_from(color: String) -> Result<Self, Self::Error> {
        let hex = color.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()));
        if hex { Ok(Self(color.to_ascii_lowercase())) } else { Err("not a color like #7c3aed") }
    }
}

#[derive(Serialize)]
pub(super) struct Kept {
    /// An id that tells a browser whether its copy is still this person's. It stays in the browser after they log out, so it
    /// isn't their name. None after the viewer password.
    person: Option<String>,
    /// None until they picked something.
    settings: Option<Value>,
}

/// What is kept for `person`.
fn kept(s: &St, person: Option<String>) -> ApiResult<Kept> {
    let db = s.db.lock().unwrap();
    let settings: Option<String> =
        db.query_row("SELECT settings FROM appearances WHERE viewer = ?1", [&person], |r| r.get(0)).optional()?;
    Ok(Json(Kept { person: person.map(|p| auth::token_hash(&p)), settings: settings.and_then(|l| serde_json::from_str(&l).ok()) }))
}

pub(super) async fn appearance(State(s): State<St>, headers: axum::http::HeaderMap) -> ApiResult<Kept> {
    kept(&s, auth::person(&s, &headers))
}

/// Takes over what a browser has, unless there is something already, and answers what is kept then.
pub(super) async fn take_appearance(State(s): State<St>, headers: axum::http::HeaderMap, Json(b): Json<Appearance>) -> ApiResult<Kept> {
    let person = only_a_person(&s, &headers)?;
    let taken =
        s.db.lock()
            .unwrap()
            .execute("INSERT OR IGNORE INTO appearances(viewer, settings) VALUES (?1, ?2)", params![person, json!(b).to_string()])?;
    if taken > 0 {
        s.changed("appearance");
    }
    kept(&s, Some(person))
}

pub(super) async fn change_appearance(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Appearance>,
) -> Result<StatusCode, ApiError> {
    let person = only_a_person(&s, &headers)?;
    s.db.lock().unwrap().execute(
        "INSERT INTO appearances(viewer, settings) VALUES (?1, ?2)
         ON CONFLICT(viewer) DO UPDATE SET settings = json_patch(settings, excluded.settings)",
        params![person, json!(b).to_string()],
    )?;
    // their other browsers follow
    s.changed("appearance");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct ClipOut {
    pub id: i64,
    /// Seconds into the recording's video.
    pub start: f64,
    pub end: f64,
    file: String,
    pub name: String,
    pub bytes: Option<u64>,
}

pub(super) async fn list_clips(State(s): State<St>, Path(id): Path<i64>) -> ApiResult<Vec<ClipOut>> {
    let rows: Vec<(i64, f64, f64, String, String)> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT id, start, end, file, name FROM clips WHERE history_id = ?1 ORDER BY start")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, start, end, file, name)| ClipOut {
                bytes: std::fs::metadata(&file).map(|m| m.len()).ok(),
                id,
                start,
                end,
                file,
                name,
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
pub(super) struct ClipRequest {
    start: f64,
    end: f64,
    name: Option<String>,
}

/// Cuts `start..end` of a saved recording into a clip of its own (lossless, so it takes seconds).
pub(super) async fn make_clip(State(s): State<St>, Path(id): Path<i64>, Json(b): Json<ClipRequest>) -> ApiResult<Value> {
    if !library::valid_clip(b.start, b.end) {
        return Err(bad("A clip is 1 second to 1 hour long"));
    }
    let name = library::clip_name(b.name.as_deref().unwrap_or_default()).map_err(bad)?;
    let video = {
        // one lock for all of it: the trash marks the recording under the same one, so either it sees the clip or this the mark
        let db = s.db.lock().unwrap();
        let file = storage::saved(&db, id)?.and_then(|(_, _, file)| file).filter(|f| f.ends_with(".mp4"));
        let video = file.ok_or_else(|| conflict("Clips can be cut from saved recordings"))?;
        if let Some(why) = storage::busy(&db, id)? {
            return Err(conflict(why));
        }
        if !s.begin_progress(id, crate::Step::Clipping) {
            return Err(conflict(match s.progress.lock().unwrap().get(&id).map(|p| p.step) {
                Some(crate::Step::Clipping) => storage::CLIPPING,
                Some(crate::Step::Trimming) => cut::BUSY,
                _ => storage::MOVING,
            }));
        }
        video
    };
    // in a task of its own: a request that goes away mustn't leave the progress begun here behind, nor a clip in no list
    let clip = tokio::spawn(async move {
        let clip = library::cut_clip(&s, id, std::path::Path::new(&video), b.start, b.end).await.map_err(bad)?;
        s.db.lock().unwrap().execute(
            "INSERT INTO clips(history_id, start, end, file, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, b.start, b.end, clip.to_string_lossy(), name, crate::now()],
        )?;
        s.changed("history");
        Ok::<_, ApiError>(clip)
    });
    Ok(Json(json!({ "file": clip.await?? })))
}

pub(super) async fn delete_clip(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let db = s.db.lock().unwrap();
    let (file, history_id): (String, i64) = db
        .query_row("SELECT file, history_id FROM clips WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| not_found("Clip not found"))?;
    if let Some(why) = storage::busy(&db, history_id)? {
        return Err(conflict(why));
    }
    let _ = std::fs::remove_file(file);
    // the links first: should the clip's delete fail, none is left pointing at an id SQLite may give the next clip
    db.execute("DELETE FROM share_items WHERE clip_id = ?1", [id])?;
    db.execute("DELETE FROM clips WHERE id = ?1", [id])?;
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct ClipRename {
    name: String,
}

pub(super) async fn rename_clip(State(s): State<St>, Path(id): Path<i64>, Json(b): Json<ClipRename>) -> Result<StatusCode, ApiError> {
    let name = library::clip_name(&b.name).map_err(bad)?;
    if s.db.lock().unwrap().execute("UPDATE clips SET name = ?2 WHERE id = ?1", params![id, name])? == 0 {
        return Err(not_found("Clip not found"));
    }
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

/// A clip's file, to watch or (with `?download=true`) to save.
pub(super) async fn clip_file(
    State(s): State<St>,
    Path(id): Path<i64>,
    Query(q): Query<MediaQuery>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let (file, name): (String, String) =
        s.db.lock()
            .unwrap()
            .query_row("SELECT file, name FROM clips WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("Clip not found"))?;
    let name = (!name.is_empty()).then(|| format!("{name}.mp4"));
    serve_file(file.into(), q.download, name.as_deref(), req).await
}

/// Preview sheet `sheet` (1, 2 …) of a recording, a JPEG grid of small frames.
pub(super) async fn preview_sheet(
    State(s): State<St>,
    Path((id, sheet)): Path<(i64, u32)>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let file: Option<String> =
        s.db.lock().unwrap().query_row("SELECT file FROM history WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
    let video = std::path::PathBuf::from(file.ok_or_else(|| not_found("No file"))?);
    let root = library::previews_root(&s.db.lock().unwrap());
    let jpg = library::previews_dir(root.as_deref(), id, &video).join(format!("sheet{sheet:03}.jpg"));
    let Ok(mut res) = tower_http::services::ServeFile::new(jpg).oneshot(req).await;
    // the UI asks with ?v=<previews_at>: sheets made again get a new URL, so a sheet once loaded needn't be asked for
    // again. One that isn't there (in the trash, being made) may be there later under the same URL.
    let found = res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED;
    // `private`, as the thumbnail's: a shared cache in front would hand it to anyone, without a login
    let cache = if found { "private, max-age=31536000, immutable" } else { "no-store" };
    res.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static(cache));
    Ok(res.into_response())
}

/// Queues a job for a saved recording; `jobs::enqueue` adds none for one in the trash, without a word.
fn queue_saved(s: &St, kind: &str, id: i64) -> Result<StatusCode, ApiError> {
    storage::saved(&s.db.lock().unwrap(), id)?.ok_or_else(|| not_found("No saved recording with this id"))?;
    jobs::enqueue(s, kind, id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Queues a transcript; one there already is replaced once the new one starts.
pub(super) async fn transcribe_now(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if !matches!(s.setting("ai_engine").as_deref(), Some("cloud" | "local")) {
        return Err(bad("Turn on transcription in Settings first"));
    }
    queue_saved(&s, "transcribe", id)
}

/// Removes a recording's transcript: its lines, its `.vtt` and (in a night job) the subtitle track in the MP4.
/// A summary made from it stays until it is removed on its own.
pub(super) async fn delete_transcript(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let vtt = {
        let db = s.db.lock().unwrap();
        let file: Option<String> = db
            .query_row("SELECT file FROM history WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
        if let Some(why) = storage::busy(&db, id)? {
            return Err(conflict(why));
        }
        // a transcription would go on after the lines that are gone, and a second `subtitles` job isn't queued beside one
        // that is putting the transcript into the MP4
        let making =
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?1 AND kind IN ('transcribe', 'subtitles') AND state = 'running')";
        if db.query_row(making, [id], |r| r.get(0))? {
            return Err(conflict(cut::BUSY));
        }
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM transcript_segments WHERE history_id = ?1", [id])?;
        // one that failed halfway would go on there too, with Retry
        tx.execute("DELETE FROM jobs WHERE history_id = ?1 AND kind = 'transcribe' AND state != 'done'", [id])?;
        let video = file.filter(|f| f.ends_with(".mp4")).map(std::path::PathBuf::from);
        let vtt = video.as_ref().map(|video| video.with_extension("vtt")).filter(|vtt| vtt.exists());
        // with the lock held, so no move lists it among the files meanwhile
        let removed = vtt.as_ref().map(std::fs::remove_file).transpose()?;
        tx.commit()?;
        if let Some(video) = &video {
            crate::transcribe::remove_audio(video);
        }
        removed
    };
    if vtt.is_some() {
        jobs::enqueue(&s, "subtitles", id)?;
    }
    s.changed("jobs");
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

/// Queues a summary of the transcript; one there already is replaced once the new one is done.
pub(super) async fn summarize_now(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if s.setting("ai_chat_model").unwrap_or_default().is_empty() {
        return Err(bad("Pick a summary model in Settings first"));
    }
    let transcribed: bool =
        s.db.lock().unwrap().query_row("SELECT EXISTS(SELECT 1 FROM transcript_segments WHERE history_id = ?1)", [id], |r| r.get(0))?;
    if !transcribed {
        return Err(conflict("There is no transcript to summarize"));
    }
    queue_saved(&s, "summarize", id)
}

pub(super) async fn delete_summary(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let changed = s.db.lock().unwrap().execute("UPDATE history SET summary = NULL WHERE id = ?1", [id])?;
    if changed == 0 {
        return Err(not_found("Recording not found"));
    }
    s.changed("history");
    library::write_nfo(&s, id).await; // the summary was the episode's plot
    Ok(StatusCode::NO_CONTENT)
}

/// Queues the move of a saved recording to the archive folder (`storage::archive_one`); one already queued stays.
pub(super) async fn archive_history(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let folders = storage::Folders::read(&s);
    if folders.archive.is_none() {
        return Err(bad("No archive folder is set"));
    }
    let (_, _, file) = storage::saved(&s.db.lock().unwrap(), id)?.ok_or_else(|| not_found("No saved recording with this id"))?;
    let file = file.ok_or_else(|| conflict("Only a saved recording can go to the archive folder"))?;
    if folders.archived(Some(std::path::Path::new(&file))) == Some(true) {
        return Err(conflict("The recording is already in the archive folder"));
    }
    jobs::enqueue(&s, "archive", id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Start,
    End,
}

#[derive(Deserialize)]
pub(super) struct TrimRequest {
    side: Side,
    at: f64,
}

/// Removes what a saved recording has before or after `at`, for good, in a job.
pub(super) async fn trim_history(State(s): State<St>, Path(id): Path<i64>, Json(b): Json<TrimRequest>) -> Result<StatusCode, ApiError> {
    queue_cut(&s, id, if matches!(b.side, Side::Start) { Cut::Start(b.at) } else { Cut::End(b.at) })
}

#[derive(Deserialize)]
pub(super) struct SplitRequest {
    at: f64,
}

/// Makes two recordings of a saved one, in a job.
pub(super) async fn split_history(State(s): State<St>, Path(id): Path<i64>, Json(b): Json<SplitRequest>) -> Result<StatusCode, ApiError> {
    queue_cut(&s, id, Cut::Split(b.at))
}

fn queue_cut(s: &St, id: i64, cut: Cut) -> Result<StatusCode, ApiError> {
    let (mp4, length): (bool, i64) =
        s.db.lock()
            .unwrap()
            .query_row(
                concat!(
                    "SELECT status = 'done' AND deleted_at IS NULL AND COALESCE(file, '') LIKE '%.mp4', ",
                    video_secs!(),
                    " FROM history WHERE id = ?1"
                ),
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
    if !mp4 {
        return Err(conflict("Only saved recordings can be cut"));
    }
    if !cut::valid(&cut, length as f64) {
        return Err(bad(cut::TOO_SHORT));
    }
    let arg = json!(cut::Arg { at: cut.at(), length: Some(length), ..Default::default() }).to_string();
    if s.progress.lock().unwrap().contains_key(&id) || !jobs::enqueue_with(s, cut.kind(), id, &arg)? {
        return Err(conflict(cut::BUSY));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Transcodes a saved recording now, outside the set hours too, e.g. one saved before transcoding was turned on,
/// or again with other settings when an earlier transcode kept the original (it wasn't smaller); the nightly run
/// leaves those be.
pub(super) async fn transcode_now(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let (login, name, file, replaced): (String, String, Option<String>, bool) =
        s.db.lock()
            .unwrap()
            .query_row(
                "SELECT login, COALESCE(display_name, login), file, transcode_encoder IS NOT NULL FROM history
                 WHERE id = ?1 AND status = 'done' AND deleted_at IS NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| not_found("No saved recording with this id"))?;
    let options = transcode::options(&s, &login);
    if options.codec.is_empty() {
        return Err(bad("Pick a codec under Settings › Library and storage first"));
    }
    let Some(file) = file.filter(|f| f.ends_with(".mp4")) else {
        return Err(conflict("Only a saved MP4 can be transcoded"));
    };
    if replaced {
        return Err(conflict("This recording is transcoded already"));
    }
    if transcode::keeps_codec(&options, std::path::Path::new(&file)).await {
        // where the switch is that keeps it
        let platform = crate::Platform::of(&login);
        let place = match (options.same_from, platform) {
            // the defaults of a service that isn't installed can't be changed, but the channel's own rule goes first
            (transcode::Level::Channel, _) | (_, crate::Platform::Missing(_)) => format!("in the rules on the page of {name}"),
            (transcode::Level::Service, crate::Platform::Other) => "in the default rules under Settings › Other sites".into(),
            (transcode::Level::Service, _) => format!("in the default rules under Settings › {}", platform.name()),
            (transcode::Level::Settings, _) => "under Settings › Library and storage".into(),
        };
        return Err(conflict(format!(
            "This recording is {} already. To re-encode it anyway, turn on \"Also re-encode videos already in this codec\" {place}",
            options.codec.to_uppercase()
        )));
    }
    jobs::enqueue(&s, "transcode_now", id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// An FTS5 query from what someone typed: each word a quoted prefix, so punctuation can't break the syntax (and FTS5
/// can't read a NUL in a string).
fn fts_query(text: &str) -> Option<String> {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let words: Vec<String> = text.split_whitespace().map(|w| format!("\"{}\"*", w.replace('"', ""))).filter(|w| w != "\"\"*").collect();
    (!words.is_empty()).then(|| words.join(" "))
}

#[derive(Serialize)]
pub(super) struct Line {
    pub start_ms: i64,
    pub end_ms: i64,
    text: String,
}

pub(super) async fn transcript(State(s): State<St>, Path(id): Path<i64>) -> ApiResult<Vec<Line>> {
    let segments = transcribe::segments(&s.db.lock().unwrap(), id)?;
    Ok(Json(segments.into_iter().map(|(start_ms, end_ms, text)| Line { start_ms, end_ms, text }).collect()))
}

pub(super) async fn subtitles(State(s): State<St>, Path(id): Path<i64>) -> Result<Response, ApiError> {
    let segments = transcribe::segments(&s.db.lock().unwrap(), id)?;
    Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], transcribe::vtt(&segments)).into_response())
}

#[derive(Serialize)]
pub(super) struct Hit {
    history_id: i64,
    title: Option<String>,
    display_name: String,
    start_ms: i64,
    /// The matching words wrapped in `[[` `]]`.
    snippet: String,
}

/// What was said, across all transcripts, the newest transcript first, with the last two matches of each recording: the dialog
/// shows five. FTS5 reads the lines in that order and stops after 20; for the best matches it would rank every line with the
/// word, with the database locked, which takes long for a common one.
// ponytail: looks at the last 2,000 matches, so a word one recording says that often hides the older ones
pub(super) async fn search(State(s): State<St>, Query(q): Query<SearchQuery>) -> ApiResult<Vec<Hit>> {
    let Some(m) = fts_query(&q.q) else { return Ok(Json(Vec::new())) };
    let db = s.db.lock().unwrap();
    let mut hits_of: HashMap<i64, u32> = HashMap::new();
    let rows = db
        .prepare(
            "SELECT t.history_id, h.title, COALESCE(h.display_name, h.login), t.start_ms,
                    snippet(transcript_fts, 0, '[[', ']]', '…', 12)
             FROM transcript_fts f JOIN transcript_segments t ON t.id = f.rowid JOIN history h ON h.id = t.history_id
             WHERE transcript_fts MATCH ?1 AND h.deleted_at IS NULL ORDER BY f.rowid DESC LIMIT 2000",
        )?
        .query_map([m], |r| {
            Ok(Hit { history_id: r.get(0)?, title: r.get(1)?, display_name: r.get(2)?, start_ms: r.get(3)?, snippet: r.get(4)? })
        })?
        .filter(|hit| {
            hit.as_ref().map_or(true, |hit| {
                let hits = hits_of.entry(hit.history_id).or_default();
                *hits += 1;
                *hits <= 2
            })
        })
        .take(20)
        .collect::<rusqlite::Result<_>>()
        // fts_query leaves FTS5 nothing to misread, but its message is no answer for whoever typed the term
        .map_err(|e| {
            warn!("search for {:?}: {e}", q.q);
            bad("Search term not understood")
        })?;
    Ok(Json(rows))
}

/// A move into or out of the trash, or a deletion, that couldn't happen: a conflict while the files are busy elsewhere.
pub(super) fn storage_error(e: String) -> ApiError {
    let conflicts = [storage::MOVING, storage::BUSY, storage::CLIPPING, storage::IN_THE_WAY];
    if conflicts.contains(&e.as_str()) { conflict(&e) } else { ApiError(StatusCode::INTERNAL_SERVER_ERROR, e) }
}

pub(super) async fn restore_history(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    history_status(&s, id)?;
    // off the runtime's threads: its files may have to be copied back from another disk
    let restored = tokio::task::spawn_blocking({
        let s = s.clone();
        move || storage::restore(&s, id)
    });
    restored.await?.map_err(storage_error)?;
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

/// Starts deleting everything in the trash for good and answers right away with how far it is; while it runs,
/// another request starts nothing.
pub(super) async fn empty_trash(State(s): State<St>) -> Result<(StatusCode, Json<storage::Emptying>), ApiError> {
    let ids: Vec<i64> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT id FROM history WHERE deleted_at IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    let mut emptying = s.emptying.lock().unwrap();
    if !emptying.running {
        *emptying = storage::Emptying { running: true, run: emptying.run + 1, total: ids.len(), ..Default::default() };
        let st = s.clone();
        tokio::task::spawn_blocking(move || storage::empty(&st, &ids));
        // other tabs show it too, even if it ends before the first count
        s.changed("history");
    }
    Ok((StatusCode::ACCEPTED, Json(emptying.clone())))
}

pub(super) async fn trash_state(State(s): State<St>) -> Json<storage::Emptying> {
    Json(s.emptying.lock().unwrap().clone())
}

pub(super) async fn redownload(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    queue_saved(&s, "redownload", id)
}

#[derive(Deserialize)]
pub(super) struct DeleteHistoryQuery {
    /// To the trash with its files, or (`false`) out of Tapedeck without them; unset, one in the trash goes for good.
    delete_file: Option<bool>,
}

pub(super) async fn delete_history(
    State(s): State<St>,
    Path(id): Path<i64>,
    Query(q): Query<DeleteHistoryQuery>,
) -> Result<StatusCode, ApiError> {
    let (status, deleted_at): (String, Option<i64>) =
        s.db.lock()
            .unwrap()
            .query_row("SELECT status, deleted_at FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
    if status == "recording" || status == "processing" {
        return Err(conflict("Recording is still in progress"));
    }
    // a page or the CLI that doesn't know yet it is in the trash: what it asked for deletes no files
    if deleted_at.is_some() && q.delete_file == Some(true) {
        return Ok(StatusCode::NO_CONTENT);
    }
    if deleted_at.is_some() && q.delete_file == Some(false) {
        return Err(conflict("The recording is in the trash"));
    }
    if deleted_at.is_some() {
        // off the runtime's threads: deleting a folder of parts takes a while on a share
        let purged = tokio::task::spawn_blocking({
            let s = s.clone();
            move || storage::purge(&s, id)
        });
        purged.await?.map_err(storage_error)?;
    } else if q.delete_file == Some(true) {
        // in a task of its own: a request that goes away mustn't stop it halfway
        let trashed = tokio::spawn({
            let s = s.clone();
            async move { storage::trash(&s, id).await }
        });
        trashed.await?.map_err(storage_error)?;
    } else {
        let removed = tokio::spawn({
            let s = s.clone();
            async move { storage::remove(&s, id).await }
        });
        removed.await?.map_err(storage_error)?;
    }
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

fn history_status(s: &St, id: i64) -> Result<String, ApiError> {
    s.db.lock()
        .unwrap()
        .query_row("SELECT status FROM history WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| not_found("Recording not found"))
}

/// Stops fetching what a recording missed, now and for the rest of it; it is saved with what it has.
pub(super) async fn skip_fetch(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let status = history_status(&s, id)?;
    if status != "recording" && status != "processing" {
        return Err(conflict("Recording is already saved"));
    }
    s.skip_fetch.lock().unwrap().insert(id);
    s.skipped.notify_waiters();
    Ok(StatusCode::NO_CONTENT)
}

/// Stops saving a recording whose stream is over (fetching what it missed, joining its parts): it fails
/// and keeps its parts folder.
pub(super) async fn stop_converting(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if history_status(&s, id)? != "processing" {
        return Err(conflict("Recording isn't being converted"));
    }
    // a VOD that is still downloading has nothing to convert yet: stopping would only fail it once it is through
    let downloading: bool = s.db.lock().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?1 AND kind = 'vod' AND state IN ('queued', 'running'))
            AND NOT EXISTS(SELECT 1 FROM recording_parts WHERE history_id = ?1)",
        [id],
        |r| r.get(0),
    )?;
    if downloading {
        return Err(conflict("The VOD is still downloading. To stop it, cancel the download under Activity."));
    }
    s.skip_fetch.lock().unwrap().insert(id);
    s.stop_join.lock().unwrap().insert(id);
    s.skipped.notify_waiters();
    Ok(StatusCode::NO_CONTENT)
}

/// Saves a failed recording whose parts were kept once more.
pub(super) async fn join_history(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    history_status(&s, id)?;
    if !finalize::join_again(&s, id)? {
        return Err(conflict("This recording can't be saved again: it isn't a failed one with its parts, or it is in the trash"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A frame from the middle of a finished recording, extracted once into a `.jpg` next to the file (or its
/// previews folder); for one still running, a frame of its newest segment, at most 30 s old.
pub(super) async fn history_thumbnail(State(s): State<St>, Path(id): Path<i64>) -> Result<impl IntoResponse, ApiError> {
    let (file, status, secs): (Option<String>, String, i64) =
        s.db.lock()
            .unwrap()
            // the video's middle, not the stream's: with gaps left in it the video is shorter, and may end before that
            .query_row(concat!("SELECT file, status, ", video_secs!(), " FROM history WHERE id = ?1"), [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
    let video = std::path::PathBuf::from(file.ok_or_else(|| not_found("No file"))?);
    let root = library::previews_root(&s.db.lock().unwrap());
    let (live, jpg, cache) = match status.as_str() {
        "done" | "failed" => (false, library::thumbnail_path(root.as_deref(), id, &video), "private, max-age=86400"),
        "recording" | "processing" => (true, video.join("live.jpg"), "private, max-age=30"),
        _ => return Err(not_found("No recording")),
    };
    if !fresh(&jpg, live) {
        if live {
            // between parts or when ffmpeg fails, an older picture beats an empty card
            if let Err(e) = refresh_live_thumbnail(&s, id, &jpg).await
                && !jpg.exists()
            {
                return Err(e);
            }
        } else {
            // deleted, or on a drive that isn't mounted: ffmpeg would only fail, again on every load
            if !video.exists() {
                return Err(not_found("The video file isn't there"));
            }
            if let (Some(_), Some(dir)) = (&root, jpg.parent()) {
                tokio::fs::create_dir_all(dir).await?;
            }
            // a file still being written would get a thumbnail of its first seconds, cached forever
            take_thumbnail(&s, video.clone(), &jpg, secs / 2, false).await?;
            if root.is_some() {
                let _ = tokio::fs::remove_file(video.with_extension("jpg")).await; // from before the previews folder
            }
        }
    }
    let bytes = tokio::fs::read(&jpg).await?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, cache)], bytes))
}

async fn refresh_live_thumbnail(s: &St, id: i64, jpg: &std::path::Path) -> Result<(), ApiError> {
    let segment = newest_segment(s, id)?.ok_or_else(|| not_found("No segment yet"))?;
    take_thumbnail(s, segment, jpg, 0, true).await
}

/// Whether the thumbnail `jpg` is there to be shown: a running recording's for 30 s, a saved one's for good.
fn fresh(jpg: &std::path::Path, live: bool) -> bool {
    let taken = std::fs::metadata(jpg).and_then(|m| m.modified()).ok();
    taken.is_some_and(|at| !live || at.elapsed().is_ok_and(|age| age.as_secs() < 30))
}

/// How many thumbnails are taken at once. A page of recordings without any asks for all of theirs together, and each
/// takes an ffmpeg.
const THUMBNAILS: usize = 4;
static TAKING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(THUMBNAILS);

/// Takes the frame of `video` around `at_secs` for the thumbnail `jpg`, unless another request has while this one waited
/// its turn.
async fn take_thumbnail(s: &St, video: std::path::PathBuf, jpg: &std::path::Path, at_secs: i64, live: bool) -> Result<(), ApiError> {
    let turn = TAKING.acquire().await.unwrap();
    if fresh(jpg, live) {
        return Ok(());
    }
    let (jpg, width) = (jpg.to_path_buf(), library::thumbnail_width(library::previews_hq(s)));
    // in a task of its own: ffmpeg goes on when the request goes away, and its picture would stay behind under this name
    let taken = tokio::spawn(async move {
        let _turn = turn;
        // written aside under a name of its own, so a request meanwhile neither reads half a picture nor
        // overwrites this one
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let new = jpg.with_extension(format!("{nanos}.jpg"));
        recorder::thumbnail(&video, &new, at_secs, width).await.map_err(not_found)?;
        let moved = tokio::fs::rename(&new, &jpg).await;
        if moved.is_err() {
            let _ = tokio::fs::remove_file(&new).await;
        }
        Ok(moved?)
    });
    taken.await?
}

/// The last complete segment of a running recording's newest part.
pub(super) fn newest_segment(s: &St, id: i64) -> Result<Option<std::path::PathBuf>, ApiError> {
    let dir: Option<String> =
        s.db.lock()
            .unwrap()
            .query_row("SELECT dir FROM recording_parts WHERE history_id = ?1 ORDER BY started_at DESC LIMIT 1", [id], |r| r.get(0))
            .optional()?;
    let Some(dir) = dir.map(std::path::PathBuf::from) else { return Ok(None) };
    Ok(capture::listed(&dir).last().map(|(_, name)| dir.join(name)))
}

#[cfg(test)]
mod tests {
    use super::attachment;
    use crate::api::tests::*;
    use crate::chat::tests::write_chat;
    use crate::{one, saved, seed, test_dir};
    use axum::http::{Request, StatusCode, header};
    use serde_json::json;

    #[test]
    fn builds_safe_search_queries() {
        assert_eq!(super::fts_query("messmer down").as_deref(), Some("\"messmer\"* \"down\"*"));
        assert_eq!(super::fts_query("say \"hi\" AND"), Some("\"say\"* \"hi\"* \"AND\"*".to_string()));
        assert_eq!(super::fts_query("  \"\" "), None);
        assert_eq!(super::fts_query("a\0b\tc").as_deref(), Some("\"a\"* \"b\"* \"c\"*"));
        assert_eq!(super::fts_query("NEAR( col:value ^x \"open").as_deref(), Some("\"NEAR(\"* \"col:value\"* \"^x\"* \"open\"*"));
    }

    #[tokio::test]
    async fn a_play_link_opens_its_recording_without_a_login() {
        let (s, admin, viewer) = protected().await;
        let file = test_dir("play-link").join("a.mp4");
        std::fs::write(&file, b"video").unwrap();
        saved(&s, 1, "vexa", 0, &file);
        saved(&s, 2, "vexa", 0, &file);
        seed(&s, "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1000, 'hello mpv')");
        let link = async |cookie: Option<&str>| call(&s, "POST", "/history/1/play-link", None, cookie).await;
        assert_eq!(link(None).await.status, StatusCode::UNAUTHORIZED);
        let token = link(Some(&viewer)).await.json()["token"].as_str().unwrap().to_string();
        let get = async |path: String| call(&s, "GET", &path, None, None).await;

        let media = get(format!("/play/{token}/media")).await;
        assert_eq!((media.status, media.body.as_str()), (StatusCode::OK, "video"));
        assert!(get(format!("/play/{token}/subtitles.vtt")).await.body.contains("hello mpv"));
        // the link is all a player has: nothing else opens without a login
        assert_eq!(get("/history/2/media".into()).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(get("/play/guessed/media".into()).await.status, StatusCode::FORBIDDEN);
        assert_eq!(call(&s, "POST", "/history/9/play-link", None, Some(&admin)).await.status, StatusCode::NOT_FOUND);

        // each use keeps it alive; one unused for 6 hours has expired
        assert!(one::<i64>(&s, "SELECT MIN(expires_at) FROM play_links") > crate::now() + 5 * 3600);
        seed(&s, &format!("UPDATE play_links SET expires_at = {}", crate::now() + 60));
        assert_eq!(get(format!("/play/{token}/media")).await.status, StatusCode::OK);
        assert!(one::<i64>(&s, "SELECT MIN(expires_at) FROM play_links") > crate::now() + 5 * 3600);
        seed(&s, "UPDATE play_links SET expires_at = 0");
        assert_eq!(get(format!("/play/{token}/media")).await.status, StatusCode::FORBIDDEN);

        // a password change ends the links handed out so far
        let token = link(Some(&admin)).await.json()["token"].as_str().unwrap().to_string();
        assert_eq!(get(format!("/play/{token}/media")).await.status, StatusCode::OK);
        let changed = json!({ "viewer": "watching again" });
        assert_eq!(call(&s, "PUT", "/security/passwords", Some(changed), Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(get(format!("/play/{token}/media")).await.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn play_links_can_be_read_from_other_origins() {
        let s = crate::test_state();
        let file = test_dir("play-cors").join("a.mp4");
        std::fs::write(&file, b"video").unwrap();
        saved(&s, 1, "vexa", 0, &file);
        let token = call(&s, "POST", "/history/1/play-link", None, None).await.json()["token"].as_str().unwrap().to_string();
        let open = |a: &Answer| a.headers.get("access-control-allow-origin").map(|v| v.to_str().unwrap().to_string());
        let exposed = "Content-Length, Content-Range, Accept-Ranges";

        let media = call(&s, "GET", &format!("/play/{token}/media"), None, None).await;
        assert_eq!((media.status, open(&media).as_deref()), (StatusCode::OK, Some("*")));
        assert_eq!(media.header(header::ACCESS_CONTROL_EXPOSE_HEADERS), exposed);
        // as a receiver asks: from its own origin, for a part of the file
        let part = Request::get(format!("/api/play/{token}/media"))
            .header(header::ORIGIN, "https://receiver.example")
            .header(header::RANGE, "bytes=1-2");
        let part = send(&s, part, None).await;
        assert_eq!((part.status, open(&part).as_deref()), (StatusCode::PARTIAL_CONTENT, Some("*")));
        assert_eq!(part.header(header::CONTENT_RANGE), "bytes 1-2/5");
        assert_eq!(part.header(header::ACCESS_CONTROL_EXPOSE_HEADERS), exposed);
        let dead = call(&s, "GET", "/play/guessed/media", None, None).await;
        assert_eq!((dead.status, open(&dead).as_deref()), (StatusCode::FORBIDDEN, Some("*")));
        assert_eq!(dead.header(header::ACCESS_CONTROL_EXPOSE_HEADERS), exposed);

        let preflight = call(&s, "OPTIONS", &format!("/play/{token}/media"), None, None).await;
        assert_eq!((preflight.status, open(&preflight).as_deref()), (StatusCode::NO_CONTENT, Some("*")));
        assert_eq!(preflight.header(header::ACCESS_CONTROL_ALLOW_METHODS), "GET, HEAD");
        assert_eq!(preflight.header(header::ACCESS_CONTROL_ALLOW_HEADERS), "Range");

        // only the token-guarded routes: the rest of the API stays closed to other origins
        let history = call(&s, "GET", "/history/1/media", None, None).await;
        assert_eq!(history.status, StatusCode::OK);
        assert_eq!(open(&history), None);
    }

    #[tokio::test]
    async fn reads_two_chats_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let s = crate::test_state();
        seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'done', 'gone.mp4')");
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let asked = (0..6).map(|_| {
            super::from_chat(&s, 1, |_, _, _| {
                MOST.fetch_max(NOW.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(30));
                NOW.fetch_sub(1, Ordering::SeqCst);
            })
        });
        assert!(futures_util::future::join_all(asked).await.iter().all(Result::is_ok));
        assert!(MOST.load(Ordering::SeqCst) <= 2, "{MOST:?}");
    }

    #[tokio::test]
    async fn a_play_link_of_a_running_recording_has_no_length_yet() {
        let s = crate::test_state();
        seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 1000, 'recording', '/rec/a')");
        let token = call(&s, "POST", "/history/1/play-link", None, None).await.json()["token"].as_str().unwrap().to_string();
        let info = call(&s, "GET", &format!("/play/{token}/info"), None, None).await.json();
        assert_eq!((&info["started_at"], &info["length"]), (&json!(1000), &json!(null)));
    }

    #[tokio::test]
    async fn the_library_shows_recordings_whose_service_isnt_installed_as_such() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES
                (1, 'vexa', 10, 'done'), (2, 'zx:one', 20, 'done'), (3, 'kick:moss', 30, 'done')",
        );
        let built_in = "twitch,youtube,kick,other";
        for (services, found) in
            [("twitch", &[1][..]), (built_in, &[3, 1]), ("missing", &[2]), (&format!("{built_in},missing"), &[3, 2, 1])]
        {
            assert_eq!(listed(&s, &format!("/history?services={services}")).await, *found, "{services}");
        }
    }

    #[tokio::test]
    async fn filters_the_library() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, title) VALUES
                (1, 'vexa', 10, 'failed', 'Boss rush'), (2, 'yt:UCa', 20, 'done', 'Removed later'), (3, 'web:example.tv-anna', 30, 'recording', NULL),
                (4, 'kick:moss', 40, 'done', NULL), (5, 'kickstarter', 50, 'done', NULL), (6, 'web:example.tv-moss', 60, 'done', NULL),
                (7, 'vexa', 70, 'done', 'Boss rush 2');
             UPDATE history SET source_gone_at = 40 WHERE id = 2;
             UPDATE history SET deleted_at = 50 WHERE id = 7;",
        );
        let queries: &[(&str, &[i64])] = &[
            ("", &[6, 5, 4, 3, 2, 1]),
            ("only_copy=true", &[2]),
            ("trashed=true", &[7]),
            ("q=boss", &[1]),
            // statuses as a list; an empty one, or one of names that aren't statuses, finds nothing
            ("status=done,failed", &[6, 5, 4, 2, 1]),
            ("status=failed", &[1]),
            ("status=", &[]),
            ("status=none", &[]),
            ("status=fail,one", &[]),
            // "kickstarter" is a Twitch login: a prefix counts only with its colon
            ("services=twitch", &[5, 1]),
            ("services=youtube,kick", &[4, 2]),
            ("services=other,twitch", &[6, 5, 3, 1]),
            ("services=other", &[6, 3]),
            ("services=twitch,youtube,kick,other", &[6, 5, 4, 3, 2, 1]),
            // none switched on, or names that aren't services: nothing, never everything
            ("services=", &[]),
            ("services=vimeo", &[]),
            // a filter's value is only ever compared: one that tries to be SQL, a path or markup finds nothing
            ("status=%27%20OR%20%271%27%3D%271", &[]),
            ("status=done%27%20OR%20%271%27%3D%271,failed", &[1]),
            ("services=twitch%27%20OR%201%3D1--,..%2F..%2F,%00,%3Cscript%3E", &[]),
            ("services=kick&q=%27%20OR%201%3D1--", &[]),
            ("q=%25%27%20OR%201%3D1--", &[]),
            ("q=..%2F..%2F%00%3Cscript%3E", &[]),
        ];
        for (query, found) in queries {
            assert_eq!(listed(&s, &format!("/history?{query}")).await, *found, "{query}");
        }
    }

    #[tokio::test]
    async fn filters_the_library_by_category() {
        let s = crate::test_state();
        // 1: Chess from its first poll on; 2: Chess from a minute on, after 20 s the video leaves out, in which it was on, too;
        // 3: still recording;
        // 4: Chess only once it had ended, and a name that looks like SQL; 5: in the trash; 6: failed; 7: no category
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, deleted_at) VALUES
                (1, 'vexa', 1000, 2000, 'done', NULL), (2, 'yt:UCa', 3000, 4000, 'done', NULL), (3, 'vexa', 5000, NULL, 'recording', NULL),
                (4, 'vexa', 6000, 7000, 'done', NULL), (5, 'vexa', 8000, 9000, 'done', 9500), (6, 'vexa', 10000, 11000, 'failed', NULL),
                (7, 'vexa', 12000, 13000, 'done', NULL);
             INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (2, 3010, 3030, 'interrupted', 0);
             INSERT INTO stream_events(history_id, at, game_name) VALUES
                (1, 1030, 'Chess'), (1, 1500, 'Art'), (2, 3000, 'Just Chatting'), (2, 3012, 'Chess'), (2, 3028, 'Just Chatting'), (2, 3060, 'Chess'), (2, 3500, 'Chess'), (3, 5000, 'Chess'),
                (4, 6000, ''' OR '''' = '''), (4, 7000, 'Chess'), (5, 8000, 'Trashed Game'), (6, 10000, 'Failed Game'), (6, 11000, 'Chess'), (7, 12000, NULL), (7, 12060, '')",
        );
        let queries: &[(&str, &[i64])] = &[
            ("category=Chess", &[3, 2, 1]),
            ("category=Chess&services=youtube", &[2]),
            ("category=Chess&status=done&limit=1", &[2]),
            ("category=Art", &[1]),
            ("category=Failed+Game", &[6]),
            ("category=Trashed+Game", &[]),
            ("category=Trashed+Game&trashed=true", &[5]),
            // a whole name, compared as it is
            ("category=Che", &[]),
            ("category=%27%20OR%20%27%27%20%3D%20%27", &[4]),
            // none picked
            ("category=", &[7, 6, 4, 3, 2, 1]),
        ];
        for (query, found) in queries {
            assert_eq!(listed(&s, &format!("/history?{query}")).await, *found, "{query}");
        }
        // where each one's video gets to it: the first poll's category is there from the start
        let chess = call(&s, "GET", "/history?category=Chess", None, None).await.json();
        assert_eq!([0, 1, 2].map(|i| chess[i]["category_at"].as_i64()), [Some(0), Some(40), Some(0)]);
        assert_eq!(call(&s, "GET", "/history", None, None).await.json()[0].get("category_at"), None);

        let names = async |path| call(&s, "GET", path, None, None).await.json();
        assert_eq!(names("/categories").await, json!(["' OR '' = '", "Art", "Chess", "Failed Game", "Just Chatting"]));
        assert_eq!(names("/categories?trashed=true").await, json!(["Trashed Game"]));
        // the statistics name none that the list wouldn't find: nothing of 4 was Chess
        seed(&s, "DELETE FROM history WHERE id IN (1, 2)");
        assert_eq!(names("/stats").await["categories"], json!([["' OR '' = '", 1000]]));
    }

    #[tokio::test]
    async fn lists_recordings_by_their_start() {
        let s = crate::test_state();
        // a stream from last week downloaded today from its VOD (id 4), between ones recorded as they ran
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 100, 'done'), (2, 'vexa', 300, 'done'), (3, 'vexa', 300, 'done'),
                (4, 'vexa', 200, 'done'), (5, 'vexa', 400, 'done')",
        );
        assert_eq!(listed(&s, "/history").await, [5, 3, 2, 4, 1]);
        // paging goes on after the entry it stopped at, in that order
        assert_eq!(listed(&s, "/history?limit=2").await, [5, 3]);
        assert_eq!(listed(&s, "/history?limit=2&before=3").await, [2, 4]);
        assert_eq!(listed(&s, "/history?before=4").await, [1]);
        assert_eq!(listed(&s, "/history?login=vexa").await, [5, 3, 2, 4, 1]);
        // the entry it stopped at was removed meanwhile
        seed(&s, "DELETE FROM history WHERE id = 3");
        assert_eq!(listed(&s, "/history?limit=2&before=3").await, [2, 1]);
    }

    #[tokio::test]
    async fn stops_converting_only_what_is_being_converted() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 0, 'processing'), (2, 'vexa', 0, 'processing'), (3, 'vexa', 0, 'done');
             INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('vod', 1, 'running', 0, 0), ('vod', 2, 'running', 0, 0);
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES (2, 1, 'v1', 0, 60, 1);",
        );
        // a VOD that is still downloading has nothing to convert; once its part is there, it is joined like any other
        let downloading = call(&s, "POST", "/history/1/stop-converting", None, None).await;
        assert_eq!((downloading.status, downloading.body.starts_with("The VOD is still downloading")), (StatusCode::CONFLICT, true));
        assert!(s.stop_join.lock().unwrap().is_empty());
        assert_eq!(call(&s, "POST", "/history/2/stop-converting", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(s.stop_join.lock().unwrap().contains(&2));
        assert_eq!(call(&s, "POST", "/history/3/stop-converting", None, None).await.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn saves_only_a_failed_recording_with_its_parts_again() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, file, started_at, status, deleted_at) VALUES (1, 'web:a', 'gone/1', 0, 'failed', NULL),
                (2, 'web:a', 'gone/2', 0, 'failed', NULL), (3, 'web:a', 'gone/3', 0, 'failed', 5), (4, 'web:a', '4.mp4', 0, 'done', NULL),
                (5, 'chan', 'gone/5', 0, 'failed', NULL), (6, 'web:a', NULL, 0, 'failed', NULL);
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at)
                SELECT id, 1, 'gone/' || id || '/p1', 0, 60 FROM history WHERE id != 2;
             INSERT INTO jobs(id, kind, history_id, state, attempts, created_at, updated_at) VALUES (7, 'vod', 5, 'failed', 1, 0, 0);",
        );
        // one without parts, one in the trash, a saved one, one that recorded nothing and has no folder
        for id in [2, 3, 4, 6] {
            let refused = call(&s, "POST", &format!("/history/{id}/join"), None, None).await;
            assert_eq!(refused.status, StatusCode::CONFLICT, "{id}");
            assert!(refused.body.starts_with("This recording can't be saved again"), "{}", refused.body);
        }
        assert_eq!(call(&s, "POST", "/history/9/join", None, None).await.status, StatusCode::NOT_FOUND);
        assert!(crate::auth::allowed(true, Some(crate::auth::Role::Viewer), &axum::http::Method::POST, "/history/1/join").is_err());
        // it is tried again, and here fails as before: its folder still isn't there
        assert_eq!(call(&s, "POST", "/history/1/join", None, None).await.status, StatusCode::NO_CONTENT);
        crate::until(|| one::<Option<String>>(&s, "SELECT error FROM history WHERE id = 1").is_some()).await;
        assert_eq!(one::<String>(&s, "SELECT error FROM history WHERE id = 1"), crate::finalize::NO_FOLDER);
        // a past stream's download goes on in its job
        assert_eq!(call(&s, "POST", "/history/5/join", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<String>(&s, "SELECT state || attempts FROM jobs"), "queued0");
        assert_eq!(one::<String>(&s, "SELECT status FROM history WHERE id = 5"), "processing");
    }

    #[tokio::test]
    async fn skips_fetching_what_a_recording_missed() {
        let s = crate::test_state();
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 1000, 'processing'), (2, 'vexa', 900, 'done')");
        assert_eq!(call(&s, "POST", "/history/1/skip-fetch", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(s.skip_fetch.lock().unwrap().contains(&1));
        assert_eq!(call(&s, "POST", "/history/2/skip-fetch", None, None).await.status, StatusCode::CONFLICT);
        assert_eq!(call(&s, "POST", "/history/9/skip-fetch", None, None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn says_when_a_recording_is_in_the_codec_already() {
        let s = crate::test_state();
        let dir = crate::test_path("same-codec");
        crate::test_video(1, &dir, &["v.mp4"]);
        saved(&s, 1, "vexa", 0, &dir.join("v.mp4"));
        s.set_setting("transcode_codec", "h264").unwrap();
        let post = || call(&s, "POST", "/history/1/transcode", None, None);
        let refused = post().await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        assert!(refused.body.starts_with("This recording is H264 already."), "{}", refused.body);
        assert!(refused.body.ends_with("under Settings › Library and storage"), "{}", refused.body);
        s.set_setting("transcode_same", "true").unwrap();
        assert_eq!(post().await.status, StatusCode::NO_CONTENT);
        // it says where the rule is that keeps it
        crate::seed(&s, "DELETE FROM jobs");
        s.set_setting("rules_twitch", r#"{"transcode_same":false}"#).unwrap();
        assert!(post().await.body.ends_with("in the default rules under Settings › Twitch"));
        seed(
            &s,
            r#"INSERT INTO channel_rules(login, rules) VALUES ('vexa', '{"transcode_same":false}');
               UPDATE history SET display_name = 'Vexa';"#,
        );
        assert!(post().await.body.ends_with("in the rules on the page of Vexa"));
    }

    #[tokio::test]
    async fn transcodes_a_saved_recording_on_request() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'done', 'a.mp4'), (2, 'vexa', 0, 'done', 'b.ts');
             INSERT INTO history(id, login, started_at, status, file, bytes, transcoded, transcode_encoder, transcode_args, original_bytes,
                original_resolution) VALUES (3, 'vexa', 0, 'done', 'c.mp4', 400, 1, 'hevc_qsv', '-global_quality 30', 1000, '1080p60');",
        );
        let post = async |id: i64| call(&s, "POST", &format!("/history/{id}/transcode"), None, None).await;
        assert_eq!(post(1).await.body, "Pick a codec under Settings › Library and storage first");
        // a channel's rules can pick one while Settings has none
        seed(
            &s,
            r#"INSERT INTO history(id, login, started_at, status, file) VALUES (5, 'moss', 0, 'done', 'e.mp4');
               INSERT INTO channel_rules(login, rules) VALUES ('moss', '{"transcode_codec":"av1"}');"#,
        );
        assert_eq!(post(5).await.status, StatusCode::NO_CONTENT);
        crate::seed(&s, "DELETE FROM jobs");
        s.set_setting("transcode_codec", "hevc").unwrap();
        assert_eq!(post(1).await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<String>(&s, "SELECT kind FROM jobs"), "transcode_now");
        assert_eq!(post(2).await.status, StatusCode::CONFLICT);
        assert_eq!(post(9).await.status, StatusCode::NOT_FOUND);

        // once transcoded it says how, and isn't queued again
        assert_eq!((post(3).await.status, one::<i64>(&s, "SELECT COUNT(*) FROM jobs")), (StatusCode::CONFLICT, 1));
        // one whose transcode kept the original can be tried again, e.g. with other settings
        seed(&s, "INSERT INTO history(id, login, started_at, status, file, transcoded) VALUES (4, 'vexa', 0, 'done', 'd.mp4', 1)");
        assert_eq!((post(4).await.status, one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE history_id = 4")), (StatusCode::NO_CONTENT, 1));
        let done = call(&s, "GET", "/history/3", None, None).await.json();
        assert_eq!(
            (&done["transcoded"], &done["transcode"]),
            (
                &json!(true),
                &json!({ "encoder": "hevc_qsv", "args": "-global_quality 30", "original_bytes": 1000, "original_resolution": "1080p60" })
            )
        );
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["transcode"], json!(null));
    }

    #[tokio::test]
    async fn removes_and_redoes_transcripts_and_summaries() {
        let s = crate::test_state();
        let video = test_dir("transcript").join("vexa.mp4");
        std::fs::write(video.with_extension("vtt"), "WEBVTT").unwrap();
        saved(&s, 1, "vexa", 0, &video);
        seed(
            &s,
            r#"UPDATE history SET summary = '{"summary": "Boss down"}';
               INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1000, 'hello chat');"#,
        );
        let post = async |path: &str| call(&s, "POST", path, None, None).await;
        assert_eq!(post("/history/1/summarize").await.body, "Pick a summary model in Settings first");
        s.set_setting("ai_chat_model", "gpt").unwrap();
        assert_eq!(post("/history/1/summarize").await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<String>(&s, "SELECT kind FROM jobs"), "summarize");

        // one still being made would go on with its next chunk
        seed(
            &s,
            "INSERT INTO jobs(id, kind, history_id, state, progress, created_at, updated_at) VALUES (9, 'transcribe', 1, 'running', 1, 0, 0)",
        );
        let making = call(&s, "DELETE", "/history/1/transcript", None, None).await;
        assert_eq!((making.status, making.body.as_str()), (StatusCode::CONFLICT, crate::cut::BUSY));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM transcript_segments"), 1);
        // as would one that failed halfway, with Retry, from the audio it left
        seed(&s, "UPDATE jobs SET state = 'failed' WHERE id = 9");
        let audio = video.with_extension("transcribe-local");
        std::fs::create_dir(&audio).unwrap();
        std::fs::write(audio.join("chunk000.wav"), "RIFF").unwrap();
        assert_eq!(call(&s, "DELETE", "/history/1/transcript", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE id = 9"), 0);
        let d = call(&s, "GET", "/history/1", None, None).await.json();
        assert_eq!((&d["transcript"], &d["summary"]["summary"]), (&json!(false), &json!("Boss down"))); // the summary stays
        assert!(!video.with_extension("vtt").exists() && !audio.exists());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'subtitles'"), 1); // takes the track out of the MP4
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM transcript_fts WHERE transcript_fts MATCH 'hello'"), 0);
        assert_eq!(post("/history/1/summarize").await.status, StatusCode::CONFLICT); // nothing to summarize

        assert_eq!(call(&s, "DELETE", "/history/1/summary", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["summary"], json!(null));
        // nothing is queued for one in the trash or gone, and it says so
        s.set_setting("ai_engine", "cloud").unwrap();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, deleted_at) VALUES (2, 'vexa', 0, 'done', 1);
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (2, 0, 1000, 'hello chat');
             DELETE FROM jobs;",
        );
        for path in
            ["/history/2/transcribe", "/history/2/summarize", "/history/2/redownload", "/history/9/transcribe", "/history/9/redownload"]
        {
            let refused = post(path).await;
            assert_eq!((refused.status, refused.body.as_str()), (StatusCode::NOT_FOUND, "No saved recording with this id"), "{path}");
        }
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        assert_eq!(call(&s, "DELETE", "/history/9/summary", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "DELETE", "/history/9/transcript", None, None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn lists_running_recordings_with_what_they_show() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, stream_started_at) VALUES (1, 'vexa', 1000, 'recording', 990);
             INSERT INTO stream_events(history_id, at, title, game_name, viewer_count) VALUES
                (1, 1000, 'Warmup', 'Just Chatting', 10), (1, 1100, 'Boss rush', 'Elden Ring', 30);",
        );
        let _killed = running(&s, "lumi", "s1", 1);
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!(
            (&recs[0]["title"], &recs[0]["viewer_count"], &recs[0]["stream_started_at"]),
            (&json!("Boss rush"), &json!(30), &json!(990))
        );
        assert_eq!((&recs[0]["bytes"], &recs[0]["chapters"][1]["title"]), (&json!(5), &json!("Elden Ring")));
        assert_eq!(recs[0]["capturing"], true);

        // between two parts the recording stays listed, saved once the channel's wait is over
        let service = crate::services::extension::tests::scripted(&s, "beta2", "");
        seed(
            &s,
            "INSERT INTO history(id, login, display_name, started_at, status) VALUES (2, 'beta2:anna', 'anna', 1200, 'recording');
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (2, 1, 'p1', 1200, 1300);",
        );
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!(
            (&recs[0]["login"], &recs[0]["capturing"], &recs[0]["held"], &recs[0]["saved_at"]),
            (&json!("beta2:anna"), &json!(false), &json!(null), &json!(1300 + 5 * 60))
        );
        // a try to go on that got no video: the wait starts again
        seed(&s, "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (2, 1300, 1400, 'interrupted')");
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!(recs[0]["saved_at"], 1400 + 5 * 60);
        // the video so far ends where its last part did; one that captures has no end yet
        assert_eq!((&recs[0]["idle_since"], &recs[1]["idle_since"]), (&json!(1300), &json!(null)));
        assert_eq!(recs[0]["missing"], 0, "its video ended before the gap");
        assert_eq!((recs.as_array().unwrap().len(), &recs[1]["saved_at"]), (2, &json!(null)));

        // paused for a word in its title, it isn't waited for either; a capture's run-out says when it pauses
        seed(&s, "UPDATE history SET paused_for = 'VOD' WHERE id = 2");
        s.recordings.lock().unwrap().get_mut(&1).unwrap().pausing = Some((2000, "rerun".into()));
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!((&recs[0]["pause_word"], &recs[0]["pause_at"], &recs[0]["saved_at"]), (&json!("VOD"), &json!(null), &json!(null)));
        assert_eq!((&recs[1]["pause_word"], &recs[1]["pause_at"]), (&json!("rerun"), &json!(2000)));
        seed(&s, "UPDATE history SET paused_for = NULL");

        // held back by the recording limit, it goes on once a slot is free, however long that takes
        seed(&s, "UPDATE history SET limited_at = 1300");
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!((&recs[0]["limited"], &recs[0]["saved_at"]), (&json!(true), &json!(null)));
        assert_eq!(recs[1]["limited"], false, "a capture that runs isn't held back");
        // a slot is no help while its disk is full: the recording goes on when there is room
        let state = |full: &[&str]| {
            let full = full.iter().map(|l| l.to_string()).collect();
            let running = super::Running { capturing: Default::default(), held: Default::default(), full };
            running.state(&s.db.lock().unwrap(), 2, "beta2:anna").unwrap()
        };
        assert!(!state(&["other"]).disk_full && state(&["beta2:anna"]).disk_full);
        seed(&s, "UPDATE history SET limited_at = NULL");
        assert!(!state(&["beta2:anna"]).disk_full, "it waits for its stream, not for room");

        // while it can't be recorded nothing is waited for; the library says so too
        service.hold("anna", "private");
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!((&recs[0]["held"], &recs[0]["saved_at"]), (&json!("private"), &json!(null)));
        let history = call(&s, "GET", "/history", None, None).await.json();
        assert_eq!(
            history[0]["live"],
            json!({ "capturing": false, "held": "private", "idle_since": 1300, "saved_at": null, "limited": false, "disk_full": false,
                "pause_word": null, "pause_at": null })
        );
        assert_eq!(history[1]["live"]["capturing"], true);
    }

    #[tokio::test]
    async fn details_a_recording() {
        let s = crate::test_state();
        let video = test_dir("detail").join("vexa.mp4");
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, ended_at, status, file, summary) VALUES (1, 'vexa', 1000, 4600, 'done', '{}', '{{\"summary\": \"Boss down\"}}');
                 INSERT INTO stream_events(history_id, at, title, game_name, viewer_count)
                    VALUES (1, 1000, 'Day 1', 'Just Chatting', 10), (1, 1550, 'Day 1', 'Pause screen', 12), (1, 1590, 'Day 1', 'Just Chatting', 11),
                           (1, 2000, 'Day 1: boss', 'Elden Ring', 30), (1, 5000, 'Day 1: boss', 'Elden Ring', 99);
                 INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 1500, 1600, 'interrupted', 0), (1, 3000, 3100, 'interrupted', 1);
                 INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1000, 'hello chat');
                 INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('summarize', 1, 'failed', 0, 0);
                 INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 42.5, 0);",
                video.display()
            ),
        );
        let d = call(&s, "GET", "/history/1", None, None).await.json();
        assert_eq!(
            (&d["viewers"], &d["summary"]["summary"], &d["transcript"]),
            (&json!([[0, 10], [550, 12], [590, 11], [1000, 30]]), &json!("Boss down"), &json!(true)) // stream time: the unfilled gap counts; not after the end
        );
        assert_eq!(
            d["gaps"],
            json!([
                { "from": 500, "to": 600, "cause": "interrupted", "held": null, "filled": false, "at": 500 },
                { "from": 2000, "to": 2100, "cause": "interrupted", "held": null, "filled": true, "at": 1900 } // after the first, which the video leaves out
            ])
        );
        // the gap left out, and with it what its category was only during the gap
        assert_eq!(
            d["chapters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| (c["start"].as_i64().unwrap(), c["title"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            [(0, "Just Chatting"), (900, "Elden Ring")]
        );
        assert_eq!(d["titles"], json!([])); // only for a channel that keeps track of them
        assert_eq!(d["redownloadable"], json!(true)); // one Twitch stream, none of it paused by the rules
        crate::set_rules(&s, "vexa", &crate::channels::Rules { track_titles: Some(true), ..Default::default() });
        let d = call(&s, "GET", "/history/1", None, None).await.json();
        assert_eq!((&d["titles"][1]["start"], &d["titles"][1]["title"]), (&json!(900), &json!("Day 1: boss")));
        assert_eq!((&d["job"]["kind"], &d["position"]), (&json!("summarize"), &json!(42.5)));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'previews'"), 1); // opened for the first time
        seed(&s, "UPDATE jobs SET state = 'failed' WHERE kind = 'previews'");
        call(&s, "GET", "/history/1", None, None).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'previews'"), 1); // not again after it failed
        assert_eq!(call(&s, "GET", "/history/9", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(d["missing"], 100); // the unfilled gap
        seed(&s, "INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 400, 1000, 'head', 0)");
        assert_eq!(call(&s, "GET", "/history?login=vexa", None, None).await.json()[0]["missing"], 100); // a missed start lies before it
    }

    #[tokio::test]
    async fn serves_recordings_clips_previews_and_thumbnails() {
        let s = crate::test_state();
        let dir = test_dir("media");
        let (video, clip) = (dir.join("vexa.mp4"), dir.join("vexa_clip_1-5.mp4"));
        std::fs::create_dir(dir.join("vexa.previews")).unwrap();
        for (path, text) in
            [(&video, "video bytes"), (&clip, "clip"), (&dir.join("vexa.jpg"), "jpeg"), (&dir.join("vexa.previews/sheet001.jpg"), "sheet")]
        {
            std::fs::write(path, text).unwrap();
        }
        saved(&s, 1, "vexa", 0, &video);
        saved(&s, 2, "vexa", 0, &dir);
        saved(&s, 3, "vexa", 0, &dir.join("not-a-video.mp4"));
        seed(&s, "UPDATE history SET status = 'recording' WHERE id = 2");
        let row = "INSERT INTO clips(id, history_id, start, end, file, created_at) VALUES (1, 1, 1, 5, ?1, 0)";
        crate::exec(&s, row, [clip.to_string_lossy()]);
        let get = async |path: &str| call(&s, "GET", path, None, None).await;
        let media = get("/history/1/media?download=true").await;
        assert_eq!((media.status, media.body.as_str()), (StatusCode::OK, "video bytes"));
        assert_eq!(media.header(header::CONTENT_DISPOSITION), "attachment; filename=\"vexa.mp4\"");
        assert_eq!(get("/history/2/media").await.status, StatusCode::NOT_FOUND);

        let thumbnail = get("/history/1/thumbnail").await;
        assert_eq!((thumbnail.body.as_str(), thumbnail.header(header::CONTENT_TYPE)), ("jpeg", "image/jpeg"));
        assert_eq!(get("/history/2/thumbnail").await.status, StatusCode::NOT_FOUND); // still recording
        assert_eq!(get("/history/3/thumbnail").await.status, StatusCode::NOT_FOUND); // its video isn't there
        let sheet = get("/history/1/previews/1").await;
        assert_eq!((sheet.body.as_str(), sheet.header(header::CACHE_CONTROL)), ("sheet", "private, max-age=31536000, immutable"));
        // a sheet that isn't there (in the trash, being made) may be there later under the same URL
        let missing = get("/history/1/previews/2").await;
        assert_eq!((missing.status, missing.header(header::CACHE_CONTROL)), (StatusCode::NOT_FOUND, "no-store"));

        assert_eq!(get("/history/1/clips").await.json()[0]["bytes"], 4);
        assert_eq!(get("/history/1/clips").await.json()[0]["name"], "");
        let rename =
            async |id: i64, name: &str| call(&s, "PATCH", &format!("/clips/{id}"), Some(json!({ "name": name })), None).await.status;
        assert_eq!(rename(1, "  win ").await, StatusCode::NO_CONTENT);
        assert_eq!(get("/history/1/clips").await.json()[0]["name"], "win");
        assert_eq!(rename(1, &"x".repeat(101)).await, StatusCode::BAD_REQUEST);
        assert_eq!(rename(1, &"x".repeat(100)).await, StatusCode::NO_CONTENT);
        assert_eq!(rename(1, "").await, StatusCode::NO_CONTENT);
        assert_eq!(
            get("/clips/1/file?download=true").await.header(header::CONTENT_DISPOSITION),
            "attachment; filename=\"vexa_clip_1-5.mp4\""
        );
        assert_eq!(rename(1, "  win ").await, StatusCode::NO_CONTENT);
        assert_eq!(rename(9, "a").await, StatusCode::NOT_FOUND);
        assert_eq!(get("/clips/1/file?download=true").await.header(header::CONTENT_DISPOSITION), "attachment; filename=\"win.mp4\"");
        assert_eq!(get("/clips/1/file").await.body, "clip");
        let make = async |id: i64, start: f64, end: f64| {
            call(&s, "POST", &format!("/history/{id}/clips"), Some(json!({ "start": start, "end": end })), None).await.status
        };
        let named = call(&s, "POST", "/history/1/clips", Some(json!({ "start": 0.0, "end": 10.0, "name": "a\tb" })), None).await;
        assert_eq!(
            (named.status, named.body.as_str()),
            (StatusCode::BAD_REQUEST, "A clip's name can't contain line breaks or control characters")
        );
        assert_eq!(make(1, 0.0, 0.5).await, StatusCode::BAD_REQUEST); // too short
        assert_eq!(make(2, 0.0, 10.0).await, StatusCode::CONFLICT); // not saved yet
        assert_eq!(make(1, 0.0, 10.0).await, StatusCode::BAD_REQUEST); // ffmpeg can't read it
        assert_eq!(call(&s, "DELETE", "/clips/1", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(!clip.exists());
        assert_eq!(call(&s, "DELETE", "/clips/1", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(get("/clips/1/file").await.status, StatusCode::NOT_FOUND);
    }

    /// Runs ffmpeg.
    #[tokio::test]
    #[ignore]
    async fn cuts_a_named_clip() {
        let (s, dir) = (crate::test_state(), test_dir("named-clip"));
        crate::test_video(25, &dir, &["rec.mp4"]);
        saved(&s, 1, "vexa", 0, &dir.join("rec.mp4"));
        let cut = call(&s, "POST", "/history/1/clips", Some(json!({ "start": 4.0, "end": 9.0, "name": " Big save " })), None).await;
        assert_eq!(cut.status, StatusCode::OK, "{}", cut.body);
        let clips = call(&s, "GET", "/history/1/clips", None, None).await.json();
        assert_eq!((clips[0]["name"].as_str(), clips[0]["start"].as_f64()), (Some("Big save"), Some(4.0)));
        // its page closed meanwhile: the clip is cut and listed all the same
        let request = tokio::spawn({
            let s = s.clone();
            async move { call(&s, "POST", "/history/1/clips", Some(json!({ "start": 1.0, "end": 20.0 })), None).await }
        });
        crate::until(|| s.progress.lock().unwrap().contains_key(&1)).await;
        request.abort();
        assert!(request.await.is_err());
        crate::until(|| s.progress.lock().unwrap().is_empty() && one::<i64>(&s, "SELECT COUNT(*) FROM clips") == 2).await;
    }

    #[test]
    fn names_attachments() {
        assert_eq!(attachment("win.mp4"), "attachment; filename=\"win.mp4\"");
        assert_eq!(attachment("a\"b/c"), "attachment; filename=\"a_b_c\"");
        assert_eq!(attachment("Größe.mp4"), "attachment; filename=\"Gr__e.mp4\"; filename*=UTF-8''Gr%C3%B6%C3%9Fe.mp4");
    }

    #[tokio::test]
    async fn holds_a_playlist_request_until_the_next_segment_is_there() {
        let s = crate::test_state();
        let dir = test_dir("live-blocking");
        std::fs::create_dir(dir.join("p1")).unwrap();
        let index = dir.join("p1/index.m3u8");
        std::fs::write(&index, "#EXTM3U\n#EXTINF:6.000,\nseg00000.ts\n").unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'recording', '{}');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, '{}', 0);",
                dir.display(),
                dir.join("p1").display()
            ),
        );
        let started = std::time::Instant::now();
        let there = call(&s, "GET", "/history/1/live.m3u8?_HLS_msn=0&_HLS_part=0", None, None).await;
        // at once, and not after the 4 s it gives up after
        assert!(there.body.contains("CAN-BLOCK-RELOAD=YES") && started.elapsed().as_secs() < 3, "segment 0 is closed already");

        let writer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            std::fs::write(&index, "#EXTM3U\n#EXTINF:6.000,\nseg00000.ts\n#EXTINF:6.000,\nseg00001.ts\n").unwrap();
        });
        let started = std::time::Instant::now();
        // nor does it wait for one far past the end, which no player asks for
        let since = std::time::Instant::now();
        let far = call(&s, "GET", "/history/1/live.m3u8?_HLS_msn=3", None, None).await;
        assert_eq!((far.status, since.elapsed().as_secs()), (StatusCode::BAD_REQUEST, 0), "{}", far.body);
        let next = call(&s, "GET", "/history/1/live.m3u8?_HLS_msn=1", None, None).await;
        writer.await.unwrap();
        assert!(next.body.contains("segments/p1/seg00001.ts"));
        assert!(started.elapsed().as_millis() >= 300, "it waited for segment 1");
    }

    #[tokio::test]
    async fn a_player_that_has_the_playlist_gets_only_the_rest_of_it() {
        let s = crate::test_state();
        let dir = test_dir("live-delta");
        std::fs::create_dir(dir.join("p1")).unwrap();
        let entries: String = (0..100).map(|n| format!("#EXTINF:6.000,\nseg{n:05}.ts\n")).collect();
        std::fs::write(dir.join("p1/index.m3u8"), format!("#EXTM3U\n{entries}")).unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'recording', '{}');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, '{}', 0);",
                dir.display(),
                dir.join("p1").display()
            ),
        );
        let ask = async |query: &str| call(&s, "GET", &format!("/history/1/live.m3u8{query}"), None, None).await.body;
        let rest = ask("?_HLS_msn=99&_HLS_skip=YES").await;
        assert!(
            rest.contains("#EXT-X-SKIP:SKIPPED-SEGMENTS=93\n") && rest.contains("seg00093.ts") && !rest.contains("seg00092.ts"),
            "{rest}"
        );
        // a player that knows nothing of it doesn't ask, and gets all of it
        let whole = ask("").await;
        assert!(!whole.contains("EXT-X-SKIP") && whole.contains("seg00000.ts") && whole.contains("seg00099.ts"));
    }

    #[tokio::test]
    async fn a_thumbnail_taken_while_a_request_waited_is_the_one_it_gets() {
        let s = crate::test_state();
        let dir = test_dir("thumbnail-turns");
        std::fs::write(dir.join("v.mp4"), "not a video").unwrap();
        saved(&s, 1, "v", 0, &dir.join("v.mp4"));
        let turns = super::TAKING.acquire_many(super::THUMBNAILS as u32).await.unwrap();
        let asked = tokio::spawn({
            let s = s.clone();
            async move { call(&s, "GET", "/history/1/thumbnail", None, None).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!asked.is_finished(), "it waits while as many as may are being taken");
        std::fs::write(dir.join("v.jpg"), "jpeg").unwrap();
        drop(turns);
        assert_eq!(asked.await.unwrap().body, "jpeg"); // none can be taken of that file
    }

    #[tokio::test]
    async fn a_missing_video_costs_no_turn_and_keeps_its_cached_thumbnail() {
        let s = crate::test_state();
        let (dir, root) = (test_dir("thumbnail-missing"), test_dir("thumbnail-missing-previews"));
        saved(&s, 1, "v", 0, &dir.join("v.mp4"));
        s.set_setting("previews_path", &root.to_string_lossy()).unwrap();
        let _turns = super::TAKING.acquire_many(super::THUMBNAILS as u32).await.unwrap();
        let get = || tokio::time::timeout(std::time::Duration::from_secs(5), call(&s, "GET", "/history/1/thumbnail", None, None));
        assert_eq!(get().await.expect("it waited for a turn").status, StatusCode::NOT_FOUND);
        assert!(!root.join("1").exists(), "no folder for a thumbnail that can't be taken");
        std::fs::create_dir(root.join("1")).unwrap();
        std::fs::write(root.join("1/thumbnail.jpg"), "jpeg").unwrap();
        assert_eq!(get().await.unwrap().body, "jpeg");
    }

    #[tokio::test]
    async fn plays_a_recording_while_it_runs() {
        let s = crate::test_state();
        let dir = test_dir("live");
        std::fs::create_dir(dir.join("p1")).unwrap();
        std::fs::write(dir.join("p1/index.m3u8"), "#EXTM3U\n#EXTINF:6.000,\nseg00000.ts\n").unwrap();
        std::fs::write(dir.join("p1/seg00000.ts"), "ts").unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'recording', '{0}'), (2, 'vexa', 0, 'done', '{0}');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (1, 1, '{1}', 0), (2, 1, '{1}', 0);",
                dir.display(),
                dir.join("p1").display()
            ),
        );
        let playlist = call(&s, "GET", "/history/1/live.m3u8", None, None).await;
        assert!(playlist.body.contains("segments/p1/seg00000.ts") && !playlist.body.contains("ENDLIST"));
        assert_eq!(playlist.header(header::CONTENT_TYPE), "application/vnd.apple.mpegurl");
        assert_eq!(call(&s, "GET", "/history/2/live.m3u8", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "GET", "/history/9/live.m3u8", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "GET", "/history/1/thumbnail", None, None).await.status, StatusCode::NOT_FOUND); // the segment isn't video
        std::fs::write(dir.join("live.jpg"), "jpeg").unwrap();
        let thumbnail = call(&s, "GET", "/history/1/thumbnail", None, None).await;
        assert_eq!((thumbnail.body.as_str(), thumbnail.header(header::CACHE_CONTROL)), ("jpeg", "private, max-age=30")); // fresh enough
        let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(dir.join("live.jpg")).unwrap().set_modified(stale).unwrap();
        assert_eq!(call(&s, "GET", "/history/1/thumbnail", None, None).await.body, "jpeg"); // no new frame: the old one

        let before = call(&s, "GET", "/history/1", None, None).await.json()["bytes"].as_u64().unwrap();
        std::fs::write(dir.join("p1/seg00001.ts"), "more video").unwrap();
        s.sizes.lock().unwrap().clear(); // sizes are reused for a while
        let after = call(&s, "GET", "/history/1", None, None).await.json()["bytes"].as_u64().unwrap();
        assert_eq!(after - before, 10, "a running recording's size grows");

        let segment = call(&s, "GET", "/history/1/segments/p1/seg00000.ts", None, None).await;
        assert_eq!((segment.body.as_str(), segment.header(header::CONTENT_TYPE)), ("ts", "video/mp2t"));
        assert_eq!(call(&s, "GET", "/history/1/segments/x1/seg00000.ts", None, None).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(call(&s, "GET", "/history/1/segments/p1/index.m3u8", None, None).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(call(&s, "GET", "/history/9/segments/p1/seg00000.ts", None, None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn replays_chat_in_video_time() {
        let s = crate::test_state();
        let video = test_dir("chat").join("vexa.mp4");
        let line = |t: i64, amount: Option<&str>| json!({ "t": t, "user": "moss", "color": "", "text": "gg", "emotes": "", "badges": "", "amount": amount });
        std::fs::write(video.with_extension("chat.jsonl"), format!("{}\n{}\n", line(1_010_000, None), line(1_045_500, Some("$5.00"))))
            .unwrap();
        saved(&s, 1, "vexa", 1000, &video);
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (2, 'vexa', 0, 'failed')");
        let replay = call(&s, "GET", "/history/1/chat?from=0&to=20", None, None).await.json();
        assert_eq!((replay.as_array().unwrap().len(), &replay[0]["at"], &replay[0]["user"]), (1, &json!(10.0), &json!("moss")));
        let heatmap = call(&s, "GET", "/history/1/heatmap", None, None).await.json();
        assert_eq!(heatmap, json!({ "bucket": 30.0, "counts": [1, 1], "paid": [[45.5, "$5.00"]], "highlights": [] }));

        // two chatters all through an hour and twenty at once at 30:00; the twenty who wrote while 40:00 to 41:40 was
        // missing would all land on the cut at 40:00
        let busy = test_dir("chat").join("busy.mp4");
        let viewers: Vec<String> = (0..20).map(|who| format!("viewer{who}")).collect();
        let steady = (0..360).flat_map(|step| viewers[..2].iter().map(move |who| (step * 10, who)));
        let bursts = [1800, 2450].into_iter().flat_map(|at| viewers.iter().map(move |who| (at, who)));
        write_chat(&busy, &steady.chain(bursts).map(|(at, who)| ((5000 + at) * 1000, who.as_str(), "gg")).collect::<Vec<_>>());
        saved(&s, 3, "vexa", 5000, &busy);
        seed(&s, "INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (3, 7400, 7500, 'interrupted', 0)");
        let heatmap = call(&s, "GET", "/history/3/heatmap", None, None).await.json();
        assert_eq!(heatmap["highlights"], json!([{ "at": 1785.0, "from": 1800.0, "to": 1810.0, "strength": 10 }]));
        // each person keeps the number of their first message in the whole chat, whichever window shows them
        let burst = call(&s, "GET", "/history/3/chat?from=1800&to=1801", None, None).await.json();
        let numbers: Vec<(String, u64)> =
            burst.as_array().unwrap().iter().map(|m| (m["user"].as_str().unwrap().to_string(), m["slot"].as_u64().unwrap())).collect();
        assert_eq!(numbers.len(), 22);
        assert!(numbers.iter().all(|(user, slot)| *user == format!("viewer{slot}")), "{numbers:?}");
        assert_eq!(call(&s, "GET", "/history/9/chat?from=0&to=1", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "GET", "/history/2/heatmap", None, None).await.body, "No file");
    }

    #[tokio::test]
    async fn lists_how_many_preview_sheets_each_recording_has() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, previews, previews_at) VALUES (1, 'vexa', 100, 1000, 'done', 3, 77), (2, 'vexa', 200, 900, 'done', 0, 0);
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 300, 300);",
        );
        let list = call(&s, "GET", "/history", None, None).await.json();
        assert_eq!((&list[0]["previews"], &list[1]["previews"]), (&json!(0), &json!(3)));
        assert_eq!(list[1]["previews_at"], 77);
        assert_eq!(call(&s, "GET", "/continue", None, None).await.json()[0]["previews"], 3);
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["previews"], 3);
    }

    #[tokio::test]
    async fn replays_the_messages_before_a_point_ahead_of_its_window() {
        let s = crate::test_state();
        let video = test_dir("chat-earlier").join("vexa.mp4");
        for at in [-3, 10, 20, 30, 40, 50] {
            write_chat(&video, &[((1000 + at) * 1000, "moss", &format!("at {at}"))]);
        }
        saved(&s, 1, "vexa", 1000, &video);
        let texts =
            |body: serde_json::Value| body.as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let replay = call(&s, "GET", "/history/1/chat?from=35&to=60&earlier=2", None, None).await.json();
        assert_eq!(texts(replay), ["at 20", "at 30", "at 40", "at 50"]);
        let replay = call(&s, "GET", "/history/1/chat?from=15&to=25&earlier=5", None, None).await.json();
        assert_eq!(texts(replay), ["at 10", "at 20"], "not one from before the recording started");
        let replay = call(&s, "GET", "/history/1/chat?from=35&to=45", None, None).await.json();
        assert_eq!(texts(replay), ["at 40"]);
    }

    #[tokio::test]
    async fn stars_and_continues_recordings() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 0, 3600, 'done'), (2, 'vexa', 0, 3600, 'done')",
        );
        assert_eq!(call(&s, "PUT", "/history/1/star", Some(json!({ "starred": true })), None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(listed(&s, "/history?starred=true").await, [1]);
        assert_eq!(listed(&s, "/history?login=vexa").await, [2, 1]);
        assert_eq!(listed(&s, "/history?limit=0").await, [2]); // at least one
        let watch = async |id: i64, position: f64| {
            call(&s, "PUT", &format!("/history/{id}/progress"), Some(json!({ "position": position })), None).await.status
        };
        assert_eq!(watch(1, 30.0).await, StatusCode::NO_CONTENT); // barely started
        assert_eq!(watch(2, 600.0).await, StatusCode::NO_CONTENT);
        let next = call(&s, "GET", "/continue", None, None).await;
        assert_eq!((ids(&next), &next.json()[0]["position"]), (vec![2], &json!(600.0)));

        // no rows for recordings that don't exist or are in the trash, no positions outside the video
        seed(&s, "INSERT INTO history(id, login, started_at, ended_at, status, deleted_at) VALUES (3, 'vexa', 0, 3600, 'done', 99)");
        assert_eq!(watch(987654321, 10.0).await, StatusCode::NOT_FOUND);
        assert_eq!(watch(3, 10.0).await, StatusCode::NOT_FOUND);
        assert_eq!(watch(2, -1.0).await, StatusCode::BAD_REQUEST);
        assert_eq!(watch(2, 1e308).await, StatusCode::NO_CONTENT);
        assert_eq!(one::<f64>(&s, "SELECT position FROM watch_progress WHERE history_id = 2"), 3600.0);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM watch_progress"), 2);
    }

    #[tokio::test]
    async fn keeps_the_position_in_a_recording_still_going() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 100, 'recording');
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 260, 'interrupted');",
        );
        let watch = || call(&s, "PUT", "/history/1/progress", Some(json!({ "position": 300 })), None);
        let position = || one::<f64>(&s, "SELECT position FROM watch_progress WHERE history_id = 1");
        assert_eq!(watch().await.status, StatusCode::NO_CONTENT);
        assert_eq!(position(), 300.0);
        assert_eq!(listed(&s, "/history?watched=started").await, [1]);
        // once it has ended, its video's length is the limit again: 300 s without the gap's 60
        seed(&s, "UPDATE history SET ended_at = 400, status = 'done' WHERE id = 1");
        assert_eq!(watch().await.status, StatusCode::NO_CONTENT);
        assert_eq!(position(), 240.0);
    }

    #[tokio::test]
    async fn marks_a_recording_watched_and_unwatched_without_playing_it() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 100, 3700, 'done');
             INSERT INTO history(id, login, started_at, status) VALUES (2, 'vexa', 100, 'recording');
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 200, 800, 'interrupted');",
        );
        let mark = async |id: i64, watched: bool| {
            call(&s, "PUT", &format!("/history/{id}/watched"), Some(json!({ "watched": watched })), None).await.status
        };
        let position = || one::<f64>(&s, "SELECT position FROM watch_progress WHERE history_id = 1");
        let watched = async || listed(&s, "/history?watched=yes").await;
        // the end of its video: an hour without the ten minutes that are missing
        assert_eq!(mark(1, true).await, StatusCode::NO_CONTENT);
        assert_eq!((position(), watched().await), (3000.0, vec![1]));
        assert_eq!(mark(1, false).await, StatusCode::NO_CONTENT);
        assert_eq!((position(), watched().await), (0.0, vec![]));
        assert!(listed(&s, "/history?watched=started").await.is_empty());
        // one still recording has no end yet; one that isn't there
        assert_eq!((mark(2, true).await, mark(9, true).await), (StatusCode::CONFLICT, StatusCode::NOT_FOUND));
    }

    #[tokio::test]
    async fn filters_by_what_the_role_watched() {
        let s = crate::test_state();
        // 1 watched, 2 started, 3 opened in its first minute, 4 watched only by the viewer, 5 started while it records
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status) VALUES
                (1, 'vexa', 100, 1000, 'done'), (2, 'vexa', 200, 1000, 'done'), (3, 'vexa', 300, 1000, 'done'),
                (4, 'vexa', 400, 1000, 'done'), (5, 'vexa', 500, NULL, 'recording');
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES
                ('admin', 1, 850, 0), ('admin', 2, 300, 0), ('admin', 3, 30, 0), ('viewer', 4, 900, 0), ('admin', 5, 300, 0);",
        );
        assert_eq!(listed(&s, "/history?watched=yes").await, [1]);
        // a running recording has no length, so it can't be watched yet
        assert_eq!(listed(&s, "/history?watched=started").await, [5, 2]);
        assert_eq!(listed(&s, "/history?watched=no").await, [5, 4, 3, 2]);
        assert_eq!(call(&s, "GET", "/history?watched=maybe", None, None).await.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn counts_a_recording_as_watched_at_90_percent_of_its_video() {
        let s = crate::test_state();
        // 1 has an unfilled gap of 200 s, so its video is 800 s: 730 s is past 90 % of it, but not of 2's 1000 s
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (1, 'vexa', 0, 1000, 'done', 'a.mp4'), (2, 'vexa', 10, 1010, 'done', 'b.mp4');
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 100, 300, 'interrupted');
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 730, 50), ('admin', 2, 730, 60), ('viewer', 2, 990, 70);",
        );
        let list = call(&s, "GET", "/history", None, None).await.json();
        let of = |id: i64| list.as_array().unwrap().iter().find(|h| h["id"] == id).unwrap().clone();
        assert_eq!((&of(1)["position"], &of(1)["watched_at"]), (&json!(730.0), &json!(50)));
        assert_eq!((&of(2)["position"], &of(2)["watched_at"]), (&json!(730.0), &json!(null)), "the viewer's doesn't count");
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["watched_at"], json!(50));
        assert_eq!(listed(&s, "/continue").await, [2]);
        // cleanup goes by the admin's too, and by an admin user's, not a viewer user's
        seed(
            &s,
            "INSERT INTO users(id, name, role, first_seen) VALUES ('sso:a', 'ann', 'admin', 0), ('sso:v', 'vic', 'viewer', 0);
             INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (4, 'vexa', 1, 1001, 'done', 'c.mp4'), (5, 'vexa', 2, 1002, 'done', 'd.mp4');
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('sso:a', 4, 1000, 90), ('sso:v', 5, 1000, 95);",
        );
        let watched: Vec<_> =
            crate::storage::candidates(&s.db.lock().unwrap(), "vexa").unwrap().iter().map(|c| (c.id, c.watched_at)).collect();
        assert_eq!(watched, [(2, None), (5, None), (4, Some(90)), (1, Some(50))]);
        seed(&s, "DELETE FROM history WHERE id IN (4, 5)");
        // past the end (a transcode shortened it) is watched
        seed(&s, "UPDATE watch_progress SET position = 5000 WHERE viewer = 'admin' AND history_id = 2");
        assert!(call(&s, "GET", "/history/2", None, None).await.json()["watched_at"].is_number());
        // one still recording has no end yet: watched by no position
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (3, 'vexa', 2000, 'recording');
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 3, 10, 80);",
        );
        assert_eq!(call(&s, "GET", "/history/3", None, None).await.json()["watched_at"], json!(null));
    }

    #[tokio::test]
    async fn each_viewer_has_their_own_stars() {
        let (s, admin, vic) = protected().await;
        seed(
            &s,
            "INSERT INTO users(id, name, role, first_seen) VALUES ('sso:vic', 'vic', 'viewer', 0);
             UPDATE sessions SET user = 'sso:vic' WHERE rowid = (SELECT MAX(rowid) FROM sessions);
             INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (1, 'vexa', 100, 1000, 'done', 'a.mp4'),
                (2, 'vexa', 200, 1000, 'done', 'b.mp4');",
        );
        for (cookie, id) in [(&admin, 1), (&vic, 2)] {
            let starred = call(&s, "PUT", &format!("/history/{id}/star"), Some(json!({ "starred": true })), Some(cookie)).await;
            assert_eq!(starred.status, StatusCode::NO_CONTENT);
        }
        for (cookie, own, other) in [(&admin, 1, 2), (&vic, 2, 1)] {
            let list = call(&s, "GET", "/history", None, Some(cookie)).await.json();
            let of = |id: i64| list.as_array().unwrap().iter().find(|h| h["id"] == id).unwrap()["starred"].clone();
            assert_eq!((of(own), of(other)), (json!(true), json!(false)));
            assert_eq!(call(&s, "GET", &format!("/history/{own}"), None, Some(cookie)).await.json()["starred"], json!(true));
            assert_eq!(ids(&call(&s, "GET", "/history?starred=true", None, Some(cookie)).await), [own]);
        }
        // what cleanup keeps, which Remove channel counts: anyone's star, and whether it's someone else's; admins only
        let list = call(&s, "GET", "/history", None, Some(&admin)).await.json();
        let flags = |id: i64| {
            let h = list.as_array().unwrap().iter().find(|h| h["id"] == id).unwrap();
            (h["starred_by_anyone"].clone(), h["starred_by_others"].clone())
        };
        assert_eq!(flags(1), (json!(true), json!(false))); // the admin's own
        assert_eq!(flags(2), (json!(true), json!(true)));
        for path in ["/history", "/history?login=vexa"] {
            let list = call(&s, "GET", path, None, Some(&vic)).await.json();
            assert!(list.as_array().unwrap().iter().all(|h| h.get("starred_by_anyone").is_none() && h.get("starred_by_others").is_none()));
        }
        assert!(call(&s, "GET", "/history/1", None, Some(&vic)).await.json().get("starred_by_anyone").is_none());
        // unstarring takes back only the asker's
        call(&s, "PUT", "/history/2/star", Some(json!({ "starred": false })), Some(&vic)).await;
        assert_eq!(one::<String>(&s, "SELECT group_concat(viewer || ':' || history_id) FROM stars"), "admin:1");
        // an admin takes everyone's off, a viewer can't
        call(&s, "PUT", "/history/1/star", Some(json!({ "starred": true })), Some(&vic)).await;
        assert_eq!(call(&s, "GET", "/history/1", None, Some(&admin)).await.json()["starred_by_others"], json!(true));
        assert_eq!(call(&s, "DELETE", "/history/1/stars", None, Some(&vic)).await.status, StatusCode::FORBIDDEN);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stars"), 2);
        let mut events = s.events.subscribe();
        assert_eq!(call(&s, "DELETE", "/history/1/stars", None, Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(events.try_recv().unwrap(), "history");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stars"), 0);
        assert_eq!(call(&s, "GET", "/history/1", None, Some(&vic)).await.json()["starred"], json!(false));
        // no star for a recording that doesn't exist; and a removed one takes its stars along
        call(&s, "PUT", "/history/987654321/star", Some(json!({ "starred": true })), Some(&vic)).await;
        call(&s, "PUT", "/history/1/star", Some(json!({ "starred": true })), Some(&vic)).await;
        crate::storage::forget(&s, 1).unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM stars"), 0);
    }

    #[tokio::test]
    async fn stars_a_recording_while_it_runs() {
        let (s, admin, vic) = protected().await;
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 100, NULL, 'recording'), (2, 'lumi', 200, 300, 'processing');",
        );
        let mut events = s.events.subscribe();
        for id in [1, 2] {
            let starred = call(&s, "PUT", &format!("/history/{id}/star"), Some(json!({ "starred": true })), Some(&vic)).await;
            assert_eq!(starred.status, StatusCode::NO_CONTENT);
        }
        // the list of running recordings learns of it, too
        assert_eq!((events.try_recv().unwrap(), events.try_recv().unwrap()), ("history", "recordings"));
        for (cookie, starred) in [(&vic, true), (&admin, false)] {
            assert_eq!(call(&s, "GET", "/recordings", None, Some(cookie)).await.json()[0]["starred"], starred);
            assert_eq!(ids(&call(&s, "GET", "/history?starred=true", None, Some(cookie)).await), if starred { vec![2, 1] } else { vec![] });
        }
        // an admin takes everyone's off
        let mut events = s.events.subscribe();
        call(&s, "DELETE", "/history/1/stars", None, Some(&admin)).await;
        assert_eq!((events.try_recv().unwrap(), events.try_recv().unwrap()), ("history", "recordings"));
        assert_eq!(call(&s, "GET", "/recordings", None, Some(&vic)).await.json()[0]["starred"], false);
    }

    /// A server behind a proxy that names its user in `remote-user`, with a password set.
    fn behind_proxy() -> crate::St {
        let mut s = crate::test_state();
        std::sync::Arc::get_mut(&mut s).unwrap().proxy_header = Some("remote-user".into());
        s.set_setting("admin_password", "set").unwrap();
        s
    }

    /// A request as the proxy's user `user`.
    async fn as_user(s: &crate::St, user: &str, method: &str, path: &str, body: Option<serde_json::Value>) -> Answer {
        let req = Request::builder().method(method).uri(format!("/api{path}")).header("remote-user", user);
        send(s, req, body).await
    }

    #[tokio::test]
    async fn keeps_each_viewers_layout_of_the_now_page() {
        let s = behind_proxy();
        let layout = async |user: &str| as_user(&s, user, "GET", "/now/layout", None).await.json();
        let save = async |body: serde_json::Value| as_user(&s, "ann", "PUT", "/now/layout", Some(body)).await.status;
        assert_eq!(layout("ann").await, json!({ "order": [], "hidden": [] })); // not arranged yet
        let arranged = json!({ "order": ["continue", "recording", "next", "recent"], "hidden": ["recent"] });
        assert_eq!(save(arranged.clone()).await, StatusCode::NO_CONTENT);
        assert_eq!(layout("ann").await, arranged);
        assert_eq!(layout("bob").await, json!({ "order": [], "hidden": [] })); // ann's is hers

        // names only, and not many
        for bad in [
            json!({ "order": ["<b>"], "hidden": [] }),
            json!({ "order": ["x".repeat(21)], "hidden": [] }),
            json!({ "order": vec!["next"; 11], "hidden": [] }),
            json!({ "order": [] }),
        ] {
            assert!(save(bad.clone()).await.is_client_error(), "{bad}");
        }
        assert_eq!(layout("ann").await, arranged);
    }

    #[tokio::test]
    async fn keeps_what_each_person_picked_under_appearance() {
        let s = behind_proxy();
        let kept = async |user: &str| as_user(&s, user, "GET", "/appearance", None).await.json();
        let change = async |user: &str, method: &str, body: serde_json::Value| as_user(&s, user, method, "/appearance", Some(body)).await;
        let ann = kept("ann").await["person"].clone();
        assert!(ann.as_str().is_some_and(|id| !id.contains("ann")), "{ann}");
        assert_ne!(kept("bob").await["person"], ann);
        assert_eq!(kept("ann").await["settings"], json!(null)); // nothing yet, so a browser's are taken over

        // the first browser's count, and the next one gets those
        let first = json!({ "theme": "dark", "accent": "#2563eb" });
        let sent = json!({ "theme": "dark", "accent": "#2563EB" });
        assert_eq!(change("ann", "POST", sent).await.json(), json!({ "person": ann, "settings": first }));
        assert_eq!(change("ann", "POST", json!({ "theme": "light", "length": "recorded" })).await.json()["settings"], first);

        // a change leaves the rest as it is, and the other browsers hear of it
        let mut events = s.events.subscribe();
        assert_eq!(change("ann", "PUT", json!({ "theme": "system", "player_keys": false })).await.status, StatusCode::NO_CONTENT);
        assert_eq!(events.try_recv().unwrap(), "appearance");
        assert_eq!(kept("ann").await["settings"], json!({ "theme": "system", "accent": "#2563eb", "player_keys": false }));
        assert_eq!(
            change("ann", "PUT", json!({ "language": "de", "length": "recorded", "volume_boost": false })).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(kept("ann").await["settings"]["language"], json!("de"));
        assert_eq!(kept("bob").await["settings"], json!(null)); // ann's are hers

        // only known names and values
        let before = kept("ann").await;
        for bad in [
            json!({ "font": "serif" }),
            json!({ "theme": "blue" }),
            json!({ "language": "fr" }),
            json!({ "length": "short" }),
            json!({ "volume_boost": "no" }),
            json!({ "accent": "red" }),
            json!({ "accent": "#2563eb;x" }),
            json!({ "accent": "#25é3b" }),
        ] {
            for method in ["PUT", "POST"] {
                assert!(change("ann", method, bad.clone()).await.status.is_client_error(), "{method} {bad}");
            }
        }
        assert_eq!(kept("ann").await, before);
    }

    #[tokio::test]
    async fn keeps_nothing_of_appearance_for_the_viewer_password() {
        let (s, admin, vic) = protected().await;
        let layout = json!({ "order": ["recent"], "hidden": [] });
        let changes = [
            ("PUT", "/now/layout", layout.clone()),
            ("PUT", "/appearance", json!({ "theme": "dark" })),
            ("POST", "/appearance", json!({ "theme": "dark" })),
        ];
        for (method, path, body) in &changes {
            assert_eq!(call(&s, method, path, Some(body.clone()), Some(&vic)).await.status, StatusCode::FORBIDDEN, "{method} {path}");
        }
        assert_eq!(one::<i64>(&s, "SELECT (SELECT COUNT(*) FROM now_layouts) + (SELECT COUNT(*) FROM appearances)"), 0);
        assert_eq!(call(&s, "GET", "/now/layout", None, Some(&vic)).await.json(), json!(null));
        assert_eq!(call(&s, "GET", "/appearance", None, Some(&vic)).await.json(), json!({ "person": null, "settings": null }));
        // the admin password is one person's
        assert!(call(&s, "GET", "/appearance", None, Some(&admin)).await.json()["person"].is_string());

        // and so is a viewer's single sign-on
        seed(
            &s,
            "INSERT INTO users(id, name, role, first_seen) VALUES ('sso:vic', 'vic', 'viewer', 0);
             UPDATE sessions SET user = 'sso:vic' WHERE rowid = (SELECT MAX(rowid) FROM sessions);",
        );
        for (method, path, body) in &changes {
            assert!(call(&s, method, path, Some(body.clone()), Some(&vic)).await.status.is_success(), "{method} {path}");
        }
        assert_eq!(call(&s, "GET", "/now/layout", None, Some(&vic)).await.json(), layout);
        assert_eq!(call(&s, "GET", "/appearance", None, Some(&vic)).await.json()["settings"], json!({ "theme": "dark" }));
        assert_eq!(call(&s, "GET", "/appearance", None, Some(&admin)).await.json()["settings"], json!(null));
    }

    #[tokio::test]
    async fn a_proxy_user_keeps_their_own_progress() {
        let s = behind_proxy();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (1, 'vexa', 100, 1000, 'done', 'a.mp4');
             INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 50, 0);",
        );
        let position = async |user: &str| as_user(&s, user, "GET", "/history/1", None).await.json()["position"].clone();
        assert_eq!(position("ann").await, json!(50.0)); // a new user starts where the admin password's key stood
        let saved = as_user(&s, "ann", "PUT", "/history/1/progress", Some(json!({ "position": 400 }))).await;
        assert_eq!(saved.status, StatusCode::NO_CONTENT);
        assert_eq!(position("ann").await, json!(400.0));
        assert_eq!(as_user(&s, "ann", "GET", "/continue", None).await.json()[0]["position"], json!(400.0));
        assert_eq!(position("bob").await, json!(50.0));
        assert_eq!(
            one::<String>(&s, "SELECT group_concat(viewer || '=' || position) FROM (SELECT * FROM watch_progress ORDER BY viewer)"),
            "admin=50.0,proxy:ann=400.0,proxy:bob=50.0"
        );
    }

    #[tokio::test]
    async fn a_viewer_promoted_at_their_next_login_counts_for_cleanup() {
        let s = sso(&mock_provider(json!(["tapedeck-viewers"]), None).await).await;
        seed(&s, "INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (1, 'vexa', 100, 1000, 'done', 'a.mp4')");
        let vic = sso_callback(&s, None).await.cookie.unwrap();
        let watched = call(&s, "PUT", "/history/1/progress", Some(json!({ "position": 900 })), Some(&vic)).await;
        assert_eq!(watched.status, StatusCode::NO_CONTENT);
        let watched_at = || crate::storage::candidates(&s.db.lock().unwrap(), "vexa").unwrap()[0].watched_at;
        assert_eq!(watched_at(), None); // a viewer's watching lets nothing go
        // the provider puts them in the admin group: their next login makes them an admin, and what they watched counts
        let admin = call(&s, "POST", "/auth/login", Some(json!({ "password": "correct horse" })), None).await.cookie.unwrap();
        let oidc = json!({ "issuer": mock_provider(json!(["tapedeck-admins"]), None).await, "client_id": "tapedeck", "client_secret": "",
            "name": "Authentik", "groups_claim": "", "admin_group": "tapedeck-admins", "viewer_group": "tapedeck-viewers" });
        assert_eq!(call(&s, "PUT", "/security/oidc", Some(oidc), Some(&admin)).await.status, StatusCode::OK);
        assert_eq!(sso_callback(&s, None).await.header(header::LOCATION), "/");
        assert_eq!(one::<String>(&s, "SELECT role FROM users WHERE id = 'sso:u-1'"), "admin");
        assert!(watched_at().is_some());
    }

    #[tokio::test]
    async fn chat_answers_have_their_lines_as_they_were_saved() {
        let s = crate::test_state();
        let video = test_dir("chat-lines").join("rec.mp4");
        saved(&s, 1, "vexa", 1000, &video);
        let plain = |t: i64, user: &str, color: &str, text: &str| json!({ "t": t, "user": user, "color": color, "text": text, "emotes": "", "badges": "" });
        // names and texts whose JSON has escapes, a simulcast's Super Chat, one from before the start, and a line cut short
        let quoted = plain(1_005_000, "Moss \"the\" Beard", "", "a \\ and a \"quote\"\tand 😀");
        let colored = plain(1_003_000, "vexa", "#FF4500", "first");
        let paid = json!({ "t": 1_006_000, "user": "@fan\\", "color": "", "text": ":wave:", "emotes": "", "badges": "member/1",
            "src": "yt", "kind": "superchat", "amount": "CA$10.00", "emoji": { ":wave:": "https://img/wave" },
            "badge": { "url": "https://img/1", "title": "Member" } });
        let again = plain(1_007_000, "Moss \"the\" Beard", "", "again");
        let early = plain(990_000, "early", "", "quote");
        let text = [&quoted, &colored, &paid, &again, &early].map(|line| line.to_string()).join("\n") + "\n{\"t\":1008000,\"us";
        std::fs::write(video.with_extension("chat.jsonl"), text).unwrap();

        let shown = |at: f64, slot: Option<u32>, line: &serde_json::Value| {
            let mut shown = line.clone();
            shown["at"] = json!(at);
            if let Some(slot) = slot {
                shown["slot"] = json!(slot);
            }
            shown
        };
        let (colored, quoted) = (shown(3.0, None, &colored), shown(5.0, Some(1), &quoted));
        let (paid, again) = (shown(6.0, Some(2), &paid), shown(7.0, Some(1), &again));
        let get = async |path: &str| call(&s, "GET", &format!("/history/1/{path}"), None, None).await.json();
        assert_eq!(get("chat?from=0&to=20").await, json!([colored, quoted, paid, again]));
        assert_eq!(get("chat?from=6&to=6.5&earlier=1").await, json!([quoted, paid]));
        assert_eq!(get("chat/search?q=quote").await, json!([quoted]));
        assert_eq!(get("chat/search?q=the").await, json!([quoted, again])); // in the name
        let heatmap = get("heatmap").await;
        assert_eq!((&heatmap["counts"], &heatmap["paid"]), (&json!([4]), &json!([[6.0, "CA$10.00"]])));
    }

    #[tokio::test]
    async fn gives_the_pictures_of_a_chats_twitch_badges() {
        let s = platforms().await;
        seed(
            &s,
            "INSERT INTO history(id, login, display_name, started_at, status, user_id)
             VALUES (1, 'vexaplays', 'VexaPlays', 0, 'done', '41'), (2, 'yt:UC1', 'Vexa', 0, 'done', 'UC1'), (3, 'kick:oslo', 'oslo', 0, 'done', '9');
             INSERT INTO channel_rules(login, rules) VALUES ('yt:UC1', '{\"twins\":[\"vexaplays\"]}')",
        );
        let badges = async |id| call(&s, "GET", &format!("/history/{id}/chat/badges"), None, None).await.json();
        let twitch = json!({ "moderator/1": { "url": "https://img/2", "title": "Moderator" },
            "subscriber/12": { "url": "https://img/2", "title": "1-Year Subscriber" } });
        assert_eq!(badges(1).await, twitch, "the channel's own subscriber badge, not Twitch's");
        assert_eq!(badges(2).await, twitch, "a twin's, whose user id is looked up");
        assert_eq!(badges(3).await, json!({}));
        // Twitch not set up: the chat names its badges instead
        s.set_setting("client_id", "").unwrap();
        assert_eq!(badges(1).await, json!({}));
    }

    #[tokio::test]
    async fn searches_what_was_written_in_chat() {
        let s = crate::test_state();
        let dir = test_dir("chat-search");
        let chat = |name: &str, lines: &[(i64, &str, &str)]| {
            let video = dir.join(format!("{name}.mp4"));
            write_chat(&video, lines);
            video.display().to_string()
        };
        // 1: a minute of its video is missing before the message; 2: a past stream from before 1, downloaded after it;
        // 3: in the trash; 4: still recording, so not in the index
        let files = [
            chat("gap", &[(1_010_000, "moss", "hello"), (1_200_500, "Vexa_Fan", "MESSMER is down"), (1_300_000, "ann", "messmer again")]),
            chat("older", &[(520_000, "ann", "Messmer first try?")]),
            chat("trashed", &[(2_010_000, "ann", "messmer")]),
            chat("running", &[(3_010_000, "ann", "messmer live")]),
        ];
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, title, display_name, file, deleted_at) VALUES
                    (1, 'vexa', 1000, 'done', 'Boss rush', 'VexaPlays', '{}', NULL), (2, 'vexa', 500, 'done', NULL, NULL, '{}', NULL),
                    (3, 'vexa', 2000, 'done', 'Gone', NULL, '{}', 99), (4, 'vexa', 3000, 'recording', 'Now', NULL, '{}', NULL);
                 INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 1100, 1160, 'interrupted', 0)",
                files[0], files[1], files[2], files[3]
            ),
        );
        let index = s.clone();
        tokio::task::spawn_blocking(move || crate::chat_index::sweep(&index)).await.unwrap();

        // the newest recording by its date first, each with its first message and how many more it has
        let hits = call(&s, "GET", "/search/chat?q=messm", None, None).await.json();
        assert_eq!(
            hits,
            json!([
                { "history_id": 1, "title": "Boss rush", "display_name": "VexaPlays", "at": 140.5, "user": "Vexa_Fan", "snippet": "[[MESSMER]] is down", "more": 1 },
                { "history_id": 2, "title": null, "display_name": "vexa", "at": 20.0, "user": "ann", "snippet": "[[Messmer]] first try?", "more": 0 },
            ])
        );
        // by who wrote it, and with nothing typed that FTS5 could read as its own syntax
        assert_eq!(call(&s, "GET", "/search/chat?q=vexa+fan", None, None).await.json()[0]["snippet"], "MESSMER is down");
        for q in ["", "%22%22", "a%00b", "NEAR(", "text:messmer", "messmer*", "%5Emessmer", "-", "AND"] {
            assert_eq!(call(&s, "GET", &format!("/search/chat?q={q}"), None, None).await.status, StatusCode::OK, "{q}");
        }

        // a recording's own search reads its file: words anywhere in the text or the name, also while it records
        let found = call(&s, "GET", "/history/1/chat/search?q=ESS+an", None, None).await.json();
        assert_eq!(
            found.as_array().unwrap().iter().map(|m| (m["at"].as_f64().unwrap(), m["user"].as_str().unwrap())).collect::<Vec<_>>(),
            [(140.5, "Vexa_Fan"), (240.0, "ann")]
        );
        assert_eq!(call(&s, "GET", "/history/4/chat/search?q=live", None, None).await.json()[0]["text"], "messmer live");
        assert_eq!(call(&s, "GET", "/history/1/chat/search?q=+", None, None).await.json(), json!([]));
        assert_eq!(call(&s, "GET", "/history/9/chat/search?q=x", None, None).await.status, StatusCode::NOT_FOUND);

        // once chat search is off, its index is empty
        seed(&s, "INSERT INTO settings(key, value) VALUES ('chat_search', 'false')");
        crate::chat_index::clear(&s);
        assert_eq!(call(&s, "GET", "/search/chat?q=messmer", None, None).await.json(), json!([]));
    }

    #[tokio::test]
    async fn finds_clips_by_name() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, title, display_name, deleted_at) VALUES
                (1, 'vexa', 1000, 'done', 'Boss rush', 'VexaPlays', NULL), (2, 'vexa', 2000, 'done', NULL, NULL, NULL),
                (3, 'vexa', 3000, 'done', NULL, NULL, 99);
             INSERT INTO clips(history_id, start, end, file, name, created_at) VALUES
                (1, 12.5, 20, 'a.mp4', 'Boss fight', 0), (2, 3, 9, 'b.mp4', 'boss intro', 0),
                (3, 1, 2, 'c.mp4', 'boss gone', 0), (1, 5, 6, 'd.mp4', '', 0), (1, 7, 8, 'e.mp4', '100%_done', 0)",
        );
        let find = async |q: &str| call(&s, "GET", &format!("/search/moments?q={q}"), None, None).await.json();
        // the newest recording first, with the recording's own fields
        assert_eq!(
            find("boss").await,
            json!([
                { "kind": "clip", "history_id": 2, "clip_id": 2, "at": 3.0, "text": "boss intro", "login": "vexa", "display_name": "vexa",
                  "title": null, "started_at": 2000 },
                { "kind": "clip", "history_id": 1, "clip_id": 1, "at": 12.5, "text": "Boss fight", "login": "vexa", "display_name": "VexaPlays",
                  "title": "Boss rush", "started_at": 1000 },
            ])
        );
        // `%` and `_` are taken literally, and one character is too little to search for
        assert_eq!(find("%25_").await[0]["text"], "100%_done");
        assert_eq!(find("_d").await.as_array().unwrap().len(), 1);
        assert_eq!(find("%25s").await, json!([]));
        assert_eq!(find("%25").await, json!([]));
        assert_eq!(find("b").await, json!([]));
        assert_eq!(find("").await, json!([]));
    }

    async fn bookmark(s: &crate::St, at: f64, note: &str, cookie: Option<&str>) -> Answer {
        call(s, "POST", "/history/1/bookmarks", Some(json!({ "at": at, "note": note })), cookie).await
    }

    #[tokio::test]
    async fn bookmarks_belong_to_their_viewer() {
        let (s, admin, vic) = protected().await;
        seed(&s, "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 1000, 4600, 'done')");
        let mine = bookmark(&s, 30.0, "  boss down  ", Some(&admin)).await.json()["id"].as_i64().unwrap();
        let theirs = bookmark(&s, 90.5, "", Some(&vic)).await.json()["id"].as_i64().unwrap();
        let list = async |cookie: &str| call(&s, "GET", "/history/1/bookmarks", None, Some(cookie)).await.json();
        assert_eq!(list(&admin).await, json!([{ "id": mine, "at": 30.0, "note": "boss down" }]));
        assert_eq!(list(&vic).await, json!([{ "id": theirs, "at": 90.5, "note": "" }]));

        let path = format!("/bookmarks/{mine}");
        assert_eq!(call(&s, "PATCH", &path, Some(json!({ "note": "mine now" })), Some(&vic)).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "DELETE", &path, None, Some(&vic)).await.status, StatusCode::NOT_FOUND);
        assert_eq!(one::<String>(&s, &format!("SELECT note FROM bookmarks WHERE id = {mine}")), "boss down");

        let path = format!("/bookmarks/{theirs}");
        assert_eq!(call(&s, "PATCH", &path, Some(json!({ "note": " later " })), Some(&vic)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(list(&vic).await[0]["note"], "later");
        assert_eq!(call(&s, "DELETE", &path, None, Some(&vic)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(list(&vic).await, json!([]));
    }

    #[tokio::test]
    async fn a_bookmark_keeps_its_moment() {
        for (why, before, at, after, listed) in [
            (
                "the start that was missed while it was set is filled in",
                "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 1000, 'recording');
                 INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 400, 1000, 'head');",
                60.0,
                "UPDATE history SET started_at = 400; UPDATE gaps SET filled = 1",
                660.0,
            ),
            (
                "in a gap, it is listed at the cut",
                "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 1000, 4600, 'done')",
                200.0,
                "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 1100, 1300, 'interrupted')",
                100.0,
            ),
            (
                "the gap after a part is written once the next one starts, and begins where the bookmark is",
                "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 1000, 'recording');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 0, 'p0', 1000, 1600);",
                600.0,
                "INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 1600, 1900, 'interrupted')",
                600.0,
            ),
        ] {
            let s = crate::test_state();
            seed(&s, before);
            bookmark(&s, at, "", None).await;
            seed(&s, after);
            let list = call(&s, "GET", "/history/1/bookmarks", None, None).await.json();
            assert_eq!(list, json!([{ "id": 1, "at": listed, "note": "" }]), "{why}");
        }
    }

    #[tokio::test]
    async fn a_bookmark_before_the_start_is_left_out() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status) VALUES (1, 'vexa', 1000, 4600, 'done');
             INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES ('admin', 1, 999500, 'boss early', 0),
                ('admin', 1, 1000000, 'boss on time', 0);",
        );
        assert_eq!(
            call(&s, "GET", "/history/1/bookmarks", None, None).await.json(),
            json!([{ "id": 2, "at": 0.0, "note": "boss on time" }])
        );
        let found = call(&s, "GET", "/search/moments?q=boss", None, None).await.json();
        assert_eq!(found.as_array().unwrap().iter().map(|m| &m["text"]).collect::<Vec<_>>(), [&json!("boss on time")]);
    }

    #[tokio::test]
    async fn checks_a_bookmark() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, deleted_at) VALUES (1, 'vexa', 1000, 4600, 'done', NULL),
                (2, 'vexa', 1000, 4600, 'done', 99)",
        );
        let refused = |answer: Answer| (answer.status, answer.body);
        let position = (StatusCode::BAD_REQUEST, "The position must be 0 or more seconds".to_string());
        assert_eq!(refused(bookmark(&s, -1.0, "", None).await), position);
        let long = "x".repeat(501);
        assert_eq!(
            refused(bookmark(&s, 1.0, &long, None).await),
            (StatusCode::BAD_REQUEST, "A note is at most 500 characters".to_string())
        );
        assert_eq!(bookmark(&s, 1.0, &format!(" {} ", "x".repeat(500)), None).await.status, StatusCode::OK); // trimmed first
        assert_eq!(
            refused(bookmark(&s, 1.0, "two\nlines", None).await),
            (StatusCode::BAD_REQUEST, "A note can't contain line breaks or control characters".to_string())
        );
        for id in [2, 987654321] {
            let answer = call(&s, "POST", &format!("/history/{id}/bookmarks"), Some(json!({ "at": 1.0, "note": "" })), None).await;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{id}");
        }
        assert_eq!(bookmark(&s, 1e308, "", None).await.status, StatusCode::OK, "far past the end, but no overflow");
        assert_eq!(call(&s, "PATCH", "/bookmarks/1", Some(json!({ "note": "a\rb" })), None).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM bookmarks"), 2);
        // a recording takes only so many of one viewer's
        seed(
            &s,
            "WITH RECURSIVE n(i) AS (SELECT 3 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
             INSERT INTO bookmarks(viewer, history_id, t, note, created_at) SELECT 'admin', 1, 0, '', 0 FROM n",
        );
        let full = (StatusCode::BAD_REQUEST, "A recording takes at most 500 bookmarks".to_string());
        assert_eq!(refused(bookmark(&s, 1.0, "", None).await), full);
    }

    #[tokio::test]
    async fn finds_bookmarks_by_note() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, title) VALUES (1, 'vexa', 1000, 4600, 'done', 'Boss rush'),
                (2, 'vexa', 2000, 5600, 'done', NULL);
             INSERT INTO clips(history_id, start, end, file, name, created_at) VALUES (2, 3, 9, 'b.mp4', 'boss intro', 0);
             INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES ('admin', 1, 1012500, 'Boss down', 0),
                ('viewer', 1, 1020000, 'boss for someone else', 0);",
        );
        assert_eq!(
            call(&s, "GET", "/search/moments?q=boss", None, None).await.json(),
            json!([
                { "kind": "clip", "history_id": 2, "clip_id": 1, "at": 3.0, "text": "boss intro", "login": "vexa", "display_name": "vexa",
                  "title": null, "started_at": 2000 },
                { "kind": "bookmark", "history_id": 1, "bookmark_id": 1, "at": 12.5, "text": "Boss down", "login": "vexa",
                  "display_name": "vexa", "title": "Boss rush", "started_at": 1000 },
            ])
        );
    }

    #[tokio::test]
    async fn lists_every_clip_and_ones_own_bookmarks() {
        let (s, admin, vic) = protected().await;
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, ended_at, status, title, display_name, previews, previews_at, thumbnail_at, deleted_at) VALUES
                (1, 'vexa', 1000, 4600, 'done', 'Boss rush', 'VexaPlays', 2, 77, 88, NULL), (2, 'moss', 2000, NULL, 'recording', NULL, NULL, 0, 0, 0, NULL),
                (3, 'vexa', 3000, 4000, 'done', 'Trashed', NULL, 0, 0, 0, 99);
             INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (1, 1100, 1200, 'interrupted');
             INSERT INTO clips(history_id, start, end, file, name, created_at) VALUES (1, 150, 180, 'a.mp4', '', 0), (3, 1, 2, 'c.mp4', 'gone', 0);
             INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES ('admin', 1, 1212500, '100% done', 0), ('admin', 1, 999000, 'early', 0),
                ('admin', 2, 2005000, '', 0), ('viewer', 1, 1020000, 'theirs', 0), ('admin', 3, 3001000, 'gone', 0);",
        );
        let list = async |query: &str, cookie: &str| call(&s, "GET", &format!("/moments{query}"), None, Some(cookie)).await.json();
        // the length is without the gap, and a running recording has none yet
        // the newest recording first, each one's in video order, named or not; what is in the trash or before the start is left out
        let all = json!([
            { "kind": "bookmark", "history_id": 2, "bookmark_id": 3, "at": 5.0, "text": "", "login": "moss", "display_name": "moss", "title": null,
              "started_at": 2000, "end": null, "length": null, "ended_at": null, "status": "recording", "previews": 0, "previews_at": 0, "thumbnail_at": 0 },
            { "kind": "bookmark", "history_id": 1, "bookmark_id": 1, "at": 112.5, "text": "100% done", "login": "vexa", "display_name": "VexaPlays",
              "title": "Boss rush", "started_at": 1000, "end": null, "length": 3500.0, "ended_at": 4600, "status": "done", "previews": 2, "previews_at": 77, "thumbnail_at": 88 },
            { "kind": "clip", "history_id": 1, "clip_id": 1, "at": 150.0, "text": "", "login": "vexa", "display_name": "VexaPlays",
              "title": "Boss rush", "started_at": 1000, "end": 180.0, "length": 3500.0, "ended_at": 4600, "status": "done", "previews": 2, "previews_at": 77, "thumbnail_at": 88 },
        ]);
        assert_eq!(list("", &admin).await, all);
        let shown = async |query: &str, cookie: &str| -> Vec<(String, i64)> {
            let list = list(query, cookie).await;
            let id = |m: &serde_json::Value| m["clip_id"].as_i64().or(m["bookmark_id"].as_i64()).unwrap();
            list.as_array().unwrap().iter().map(|m| (m["kind"].as_str().unwrap().to_string(), id(m))).collect()
        };
        let (clip, done, unnamed) = (("clip".to_string(), 1), ("bookmark".to_string(), 1), ("bookmark".to_string(), 3));
        for (query, expected) in [
            ("?limit=2", vec![&unnamed, &done]),
            ("?kind=clip", vec![&clip]),
            ("?kind=bookmark", vec![&unnamed, &done]),
            ("?kind=bookmark&limit=1", vec![&unnamed]),
            // in the name or note, and in the recording's title and channel
            ("?q=%25+DONE", vec![&done]),
            ("?q=boss", vec![&done, &clip]),
            ("?q=+mos+", vec![&unnamed]),
            ("?q=vexaplays&kind=clip", vec![&clip]),
            ("?q=_", vec![]),
        ] {
            assert_eq!(shown(query, &admin).await.iter().collect::<Vec<_>>(), expected, "{query}");
        }
        assert_eq!(shown("", &vic).await, [("bookmark".to_string(), 4), ("clip".to_string(), 1)]);
    }

    #[tokio::test]
    async fn searches_transcripts() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, title, display_name) VALUES (1, 'vexa', 0, 'done', 'Boss rush', 'VexaPlays'), (2, 'vexa', 0, 'done', 'Old', NULL);
             UPDATE history SET deleted_at = 1 WHERE id = 2;
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1500, 'hello chat'), (1, 2000, 3000, 'messmer is down'), (2, 0, 1000, 'messmer again');",
        );
        assert_eq!(
            call(&s, "GET", "/history/1/transcript", None, None).await.json()[1],
            json!({ "start_ms": 2000, "end_ms": 3000, "text": "messmer is down" })
        );
        let vtt = call(&s, "GET", "/history/1/subtitles.vtt", None, None).await;
        assert!(vtt.body.starts_with("WEBVTT") && vtt.body.contains("messmer is down"));
        let hits = call(&s, "GET", "/search?q=messm", None, None).await.json();
        assert_eq!(
            hits,
            json!([{ "history_id": 1, "title": "Boss rush", "display_name": "VexaPlays", "start_ms": 2000, "snippet": "[[messmer]] is down" }])
        );
        // the newest transcript first, also when a line of another one fits better
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (3, 'vexa', 0, 'done');
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (3, 0, 1000, 'and here we go again with messmer the impaler');",
        );
        let hits = call(&s, "GET", "/search?q=messm", None, None).await.json();
        assert_eq!((&hits[0]["history_id"], &hits[1]["history_id"]), (&json!(3), &json!(1)));
        // one that says it again and again leaves room for the others: the dialog shows five
        seed(
            &s,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 25)
             INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) SELECT 3, i * 1000, 0, 'messmer' FROM n",
        );
        let hits = call(&s, "GET", "/search?q=messm", None, None).await.json();
        let ids: Vec<_> = hits.as_array().unwrap().iter().map(|hit| hit["history_id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [3, 3, 1]);
        assert_eq!(call(&s, "GET", "/search?q=%22%22", None, None).await.json(), json!([]));
        for q in ["a%00b", "NEAR(", "text:messmer", "%22messmer", "messmer*", "%5Emessmer"] {
            assert_eq!(call(&s, "GET", &format!("/search?q={q}"), None, None).await.status, StatusCode::OK, "{q}");
        }
    }

    #[tokio::test]
    async fn counts_running_recordings_and_shows_the_picture() {
        let s = crate::test_state();
        let dir = test_dir("running-size");
        std::fs::write(dir.join("seg0.ts"), [0u8; 30]).unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, ended_at, status, bytes, stream_started_at) VALUES (1, 'vexa', 0, 600, 'done', 100, -300);
                 INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 100, 160, 'interrupted', 0);
                 INSERT INTO history(id, login, started_at, status, file) VALUES (2, 'vexa', 10, 'recording', '{}');
                 INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best');
                 INSERT INTO channel_pictures(login, url) VALUES ('vexa', 'https://img/v.png');",
                dir.display()
            ),
        );
        assert_eq!(call(&s, "GET", "/storage", None, None).await.json()["disks"][0]["recordings"], json!(130));
        let history = call(&s, "GET", "/history?login=vexa", None, None).await.json();
        assert_eq!((&history[0]["bytes"], &history[0]["profile_image_url"]), (&json!(30), &json!("https://img/v.png")));
        assert_eq!(call(&s, "GET", "/recordings", None, None).await.json()[0]["profile_image_url"], json!("https://img/v.png"));
        let channel = &call(&s, "GET", "/channels", None, None).await.json()[0];
        assert_eq!((&channel["recordings"], &channel["bytes"]), (&json!(2), &json!(130)));
        // the stream counts from when it went live, the video without its gap
        assert_eq!(channel["seconds"].as_i64().unwrap() - channel["video_seconds"].as_i64().unwrap(), 300 + 60);
    }

    #[tokio::test]
    async fn trusts_when_a_stream_went_live_only_where_it_can() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, stream_started_at) VALUES
                (1, 'vexa', 100000, 'done', 98200), (2, 'vexa', 100000, 'done', 50000), (3, 'web:room', 100000, 'done', 98200),
                (4, 'vexa', 100000, 'recording', 98200);",
        );
        let start = async |id: i64| call(&s, "GET", &format!("/history/{id}"), None, None).await.json()["stream_started_at"].clone();
        // half an hour late is plain; 14 hours means a stream running for days; another site's is when it was seen
        assert_eq!((start(1).await, start(2).await, start(3).await), (json!(98200), json!(null), json!(null)));
        let recs = call(&s, "GET", "/recordings", None, None).await.json();
        assert_eq!((&recs[0]["stream_started_at"], &recs[0]["missing"]), (&json!(98200), &json!(0)));
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn keeps_the_thumbnail_with_the_previews() {
        let s = crate::test_state();
        let (dir, root) = (test_dir("thumbnail"), test_dir("thumbnail-previews"));
        crate::test_video(12, &dir, &["v.mp4"]);
        std::fs::write(dir.join("v.jpg"), "from before the previews folder").unwrap();
        saved(&s, 1, "vexa", 0, &dir.join("v.mp4"));
        seed(&s, "UPDATE history SET ended_at = 12");
        s.set_setting("previews_path", &root.to_string_lossy()).unwrap();
        assert_eq!(call(&s, "GET", "/history/1/thumbnail", None, None).await.status, StatusCode::OK);
        assert!(root.join("1/thumbnail.jpg").exists() && !dir.join("v.jpg").exists());
        let job = crate::job("previews", 1);
        crate::library::previews(&s, &job).await.unwrap();
        assert!(root.join("1/sheet001.jpg").exists() && root.join("1/thumbnail.jpg").exists()); // the sheets leave it be
        assert_eq!(one::<i64>(&s, "SELECT previews FROM history"), 1);
    }

    #[tokio::test]
    async fn tells_which_recordings_are_in_the_archive_folder() {
        let s = crate::test_state();
        let (download, archive) = (test_dir("archived-download"), test_dir("archived-archive"));
        saved(&s, 1, "vexa", 0, &download.join("vexa/a.mp4"));
        saved(&s, 2, "vexa", 0, &archive.join("Twitch/vexa/b.mp4"));
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (3, 'vexa', 0, 'recording')");
        saved(&s, 4, "vexa", 0, &archive.join("incoming/vexa/c.mp4"));
        let archived = || async {
            let list = call(&s, "GET", "/history", None, None).await.json();
            let detail = call(&s, "GET", "/history/2", None, None).await.json();
            (list.as_array().unwrap().iter().map(|h| h["archived"].clone()).collect::<Vec<_>>(), detail["archived"].clone())
        };
        assert_eq!(archived().await, (vec![json!(null); 4], json!(null))); // no archive folder: left out
        s.set_setting("archive_path", &archive.to_string_lossy()).unwrap();
        // a download path inside the archive folder isn't the archive
        s.set_setting("download_path", &archive.join("incoming").to_string_lossy()).unwrap();
        assert_eq!(archived().await, (vec![json!(false), json!(false), json!(true), json!(false)], json!(true)));
    }

    #[tokio::test]
    async fn queues_a_recording_for_the_archive_folder() {
        let s = crate::test_state();
        let (download, archive) = (test_dir("to-archive-download"), test_dir("to-archive-archive"));
        saved(&s, 1, "vexa", 0, &download.join("a.mp4"));
        saved(&s, 2, "vexa", 0, &archive.join("b.mp4"));
        saved(&s, 3, "vexa", 0, &download.join("c"));
        seed(&s, "UPDATE history SET status = 'recording' WHERE id = 3");
        let archive_it = async |id: i64| {
            let r = call(&s, "POST", &format!("/history/{id}/archive"), None, None).await;
            (r.status, r.body)
        };
        assert_eq!(archive_it(1).await, (StatusCode::BAD_REQUEST, "No archive folder is set".into()));
        s.set_setting("archive_path", &archive.to_string_lossy()).unwrap();
        assert_eq!(archive_it(2).await, (StatusCode::CONFLICT, "The recording is already in the archive folder".into()));
        assert_eq!(archive_it(3).await.0, StatusCode::NOT_FOUND);
        assert_eq!(archive_it(1).await.0, StatusCode::NO_CONTENT);
        assert_eq!(archive_it(1).await.0, StatusCode::NO_CONTENT); // a second click queues nothing more
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'archive' AND history_id = 1 AND state = 'queued'"), 1);
    }

    #[tokio::test]
    async fn trashes_restores_and_forgets_recordings() {
        let s = crate::test_state();
        let root = test_dir("trash-api");
        s.set_setting("download_path", &root.to_string_lossy()).unwrap();
        let video = root.join("vexa/vexa.mp4");
        std::fs::create_dir(root.join("vexa")).unwrap();
        std::fs::write(&video, "video").unwrap();
        saved(&s, 1, "vexa", 0, &video);
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, deleted_at) VALUES (2, 'vexa', 0, 'recording', NULL),
                (3, 'vexa', 0, 'failed', NULL), (4, 'vexa', 0, 'done', 1)",
        );
        let delete = async |path: &str| call(&s, "DELETE", path, None, None).await.status;
        let rows = || one::<i64>(&s, "SELECT COUNT(*) FROM history");
        assert_eq!(delete("/history/2").await, StatusCode::CONFLICT);
        assert_eq!(delete("/history/9").await, StatusCode::NOT_FOUND);
        assert_eq!(delete("/history/1?delete_file=true").await, StatusCode::NO_CONTENT);
        assert!(!video.exists() && root.join(".trash/1/vexa.mp4").exists());
        // asked again, by a page that doesn't know yet: it stays in the trash
        assert_eq!(delete("/history/1?delete_file=true").await, StatusCode::NO_CONTENT);
        assert!(root.join(".trash/1/vexa.mp4").exists());
        // nor does removing its entry there, which promises that the file stays
        assert_eq!(delete("/history/1?delete_file=false").await, StatusCode::CONFLICT);
        assert!(root.join(".trash/1/vexa.mp4").exists());
        assert_eq!(call(&s, "POST", "/history/1/restore", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(video.exists());
        assert_eq!(delete("/history/4").await, StatusCode::NO_CONTENT); // from the trash: for good
        assert_eq!(delete("/history/3?delete_file=false").await, StatusCode::NO_CONTENT); // no file to keep
        assert_eq!(rows(), 2);
        delete("/history/1?delete_file=true").await;
        // emptied after the answer, which says it has begun
        let started = call(&s, "DELETE", "/trash", None, None).await;
        assert_eq!(
            (started.status, started.json()["running"].clone(), started.json()["total"].clone()),
            (StatusCode::ACCEPTED, json!(true), json!(1))
        );
        crate::until(|| rows() == 1).await;
        assert!(!root.join(".trash/1").exists());
        // Undo, on a page that doesn't know yet
        let gone = call(&s, "POST", "/history/1/restore", None, None).await;
        assert_eq!((gone.status, gone.body.as_str()), (StatusCode::NOT_FOUND, "Recording not found"));
        crate::until(|| !s.emptying.lock().unwrap().running).await;
        let ended = call(&s, "GET", "/trash", None, None).await.json();
        assert_eq!(ended, json!({ "running": false, "run": 1, "done": 1, "total": 1, "failed": 0, "error": null }));
    }

    const CUTTABLE: &str = "INSERT INTO history(id, login, started_at, ended_at, status, file, deleted_at) VALUES
        (1, 'vexa', 1000, 1060, 'done', 'a.mp4', NULL), (2, 'vexa', 0, 60, 'done', 'b.ts', NULL), (3, 'vexa', 0, 60, 'failed', 'c', NULL),
        (4, 'vexa', 0, 60, 'done', 'd.mp4', 1)";

    #[tokio::test]
    async fn checks_a_cut() {
        let s = crate::test_state();
        seed(&s, CUTTABLE);
        let post = async |path: &str, body: serde_json::Value| {
            let res = call(&s, "POST", &format!("/history/{path}"), Some(body), None).await;
            (res.status, res.body)
        };
        // the recording's 60 s, of which 10 s have to stay on both sides
        for body in [json!({ "side": "start", "at": 9.9 }), json!({ "side": "end", "at": 50.5 })] {
            assert_eq!(
                post("1/trim", body).await,
                (StatusCode::BAD_REQUEST, "Both sides of a cut must be at least 10 seconds long".into())
            );
        }
        assert_eq!(post("1/split", json!({ "at": -5 })).await.0, StatusCode::BAD_REQUEST);
        for id in [2, 3, 4] {
            let refused = (StatusCode::CONFLICT, "Only saved recordings can be cut".to_string());
            assert_eq!(post(&format!("{id}/split"), json!({ "at": 30 })).await, refused, "{id}");
            assert_eq!(post(&format!("{id}/trim"), json!({ "side": "end", "at": 30 })).await, refused, "{id}");
        }
        assert_eq!(post("9/split", json!({ "at": 30 })).await.0, StatusCode::NOT_FOUND);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);

        for (path, body, kind) in [
            ("1/trim", json!({ "side": "start", "at": 21.3 }), "trim_start"),
            ("1/trim", json!({ "side": "end", "at": 21.3 }), "trim_end"),
            ("1/split", json!({ "at": 21.3 }), "split"),
        ] {
            assert_eq!(post(path, body).await.0, StatusCode::NO_CONTENT, "{kind}");
            let queued = one::<String>(&s, "SELECT kind || (arg ->> '$.at') || (arg ->> '$.length') FROM jobs");
            assert_eq!(queued, format!("{kind}21.360"));
            seed(&s, "DELETE FROM jobs");
        }
    }

    #[tokio::test]
    async fn a_cut_is_refused_while_the_recording_is_busy() {
        let s = crate::test_state();
        seed(&s, CUTTABLE);
        let split = async || {
            let res = call(&s, "POST", "/history/1/split", Some(json!({ "at": 30 })), None).await;
            (res.status, res.body)
        };
        let busy = (StatusCode::CONFLICT, "This recording is busy: wait for its other jobs to finish".to_string());
        for state in ["queued", "running"] {
            seed(&s, &format!("INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('verify', 1, '{state}', 0, 0)"));
            assert_eq!(split().await, busy, "{state}");
            seed(&s, "DELETE FROM jobs");
        }
        assert!(s.begin_progress(1, crate::Step::Clipping));
        assert_eq!(split().await, busy);
        // nor another clip: the first to end would let a move or a cut start under the second, and the same range would go
        // into the same file
        let second = call(&s, "POST", "/history/1/clips", Some(json!({ "start": 1, "end": 5 })), None).await;
        assert_eq!((second.status, second.body.as_str()), (StatusCode::CONFLICT, crate::storage::CLIPPING));
        s.end_progress(1, crate::Step::Clipping);
        assert_eq!(split().await.0, StatusCode::NO_CONTENT);
        assert_eq!(split().await, busy); // the cut itself
        // no clip from a file that is about to change under it, or that isn't what the tables say yet
        let clip = async |id: i64| call(&s, "POST", &format!("/history/{id}/clips"), Some(json!({ "start": 1, "end": 5 })), None).await;
        assert!(s.begin_progress(1, crate::Step::Trimming));
        assert_eq!((clip(1).await.status, clip(1).await.body), busy.clone());
        s.end_progress(1, crate::Step::Trimming);
        let pending = async |id: i64| call(&s, "GET", &format!("/history/{id}"), None, None).await.json()["cut_pending"].clone();
        assert_eq!(pending(1).await, json!(false)); // the cut still waits
        seed(
            &s,
            r#"UPDATE jobs SET arg = '{"swap":{"second":5}}';
               INSERT INTO history(id, login, started_at, ended_at, status, file) VALUES (5, 'vexa', 0, 60, 'done', 'a (2).mp4')"#,
        );
        for id in [1, 5] {
            assert_eq!((clip(id).await.status, clip(id).await.body.as_str()), (StatusCode::CONFLICT, crate::storage::BUSY), "{id}");
            assert_eq!(pending(id).await, json!(true), "{id}");
        }
        // nor from one on its way into the trash, whose files may still be in place
        assert_eq!((clip(4).await.status, clip(4).await.body.as_str()), (StatusCode::CONFLICT, "Clips can be cut from saved recordings"));
        // without its files either, which the job isn't done with
        assert_eq!(call(&s, "DELETE", "/history/5", None, None).await.status, StatusCode::CONFLICT);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 5);
        // nor one of its clips
        seed(&s, "INSERT INTO clips(id, history_id, start, end, file, name, created_at) VALUES (7, 1, 1, 5, 'gone.mp4', '', 0)");
        let unclip = call(&s, "DELETE", "/clips/7", None, None).await;
        assert_eq!((unclip.status, unclip.body.as_str()), (StatusCode::CONFLICT, crate::storage::BUSY));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM clips WHERE id = 7"), 1);
    }

    #[tokio::test]
    async fn a_moving_recording_keeps_its_clips_and_transcript() {
        let s = crate::test_state();
        let dir = test_dir("moving");
        let (vtt, clip) = (dir.join("rec.vtt"), dir.join("rec_clip_1-5.mp4"));
        std::fs::write(&vtt, "WEBVTT").unwrap();
        std::fs::write(&clip, "clip").unwrap();
        saved(&s, 1, "vexa", 0, &dir.join("rec.mp4"));
        let row = "INSERT INTO clips(id, history_id, start, end, file, created_at) VALUES (7, 1, 1, 5, ?1, 0)";
        crate::exec(&s, row, [clip.to_string_lossy()]);
        seed(
            &s,
            "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1000, 'hello chat');
             INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('archive', 1, 'running', 0, 0);",
        );
        for (kind, why) in [("archive", crate::storage::MOVING), ("relayout", crate::storage::BUSY)] {
            seed(&s, &format!("UPDATE jobs SET kind = '{kind}'"));
            for path in ["/clips/7", "/history/1/transcript"] {
                let refused = call(&s, "DELETE", path, None, None).await;
                assert_eq!((refused.status, refused.body.as_str()), (StatusCode::CONFLICT, why), "{path} during {kind}");
            }
        }
        assert_eq!(one::<i64>(&s, "SELECT (SELECT COUNT(*) FROM clips) + (SELECT COUNT(*) FROM transcript_segments)"), 2);
        assert!(vtt.exists() && clip.exists());
        seed(&s, "UPDATE jobs SET state = 'done'");
        for path in ["/clips/7", "/history/1/transcript"] {
            assert_eq!(call(&s, "DELETE", path, None, None).await.status, StatusCode::NO_CONTENT, "{path}");
        }
        assert!(!vtt.exists() && !clip.exists());
    }
}
