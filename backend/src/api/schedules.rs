use super::*;
use futures_util::{StreamExt, stream};
use jiff::civil::Date;

const KINDS: &[&str] = &["current", "next", "always", "planned"];

/// Where a channel's own picture is kept; `:` (in most keys) isn't allowed in Windows
/// file names, and Twitch logins have no `-`. Only channel keys: the login comes from the URL.
fn avatar_path(s: &St, login: &str) -> Result<std::path::PathBuf, ApiError> {
    if parse_channel(login).as_deref() != Some(login) {
        return Err(bad("Invalid channel"));
    }
    Ok(s.config_dir.join("avatars").join(format!("{}.jpg", login.replace(':', "-"))))
}

/// Makes the middle square of a frame of `source` (a video or an image) the channel's picture.
async fn save_avatar(s: &St, login: &str, source: &std::path::Path, at: f64) -> Result<StatusCode, ApiError> {
    let jpg = avatar_path(s, login)?;
    tokio::fs::create_dir_all(jpg.parent().unwrap()).await?;
    let new = jpg.with_extension("new.jpg");
    recorder::frame(source, &new, at.max(0.0), "crop='min(iw,ih)':'min(iw,ih)',scale=256:256,format=yuvj420p").await.map_err(bad)?;
    tokio::fs::rename(&new, &jpg).await?;
    s.db.lock().unwrap().execute("INSERT OR REPLACE INTO avatars(login, updated_at) VALUES (?1, ?2)", params![login, crate::now()])?;
    s.changed("schedules");
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn upload_avatar(State(s): State<St>, Path(login): Path<String>, body: axum::body::Bytes) -> Result<StatusCode, ApiError> {
    let upload = avatar_path(&s, &login)?.with_extension("upload");
    tokio::fs::create_dir_all(upload.parent().unwrap()).await?;
    tokio::fs::write(&upload, &body).await?;
    let saved = save_avatar(&s, &login, &upload, 0.0).await;
    let _ = tokio::fs::remove_file(&upload).await;
    saved.map_err(|_| bad("That isn't an image ffmpeg can read"))
}

#[derive(Deserialize)]
pub(super) struct FrameAt {
    at: f64,
}

/// A frame of a recording as its channel's picture: at `at` seconds of a saved one, the newest while recording.
pub(super) async fn avatar_from_recording(
    State(s): State<St>,
    Path(id): Path<i64>,
    Json(b): Json<FrameAt>,
) -> Result<StatusCode, ApiError> {
    let (login, file, status): (String, Option<String>, String) =
        s.db.lock()
            .unwrap()
            .query_row("SELECT login, file, status FROM history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .ok_or_else(|| not_found("Recording not found"))?;
    let (source, at) = match status.as_str() {
        "recording" => (newest_segment(&s, id)?.ok_or_else(|| not_found("No segment yet"))?, 0.0),
        _ => (
            file.filter(|f| f.ends_with(".mp4")).map(std::path::PathBuf::from).ok_or_else(|| conflict("No video to take a frame of"))?,
            b.at,
        ),
    };
    save_avatar(&s, &login, &source, at).await
}

pub(super) async fn delete_avatar(State(s): State<St>, Path(login): Path<String>) -> Result<StatusCode, ApiError> {
    let _ = std::fs::remove_file(avatar_path(&s, &login)?);
    s.db.lock().unwrap().execute("DELETE FROM avatars WHERE login = ?1", [&login])?;
    s.changed("schedules");
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn get_avatar(State(s): State<St>, Path(login): Path<String>, req: axum::extract::Request) -> Result<Response, ApiError> {
    serve_file(avatar_path(&s, &login)?, false, None, req).await
}

/// `services::lookup`, except that a channel its service won't answer for counts as offline unless its live state is
/// `needed`, where its key alone names it (`services::known`): the poller reports why it can't check it.
async fn lookup_or_known(s: &St, login: &str, needed: bool) -> Result<(twitch::User, Option<twitch::StreamInfo>), ApiError> {
    match services::lookup(s, login).await {
        Err(services::LookupError::Upstream(why)) if !needed => match services::known(s, login) {
            Some(user) => Ok((user, None)),
            None => Err(upstream(why)),
        },
        found => Ok(found?),
    }
}

/// Lookups viewers can start (`/live`, `/search/channels`, a chat's badges) that ask a platform at once. More are refused: each one
/// goes out from the server's address and, on Twitch, counts against its app's limit.
const LOOKUPS: usize = 8;
const BUSY: &str = "Too many channels are being looked up. Try again in a moment.";

pub(super) fn asking(s: &St) -> Result<crate::Asking<'_>, ApiError> {
    crate::asking(&s.lookups, LOOKUPS).ok_or_else(|| ApiError(StatusCode::TOO_MANY_REQUESTS, BUSY.into()))
}

#[derive(Deserialize)]
pub(super) struct ChannelQuery {
    channel: String,
}

pub(super) async fn live(State(s): State<St>, Query(q): Query<ChannelQuery>) -> ApiResult<Value> {
    let _asking = asking(&s)?;
    let (login, _) = channel_key(&s, &q.channel).await?;
    if Platform::of(&login) == Platform::Other {
        let (user, known) = sites::last_known(&s, &login)?.ok_or_else(|| services::no_site(&login))?;
        let live = known.as_ref().map(Option::is_some);
        let stream = known.flatten();
        let left_out = left_out(&s, &login, stream.as_ref())?;
        return Ok(Json(json!({ "login": login, "live": live, "stream": stream, "user": user, "left_out": left_out })));
    }
    let (user, stream) = services::lookup(&s, &login).await?;
    let left_out = left_out(&s, &login, stream.as_ref())?;
    Ok(Json(json!({ "login": login, "live": stream.is_some(), "stream": stream, "user": user, "left_out": left_out })))
}

/// Why the channel's schedules don't record the stream that is on (`channels::left_out`); none while it is recorded, whatever
/// the rules say by now.
fn left_out(s: &St, login: &str, stream: Option<&twitch::StreamInfo>) -> rusqlite::Result<Option<channels::LeftOut>> {
    let Some(stream) = stream else { return Ok(None) };
    let db = s.db.lock().unwrap();
    let recorded: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE login = ?1 AND stream_id = ?2 AND status = 'recording')",
        [login, &stream.id],
        |r| r.get(0),
    )?;
    if recorded {
        return Ok(None);
    }
    let today = crate::local(crate::now());
    let yesterday = today.date().yesterday().unwrap_or(today.date());
    let announced = channels::announced_days(&db, login, yesterday, today.date());
    Ok(channels::left_out(&db::schedules(&db, Some(login))?, &channels::rules(&db, login), &announced, stream, &today))
}

#[derive(Serialize)]
pub(super) struct ScheduleOut {
    login: String,
    display_name: String,
    profile_image_url: Option<String>,
    plan: Option<Plan>,
    kind: String,
    quality: String,
    recording: bool,
    paused: bool,
    /// The channel's recordings (the trash apart), their size and length so far.
    recordings: i64,
    bytes: i64,
    /// Of the streams, from when they went live.
    seconds: i64,
    /// What the videos have.
    video_seconds: i64,
    /// Its simulcast twins (`Rules.twins`), whose chat is saved with its recordings.
    twins: Vec<String>,
    /// Its own address: another site's, or the page its extension names.
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

/// Per channel: its recordings outside the trash, their size, the streams' length and what the videos have.
fn channel_totals(db: &rusqlite::Connection) -> rusqlite::Result<std::collections::HashMap<String, (i64, i64, i64, i64)>> {
    db.prepare(concat!(
        "SELECT login, COUNT(*), COALESCE(SUM(bytes), 0), COALESCE(SUM(MAX(0, COALESCE(ended_at, ?1) - COALESCE(",
        stream_start!(),
        ", started_at))), 0), COALESCE(SUM(MAX(0, COALESCE(ended_at, ?1) - started_at - ",
        missing!(),
        ")), 0) FROM history WHERE deleted_at IS NULL GROUP BY login"
    ))?
    .query_map([crate::now()], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))))?
    .collect()
}

/// What recording channels haven't stored yet: a running recording's bytes so far.
fn unsaved_of(unsaved: &[(String, String, u64)], login: &str) -> i64 {
    unsaved.iter().filter(|(of, ..)| of == login).map(|(.., bytes)| *bytes as i64).sum()
}

pub(super) async fn list_schedules(State(s): State<St>) -> ApiResult<Vec<ScheduleOut>> {
    let unsaved = unsaved_bytes(&s).await?;
    let (schedules, totals, pictures, unfinished, twins, urls) = {
        let db = s.db.lock().unwrap();
        let totals = channel_totals(&db)?;
        let urls: std::collections::HashMap<String, String> = db
            .prepare("SELECT login, url FROM sites UNION ALL SELECT login, url FROM channel_pages")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let pictures: std::collections::HashMap<String, Option<String>> = db
            .prepare(concat!("SELECT DISTINCT login, ", picture!("schedules.login"), " FROM schedules"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // a recording between two parts (paused for its title, waiting for its stream, which may be held) still counts
        let unfinished: Vec<(String, String)> = db
            .prepare("SELECT login, stream_id FROM history WHERE status = 'recording' AND stream_id IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let schedules = db::schedules(&db, None)?;
        let twins: std::collections::HashMap<String, Vec<String>> =
            schedules.iter().map(|sch| (sch.login.clone(), channels::own_rules(&db, &sch.login).twins)).collect();
        (schedules, totals, pictures, unfinished, twins, urls)
    };
    let mut recording: Vec<(String, String)> =
        s.recordings.lock().unwrap().values().map(|r| (r.login.clone(), r.stream_id.clone())).collect();
    recording.extend(unfinished);
    Ok(Json(
        schedules
            .into_iter()
            .map(|sch| {
                let (recordings, bytes, seconds, video_seconds) = totals.get(&sch.login).copied().unwrap_or_default();
                let picture = pictures.get(&sch.login).cloned().flatten();
                ScheduleOut {
                    recordings,
                    bytes: bytes + unsaved_of(&unsaved, &sch.login),
                    seconds,
                    video_seconds,
                    recording: recording.iter().any(|(login, stream)| login == &sch.login && sch.wants(stream)),
                    paused: sch.paused(),
                    twins: twins.get(&sch.login).cloned().unwrap_or_default(),
                    url: urls.get(&sch.login).map(|url| sites::without_secrets(url)),
                    login: sch.login,
                    display_name: sch.display_name,
                    profile_image_url: picture,
                    plan: sch.plan,
                    kind: sch.kind,
                    quality: sch.quality,
                }
            })
            .collect(),
    ))
}

/// A channel that has recordings outside the trash but no schedule, as the Channels page lists it.
#[derive(Serialize)]
pub(super) struct UnscheduledOut {
    login: String,
    display_name: String,
    profile_image_url: Option<String>,
    recordings: i64,
    bytes: i64,
    seconds: i64,
    video_seconds: i64,
    twins: Vec<String>,
    /// How far its removal is, while it runs or after something couldn't be moved.
    removing: Option<storage::Removing>,
}

pub(super) async fn list_unscheduled(State(s): State<St>) -> ApiResult<Vec<UnscheduledOut>> {
    let unsaved = unsaved_bytes(&s).await?;
    let removing = s.removing.lock().unwrap().clone();
    let db = s.db.lock().unwrap();
    let totals = channel_totals(&db)?;
    // named and pictured as its newest recording is, found once per channel: looked up for each recording, SQLite walks
    // all newer ones every time
    let rows: Vec<(String, String, Option<String>)> = db
        .prepare(concat!(
            "SELECT login, COALESCE(display_name, login), ",
            picture!("history.login"),
            " FROM history JOIN (SELECT MAX(id) AS newest FROM history WHERE deleted_at IS NULL GROUP BY login) ON id = newest
              WHERE login NOT IN (SELECT login FROM schedules) ORDER BY login"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json(
        rows.into_iter()
            .map(|(login, display_name, profile_image_url)| {
                let (recordings, bytes, seconds, video_seconds) = totals.get(&login).copied().unwrap_or_default();
                UnscheduledOut {
                    recordings,
                    bytes: bytes + unsaved_of(&unsaved, &login),
                    seconds,
                    video_seconds,
                    twins: channels::own_rules(&db, &login).twins,
                    removing: removing.get(&login).cloned(),
                    profile_image_url,
                    display_name,
                    login,
                }
            })
            .collect(),
    ))
}

/// Removes a channel: its schedules, rules and picture at once, then its recordings into the trash in the background
/// (`storage::remove_channel`). Its simulcast twins stay linked to each other.
pub(super) async fn remove_channel(State(s): State<St>, Path(login): Path<String>) -> Result<StatusCode, ApiError> {
    if s.removing.lock().unwrap().get(&login).is_some_and(|r| r.running) {
        return Ok(StatusCode::ACCEPTED);
    }
    // with the poller held: a tick that claimed a stream starts its capture before this, so `kill` finds it
    let deciding = s.deciding.lock().unwrap();
    {
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM schedules WHERE login = ?1", [&login])?;
        for twin in channels::own_rules(&tx, &login).twins {
            let rules = channels::own_rules(&tx, &twin);
            let twins = rules.twins.iter().filter(|t| **t != login).cloned().collect();
            channels::save_rules(&tx, &twin, &channels::Rules { twins, ..rules })?;
        }
        for table in ["channel_rules", "retention", "announced", "avatars", "channel_pictures", "channel_pages", "sites"] {
            tx.execute(&format!("DELETE FROM {table} WHERE login = ?1"), [&login])?;
        }
        tx.commit()?;
    }
    sites::forget_seen(&s, &login);
    s.kill(&login);
    drop(deciding);
    if let Ok(picture) = avatar_path(&s, &login) {
        let _ = std::fs::remove_file(picture);
    }
    s.changed("schedules");
    let fresh = {
        let mut removing = s.removing.lock().unwrap();
        let running = removing.get(&login).is_some_and(|r| r.running);
        if !running {
            removing.insert(login.clone(), storage::Removing { running: true, ..Default::default() });
        }
        !running
    };
    if fresh {
        tokio::spawn(async move { storage::remove_channel(&s, &login).await });
    }
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
pub(super) struct AddChannel {
    channel: String,
    quality: String,
    mode: String,
    /// Required for mode `planned`.
    plan: Option<Plan>,
    /// With mode `current`: the YouTube video to record, live or scheduled (a link may name it too).
    video: Option<String>,
    /// `streamlink` or `yt-dlp`: `channel` is another site's address, recorded with that tool.
    tool: Option<String>,
}

/// Modes: `current` = only the stream that is live right now, `next` = the next stream that starts
/// (skips a running one), `always` = every stream, `planned` = every stream on the plan's days.
/// One schedule per mode and channel.
pub(super) async fn add_channel(State(s): State<St>, Json(b): Json<AddChannel>) -> ApiResult<Value> {
    let (login, video, site) = match b.tool.as_deref() {
        Some(tool) => {
            // before the probe, which takes a while and stores the site
            check_quality(&s, sites::PREFIX, &b.quality)?;
            let (key, site) = add_site(&s, &b.channel, tool).await?;
            (key, None, site)
        }
        None => {
            let (login, video) = channel_key(&s, &b.channel).await?;
            (login, video, None)
        }
    };
    let video = b.video.or(video).filter(|_| b.mode == "current");
    let stored = site.is_some();
    let found = site.and_then(|probe| sites::probed(&s, &login, probe));
    let added = add_schedule(&s, &login, &b.quality, &b.mode, b.plan.as_ref(), video.as_deref(), None, found).await;
    // a site is kept only with a schedule
    if added.is_err() && stored {
        sites::forget(&s, &login)?;
    }
    Ok(Json(json!({ "login": login, "display_name": added? })))
}

/// Another site's address as a tool may be given it, unless it is on a platform of its own or its name leads to a cloud
/// metadata service.
async fn site_address(input: &str) -> Result<String, ApiError> {
    let url = sites::checked(input).map_err(bad)?;
    if let Some(platform) = sites::platform_of(&url) {
        return Err(bad(format!("This address is a {} channel: add it as one", platform.name())));
    }
    if sites::resolves_to_metadata(&url).await {
        return Err(bad(crate::METADATA_REFUSED));
    }
    Ok(url)
}

/// The key of another site's address: the one it has, or a new one, with the probe that found `tool` able to record it.
/// A site recorded with the other tool until now is probed too, and recorded with `tool` from then on.
async fn add_site(s: &St, input: &str, tool: &str) -> Result<(String, Option<sites::Probe>), ApiError> {
    let tool = sites::Tool::parse(tool).ok_or_else(|| bad("Tool must be 'streamlink' or 'yt-dlp'"))?;
    let url = site_address(input).await?;
    let known = sites::key_of(&s.db.lock().unwrap(), &url)?;
    if let Some((key, _)) = known.filter(|(_, with)| with == tool.name()) {
        return Ok((key, None));
    }
    let probe = sites::probe(s, &url).await;
    if !probe.streamlink && !probe.ytdlp {
        return Err(bad("Neither Streamlink nor yt-dlp can record this address"));
    }
    if probe.finished {
        return Err(bad("Tapedeck records live streams from other sites, not finished videos"));
    }
    let (can, name) = match tool {
        sites::Tool::Streamlink => (probe.streamlink, "Streamlink"),
        sites::Tool::YtDlp => (probe.ytdlp, "yt-dlp"),
    };
    if !can {
        return Err(bad(format!("{name} can't record this address")));
    }
    let judge = if probe.ytdlp { sites::Tool::YtDlp } else { sites::Tool::Streamlink };
    let (key, new) = sites::store(&s.db.lock().unwrap(), &url, tool, judge, &probe.name)?;
    Ok((key, new.then_some(probe)))
}

#[derive(Deserialize)]
pub(super) struct ProbeRequest {
    url: String,
}

#[derive(Serialize)]
pub(super) struct Probed {
    #[serde(flatten)]
    probe: sites::Probe,
    url: String,
    /// The channel the address already is, while it has a schedule. One without is added by its address again, so its tool
    /// can be picked anew.
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

/// What Streamlink and yt-dlp say about an address, before it is added. A POST: it runs the tools, which a page on
/// another site mustn't be able to make it do (only requests that change something are checked for where they come from).
pub(super) async fn probe_site(State(s): State<St>, Json(b): Json<ProbeRequest>) -> ApiResult<Probed> {
    let url = site_address(&b.url).await?;
    let probe = sites::probe(&s, &url).await;
    let db = s.db.lock().unwrap();
    let scheduled = |key: &String| db.query_row("SELECT 1 FROM schedules WHERE login = ?1", [key], |_| Ok(())).is_ok();
    let key = sites::key_of(&db, &url)?.map(|(key, _)| key).filter(scheduled);
    Ok(Json(Probed { probe, url, key }))
}

/// Whether `quality` is one the channel's service offers, and one this install can ask for.
pub(super) fn check_quality(s: &St, login: &str, quality: &str) -> Result<(), ApiError> {
    if let Platform::Missing(_) = Platform::of(login) {
        return Err(bad(NOT_INSTALLED));
    }
    if !Platform::of(login).qualities().contains(&quality) {
        return Err(bad("Unknown quality"));
    }
    if Platform::of(login) == Platform::Twitch && needs_oauth(quality) && !has_oauth_token(s) {
        return Err(bad("1440p needs a personal OAuth token in the settings"));
    }
    Ok(())
}

/// Looks a channel up once to keep its picture, unless one is kept already: for a channel that gets recordings
/// without a schedule (a past stream downloaded). A lookup that fails leaves it without one.
pub(super) async fn remember_picture(s: &St, login: &str) {
    let known = s.db.lock().unwrap().query_row("SELECT 1 FROM channel_pictures WHERE login = ?1", [login], |_| Ok(())).is_ok();
    if known {
        return;
    }
    if let Ok((user, _)) = services::lookup(s, login).await {
        let _ = channels::save_picture(&s.db.lock().unwrap(), login, &user.profile_image_url);
        s.changed("schedules");
    }
}

/// Records the stream of `to`, whom `from` raided, like "this stream"; its display name, or why not.
pub async fn raid(s: &St, from: &str, to: &str, quality: &str) -> Result<String, String> {
    add_schedule(s, to, quality, "current", None, None, Some(from), None).await.map_err(|e| e.1)
}

/// The plan to keep with a schedule of this kind, as JSON: only "planned" has one.
fn plan_for(kind: &str, plan: Option<&Plan>) -> Result<Option<String>, ApiError> {
    match (kind, plan) {
        ("planned", Some(plan)) => {
            plan.validate().map_err(bad)?;
            Ok(Some(serde_json::to_string(plan).map_err(|e| bad(e.to_string()))?))
        }
        ("planned", None) => Err(bad("A planned schedule needs a plan")),
        _ => Ok(None),
    }
}

/// `found`: the channel's lookup, when the caller has it already.
#[expect(clippy::too_many_arguments, reason = "each is one field of the request")]
async fn add_schedule(
    s: &St,
    login: &str,
    quality: &str,
    mode: &str,
    plan: Option<&Plan>,
    video: Option<&str>,
    raid_of: Option<&str>,
    found: Option<(twitch::User, Option<twitch::StreamInfo>)>,
) -> Result<String, ApiError> {
    check_quality(s, login, quality)?;
    if !KINDS.contains(&mode) {
        return Err(bad("Mode must be 'current', 'next', 'always' or 'planned'"));
    }
    let plan = plan_for(mode, plan)?;
    let twin = recorded_by_twin(&s.db.lock().unwrap(), login)?;
    if let Some(twin) = twin {
        return Err(conflict(format!(
            "{twin} records this simulcast, and this channel's chat is saved with it. To record here instead, first remove the schedules of {twin}."
        )));
    }
    let (user, stream) = match found {
        Some(found) => found,
        None => lookup_or_known(s, login, matches!(mode, "current" | "next")).await?,
    };
    let name = display_name(login, &user.display_name);
    let live_id = match video {
        Some(id) => Some(youtube_video(s, id, &name).await?),
        None => stream.map(|st| st.id),
    };
    // (last_stream_id, skip_stream_id), see recorder::decide
    let (last, skip) = match mode {
        "current" => {
            let id = live_id.ok_or_else(|| conflict(format!("{name} is not live right now. Nothing was scheduled.")))?;
            (Some(id), None)
        }
        "next" => (None, live_id),
        _ => (None, None),
    };
    // Re-adding a "next" schedule that already claimed the live stream (to change quality) keeps that claim. A raid
    // doesn't lower a "this stream" asked for by hand to the raiding channel's rank; one asked for by hand is that again.
    {
        let db = s.db.lock().unwrap();
        // a failed add of the same new address may have removed it meanwhile
        if Platform::of(login) == Platform::Other && !sites::exists(&db, login) {
            return Err(services::no_site(login).into());
        }
        db.execute(
            "INSERT INTO schedules(login, kind, quality, last_stream_id, skip_stream_id, display_name, plan, raid_of)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(login, kind) DO UPDATE SET quality = excluded.quality, offline_since = NULL,
                display_name = excluded.display_name, plan = excluded.plan,
                last_stream_id = iif(last_stream_id = excluded.skip_stream_id, last_stream_id, excluded.last_stream_id),
                skip_stream_id = iif(last_stream_id = excluded.skip_stream_id, skip_stream_id, excluded.skip_stream_id),
                raid_of = iif(excluded.raid_of IS NULL, NULL, raid_of)",
            params![login, mode, quality, last, skip, name, plan, raid_of],
        )?;
        channels::save_picture(&db, login, &user.profile_image_url)?;
        channels::save_page(&db, login, user.url.as_deref())?;
    }
    // a wrong verdict that the stream is over has no other way out
    if Platform::of(login) == Platform::Other {
        sites::clear_over(s, login)?;
    }
    s.changed("schedules");
    recorder::check(s, login).await;
    Ok(name)
}

/// A YouTube video "this stream" may claim: one that is live or scheduled.
async fn youtube_video(s: &St, id: &str, name: &str) -> Result<String, ApiError> {
    match youtube::video(s, id).await.map_err(upstream)?.1 {
        youtube::Video::Live(_) | youtube::Video::Upcoming { .. } => Ok(id.to_string()),
        youtube::Video::Members { .. } => Err(bad(format!("{name}: that stream is for channel members only, which can't be recorded yet"))),
        youtube::Video::Over => Err(conflict(format!("{name}: that video isn't live or scheduled. Nothing was scheduled."))),
    }
}

#[derive(Deserialize)]
pub(super) struct StopQuery {
    #[serde(default)]
    remove: bool,
}

/// Stop the running recording. The current/next schedules it belongs to are removed; an
/// "all streams" schedule stays but pauses until the channel was offline for 5 minutes
/// (with `?remove=true` it is removed too). Other schedules (e.g. a "next" waiting for a later
/// stream) are untouched. A channel with neither a recording nor a schedule is an error: whoever typed its name
/// (`tapedeck stop`) would take the recording for stopped.
pub(super) async fn stop_channel(
    State(s): State<St>,
    Path(login): Path<String>,
    Query(q): Query<StopQuery>,
) -> Result<StatusCode, ApiError> {
    let login = parse_channel(&login).unwrap_or(login);
    // with the poller held, as in `remove_channel`: else a capture it is just starting would run on
    let deciding = s.deciding.lock().unwrap();
    // two for a YouTube channel with two videos
    let mut recorded: Vec<String> =
        s.recordings.lock().unwrap().values().filter(|r| r.login == login).map(|r| r.stream_id.clone()).collect();
    {
        let db = s.db.lock().unwrap();
        // between two parts (paused for its title, waiting for its stream, which may be held) nothing captures: stop
        // what its recording records
        recorded.extend(
            db.prepare(
                "SELECT stream_id FROM history WHERE login = ?1 AND status = 'recording' AND stream_id IS NOT NULL ORDER BY id DESC",
            )?
            .query_map([&login], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?,
        );
        let schedules = db::schedules(&db, Some(&login))?;
        if recorded.is_empty() && schedules.is_empty() {
            return Err(not_found(format!("Nothing is scheduled or recorded for '{login}'")));
        }
        for sch in schedules {
            // the stream it claimed, though nothing records it yet when its start failed
            let claimed = sch.last.as_ref().filter(|last| recorded.is_empty() || recorded.contains(last));
            let Some(id) = claimed.or(recorded.first()) else { continue };
            if !sch.wants(id) {
                continue;
            }
            if sch.once() || q.remove {
                db.execute("DELETE FROM schedules WHERE login = ?1 AND kind = ?2", [&login, &sch.kind])?;
            } else {
                db.execute(
                    "UPDATE schedules SET skip_stream_id = ?3, last_stream_id = NULL, offline_since = NULL
                     WHERE login = ?1 AND kind = ?2",
                    params![login, sch.kind, id],
                )?;
            }
        }
    }
    s.kill(&login);
    drop(deciding);
    s.changed("schedules");
    Ok(StatusCode::NO_CONTENT)
}

/// Remove one schedule. The running recording stops only if no remaining schedule wants it.
pub(super) async fn delete_schedule(State(s): State<St>, Path((login, kind)): Path<(String, String)>) -> Result<StatusCode, ApiError> {
    if !KINDS.contains(&kind.as_str()) {
        return Err(bad("Unknown schedule kind"));
    }
    // with the poller held, as in `remove_channel`: else a capture it is just starting for this schedule would run on
    let deciding = s.deciding.lock().unwrap();
    let rest = {
        let db = s.db.lock().unwrap();
        db.execute("DELETE FROM schedules WHERE login = ?1 AND kind = ?2", [&login, &kind])?;
        db::schedules(&db, Some(&login))?
    };
    s.kill_unwanted(&login, |id| rest.iter().any(|sch| sch.wants(id)));
    drop(deciding);
    s.changed("schedules");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct PlanDaysRequest {
    plan: Plan,
    from: Date,
    to: Date,
    /// The channel, for the days it announced streams for when the plan follows them.
    login: Option<String>,
}

/// The planned days in a range, for the calendar; the rules live only here.
pub(super) async fn plan_days(State(s): State<St>, Json(b): Json<PlanDaysRequest>) -> ApiResult<Vec<Date>> {
    if (b.to - b.from).get_days() > 62 {
        return Err(bad("At most 62 days at once"));
    }
    let mut days = b.plan.days(b.from, b.to);
    if let (true, Some(login)) = (b.plan.announced, b.login.as_deref().and_then(parse_channel)) {
        days.extend(channels::announced_days(&s.db.lock().unwrap(), &login, b.from, b.to));
        days.sort();
        days.dedup();
    }
    Ok(Json(days))
}

/// Rules or cleanup rules as set, with the service's defaults for what they leave unset.
#[derive(Serialize)]
pub(super) struct WithDefaults<T> {
    #[serde(flatten)]
    own: T,
    defaults: T,
}

/// A channel's rules with its service's defaults and how those and Settings transcode, for what it leaves unset.
#[derive(Serialize)]
pub(super) struct ChannelRules {
    #[serde(flatten)]
    rules: WithDefaults<channels::Rules>,
    transcoding: crate::transcode::Options,
}

pub(super) async fn get_rules(State(s): State<St>, Path(login): Path<String>) -> Json<ChannelRules> {
    let platform = Platform::of(&login);
    let rules = {
        let db = s.db.lock().unwrap();
        WithDefaults { own: channels::own_rules(&db, &login), defaults: channels::service_rules(&db, platform) }
    };
    Json(ChannelRules { rules, transcoding: crate::transcode::service_options(&s, platform) })
}

/// A `channel`'s minimum length may be 0: none for it, whatever its service sets.
pub(super) fn check_rules(r: &channels::Rules, channel: bool) -> Result<(), ApiError> {
    let bad_hours = r.hours.is_some_and(|h| !channels::valid_hours(h));
    let negative = |minutes: Option<i64>| minutes.is_some_and(|m| m < 0);
    let too_short = r.min_minutes.is_some_and(|m| m < i64::from(!channel));
    if bad_hours || too_short || negative(r.resume_minutes) || negative(r.pause_minutes) {
        return Err(bad(
            "Hours run from 0 to 24 and need a window; the minimum length is at least a minute, and pause and wait times can't be negative",
        ));
    }
    if r.priority.is_some_and(|p| !(-1..=1).contains(&p)) {
        return Err(bad("The priority is -1, 0 or 1"));
    }
    if r.transcode_codec.as_deref().is_some_and(|c| !["av1", "hevc"].contains(&c)) {
        return Err(bad("Transcode to av1 or hevc"));
    }
    // one for the codec above would be left with another when that changes
    if r.transcode_encoder.as_deref().is_some_and(|e| !e.is_empty()) && r.transcode_codec.is_none() {
        return Err(bad("An encoder is picked together with its codec"));
    }
    crate::transcode::check_args(r.transcode_args.as_deref().unwrap_or_default()).map_err(bad)?;
    Ok(())
}

pub(super) async fn put_rules(
    State(s): State<St>,
    Path(login): Path<String>,
    Json(mut r): Json<channels::Rules>,
) -> ApiResult<ChannelRules> {
    check_rules(&r, true)?;
    // the twins come as typed (names, links) and are saved as keys; one that is a twin already needs no service to answer
    let before = channels::own_rules(&s.db.lock().unwrap(), &login).twins;
    let mut wanted = Vec::new();
    for input in std::mem::take(&mut r.twins).iter().filter(|t| !t.trim().is_empty()) {
        let twin = if before.contains(input) { input.clone() } else { channel_key(&s, input).await?.0 };
        if twin != login && !before.contains(&twin) {
            channels::can_twin(&twin).and_then(|()| channels::can_twin(&login)).map_err(bad)?;
        }
        if twin != login && !wanted.contains(&twin) {
            wanted.push(twin);
        }
    }
    {
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        link_twins(&tx, &login, r, wanted)?;
        tx.commit()?;
    }
    // the raid subscriptions follow the schedules' changes
    s.changed("schedules");
    Ok(get_rules(State(s), Path(login)).await)
}

/// Saves `login`'s rules with `wanted` as its simulcast twins. Twins link both ways, as one group: a new twin
/// brings its own twins along, and one that is dropped leaves the group. The caller's transaction has it saved as a whole.
fn link_twins(db: &rusqlite::Connection, login: &str, mut r: channels::Rules, wanted: Vec<String>) -> Result<(), ApiError> {
    let before = channels::own_rules(db, login).twins;
    let mut group = wanted.clone();
    for new in wanted.iter().filter(|w| !before.contains(w)) {
        for theirs in channels::own_rules(db, new).twins {
            if theirs != login && !group.contains(&theirs) {
                group.push(theirs);
            }
        }
    }
    let mut scheduled = Vec::new();
    for member in std::iter::once(login).chain(group.iter().map(String::as_str)) {
        if let Some(sch) = db::schedules(db, Some(member))?.into_iter().next() {
            scheduled.push(sch.display_name);
        }
    }
    channels::group_ok(login, &group, &scheduled).map_err(bad)?;
    for gone in before.iter().filter(|b| !group.contains(b)) {
        let rules = channels::Rules { twins: Vec::new(), ..channels::own_rules(db, gone) };
        channels::save_rules(db, gone, &rules)?;
    }
    for member in &group {
        let twins = std::iter::once(login).chain(group.iter().map(String::as_str)).filter(|m| m != member).map(String::from).collect();
        channels::save_rules(db, member, &channels::Rules { twins, ..channels::own_rules(db, member) })?;
    }
    r.twins = group;
    Ok(channels::save_rules(db, login, &r)?)
}

/// The channel of `login`'s simulcast that records it, when that is another one.
fn recorded_by_twin(db: &rusqlite::Connection, login: &str) -> rusqlite::Result<Option<String>> {
    for twin in channels::own_rules(db, login).twins {
        if let Some(sch) = db::schedules(db, Some(&twin))?.into_iter().next() {
            return Ok(Some(sch.display_name));
        }
    }
    Ok(None)
}

pub(super) fn service(name: &str) -> Result<Platform, ApiError> {
    Platform::by_id(name).ok_or_else(no_service)
}

fn no_service() -> ApiError {
    not_found("No such service")
}

pub(super) async fn get_service_rules(State(s): State<St>, Path(name): Path<String>) -> ApiResult<channels::Rules> {
    let platform = service(&name)?;
    Ok(Json(channels::service_rules(&s.db.lock().unwrap(), platform)))
}

/// A service's defaults for the rules its channels leave unset; categories and twins are per channel only.
pub(super) async fn put_service_rules(
    State(s): State<St>,
    Path(name): Path<String>,
    Json(r): Json<channels::Rules>,
) -> ApiResult<channels::Rules> {
    let platform = service(&name)?;
    check_rules(&r, false)?;
    let r = channels::Rules { games: Vec::new(), twins: Vec::new(), ..r };
    s.set_setting(&platform.setting("rules").ok_or_else(no_service)?, &serde_json::to_string(&r).unwrap())?;
    s.changed("schedules");
    Ok(Json(r))
}

/// When each channel usually goes live, from its recordings of the last 90 days.
pub(super) async fn usual(State(s): State<St>) -> ApiResult<std::collections::BTreeMap<String, channels::Usual>> {
    Ok(Json(channels::usual_times(&s.db.lock().unwrap())?))
}

/// The streams each scheduled channel announced, soonest first.
pub(super) async fn announced(State(s): State<St>) -> ApiResult<std::collections::BTreeMap<String, Vec<channels::Announced>>> {
    Ok(Json(channels::announced(&s.db.lock().unwrap())?))
}

pub(super) async fn device_start(State(s): State<St>) -> ApiResult<Value> {
    Ok(Json(twitch::device_start(&s).await.map_err(bad)?))
}

#[derive(Deserialize)]
pub(super) struct DevicePoll {
    device_code: String,
}

/// `{ login }` once the user approved the login on Twitch, `{ login: null }` while they haven't yet.
pub(super) async fn device_poll(State(s): State<St>, Json(b): Json<DevicePoll>) -> ApiResult<Value> {
    let login = twitch::device_poll(&s, &b.device_code).await.map_err(bad)?;
    if login.is_some() {
        s.changed("settings");
    }
    Ok(Json(json!({ "login": login })))
}

pub(super) async fn disconnect_twitch(State(s): State<St>) -> Result<StatusCode, ApiError> {
    twitch::disconnect(&s)?;
    s.changed("settings");
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn follows(State(s): State<St>) -> ApiResult<Vec<twitch::Followed>> {
    Ok(Json(twitch::followed(&s).await.map_err(upstream)?))
}

pub(super) async fn kick_follows(State(s): State<St>) -> ApiResult<Vec<twitch::Followed>> {
    Ok(Json(kick::followed(&s).await.map_err(upstream)?))
}

#[derive(Serialize)]
pub(super) struct RetentionOut {
    #[serde(flatten)]
    policy: WithDefaults<storage::Policy>,
    /// How many recordings the rules would move to the trash tonight.
    expired_now: usize,
}

pub(super) async fn get_retention(State(s): State<St>, Path(login): Path<String>) -> ApiResult<RetentionOut> {
    let db = s.db.lock().unwrap();
    let own = storage::own_policy(&db, &login)?;
    let defaults = storage::service_policy(&db, Platform::of(&login));
    let expired_now = storage::tonight(&db, &login)?.len();
    Ok(Json(RetentionOut { policy: WithDefaults { own, defaults }, expired_now }))
}

/// A `channel`'s limit may be 0: none for it, whatever its service sets.
pub(super) fn check_policy(p: &storage::Policy, channel: bool) -> Result<(), ApiError> {
    let least = i64::from(!channel);
    let fine = [p.keep_days, p.keep_last, p.watched_days].iter().all(|v| v.is_none_or(|v| v >= least))
        && p.max_gb.is_none_or(|gb| if channel { gb >= 0.0 } else { gb > 0.0 });
    match (fine, channel) {
        (true, _) => Ok(()),
        (false, true) => Err(bad("A limit can't be negative: 0 for none, or empty for the service's")),
        (false, false) => Err(bad("Each limit needs to be more than 0, or empty for none")),
    }
}

#[derive(Serialize)]
pub(super) struct ServiceRetentionOut {
    #[serde(flatten)]
    policy: storage::Policy,
    /// How many recordings of all the service's channels go to the trash tonight, with what each channel sets itself.
    expired_now: usize,
}

pub(super) async fn get_service_retention(State(s): State<St>, Path(name): Path<String>) -> ApiResult<ServiceRetentionOut> {
    let platform = service(&name)?;
    let db = s.db.lock().unwrap();
    let mut expired_now = 0;
    for login in storage::recorded_channels(&db)?.iter().filter(|login| Platform::of(login) == platform) {
        expired_now += storage::tonight(&db, login)?.len();
    }
    Ok(Json(ServiceRetentionOut { policy: storage::service_policy(&db, platform), expired_now }))
}

pub(super) async fn put_service_retention(
    State(s): State<St>,
    Path(name): Path<String>,
    Json(p): Json<storage::Policy>,
) -> ApiResult<ServiceRetentionOut> {
    let platform = service(&name)?;
    check_policy(&p, false)?;
    s.set_setting(&platform.setting("retention").ok_or_else(no_service)?, &serde_json::to_string(&p).unwrap())?;
    s.changed("schedules");
    get_service_retention(State(s), Path(name)).await
}

pub(super) async fn put_retention(
    State(s): State<St>,
    Path(login): Path<String>,
    Json(p): Json<storage::Policy>,
) -> ApiResult<RetentionOut> {
    check_policy(&p, true)?;
    save_policy(&s.db.lock().unwrap(), &login, &p)?;
    s.changed("schedules");
    get_retention(State(s), Path(login)).await
}

fn save_policy(db: &rusqlite::Connection, login: &str, p: &storage::Policy) -> rusqlite::Result<()> {
    if *p == storage::Policy::default() {
        db.execute("DELETE FROM retention WHERE login = ?1", [login])?;
    } else {
        db.execute(
            "INSERT OR REPLACE INTO retention(login, keep_days, keep_last, max_gb, watched_days) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![login, p.keep_days, p.keep_last, p.max_gb, p.watched_days],
        )?;
    }
    Ok(())
}

/// The channels for a backup: those with a schedule that isn't about one stream, rules or cleanup rules.
pub(super) fn exported_channels(db: &rusqlite::Connection) -> rusqlite::Result<Vec<Value>> {
    let keys: Vec<String> = db
        .prepare("SELECT login FROM schedules UNION SELECT login FROM channel_rules UNION SELECT login FROM retention ORDER BY login")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for key in keys {
        let listed = db::schedules(db, Some(&key))?;
        let url =
            |table: &str| db.query_row(&format!("SELECT url FROM {table} WHERE login = ?1"), [&key], |r| r.get::<_, String>(0)).optional();
        let site = "SELECT name, url, tool, judge FROM sites WHERE login = ?1";
        let site: Option<(String, String, String, String)> =
            db.query_row(site, [&key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
        let named = site.as_ref().map(|(name, ..)| name.as_str()).unwrap_or_default();
        let channel = backup::Channel {
            name: listed.first().map_or_else(|| display_name(&key, named), |sch| sch.display_name.clone()),
            // a "next stream" that has its stream is about that one, as "this stream"
            schedules: listed
                .into_iter()
                .filter(|sch| !(sch.once() && sch.last.is_some()))
                .map(|sch| {
                    let skip = sch.skip.filter(|_| sch.kind == "next");
                    (sch.kind, backup::Schedule { quality: sch.quality, plan: sch.plan, skip })
                })
                .collect(),
            rules: channels::own_rules(db, &key),
            cleanup: storage::own_policy(db, &key)?,
            picture: url("channel_pictures")?,
            page: url("channel_pages")?,
            site: site.and_then(|(_, url, tool, judge)| {
                Some(backup::Site { url, tool: sites::Tool::parse(&tool)?, judge: sites::Tool::parse(&judge)? })
            }),
            key,
        };
        if !channel.is_empty() {
            out.push(serde_json::to_value(channel).unwrap());
        }
    }
    Ok(out)
}

/// What became of a backup's channels.
#[derive(Serialize)]
pub(super) struct Restored {
    added: usize,
    /// Were here already, and stay as they are.
    here: usize,
    left_out: usize,
}

/// The most channels one backup restores: a made-up file mustn't keep the database busy for minutes.
const MOST_RESTORED: usize = 5000;

/// The channels of a backup that the API would take, and how many it wouldn't.
pub(super) async fn restorable_channels(mut channels: Vec<Value>) -> (Vec<backup::Channel>, usize) {
    let all = channels.len();
    channels.truncate(MOST_RESTORED);
    if all > MOST_RESTORED {
        warn!("Restoring channels: only the first {MOST_RESTORED} of {all} are read");
    }
    // several at once: a name that doesn't resolve takes 5 seconds to be given up on
    let checked: Vec<_> = stream::iter(channels).map(restorable_channel).buffered(16).collect().await;
    let good: Vec<_> = checked.into_iter().flatten().collect();
    let left_out = all - good.len();
    (good, left_out)
}

/// A backup's channel, checked as if it was added here, but for asking its platform; `None`, with why in the log, if it doesn't
/// pass. Of what only goes with it (its twins, picture and page) the good comes along.
async fn restorable_channel(channel: Value) -> Option<backup::Channel> {
    // what is wrong with it could quote an address with its token
    let Ok(channel) = serde_json::from_value::<backup::Channel>(channel) else {
        warn!("Restoring channels: one that can't be read is left out");
        return None;
    };
    if parse_channel(&channel.key).as_ref() != Some(&channel.key) {
        warn!("Restoring channels: one whose key is no channel's is left out");
        return None;
    }
    let key = channel.key.clone();
    checked_channel(channel).await.inspect_err(|e| warn!("Restoring channels: {key} is left out: {}", e.1)).ok()
}

async fn checked_channel(mut c: backup::Channel) -> Result<backup::Channel, ApiError> {
    let platform = Platform::of(&c.key);
    for (kind, sch) in &c.schedules {
        if kind == "current" || !KINDS.contains(&kind.as_str()) {
            return Err(bad("Unknown schedule kind"));
        }
        let offered = match platform {
            // what it offers shows once it is installed
            Platform::Missing(_) => services::extension::plain(&sch.quality, 20),
            // 1440p also without the token it needs: such a channel records the best there is, there as here
            _ => platform.qualities().contains(&sch.quality.as_str()),
        };
        if !offered {
            return Err(bad("Unknown quality"));
        }
        plan_for(kind, sch.plan.as_ref())?;
    }
    c.rules = restorable(&c.key, c.rules);
    check_rules(&c.rules, true)?;
    check_policy(&c.cleanup, true)?;
    if channels::group_ok(&c.key, &c.rules.twins, &[]).is_err() {
        c.rules.twins.clear();
    }
    if c.is_empty() {
        return Err(bad("It has neither schedules nor rules"));
    }
    c.site = match (platform, c.site) {
        (Platform::Other, Some(site)) => Some(backup::Site { url: site_address(&site.url).await?, ..site }),
        (Platform::Other, None) => return Err(bad("Its address is missing")),
        _ => None,
    };
    // a site's name may be its address, the longest there is
    c.name = c.name.chars().filter(|c| !c.is_control()).take(2000).collect();
    let shown = |url: &String| url.starts_with("https://") && sites::checked(url).is_ok();
    c.picture = c.picture.filter(shown);
    c.page = c.page.filter(shown).filter(|url| match platform {
        Platform::Extension(manifest) => manifest.owns(url),
        platform => matches!(platform, Platform::Missing(_)),
    });
    Ok(c)
}

/// Adds the channels of a backup that aren't here yet, all in one, and has them polled at once. Those that are here stay as
/// they are.
pub(super) fn add_restored(s: &St, channels: Vec<backup::Channel>, left_out: usize) -> Result<Restored, ApiError> {
    let mut restored = Restored { added: 0, here: 0, left_out };
    {
        let db = s.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let here = |key: &str| {
            let any = "SELECT EXISTS(SELECT 1 FROM schedules WHERE login = ?1 UNION ALL SELECT 1 FROM channel_rules WHERE login = ?1
                                     UNION ALL SELECT 1 FROM retention WHERE login = ?1)";
            tx.query_row(any, [key], |r| r.get::<_, bool>(0))
        };
        // with the twins each had
        let mut added = std::collections::BTreeMap::new();
        for mut c in channels {
            // the address says which site it is
            if let Some(site) = &c.site
                && let Some((key, _)) = sites::key_of(&tx, &site.url)?
            {
                c.key = key;
            }
            if added.contains_key(&c.key) {
                warn!("Restoring channels: {} is in the file twice, the second is left out", c.key);
                restored.left_out += 1;
                continue;
            }
            if here(&c.key)? {
                restored.here += 1;
                continue;
            }
            if let Some(site) = &c.site {
                (c.key, _) = sites::store(&tx, &site.url, site.tool, site.judge, &c.name)?;
            }
            let name = display_name(&c.key, &c.name);
            for (kind, sch) in &c.schedules {
                tx.execute(
                    "INSERT INTO schedules(login, kind, quality, skip_stream_id, display_name, plan) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![c.key, kind, sch.quality, sch.skip, name, plan_for(kind, sch.plan.as_ref())?],
                )?;
            }
            let twins = std::mem::take(&mut c.rules.twins);
            channels::save_rules(&tx, &c.key, &c.rules)?;
            save_policy(&tx, &c.key, &c.cleanup)?;
            for (table, url) in [("channel_pictures", &c.picture), ("channel_pages", &c.page)] {
                // no row without an address; one that is known here already, from its recordings, stays
                tx.execute(&format!("INSERT OR IGNORE INTO {table}(login, url) VALUES (?1, ?2)"), params![c.key, url])?;
            }
            added.insert(c.key, twins);
        }
        for (key, twins) in &added {
            // one that was here keeps its rules, so it can't become a new channel's twin
            let wanted: Vec<String> = twins.iter().filter(|twin| added.contains_key(*twin)).cloned().collect();
            if wanted.is_empty() {
                continue;
            }
            match link_twins(&tx, key, channels::own_rules(&tx, key), wanted) {
                Err(e) if e.0 == StatusCode::BAD_REQUEST => warn!("Restoring channels: {key} is added without its twins: {}", e.1),
                linked => linked?,
            }
        }
        for key in added.keys() {
            if here(key)? {
                restored.added += 1;
            } else {
                warn!("Restoring channels: {key} is left out: it is only a twin, of a channel that isn't added");
                restored.left_out += 1;
            }
        }
        tx.commit()?;
    }
    s.changed("schedules");
    s.wake.notify_one();
    Ok(restored)
}

#[derive(Deserialize)]
pub(super) struct ChannelSearch {
    q: String,
    /// Names are searched on this platform only.
    platform: Option<String>,
}

/// Twitch's channel search, or the one channel a handle or link points at.
pub(super) async fn search_channels(State(s): State<St>, Query(q): Query<ChannelSearch>) -> ApiResult<Vec<twitch::ChannelResult>> {
    let only = q.platform.as_deref().map(service).transpose()?;
    let query = q.q.trim();
    if query.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let _asking = asking(&s)?;
    let link = query.to_lowercase().contains("twitch.tv/")
        || youtube::parse_input(query).is_some()
        || kick::parse_input(query).is_some()
        || services::extension::of_input(&s, query).is_some();
    if !link {
        return match only {
            // a name: the channels of that name on Twitch, then on Kick; one platform answering is enough
            None => match tokio::join!(twitch::search_channels(&s, query), kick::search(&s, query)) {
                (Err(e), Err(_)) => Err(upstream(e)),
                (twitch, kick) => {
                    Ok(Json(twitch.unwrap_or_default().into_iter().chain(kick.unwrap_or_default().into_iter().take(8)).collect()))
                }
            },
            // asked for one platform, its error is the answer
            Some(Platform::Twitch) => twitch::search_channels(&s, query).await.map(Json).map_err(upstream),
            Some(Platform::Kick) => kick::search(&s, query).await.map(Json).map_err(upstream),
            // no search by name there: a handle or link finds the one channel
            Some(_) => Ok(Json(Vec::new())),
        };
    }
    let (login, video) = match channel_key(&s, query).await {
        // a handle nobody has is nothing found, as a name with no channels is
        Err(e) if e.0 == StatusCode::NOT_FOUND => return Ok(Json(Vec::new())),
        key => key?,
    };
    let (user, stream) = lookup_or_known(&s, &login, false).await?;
    // a link to one video: that one, if it is live or scheduled
    let picked = match &video {
        Some(id) => Some((id.clone(), youtube::video(&s, id).await.map_err(upstream)?.1)),
        None => None,
    };
    // the video says itself whether it is live: the channel's Live tab, which the lookup reads, leaves some out (a station
    // that streams around the clock)
    let stream = match &picked {
        Some((_, youtube::Video::Live(live))) => Some(live.clone()),
        _ => stream,
    };
    let (video_id, starts_at) = match &picked {
        Some((id, youtube::Video::Live(_))) => (Some(id.clone()), None),
        Some((id, youtube::Video::Upcoming { at, .. })) => (Some(id.clone()), Some(*at)),
        _ => (None, None),
    };
    let past = match &picked {
        // the channel is found either way: a failed lookup only leaves the download out
        Some((id, youtube::Video::Over | youtube::Video::Members { live: None, .. })) => {
            youtube::past(&s, id).await.ok().flatten().is_some()
        }
        _ => false,
    };
    Ok(Json(vec![twitch::ChannelResult {
        display_name: display_name(&login, &user.display_name),
        broadcaster_login: login,
        is_live: stream.is_some(),
        thumbnail_url: user.profile_image_url,
        game_name: stream.as_ref().map(|st| st.game_name.clone()).unwrap_or_default(),
        title: stream.map(|st| st.title).unwrap_or_default(),
        video_id,
        starts_at,
        past,
    }]))
}

#[cfg(test)]
mod tests {
    use crate::api::tests::*;
    use crate::sites::tests::{fixture, with_tools};
    use crate::{one, saved, seed, test_dir};
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    #[tokio::test]
    async fn refuses_a_lookup_while_too_many_are_asking() {
        let s = crate::test_state();
        *s.lookups.lock().unwrap() = super::LOOKUPS;
        for path in ["/live?channel=vexa", "/search/channels?q=vexa"] {
            let busy = call(&s, "GET", path, None, None).await;
            assert_eq!((busy.status, busy.body.as_str()), (StatusCode::TOO_MANY_REQUESTS, super::BUSY), "{path}");
        }
        // a refused one took no place, and one that was let in gives its place back
        *s.lookups.lock().unwrap() = 0;
        call(&s, "GET", "/search/channels?q=", None, None).await;
        call(&s, "GET", "/live?channel=web:nowhere", None, None).await;
        assert_eq!(*s.lookups.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn validates_channel_rules_and_twins() {
        let s = crate::test_state();
        let youtube = "/channels/yt:UCSJ4gkVC6NrvII8umztf0Ow/rules";
        let put = async |path: &str, rules: Value| call(&s, "PUT", path, Some(rules), None).await;
        assert_eq!(put(youtube, json!({ "hours": [5, 5] })).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(put(youtube, json!({ "pause": true, "pause_minutes": -1 })).await.status, StatusCode::BAD_REQUEST);
        let same_platform = put("/channels/vexaplays/rules", json!({ "twins": ["mossbeard"] })).await;
        assert_eq!((same_platform.status, same_platform.body.as_str()), (StatusCode::BAD_REQUEST, "A twin has to be on another platform"));
        // one whose service isn't installed can't become a twin, but stays the one it is
        let gone = json!({ "twins": ["zx:vexa"] });
        assert_eq!(put("/channels/vexaplays/rules", gone.clone()).await.body, "This service isn't installed");
        crate::set_rules(&s, "vexaplays", &crate::channels::Rules { twins: vec!["zx:vexa".into()], ..Default::default() });
        assert_eq!(put("/channels/vexaplays/rules", gone).await.json()["twins"], json!(["zx:vexa"]));
        assert_eq!(put("/channels/zx:vexa/rules", json!({ "twins": ["vexaplays"], "min_minutes": 5 })).await.status, StatusCode::OK);
        assert_eq!(put("/channels/vexaplays/rules", json!({})).await.json()["twins"], json!([]));
        assert_eq!(put("/channels/web:example.tv-anna/rules", json!({ "min_minutes": 10 })).await.status, StatusCode::OK);
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('mossbeard', 'always', 'best'), ('yt:UCSJ4gkVC6NrvII8umztf0Ow', 'always', 'best')",
        );
        assert!(put(youtube, json!({ "twins": ["twitch.tv/mossbeard"] })).await.body.contains("both have schedules"));
        crate::seed(&s, "DELETE FROM schedules WHERE login = 'mossbeard'");
        // typed as names or links, saved as keys; an emptied field is dropped
        let saved = put(youtube, json!({ "chat": false, "twins": ["https://www.twitch.tv/MossBeard", " "] })).await;
        assert_eq!(saved.status, StatusCode::OK);
        let twins = async |login: &str| call(&s, "GET", &format!("/channels/{login}/rules"), None, None).await.json()["twins"].clone();
        let rules = call(&s, "GET", youtube, None, None).await.json();
        assert_eq!((&rules["chat"], &rules["twins"]), (&json!(false), &json!(["mossbeard"])));
        // linked both ways; the reverse link is no news, and a third channel joins the whole group
        assert_eq!(twins("mossbeard").await, json!(["yt:UCSJ4gkVC6NrvII8umztf0Ow"]));
        assert_eq!(put("/channels/mossbeard/rules", json!({ "twins": ["yt:UCSJ4gkVC6NrvII8umztf0Ow"] })).await.status, StatusCode::OK);
        assert_eq!(put("/channels/kick:moss/rules", json!({ "twins": ["mossbeard"] })).await.status, StatusCode::OK);
        assert_eq!(twins("yt:UCSJ4gkVC6NrvII8umztf0Ow").await, json!(["kick:moss", "mossbeard"]));
        // the twin of a recorded channel can't record on its own
        let added = add(&s, "mossbeard", "best", "always").await;
        assert_eq!(added.status, StatusCode::CONFLICT);
        assert!(added.body.contains("records this simulcast"), "{}", added.body);
        // dropping a twin unlinks it from all of them
        assert_eq!(put(youtube, json!({ "twins": ["kick:moss"] })).await.status, StatusCode::OK);
        assert_eq!((twins("mossbeard").await, twins("kick:moss").await), (json!([]), json!(["yt:UCSJ4gkVC6NrvII8umztf0Ow"])));
        // the channel list shows each scheduled channel's twins
        let listed = call(&s, "GET", "/channels", None, None).await.json();
        assert_eq!((&listed[0]["login"], &listed[0]["twins"]), (&json!("yt:UCSJ4gkVC6NrvII8umztf0Ow"), &json!(["kick:moss"])));
    }

    #[tokio::test]
    async fn refuses_transcode_options_at_every_level_as_settings_does() {
        let s = crate::test_state();
        let hostile = json!({ "transcode_args": "-crf 26 -f mp4 /config/x" });
        let global = call(&s, "PUT", "/storage/settings", Some(json!({ "transcode_codec": "hevc", "archive_path": "", "archive_after_days": 0, "transcode_args": "-crf 26 -f mp4 /config/x" })), None).await;
        assert_eq!(global.body, "-f isn't a quality option ffmpeg takes here");
        for path in ["/services/kick/rules", "/channels/vexaplays/rules"] {
            let refused = call(&s, "PUT", path, Some(hostile.clone()), None).await;
            assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, global.body.as_str()), "{path}");
            assert_eq!(call(&s, "PUT", path, Some(json!({ "transcode_codec": "vp9" })), None).await.body, "Transcode to av1 or hevc");
            // a codec changed above would leave it with an encoder for another one
            let encoder = call(&s, "PUT", path, Some(json!({ "transcode_encoder": "libx265" })), None).await;
            assert_eq!((encoder.status, encoder.body.as_str()), (StatusCode::BAD_REQUEST, "An encoder is picked together with its codec"));
            assert_eq!(call(&s, "PUT", path, Some(json!({ "transcode_encoder": "" })), None).await.status, StatusCode::OK);
            let options =
                json!({ "transcode_codec": "av1", "transcode_encoder": "libsvtav1", "transcode_args": "-crf 30", "transcode_same": true });
            assert_eq!(call(&s, "PUT", path, Some(options), None).await.status, StatusCode::OK);
            let saved = call(&s, "GET", path, None, None).await.json();
            assert_eq!(
                (&saved["transcode_encoder"], &saved["transcode_args"], &saved["transcode_same"]),
                (&json!("libsvtav1"), &json!("-crf 30"), &json!(true))
            );
        }
        // the channel shows its service's options as its defaults, and what they come to with Settings'
        let rules = call(&s, "GET", "/channels/kick:moss/rules", None, None).await.json();
        assert_eq!(rules["defaults"]["transcode_codec"], json!("av1"));
        assert_eq!(rules["transcoding"], json!({ "codec": "av1", "encoder": "libsvtav1", "args": "-crf 30", "same": true }));
    }

    #[tokio::test]
    async fn keeps_a_channels_picture_without_its_schedule() {
        let s = platforms().await;
        assert_eq!(add(&s, "mossbeard", "best", "always").await.status, StatusCode::OK);
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (1, 'mossbeard', 0, 'done')");
        assert_eq!(call(&s, "DELETE", "/channels/mossbeard/always", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "GET", "/unscheduled", None, None).await.json()[0]["profile_image_url"], json!("https://img/41.png"));
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["profile_image_url"], json!("https://img/41.png"));
    }

    #[tokio::test]
    async fn lists_channels_without_a_schedule() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best');
             INSERT INTO history(login, display_name, started_at, status, bytes) VALUES ('vexa', 'Vexa', 0, 'done', 10),
                ('moss', 'MossBeard', 1, 'done', 20), ('moss', 'MossBeard', 2, 'done', 5), ('gone', 'Gone', 0, 'done', 1);
             UPDATE history SET deleted_at = 1 WHERE login = 'gone';",
        );
        let unscheduled = async || call(&s, "GET", "/unscheduled", None, None).await.json();
        // a channel with recordings outside the trash and no schedule; its schedule deleted, Vexa joins it
        let listed = unscheduled().await;
        assert_eq!(
            (&listed[0]["login"], &listed[0]["display_name"], &listed[0]["recordings"], &listed[0]["bytes"], &listed[0]["removing"]),
            (&json!("moss"), &json!("MossBeard"), &json!(2), &json!(25), &json!(null))
        );
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(call(&s, "DELETE", "/channels/vexa/always", None, None).await.status, StatusCode::NO_CONTENT);
        let logins: Vec<Value> = unscheduled().await.as_array().unwrap().iter().map(|c| c["login"].clone()).collect();
        assert_eq!(logins, [json!("moss"), json!("vexa")]);
    }

    // the poll and every other request wait for the database meanwhile
    #[tokio::test]
    async fn lists_the_channels_of_a_large_library_at_once() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO history(login, started_at, status) SELECT iif(i <= 10000, 'old' || (i % 5), 'vexa'), i, 'done' FROM n;",
        );
        let began = std::time::Instant::now();
        assert_eq!(call(&s, "GET", "/unscheduled", None, None).await.json().as_array().unwrap().len(), 5);
        assert!(began.elapsed().as_secs() < 2, "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn removes_a_channel_with_its_recordings() {
        let s = crate::test_state();
        let root = test_dir("remove-channel");
        s.set_setting("download_path", &root.to_string_lossy()).unwrap();
        std::fs::create_dir(root.join("vexa")).unwrap();
        for (id, name) in [(1, "vexa/a.mp4"), (2, "vexa/b.mp4"), (3, "vexa/c.mp4")] {
            std::fs::write(root.join(name), "video").unwrap();
            saved(&s, id, "vexa", 0, &root.join(name));
        }
        seed(
            &s,
            "UPDATE history SET status = 'failed' WHERE id = 3;
             INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best');
             INSERT INTO history(id, login, started_at, status) VALUES (4, 'moss', 0, 'done');
             INSERT INTO stars(viewer, history_id) VALUES ('admin', 2);
             INSERT INTO avatars(login, updated_at) VALUES ('vexa', 1);
             INSERT INTO channel_pictures(login, url) VALUES ('vexa', 'https://img/v.png');",
        );
        let twins = json!({ "twins": ["kick:vexa", "yt:UCSJ4gkVC6NrvII8umztf0Ow"] });
        assert_eq!(call(&s, "PUT", "/channels/vexa/rules", Some(twins), None).await.status, StatusCode::OK);
        assert_eq!(call(&s, "DELETE", "/channels/vexa", None, None).await.status, StatusCode::ACCEPTED);
        crate::until(|| s.removing.lock().unwrap().is_empty()).await;
        // its recordings in the trash with their files, starred or not; nothing else of it left
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'vexa' AND deleted_at IS NULL"), 0);
        assert!(["1/a.mp4", "2/b.mp4", "3/c.mp4"].iter().all(|f| root.join(".trash").join(f).exists()));
        for table in ["schedules", "channel_rules", "avatars", "channel_pictures"] {
            assert_eq!(one::<i64>(&s, &format!("SELECT COUNT(*) FROM {table} WHERE login = 'vexa'")), 0, "{table}");
        }
        // its twins stay linked to each other
        let rules = call(&s, "GET", "/channels/kick:vexa/rules", None, None).await.json();
        assert_eq!(rules["twins"], json!(["yt:UCSJ4gkVC6NrvII8umztf0Ow"]));
        assert_eq!(call(&s, "GET", "/unscheduled", None, None).await.json()[0]["login"], json!("moss"));
        // a recording restored brings the channel back, without a schedule
        assert_eq!(call(&s, "POST", "/history/2/restore", None, None).await.status, StatusCode::NO_CONTENT);
        let back = call(&s, "GET", "/unscheduled", None, None).await.json();
        assert_eq!((&back[1]["login"], &back[1]["recordings"]), (&json!("vexa"), &json!(1)));
        // one without a schedule is removed the same way
        assert_eq!(call(&s, "DELETE", "/channels/moss", None, None).await.status, StatusCode::ACCEPTED);
        crate::until(|| one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE login = 'moss' AND deleted_at IS NULL") == 0).await;
    }

    #[tokio::test]
    async fn twins_and_channels_change_as_a_whole_or_not_at_all() {
        let s = crate::test_state();
        let twins = json!({ "twins": ["kick:vexa"] });
        assert_eq!(call(&s, "PUT", "/channels/vexa/rules", Some(twins), None).await.status, StatusCode::OK);
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best');
             CREATE TRIGGER disk_full BEFORE INSERT ON channel_rules WHEN new.login = 'vexa' BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TRIGGER as_full BEFORE DELETE ON channel_rules WHEN old.login = 'vexa' BEGIN SELECT RAISE(ABORT, 'full'); END;",
        );
        let rules = || one::<String>(&s, "SELECT group_concat(login || rules) FROM (SELECT * FROM channel_rules ORDER BY login)");
        let before = rules();
        let more = json!({ "twins": ["kick:vexa", "yt:UCSJ4gkVC6NrvII8umztf0Ow"] });
        assert_eq!(call(&s, "PUT", "/channels/vexa/rules", Some(more), None).await.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(rules(), before);
        assert_eq!(call(&s, "DELETE", "/channels/vexa", None, None).await.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(rules(), before);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
    }

    #[tokio::test]
    async fn a_channel_removed_while_a_recording_is_saved_waits_for_it() {
        let s = crate::test_state();
        // 3 is a queued VOD download, which goes at once (cancelled) rather than downloaded first; 4 is moving to the
        // archive folder, which no one may stop halfway
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 0, 'done'), (2, 'vexa', 0, 'processing'),
                (3, 'vexa', 0, 'processing'), (4, 'vexa', 0, 'done');
             INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES (1, 'vod', 3, 'queued', 0, 0),
                (2, 'archive', 4, 'running', 0, 0);",
        );
        assert_eq!(call(&s, "DELETE", "/channels/vexa", None, None).await.status, StatusCode::ACCEPTED);
        let trashed = |id: i64| one::<bool>(&s, &format!("SELECT deleted_at IS NOT NULL FROM history WHERE id = {id}"));
        // marked before its files move, and counted once they have
        crate::until(|| trashed(1) && trashed(3) && s.removing.lock().unwrap().get("vexa").is_some_and(|r| r.done == 2)).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'vod'"), 0);
        // restored, it can be deleted like any that failed; a restart leaves what it was in the trash with
        assert_eq!(one::<String>(&s, "SELECT status || ': ' || error FROM history WHERE id = 3"), "failed: The download was cancelled");
        seed(&s, "UPDATE history SET status = 'processing' WHERE id = 3");
        assert!(!crate::finalize::leftovers(&s).iter().any(|(id, _)| *id == 3));
        // a recording of the channel made after the removal began isn't the removal's
        seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (5, 'vexa', 0, 'done')");
        // the one being saved waits; meanwhile the list says how far the removal is
        let listed = call(&s, "GET", "/unscheduled", None, None).await.json();
        assert_eq!(
            (&listed[0]["removing"]["running"], &listed[0]["removing"]["done"], &listed[0]["removing"]["total"]),
            (&json!(true), &json!(2), &json!(4))
        );
        // asked again meanwhile: the running one goes on
        assert_eq!(call(&s, "DELETE", "/channels/vexa", None, None).await.status, StatusCode::ACCEPTED);
        assert!(!trashed(2) && !trashed(4));
        seed(&s, "UPDATE history SET status = 'done' WHERE id = 2; UPDATE jobs SET state = 'done' WHERE id = 2;");
        crate::until(|| trashed(2) && trashed(4) && s.removing.lock().unwrap().is_empty()).await;
        assert!(!trashed(5));
    }

    async fn add(s: &crate::St, channel: &str, quality: &str, mode: &str) -> Answer {
        call(s, "POST", "/channels", Some(json!({ "channel": channel, "quality": quality, "mode": mode })), None).await
    }

    async fn search(s: &crate::St, query: &str) -> Value {
        call(s, "GET", &format!("/search/channels?q={query}"), None, None).await.json()
    }

    #[tokio::test]
    async fn schedules_twitch_channels_by_mode() {
        let s = platforms().await;
        assert_eq!(add(&s, "vexaplays", "4k", "always").await.body, "Unknown quality");
        assert_eq!(add(&s, "vexaplays", "1440p", "always").await.body, "1440p needs a personal OAuth token in the settings");
        assert_eq!(add(&s, "vexaplays", "best", "sometimes").await.status, StatusCode::BAD_REQUEST);
        assert_eq!(add(&s, "vexaplays", "best", "planned").await.body, "A planned schedule needs a plan");
        assert_eq!(add(&s, "bad name", "best", "always").await.body, "Invalid channel name or URL");
        assert_eq!(add(&s, "nobody", "best", "always").await.status, StatusCode::NOT_FOUND);
        assert_eq!(add(&s, "mossbeard", "best", "current").await.status, StatusCode::CONFLICT); // offline
        let added = add(&s, "twitch.tv/VexaPlays", "best", "current").await.json();
        assert_eq!(added, json!({ "login": "vexaplays", "display_name": "VexaPlays" }));
        // live while added: its recording started before the answer (and failed, with no streamlink here)
        assert!(one::<String>(&s, "SELECT error FROM history WHERE login = 'vexaplays'").starts_with("Failed to start streamlink"));
        assert_eq!(add(&s, "vexaplays", "720p", "next").await.status, StatusCode::OK);
        let plan = json!({ "weekly": { "weekdays": [6], "every": 1, "start": "2026-11-07" } });
        let planned = json!({ "channel": "mossbeard", "quality": "best", "mode": "planned", "plan": plan });
        assert_eq!(call(&s, "POST", "/channels", Some(planned), None).await.status, StatusCode::OK);
        assert_eq!(one::<String>(&s, "SELECT last_stream_id FROM schedules WHERE kind = 'current'"), "s1");
        assert_eq!(one::<String>(&s, "SELECT skip_stream_id FROM schedules WHERE kind = 'next'"), "s1");
        assert_eq!(super::raid(&s, "vexaplays", "nobody", "best").await, Err("Twitch channel 'nobody' not found".into()));

        let _killed = running(&s, "vexaplays", "s1", 1);
        let channels = call(&s, "GET", "/channels", None, None).await.json();
        let recording: Vec<(&str, bool)> =
            channels.as_array().unwrap().iter().map(|c| (c["kind"].as_str().unwrap(), c["recording"].as_bool().unwrap())).collect();
        assert_eq!(recording, [("planned", false), ("current", true), ("next", false)]);

        let live = call(&s, "GET", "/live?channel=vexaplays", None, None).await.json();
        assert_eq!((&live["live"], &live["stream"]["title"], &live["user"]["id"]), (&json!(true), &json!("Boss rush"), &json!("41")));
        assert_eq!(call(&s, "GET", "/live?channel=mossbeard", None, None).await.json()["live"], json!(false));
    }

    #[tokio::test]
    async fn says_which_rule_leaves_a_live_stream_out() {
        let s = platforms().await;
        let left_out = async || call(&s, "GET", "/live?channel=vexaplays", None, None).await.json()["left_out"].clone();
        let rules = async |rules: Value| call(&s, "PUT", "/channels/vexaplays/rules", Some(rules), None).await.status;
        assert_eq!(rules(json!({ "games": ["Chess"] })).await, StatusCode::OK);
        assert_eq!(left_out().await, Value::Null); // nothing would record it anyway
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('vexaplays', 'always', 'best')");
        assert_eq!(left_out().await, "category");
        rules(json!({ "exclude": ["boss"] })).await;
        assert_eq!(left_out().await, "title");
        // it goes on while the recording that has begun does, whatever the rules say
        seed(&s, "INSERT INTO history(id, login, stream_id, started_at, status) VALUES (1, 'vexaplays', 's1', 0, 'recording')");
        assert_eq!(left_out().await, Value::Null);
        seed(&s, "DELETE FROM history; UPDATE schedules SET kind = 'planned', plan = '{\"dates\":[\"2020-01-01\"]}'");
        assert_eq!(left_out().await, "day");
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('vexaplays', 'next', 'best')");
        assert_eq!(left_out().await, Value::Null); // "next stream" asks no rule
    }

    #[tokio::test]
    async fn schedules_youtube_channels_and_their_videos() {
        let s = platforms().await;
        let handle = add(&s, "@LofiGirl", "1080p", "always").await.json();
        assert_eq!(handle, json!({ "login": "yt:UCSJ4gkVC6NrvII8umztf0Ow", "display_name": "@SkyNews" }));
        let members = add(&s, "https://www.youtube.com/watch?v=Pw0wchRQJac", "1080p", "current").await;
        assert_eq!(members.status, StatusCode::BAD_REQUEST);
        assert_eq!(add(&s, "https://youtu.be/qL0wnGz_-wg", "1080p", "current").await.status, StatusCode::CONFLICT); // over
        assert_eq!(add(&s, "https://www.youtube.com/watch?v=WUTDiO_fXdE", "1080p", "current").await.status, StatusCode::OK); // scheduled
        let claimed: String =
            one(&s, "SELECT last_stream_id FROM schedules WHERE login = 'yt:UCoMdktPbSTixAyNGwb-UYkQ' AND kind = 'current'");
        assert_eq!(claimed, "WUTDiO_fXdE");

        let live = call(&s, "GET", "/live?channel=yt:UCoMdktPbSTixAyNGwb-UYkQ", None, None).await.json();
        assert_eq!((&live["live"], &live["user"]["display_name"]), (&json!(true), &json!("@SkyNews")));
    }

    #[tokio::test]
    async fn searches_channels_on_twitch_and_youtube() {
        let s = platforms().await;
        assert_eq!(search(&s, "%20").await, json!([]));
        assert_eq!(search(&s, "vexa").await[0]["broadcaster_login"], "vexaplays");
        let scheduled = search(&s, "https://youtu.be/WUTDiO_fXdE").await;
        assert_eq!(
            (&scheduled[0]["broadcaster_login"], &scheduled[0]["video_id"]),
            (&json!("yt:UCoMdktPbSTixAyNGwb-UYkQ"), &json!("WUTDiO_fXdE"))
        );
        assert!(scheduled[0]["starts_at"].is_i64());
        let live = search(&s, "https://youtu.be/rFZHOHl-L8A").await;
        assert_eq!((&live[0]["video_id"], &live[0]["starts_at"], &live[0]["is_live"]), (&json!("rFZHOHl-L8A"), &Value::Null, &json!(true)));
        assert!(search(&s, "@LofiGirl").await[0]["video_id"].is_null());
        let linked = search(&s, "https://www.twitch.tv/Bonnie").await; // that channel, not the ones named like it
        assert_eq!((linked.as_array().unwrap().len(), &linked[0]["broadcaster_login"]), (1, &json!("bonnie")));
    }

    #[tokio::test]
    async fn a_linked_video_is_live_although_the_channels_live_tab_leaves_it_out() {
        let s = crate::youtube::tests::mock(|endpoint, body| match endpoint {
            "browse" => {
                let tab = crate::youtube_fixture("browse_streams.json").to_string();
                Some(
                    serde_json::from_str(&tab.replace("THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE", "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT"))
                        .unwrap(),
                )
            }
            "player" => crate::youtube::tests::player(body),
            _ => None,
        })
        .await;
        assert_eq!(search(&s, "yt:UCoMdktPbSTixAyNGwb-UYkQ").await[0]["is_live"], json!(false));
        // "This stream" is offered for it
        let linked = search(&s, "https://youtu.be/rFZHOHl-L8A").await;
        assert_eq!((&linked[0]["video_id"], &linked[0]["is_live"]), (&json!("rFZHOHl-L8A"), &json!(true)));
        assert!(!linked[0]["title"].as_str().unwrap().is_empty());
    }

    async fn add_site(s: &crate::St, channel: &str, tool: &str) -> Answer {
        let body = json!({ "channel": channel, "quality": "best", "mode": "always", "tool": tool });
        call(s, "POST", "/channels", Some(body), None).await
    }

    fn offline_site(s: &crate::St) {
        with_tools(s, &[("streamlink", "", "", true), ("yt-dlp", "", &fixture("ytdlp-offline.txt"), false)]);
    }

    #[tokio::test]
    async fn adds_a_site_and_gives_the_same_address_the_same_key() {
        let s = crate::test_state();
        offline_site(&s);
        let added = add_site(&s, "HTTPS://Example.tv/news#top", "streamlink").await;
        assert_eq!(added.json(), json!({ "login": "web:example.tv-news", "display_name": "example.tv/news" }));
        let site: (String, String, String) =
            s.db.lock().unwrap().query_row("SELECT url, tool, judge FROM sites", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(site, ("https://example.tv/news".into(), "streamlink".into(), "yt-dlp".into())); // yt-dlp knows it, so it says
        assert_eq!(one::<String>(&s, "SELECT kind FROM schedules WHERE login = 'web:example.tv-news'"), "always");
        // the same address again, also with a slash at its end: the same site, its address as it was typed first; another
        // with the same slug, and two added at once, get keys of their own
        assert_eq!(add_site(&s, "https://example.tv/news/", "streamlink").await.json()["login"], json!("web:example.tv-news"));
        assert_eq!(one::<String>(&s, "SELECT url FROM sites"), "https://example.tv/news");
        let (a, b) =
            tokio::join!(add_site(&s, "https://example.tv/news-", "streamlink"), add_site(&s, "https://example.tv/news-", "streamlink"));
        assert_eq!(
            (a.json()["login"].clone(), b.json()["login"].clone()),
            (json!("web:example.tv-news-2"), json!("web:example.tv-news-2"))
        );
        let (a, b) =
            tokio::join!(add_site(&s, "https://example.tv/news?", "streamlink"), add_site(&s, "https://example.tv/News", "streamlink"));
        let mut keys = [a.json()["login"].as_str().unwrap().to_string(), b.json()["login"].as_str().unwrap().to_string()];
        keys.sort();
        assert_eq!(keys, ["web:example.tv-news-3", "web:example.tv-news-4"]);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 4);
    }

    #[tokio::test]
    async fn probes_an_address_before_it_is_added() {
        let s = crate::test_state();
        offline_site(&s);
        add_site(&s, "https://example.tv/news", "streamlink").await;
        // the probe says what both tools found, and which channel the address already is
        let probed = probe(&s, "https://EXAMPLE.tv/news").await.json();
        assert_eq!(
            probed,
            json!({ "streamlink": true, "ytdlp": true, "live": false, "finished": false, "name": "example.tv/news", "title": null,
                "url": "https://example.tv/news", "key": "web:example.tv-news" })
        );
        assert!(probe(&s, "https://example.tv/other").await.json().get("key").is_none());
        // a GET would run the tools for any page that links it, since only requests that change something are checked
        // for where they come from
        assert_eq!(
            call(&s, "GET", "/sites/probe?url=https%3A%2F%2Fexample.tv%2F", None, None).await.status,
            StatusCode::METHOD_NOT_ALLOWED
        );
        for (url, refused) in [
            ("example.tv", "Enter an address that starts with http:// or https://"),
            ("http://169.254.169.254/latest", crate::METADATA_REFUSED),
            ("https://user:pass@example.tv/", "An address can't contain a user name or password"),
        ] {
            let answer = probe(&s, url).await;
            assert_eq!((answer.status, answer.body.as_str()), (StatusCode::BAD_REQUEST, refused));
            assert_eq!(add_site(&s, url, "streamlink").await.body, refused);
        }
        assert_eq!(add_site(&s, "https://example.tv/x", "ffmpeg").await.body, "Tool must be 'streamlink' or 'yt-dlp'");
        let unknown = add(&s, "web:nothing", "best", "always").await;
        assert_eq!((unknown.status, unknown.body.as_str()), (StatusCode::NOT_FOUND, "Site 'nothing' not found"));
    }

    #[tokio::test]
    async fn a_removed_channel_takes_its_site_its_last_answer_and_its_streams_parts_along() {
        let s = crate::test_state();
        offline_site(&s);
        add_site(&s, "https://example.tv/news", "streamlink").await;
        assert!(s.sites.answers.lock().unwrap().contains_key("web:example.tv-news"));
        s.sites.streams.lock().unwrap().insert("web:example.tv-news".into(), Default::default());
        assert_eq!(call(&s, "DELETE", "/channels/web:example.tv-news", None, None).await.status, StatusCode::ACCEPTED);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 0);
        assert!(!s.sites.answers.lock().unwrap().contains_key("web:example.tv-news"));
        assert!(s.sites.streams.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_sites_channel_and_recordings_carry_its_address() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:example.tv', 'https://example.tv/?token=S3cret', 'streamlink', 'streamlink', '');
             INSERT INTO schedules(login, display_name, kind, quality) VALUES ('web:example.tv', 'example.tv', 'always', 'best'), ('vexa', 'Vexa', 'always', 'best');
             INSERT INTO history(id, login, started_at, status) VALUES (1, 'web:example.tv', 0, 'done'), (2, 'vexa', 0, 'done');",
        );
        let url = |rows: Value| rows.as_array().unwrap().iter().map(|r| r.get("url").cloned()).collect::<Vec<_>>();
        let site = json!("https://example.tv/"); // the token stays on the server
        assert_eq!(url(call(&s, "GET", "/channels", None, None).await.json()), [None, Some(site.clone())]);
        assert_eq!(url(call(&s, "GET", "/history", None, None).await.json()), [None, Some(site.clone())]); // newest first
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["url"], site);
    }

    async fn probe(s: &crate::St, url: &str) -> Answer {
        call(s, "POST", "/sites/probe", Some(json!({ "url": url })), None).await
    }

    #[tokio::test]
    async fn refuses_an_address_another_platform_claims() {
        let s = crate::test_state();
        offline_site(&s);
        for (url, platform) in [
            ("https://www.twitch.tv/vexa", "Twitch"),
            ("https://www.youtube.com/@LofiGirl", "YouTube"),
            ("https://youtu.be/jfKfPfyJRdk", "YouTube"),
            ("https://kick.com/xqc", "Kick"),
            ("https://www.youtube.com/playlist?list=PL1", "YouTube"), // no channel link, but the platform's
        ] {
            let refused = format!("This address is a {platform} channel: add it as one");
            let probed = probe(&s, url).await;
            assert_eq!((probed.status, probed.body.as_str()), (StatusCode::BAD_REQUEST, refused.as_str()), "{url}");
            assert_eq!(add_site(&s, url, "streamlink").await.body, refused, "{url}");
        }
        assert!(s.sites.ran.lock().unwrap().is_empty(), "no tool was asked");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 0);
        // only the host counts
        for url in ["https://nottwitch.tv/x", "https://example.com/twitch.tv/x"] {
            assert_eq!(probe(&s, url).await.status, StatusCode::OK, "{url}");
        }
    }

    #[tokio::test]
    async fn adding_a_site_asks_each_tool_once() {
        let s = crate::test_state();
        let live = r#"{"id": "Qx7", "channel": "Example News", "live_status": "is_live", "formats": [{"format_id": "hls"}]}"#;
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", live, "", true)]);
        let body = json!({ "channel": "https://example.tv/news", "quality": "best", "mode": "current", "tool": "yt-dlp" });
        let added = call(&s, "POST", "/channels", Some(body), None).await;
        assert_eq!(added.json(), json!({ "login": "web:example.tv-news", "display_name": "Example News" }));
        // "this stream" claimed the stream the probe found, and the check after adding went by that answer too
        assert_eq!(one::<String>(&s, "SELECT last_stream_id FROM schedules"), one::<String>(&s, "SELECT live_id FROM sites"));
        let ran = |s: &crate::St| std::mem::take(&mut *s.sites.ran.lock().unwrap());
        assert_eq!(ran(&s), ["streamlink", "yt-dlp"]);
        // streamlink's probe only says it has a plugin for the address: whether it is live is asked once it is the judge
        let s = crate::test_state();
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", "", &fixture("ytdlp-unsupported.txt"), false)]);
        assert_eq!(add_site(&s, "https://example.tv/news", "streamlink").await.status, StatusCode::OK);
        assert_eq!(ran(&s), ["streamlink", "yt-dlp", "streamlink"]);
    }

    #[tokio::test]
    async fn a_schedule_added_by_hand_clears_a_wrong_over_verdict() {
        let s = crate::test_state();
        let live = r#"{"id": "Qx7", "channel": "Example News", "live_status": "is_live", "formats": [{"format_id": "hls"}]}"#;
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", live, "", true)]);
        let body = json!({ "channel": "https://example.tv/news", "quality": "best", "mode": "always", "tool": "yt-dlp" });
        assert_eq!(call(&s, "POST", "/channels", Some(body.clone()), None).await.status, StatusCode::OK);
        crate::seed(&s, "UPDATE sites SET live_over = 1, live_real_time = 1; DELETE FROM schedules");
        s.sites.streams.lock().unwrap().insert("web:example.tv-news".into(), Default::default());
        assert_eq!(call(&s, "POST", "/channels", Some(body), None).await.status, StatusCode::OK);
        assert_eq!(one::<i64>(&s, "SELECT live_over + live_real_time FROM sites"), 0);
        assert!(s.sites.streams.lock().unwrap().is_empty());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
    }

    #[tokio::test]
    async fn a_site_without_a_schedule_is_added_again_with_the_tool_asked_for() {
        let s = crate::test_state();
        offline_site(&s);
        let tool = || one::<String>(&s, "SELECT tool FROM sites");
        add_site(&s, "https://example.tv/news", "streamlink").await;
        // its schedules ended: the probe names no channel any more, so the dialog offers the tools again
        seed(&s, "DELETE FROM schedules");
        assert!(probe(&s, "https://example.tv/news").await.json().get("key").is_none());
        assert_eq!(add_site(&s, "https://example.tv/news", "yt-dlp").await.json()["login"], json!("web:example.tv-news"));
        assert_eq!((tool().as_str(), one::<i64>(&s, "SELECT COUNT(*) FROM sites")), ("yt-dlp", 1));
        // not with one that can't record it
        with_tools(&s, &[("yt-dlp", "", "ERROR: x: the channel is not currently live", false)]);
        assert_eq!(add_site(&s, "https://example.tv/news", "streamlink").await.body, "Streamlink can't record this address");
        assert_eq!(tool(), "yt-dlp");
    }

    #[tokio::test]
    async fn looking_at_a_sites_page_runs_no_tool() {
        let s = crate::test_state();
        offline_site(&s);
        add_site(&s, "https://example.tv/news", "streamlink").await;
        s.sites.ran.lock().unwrap().clear();
        let live = async || call(&s, "GET", "/live?channel=web:example.tv-news", None, None).await.json();
        let answer = live().await;
        assert_eq!((&answer["live"], &answer["user"]["display_name"]), (&json!(false), &json!("example.tv/news")));
        s.sites.answers.lock().unwrap().clear();
        assert_eq!((&live().await["live"], &live().await["stream"]), (&Value::Null, &Value::Null), "not known");
        assert!(s.sites.ran.lock().unwrap().is_empty());
        assert_eq!(call(&s, "GET", "/live?channel=web:nothing", None, None).await.body, "Site 'nothing' not found");
    }

    #[tokio::test]
    async fn an_add_that_fails_leaves_no_site_behind() {
        let s = crate::test_state();
        offline_site(&s);
        let this_stream = json!({ "channel": "https://example.tv/news", "quality": "best", "mode": "current", "tool": "streamlink" });
        let refused = call(&s, "POST", "/channels", Some(this_stream.clone()), None).await;
        assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 0);
        // a site that has a schedule already stays
        assert_eq!(add_site(&s, "https://example.tv/news", "streamlink").await.status, StatusCode::OK);
        assert_eq!(call(&s, "POST", "/channels", Some(this_stream), None).await.status, StatusCode::CONFLICT);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 1);
    }

    #[tokio::test]
    async fn refuses_a_finished_video_and_an_unsupported_address() {
        let s = crate::test_state();
        with_tools(&s, &[("yt-dlp", &fixture("ytdlp-finished.json"), "", true)]);
        assert_eq!(
            add_site(&s, "https://example.tv/watch?v=1", "yt-dlp").await.body,
            "Tapedeck records live streams from other sites, not finished videos"
        );
        with_tools(&s, &[("streamlink", "", "", false), ("yt-dlp", "", &fixture("ytdlp-unsupported.txt"), false)]);
        assert_eq!(add_site(&s, "https://example.tv/", "streamlink").await.body, "Neither Streamlink nor yt-dlp can record this address");
        with_tools(&s, &[("streamlink", "", "", true), ("yt-dlp", "", &fixture("ytdlp-unsupported.txt"), false)]);
        assert_eq!(add_site(&s, "https://example.tv/", "yt-dlp").await.body, "yt-dlp can't record this address");
        with_tools(&s, &[("yt-dlp", "", &fixture("ytdlp-offline.txt"), false)]);
        assert_eq!(add_site(&s, "https://example.tv/", "streamlink").await.body, "Streamlink can't record this address");
        // a quality no site offers is refused before anything runs
        let body = json!({ "channel": "https://example.tv/", "quality": "audio_only", "mode": "always", "tool": "streamlink" });
        assert_eq!(call(&s, "POST", "/channels", Some(body), None).await.body, "Unknown quality");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sites"), 0);
    }

    #[tokio::test]
    async fn searches_every_platform_or_only_one() {
        let s = platforms().await;
        // a name: Twitch's channels, then Kick's
        let logins: Vec<String> =
            search(&s, "xqc").await.as_array().unwrap().iter().map(|c| c["broadcaster_login"].as_str().unwrap().into()).collect();
        assert_eq!((logins[0].as_str(), logins.contains(&"kick:xqc".to_string())), ("vexaplays", true));
        // … or only one platform's
        let on = async |platform: &str| -> Vec<String> {
            let found = search(&s, &format!("xqc&platform={platform}")).await;
            found.as_array().unwrap().iter().map(|c| c["broadcaster_login"].as_str().unwrap().into()).collect()
        };
        assert!(on("kick").await.iter().all(|l| l.starts_with("kick:")) && on("kick").await.contains(&"kick:xqc".to_string()));
        assert!(on("Twitch").await.iter().all(|l| !l.contains(':')) && on("twitch").await.contains(&"vexaplays".to_string()));
        assert!(on("youtube").await.is_empty());
        // a handle with no channel is nothing found, on YouTube alone or in the whole search
        assert_eq!(search(&s, "%40nobody&platform=youtube").await, json!([]));
        assert_eq!(search(&s, "%40nobody").await, json!([]));
        let added = add(&s, "@nobody", "best", "always").await;
        assert_eq!((added.status, added.body.as_str()), (StatusCode::NOT_FOUND, "No YouTube channel at https://www.youtube.com/@nobody"));
        assert_eq!(call(&s, "GET", "/search/channels?q=xqc&platform=myspace", None, None).await.status, StatusCode::NOT_FOUND);
        // a link to a stream that has ended says so: the Record dialog offers its download
        let past = search(&s, "https%3A%2F%2Fyoutu.be%2FqL0wnGz_-wg").await;
        assert_eq!((&past[0]["past"], &past[0]["video_id"]), (&json!(true), &json!(null)));
        assert_eq!(search(&s, "https%3A%2F%2Fyoutu.be%2FrFZHOHl-L8A").await[0]["past"], json!(false));
        let link = search(&s, "https%3A%2F%2Fkick.com%2Fxqc").await;
        assert_eq!(
            (&link[0]["broadcaster_login"], &link[0]["is_live"], &link[0]["display_name"]),
            (&json!("kick:xqc"), &json!(true), &json!("xQc"))
        );
    }

    #[tokio::test]
    async fn schedules_kick_channels() {
        let s = platforms().await;
        assert_eq!(add(&s, "https://kick.com/xQc", "720p", "current").await.json(), json!({ "login": "kick:xqc", "display_name": "xQc" }));
        // live while added: its capture started (and failed, with nothing to record here)
        assert!(one::<String>(&s, "SELECT error FROM history WHERE login = 'kick:xqc'").starts_with("Failed to start streamlink"));
        assert_eq!(add(&s, "kick:gone", "720p", "always").await.body, "Kick channel 'gone' not found");
        // Kick refuses: the link still names the channel, for every stream
        assert_eq!(add(&s, "kick:blocked", "720p", "always").await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn connects_a_twitch_account_with_a_device_code() {
        let unset = call(&crate::test_state(), "POST", "/twitch/device", None, None).await;
        assert_eq!((unset.status, unset.body.as_str()), (StatusCode::BAD_REQUEST, crate::twitch::NOT_SET_UP));
        let s = platforms().await;
        assert_eq!(call(&s, "POST", "/twitch/device", None, None).await.json()["user_code"], "ABCD-EFGH");
        let poll = async |code: &str| call(&s, "POST", "/twitch/device/poll", Some(json!({ "device_code": code })), None).await.json();
        assert_eq!(poll("wait").await, json!({ "login": null }));
        assert_eq!(poll("approved").await, json!({ "login": "vexaplays" }));
        assert_eq!(call(&s, "GET", "/settings", None, None).await.json()["twitch_account"], "vexaplays");
        assert_eq!(call(&s, "GET", "/twitch/follows", None, None).await.json()[0]["broadcaster_login"], "mossbeard");
        assert_eq!(call(&s, "DELETE", "/twitch/account", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(call(&s, "GET", "/settings", None, None).await.json()["twitch_account"].is_null());
        assert_eq!(call(&s, "GET", "/twitch/follows", None, None).await.status, StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn stops_recordings_and_pauses_or_removes_their_schedules() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality, last_stream_id, skip_stream_id) VALUES
                ('vexa', 'current', 'best', 's1', NULL), ('vexa', 'always', 'best', NULL, NULL), ('vexa', 'next', 'best', NULL, 's1'),
                ('moss', 'always', 'best', NULL, NULL), ('kai', 'current', 'best', 's3', NULL), ('kai', 'always', 'best', NULL, NULL)",
        );
        let kinds = |login: &str| -> Vec<(String, Option<String>)> {
            let db = s.db.lock().unwrap();
            let mut st = db.prepare("SELECT kind, skip_stream_id FROM schedules WHERE login = ?1 ORDER BY kind").unwrap();
            st.query_map([login], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        let mut killed = running(&s, "vexa", "s1", 1);
        assert_eq!(call(&s, "POST", "/channels/vexa/stop", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(killed.try_recv().is_ok());
        let paused = |kind: &str| (kind.to_string(), Some("s1".to_string()));
        assert_eq!(kinds("vexa"), [paused("always"), paused("next")]); // "next" waits for a later stream
        let channels = call(&s, "GET", "/channels", None, None).await.json();
        assert!(channels.as_array().unwrap().iter().any(|c| c["login"] == "vexa" && c["paused"] == true));

        let _killed = running(&s, "moss", "s2", 2);
        assert_eq!(call(&s, "POST", "/channels/moss/stop?remove=true", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(kinds("moss").is_empty());

        assert_eq!(call(&s, "DELETE", "/channels/kai/sometimes", None, None).await.status, StatusCode::BAD_REQUEST);
        let mut killed = running(&s, "kai", "s3", 3);
        assert_eq!(call(&s, "DELETE", "/channels/kai/current", None, None).await.status, StatusCode::NO_CONTENT);
        assert!(killed.try_recv().is_err()); // "always" still wants it
        call(&s, "DELETE", "/channels/kai/always", None, None).await;
        assert!(killed.try_recv().is_ok());

        // paused for a word in its title, nothing captures: Stop still pauses the schedule, so the recording is saved
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('lumi', 'always', 'best');
             INSERT INTO history(id, login, stream_id, started_at, status, paused_for) VALUES (4, 'lumi', 's4', 100, 'recording', 'VOD');",
        );
        let channels = call(&s, "GET", "/channels", None, None).await.json();
        assert!(channels.as_array().unwrap().iter().any(|c| c["login"] == "lumi" && c["recording"] == true), "not up next");
        assert_eq!(call(&s, "POST", "/channels/lumi/stop", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(kinds("lumi"), [("always".to_string(), Some("s4".to_string()))]);
    }

    #[tokio::test]
    async fn stops_the_right_one_of_two_videos_of_a_youtube_channel() {
        use crate::recorder::tests::capturing_as;
        const KEY: &str = "yt:UCSJ4gkVC6NrvII8umztf0Ow";
        let s = crate::test_state();
        // every stream records the 24/7 one, "this stream" another video beside it
        let schedules = format!(
            "INSERT OR REPLACE INTO schedules(login, kind, quality, last_stream_id)
             VALUES ('{KEY}', 'always', 'best', 'allday'), ('{KEY}', 'current', 'best', 'special')"
        );
        seed(&s, &schedules);
        let (mut all_day, mut special) = (capturing_as(&s, KEY, 1, "allday", 100), capturing_as(&s, KEY, 2, "special", 200));
        assert_eq!(call(&s, "DELETE", &format!("/channels/{KEY}/always"), None, None).await.status, StatusCode::NO_CONTENT);
        assert!(all_day.try_recv().is_ok() && special.try_recv().is_err());
        // Stop ends both, and neither starts again at the next poll
        seed(&s, &schedules);
        let mut all_day = capturing_as(&s, KEY, 1, "allday", 100);
        assert_eq!(call(&s, "POST", &format!("/channels/{KEY}/stop"), None, None).await.status, StatusCode::NO_CONTENT);
        assert!(all_day.try_recv().is_ok() && special.try_recv().is_ok());
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(kind || ':' || skip_stream_id) FROM schedules"), "always:allday");
    }

    #[tokio::test]
    async fn says_when_there_is_nothing_to_stop() {
        let s = crate::test_state();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('moss', 'always', 'best')");
        let mut killed = running(&s, "vexa", "s1", 1);
        let stop = async |channel: &str| {
            let answer = call(&s, "POST", &format!("/channels/{channel}/stop"), None, None).await;
            (answer.status, answer.body)
        };
        // a typo mustn't pass for a recording that was stopped
        assert_eq!(stop("vexxa").await, (StatusCode::NOT_FOUND, "Nothing is scheduled or recorded for 'vexxa'".into()));
        assert!(killed.try_recv().is_err());
        // the name as the UI shows it
        assert_eq!(stop("VEXA").await.0, StatusCode::NO_CONTENT);
        assert!(killed.try_recv().is_ok());
        assert_eq!(stop("moss").await.0, StatusCode::NO_CONTENT); // scheduled, with nothing to stop right now
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_waits_for_a_poll_that_is_starting_a_capture() {
        let s = crate::test_state();
        for (method, path) in [("POST", "/channels/vexa/stop?remove=true"), ("DELETE", "/channels/vexa/always")] {
            seed(&s, "INSERT OR REPLACE INTO schedules(login, kind, quality) VALUES ('vexa', 'always', 'best')");
            let (asked, mut killed) = {
                // the poll has claimed the stream and is about to start its capture
                let _deciding = s.deciding.lock().unwrap();
                let state = s.clone();
                let asked = tokio::spawn(async move { call(&state, method, path, None, None).await.status });
                std::thread::sleep(std::time::Duration::from_millis(200));
                (asked, running(&s, "vexa", "s1", 1))
            };
            assert_eq!(asked.await.unwrap(), StatusCode::NO_CONTENT);
            assert!(killed.try_recv().is_ok(), "{path} left the capture running");
        }
    }

    #[tokio::test]
    async fn lists_planned_usual_and_announced_days() {
        let s = crate::test_state();
        let announced = jiff::civil::date(2026, 11, 10)
            .at(12, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .unwrap()
            .timestamp()
            .as_second();
        let now = crate::now();
        // the same time of the same weekday, also where the clock changed since
        let ago = |weeks: i64| crate::local(now).checked_sub(jiff::Span::new().weeks(weeks)).unwrap().timestamp().as_second();
        seed(
            &s,
            &format!(
                "INSERT INTO announced(login, start_at, title) VALUES ('vexa', {announced}, 'Tuesday'), ('moss', {}, 'Soon');
                 INSERT INTO history(login, started_at, status) VALUES ('vexa', {}, 'done'), ('vexa', {}, 'done'), ('vexa', {}, 'done');",
                now + 3600,
                ago(1),
                ago(2),
                ago(3)
            ),
        );
        let days = async |to: &str| {
            let plan = json!({ "weekly": { "weekdays": [6], "every": 1, "start": "2026-11-07" }, "announced": true });
            let body = json!({ "plan": plan, "from": "2026-11-01", "to": to, "login": "vexa" });
            call(&s, "POST", "/plan/days", Some(body), None).await
        };
        assert_eq!(days("2027-02-01").await.body, "At most 62 days at once");
        assert_eq!(days("2026-11-14").await.json(), json!(["2026-11-07", "2026-11-10", "2026-11-14"]));
        assert_eq!(call(&s, "GET", "/usual", None, None).await.json()["vexa"]["weekdays"].as_array().map(Vec::len), Some(1));
        assert_eq!(call(&s, "GET", "/announced", None, None).await.json()["moss"][0]["title"], "Soon");
    }

    #[tokio::test]
    async fn a_channel_whose_service_isnt_installed_can_be_kept_and_removed_but_not_added() {
        let s = crate::test_state();
        crate::services::link("zw", "whisky");
        seed(
            &s,
            r#"INSERT INTO schedules(login, kind, quality) VALUES ('zw:one', 'always', 'best');
               INSERT INTO settings(key, value) VALUES ('retention_whisky', '{"keep_last": 1}'), ('rules_whisky', '{"min_minutes": 7}')"#,
        );
        for (method, path, body) in [
            ("POST", "/channels", Some(json!({ "channel": "zw:two", "quality": "1080p", "mode": "always" }))),
            ("GET", "/live?channel=zw:one", None),
        ] {
            let refused = call(&s, method, path, body, None).await;
            assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, "This service isn't installed"), "{path}");
        }
        // its service's defaults go on applying, and its own rules can be changed
        assert_eq!(call(&s, "GET", "/channels/zw:one/rules", None, None).await.json()["defaults"]["min_minutes"], json!(7));
        assert_eq!(crate::storage::policy(&s.db.lock().unwrap(), "zw:one").unwrap().keep_last, Some(1));
        let own = call(&s, "PUT", "/channels/zw:one/rules", Some(json!({ "min_minutes": 9 })), None).await;
        assert_eq!((own.status, own.json()["min_minutes"].clone()), (StatusCode::OK, json!(9)));
        assert!(call(&s, "DELETE", "/channels/zw:one", None, None).await.status.is_success());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 0);
    }

    #[tokio::test]
    async fn keeps_retention_rules_per_channel() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(login, started_at, status, file) VALUES ('vexa', 10, 'done', 'a.mp4'), ('vexa', 20, 'done', 'b.mp4')",
        );
        let put = async |policy: Value| call(&s, "PUT", "/channels/vexa/retention", Some(policy), None).await;
        assert_eq!(put(json!({ "keep_last": -1 })).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(put(json!({ "keep_last": 1 })).await.json()["expired_now"], 1);
        assert_eq!(call(&s, "GET", "/channels/vexa/retention", None, None).await.json()["keep_last"], 1);
        put(json!({})).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM retention"), 0);
    }

    #[tokio::test]
    async fn lists_what_cleanup_lets_go_tonight_and_why() {
        let s = crate::test_state();
        let dir = test_dir("cleanup-preview");
        // thirty days old at midnight, but not yet
        let tonight = crate::storage::start_of_day(1) - 30 * 86400 - 1;
        for (id, login, started_at) in
            [(1, "vexa", 10), (2, "vexa", 20), (3, "vexa", 30), (4, "kick:moss", tonight), (5, "kick:moss", tonight + 3600)]
        {
            let file = dir.join(format!("{id}.mp4"));
            std::fs::write(&file, "video").unwrap();
            saved(&s, id, login, started_at, &file);
        }
        // one whose file is gone stays where it is, as its disk may only be away: it goes once that is back
        saved(&s, 6, "vexa", 5, &dir.join("away.mp4"));
        seed(
            &s,
            "INSERT INTO retention(login, keep_last) VALUES ('vexa', 1); INSERT INTO retention(login, keep_days) VALUES ('kick:moss', 30)",
        );
        let list = async || call(&s, "GET", "/cleanup", None, None).await;
        let found = list().await;
        assert_eq!(ids(&found), [6, 1, 2, 4]); // the oldest first
        let why = |at: usize| (found.json()[at]["why"].clone(), found.json()[at]["limit"].clone(), found.json()[at]["away"].clone());
        assert_eq!(why(0), (json!("keep_last"), json!(1), json!(true)));
        assert_eq!((why(1).2, why(3)), (json!(false), (json!("keep_days"), json!(30), json!(false))));
        // the counts beside the rules go by the tables alone, so that a disk that hangs doesn't hold up the page
        let count = async |path: &str| call(&s, "GET", path, None, None).await.json()["expired_now"].clone();
        assert_eq!((count("/channels/vexa/retention").await, count("/services/kick/retention").await), (json!(3), json!(1)));

        call(&s, "PUT", "/history/2/star", Some(json!({ "starred": true })), None).await;
        assert_eq!(ids(&list().await), [6, 1, 4]);
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn sets_a_channel_picture() {
        let s = crate::test_state();
        let dir = test_dir("avatar");
        crate::test_video(2, &dir, &["v.mp4"]);
        saved(&s, 1, "kick:room", 0, &dir.join("v.mp4"));
        assert_eq!(call(&s, "POST", "/history/1/avatar", Some(json!({ "at": 1 })), None).await.status, StatusCode::NO_CONTENT);
        let picture = call(&s, "GET", "/history/1", None, None).await.json()["profile_image_url"].as_str().unwrap().to_string();
        assert!(picture.starts_with("/api/channels/kick:room/avatar?v="), "{picture}");
        let served = call(&s, "GET", "/channels/kick:room/avatar", None, None).await;
        assert_eq!((served.status, served.header(header::CONTENT_TYPE)), (StatusCode::OK, "image/jpeg"));
        // an uploaded image (here the picture itself), and something that isn't one
        let upload = |body: Vec<u8>| {
            let req = Request::builder().method("PUT").uri("/api/channels/vexa/avatar").body(Body::from(body)).unwrap();
            super::guarded(&s).with_state(s.clone()).oneshot(req)
        };
        let jpg = std::fs::read(super::avatar_path(&s, "kick:room").ok().unwrap()).unwrap();
        assert_eq!(upload(jpg).await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(upload(b"not an image".to_vec()).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(call(&s, "DELETE", "/channels/kick:room/avatar", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "GET", "/history/1", None, None).await.json()["profile_image_url"], Value::Null);
    }

    #[tokio::test]
    async fn refuses_picture_paths_that_arent_channels() {
        let s = crate::test_state();
        for login in ["..%2F..%2Fetc%2Fpasswd", "%2Fhome%2Fuser%2Fpic", "Vexa"] {
            for method in ["GET", "PUT", "DELETE"] {
                let res = call(&s, method, &format!("/channels/{login}/avatar"), None, None).await;
                assert_eq!(res.status, StatusCode::BAD_REQUEST, "{method} {login}");
            }
        }
    }

    #[tokio::test]
    async fn keeps_defaults_per_service() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO history(login, started_at, status, file) VALUES ('vexa', 10, 'done', 'a.mp4'), ('vexa', 20, 'done', 'b.mp4')",
        );
        let rules = json!({ "min_minutes": 30, "chat": false, "games": ["Chess"] });
        let saved = call(&s, "PUT", "/services/twitch/rules", Some(rules), None).await.json();
        assert_eq!((&saved["min_minutes"], &saved["games"]), (&json!(30), &json!([])));
        assert_eq!(call(&s, "GET", "/services/vimeo/rules", None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "GET", "/services/kick/rules", None, None).await.status, StatusCode::OK);
        call(&s, "PUT", "/channels/vexa/rules", Some(json!({ "min_minutes": 5 })), None).await;
        let channel = call(&s, "GET", "/channels/vexa/rules", None, None).await.json();
        assert_eq!((&channel["min_minutes"], &channel["chat"], &channel["defaults"]["chat"]), (&json!(5), &Value::Null, &json!(false)));
        // YouTube's defaults are its own
        assert_eq!(call(&s, "GET", "/channels/yt:UCx/rules", None, None).await.json()["defaults"]["min_minutes"], Value::Null);
        // tonight's count is over all of the service's channels
        seed(
            &s,
            "INSERT INTO history(login, started_at, status, file) VALUES ('moss', 10, 'done', 'c.mp4'), ('moss', 20, 'done', 'd.mp4'),
                ('kick:moss', 10, 'done', 'e.mp4'), ('kick:moss', 20, 'done', 'f.mp4')",
        );
        let defaults = call(&s, "PUT", "/services/twitch/retention", Some(json!({ "keep_last": 1 })), None).await.json();
        assert_eq!((&defaults["keep_last"], &defaults["expired_now"]), (&json!(1), &json!(2)));
        let retention = call(&s, "GET", "/channels/vexa/retention", None, None).await.json();
        assert_eq!(
            (&retention["keep_last"], &retention["defaults"]["keep_last"], &retention["expired_now"]),
            (&Value::Null, &json!(1), &json!(1))
        );
        assert_eq!(
            call(&s, "PUT", "/services/twitch/retention", Some(json!({ "keep_days": 0 })), None).await.status,
            StatusCode::BAD_REQUEST
        );
        // a channel's 0 turns off what its service sets; a service's own values stay above 0
        let off = call(&s, "PUT", "/channels/vexa/retention", Some(json!({ "keep_last": 0 })), None).await.json();
        assert_eq!((&off["keep_last"], &off["expired_now"]), (&json!(0), &json!(0)));
        let rules = json!({ "min_minutes": 0, "no_exclude": true });
        assert_eq!(call(&s, "PUT", "/channels/vexa/rules", Some(rules), None).await.status, StatusCode::OK);
        assert_eq!(
            call(&s, "PUT", "/services/twitch/rules", Some(json!({ "min_minutes": 0 })), None).await.status,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn takes_a_priority_of_low_normal_or_high() {
        let s = crate::test_state();
        for path in ["/channels/vexa/rules", "/services/twitch/rules"] {
            for refused in [2, -2] {
                let answer = call(&s, "PUT", path, Some(json!({ "priority": refused })), None).await;
                assert_eq!((answer.status, answer.body.as_str()), (StatusCode::BAD_REQUEST, "The priority is -1, 0 or 1"));
            }
            assert_eq!(call(&s, "PUT", path, Some(json!({ "priority": -1 })), None).await.json()["priority"], json!(-1));
        }
    }

    #[tokio::test]
    async fn stop_saves_a_held_recording_with_its_tail() {
        let s = platforms().await;
        s.set_setting("max_recordings", "1").unwrap();
        // held back by the limit since its part ended at 200; its stream was last seen at 500
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('vexaplays', 'always', 'best');
             INSERT INTO history(id, login, stream_id, file, started_at, status, limited_at) VALUES (1, 'vexaplays', 's1', 'missing', 100, 'recording', 200);
             INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (1, 1, 'missing/p1', 100, 200);
             INSERT INTO stream_events(history_id, at) VALUES (1, 150), (1, 500);",
        );
        assert_eq!(call(&s, "POST", "/channels/vexaplays/stop", None, None).await.status, StatusCode::NO_CONTENT);
        crate::recorder::tick(&s, None).await.unwrap();
        assert_eq!(one::<String>(&s, "SELECT from_at || '-' || to_at || ':' || cause FROM gaps"), "200-500:limit");
        crate::until(|| one::<String>(&s, "SELECT status FROM history") == "failed").await;
        assert_eq!(one::<i64>(&s, "SELECT ended_at FROM history"), 500);
    }
}
