use crate::{
    Platform, St, ai, auth, backup, capture, channels, cut, db, display_name, finalize, jobs, kick, library, naming, notify, plan::Plan,
    push, recorder, relayout, services, sites, storage, transcode, transcribe, twitch, youtube,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// When a `history` row's stream went live, an SQL expression; NULL where that can't be trusted: more than
/// 12 hours before the recording began (a stream that runs for days), or a service's that only tells when it was
/// first seen (`Platform::knows_start`).
macro_rules! stream_start {
    () => {
        "(CASE WHEN history.stream_started_at <= history.started_at AND history.started_at - history.stream_started_at < 43200
              AND (instr(history.login, ':') = 0 OR history.login LIKE 'yt:%' OR history.login LIKE 'kick:%')
              THEN history.stream_started_at END)"
    };
}

/// The channel's picture, an SQL expression for the login column `$login`: one set by hand (`/avatar`,
/// versioned so browsers fetch a new one), else the one the platform reported.
macro_rules! picture {
    ($login:literal) => {
        concat!(
            "COALESCE((SELECT '/api/channels/' || login || '/avatar?v=' || updated_at FROM avatars WHERE login = ",
            $login,
            "), (SELECT url FROM channel_pictures WHERE login = ",
            $login,
            "))"
        )
    };
}

mod extensions;
mod recordings;
pub mod schedules;
mod settings;
mod shares;
mod stats;
pub mod system;
pub mod vods;

use extensions::*;
pub use recordings::gaps_of;
use recordings::*;
use schedules::*;
use settings::*;
use shares::*;
use stats::*;
use system::*;
use vods::*;

/// The recordings that aren't saved yet, which `history.bytes` only counts once they are: each one's channel, its
/// folder of parts and that folder's size.
async fn unsaved_bytes(s: &St) -> rusqlite::Result<Vec<(String, String, u64)>> {
    let rows: Vec<(String, String)> = {
        let db = s.db.lock().unwrap();
        let mut stmt = db.prepare(
            "SELECT login, file FROM history WHERE status IN ('recording', 'processing') AND deleted_at IS NULL AND bytes IS NULL AND file IS NOT NULL",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut out = Vec::new();
    for (login, file) in rows {
        let bytes = s.folder_size(std::path::Path::new(&file)).await;
        out.push((login, file, bytes));
    }
    Ok(out)
}

/// Twitch only serves these to logged-in viewers, so they need the personal OAuth token.
fn needs_oauth(quality: &str) -> bool {
    quality.starts_with("1440p")
}

/// The API under `/api`, behind the login guard: what the server runs and the tests call.
pub fn guarded(s: &St) -> Router<St> {
    Router::new().nest("/api", router().layer(axum::middleware::from_fn_with_state(s.clone(), auth::guard)))
}

fn router() -> Router<St> {
    Router::new()
        // not the UI's page for an address that doesn't exist
        .fallback(async || StatusCode::NOT_FOUND)
        .route("/settings", get(get_settings).put(put_settings))
        .route("/settings/export", post(export_settings))
        // a list of a few thousand channels is larger than the 2 MB a body may have elsewhere
        .route("/settings/import", post(import_settings).layer(axum::extract::DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/folders", get(list_folders))
        .route("/live", get(live))
        .route("/channels", get(list_schedules).post(add_channel))
        .route("/plan/days", post(plan_days))
        .route("/naming/preview", post(naming_preview))
        .route("/channels/{login}", delete(remove_channel))
        .route("/unscheduled", get(list_unscheduled))
        .route("/channels/{login}/stop", post(stop_channel))
        .route("/channels/{login}/{kind}", delete(delete_schedule))
        .route("/recordings", get(list_recordings))
        .route("/history", get(list_history))
        .route("/categories", get(list_categories))
        .route("/history/{id}", get(history_detail).delete(delete_history))
        .route("/history/{id}/media", get(history_media))
        .route("/history/{id}/live.m3u8", get(live_playlist))
        .route("/history/{id}/play-link", post(create_play_link))
        .route("/shares", get(list_shares).post(create_share))
        .route("/shares/{id}", put(edit_share).delete(delete_share))
        .merge(play_routes())
        .route("/history/{id}/skip-fetch", post(skip_fetch))
        .route("/history/{id}/stop-converting", post(stop_converting))
        .route("/history/{id}/join", post(join_history))
        .route("/history/{id}/transcribe", post(transcribe_now))
        .route("/history/{id}/summarize", post(summarize_now))
        .route("/history/{id}/summary", delete(delete_summary))
        .route("/history/{id}/transcode", post(transcode_now))
        .route("/history/{id}/trim", post(trim_history))
        .route("/history/{id}/split", post(split_history))
        .route("/history/{id}/archive", post(archive_history))
        .route("/history/{id}/restore", post(restore_history))
        .route("/history/{id}/redownload", post(redownload))
        .route("/trash", get(trash_state).delete(empty_trash))
        .route("/cleanup", get(cleanup_preview))
        .route("/channels/{login}/retention", get(get_retention).put(put_retention))
        .route("/storage/settings", get(get_storage_settings).put(put_storage_settings))
        .route("/storage/relayout", get(relayout_preview).post(relayout_start))
        .route("/channels/{login}/rules", get(get_rules).put(put_rules))
        .route(
            "/channels/{login}/avatar",
            get(get_avatar).put(upload_avatar).delete(delete_avatar).layer(axum::extract::DefaultBodyLimit::max(auth::MAX_BODY)),
        )
        .route("/history/{id}/avatar", post(avatar_from_recording))
        .route("/services/{service}/rules", get(get_service_rules).put(put_service_rules))
        .route("/services/{service}/retention", get(get_service_retention).put(put_service_retention))
        .route("/usual", get(usual))
        .route("/announced", get(announced))
        .route("/twitch/device", post(device_start))
        .route("/twitch/device/poll", post(device_poll))
        .route("/twitch/account", delete(disconnect_twitch))
        .route("/twitch/follows", get(follows))
        .route("/kick/follows", get(kick_follows))
        .route("/youtube/cookies", put(put_cookies).delete(delete_cookies))
        .route("/notify/targets", get(get_notify).put(put_notify))
        .route("/notify/test", post(test_notify))
        .route("/push/key", get(push_key))
        .route("/push/subscription", put(put_subscription).delete(delete_subscription))
        .route("/push/state", post(push_state))
        .route("/push/test", post(test_push))
        .route("/history/{id}/chat", get(chat_replay))
        .route("/history/{id}/chat/search", get(chat_find))
        .route("/history/{id}/chat/badges", get(chat_badges))
        .route("/history/{id}/clips", get(list_clips).post(make_clip))
        .route("/history/{id}/star", put(star))
        .route("/history/{id}/stars", delete(unstar_all))
        .route("/history/{id}/progress", put(save_progress))
        .route("/history/{id}/watched", put(mark_watched))
        .route("/continue", get(continue_watching))
        .route("/now/layout", get(now_layout).put(save_now_layout))
        .route("/appearance", get(appearance).put(change_appearance).post(take_appearance))
        .route("/history/{id}/previews/{sheet}", get(preview_sheet))
        .route("/clips/{id}", delete(delete_clip).patch(rename_clip))
        .route("/clips/{id}/file", get(clip_file))
        .route("/history/{id}/bookmarks", get(list_bookmarks).post(add_bookmark))
        .route("/bookmarks/{id}", delete(delete_bookmark).patch(edit_bookmark))
        .route("/moments", get(list_moments))
        .route("/history/{id}/heatmap", get(chat_heatmap))
        .route("/history/{id}/transcript", get(transcript).delete(delete_transcript))
        .route("/history/{id}/subtitles.vtt", get(subtitles))
        .route("/search", get(search))
        .route("/search/chat", get(search_chat))
        .route("/search/moments", get(search_moments))
        .route("/vods", get(list_vods).post(download_vod))
        .route("/jobs", get(list_jobs))
        .route("/jobs/counts", get(job_counts))
        .route("/jobs/{id}", delete(delete_job))
        .route("/jobs/{id}/retry", post(retry_job))
        .route("/ai/settings", get(get_ai_settings).put(put_ai_settings))
        .route("/ai/models", get(ai_models))
        .route("/history/{id}/segments/{part}/{name}", get(segment))
        .route("/storage", get(storage))
        .route("/stats", get(stats))
        .route("/search/channels", get(search_channels))
        .route("/sites/probe", post(probe_site))
        .route("/history/{id}/thumbnail", get(history_thumbnail))
        .route("/events", get(events))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/auth/device", post(auth::device_code))
        .route("/auth/device/token", post(auth::device_token))
        .route("/auth/device/check", post(auth::device_check))
        .route("/auth/device/approve", post(auth::device_approve))
        .route("/auth/device/deny", post(auth::device_deny))
        .route("/security/devices", get(auth::devices))
        .route("/security/devices/{id}", delete(auth::remove_device))
        .route("/auth/oidc/start", get(auth::oidc_start))
        .route("/auth/oidc/callback", get(auth::oidc_callback))
        .route("/security/oidc", get(auth::get_oidc).put(auth::put_oidc))
        .route("/security/passwords", put(auth::set_passwords))
        // not under /auth/, which is open without a login
        .route("/security/sessions", delete(auth::sign_out_others))
        .route("/services", get(services_list))
        .route("/extensions", get(list_extensions).post(install_extension))
        .route("/extensions/available", post(available_extensions))
        .route("/extensions/catalogs", post(add_catalog).put(accept_key).delete(remove_catalog))
        .route("/extensions/reload", post(reload_extensions))
        .route("/extensions/{id}", delete(remove_extension))
        .route("/extensions/settings", put(put_extension_settings))
        .route("/system", get(system))
        .route("/system/tools/check", post(check_tools))
        .route("/system/tools/update", post(update_tool))
        .route("/logs", get(recent_logs))
        .route("/logs/download", get(download_logs))
        .route("/activity", get(list_activity))
}

fn play_routes() -> Router<St> {
    Router::new()
        .route("/play/{token}/info", get(play_info))
        .route("/play/{token}/media", get(play_media))
        .route("/play/{token}/subtitles.vtt", get(play_subtitles))
        .route("/play/{token}/live.m3u8", get(play_live))
        .route("/play/{token}/segments/{part}/{name}", get(play_segment))
        .route("/play/{token}/unlock", post(play_unlock))
        .route("/play/{token}/clips/{id}", get(play_clip))
        .route("/play/{token}/previews/{sheet}", get(play_preview))
        .route("/play/{token}/chat", get(play_chat))
        .route("/play/{token}/chat/search", get(play_chat_find))
        .route("/play/{token}/chat/badges", get(play_badges))
        .route("/play/{token}/heatmap", get(play_heatmap))
        .route("/play/{token}/transcript", get(play_transcript))
        .layer(axum::middleware::from_fn(open_to_other_origins))
}

/// A cast receiver (a TV) fetches play links from its own origin. The token is the only credential, so any origin may
/// read them, errors included; this layer is on these routes alone. It answers the preflight itself, which has no
/// route of its own to reach.
async fn open_to_other_origins(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let preflight = req.method() == axum::http::Method::OPTIONS;
    let mut res = if preflight { StatusCode::NO_CONTENT.into_response() } else { next.run(req).await };
    let h = res.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, header::HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, header::HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"));
    if preflight {
        h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, header::HeaderValue::from_static("GET, HEAD"));
        h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, header::HeaderValue::from_static("Range"));
    }
    res
}

/// A status code and a message the UI shows as is.
pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

impl From<(StatusCode, String)> for ApiError {
    fn from((code, why): (StatusCode, String)) -> Self {
        ApiError(code, why)
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

/// A task that panicked.
impl From<tokio::task::JoinError> for ApiError {
    fn from(e: tokio::task::JoinError) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

const NOT_INSTALLED: &str = "This service isn't installed";

impl From<services::LookupError> for ApiError {
    fn from(e: services::LookupError) -> Self {
        match e {
            services::LookupError::NotFound(what) => not_found(what),
            services::LookupError::Upstream(why) => upstream(why),
            services::LookupError::NotInstalled => bad(NOT_INSTALLED),
        }
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

fn not_found(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, msg.into())
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, msg.into())
}

fn upstream(msg: String) -> ApiError {
    ApiError(StatusCode::BAD_GATEWAY, msg)
}

/// The channel key an input names, and the YouTube video when it is a video link. YouTube handles and
/// links need YouTube to look them up, an added service's its program; Kick links name the channel; what isn't a key either is a Twitch login.
async fn channel_key(s: &St, input: &str) -> Result<(String, Option<String>), ApiError> {
    if let Some(input) = youtube::parse_input(input) {
        let (channel, video) = youtube::resolve(s, input).await.map_err(|e| match e {
            youtube::Error::NoChannel(_) => not_found(e.to_string()),
            e => upstream(e.to_string()),
        })?;
        return Ok((format!("{}{channel}", youtube::PREFIX), video));
    }
    // a typed key may be written as people write the name, and only its program knows how it is kept: without its answer the
    // channel could be added a second time. One on the list stays as it is.
    let listed = !db::schedules(&s.db.lock().unwrap(), Some(input.trim()))?.is_empty();
    if let Some(program) = services::extension::of_input(s, input).filter(|_| !listed) {
        let key = program.resolve(input).await.map_err(upstream)?;
        return Ok((key.ok_or_else(|| not_found(format!("This is no address of a {} channel", program.manifest.name)))?, None));
    }
    Ok((parse_channel(input).ok_or_else(|| bad("Invalid channel name or URL"))?, None))
}

/// Accepts a YouTube key (`yt:UC…`), another site's (`web:…`) or an added service's, installed or not, a Kick key or link, or a Twitch `name`, `twitch.tv/name` or full channel URL, which becomes the lowercase login.
fn parse_channel(input: &str) -> Option<String> {
    if youtube::is_key(input.trim()) || sites::is_key(input.trim()) || services::is_added_key(input.trim()) {
        return Some(input.trim().to_string());
    }
    if let Some(key) = kick::parse_input(input) {
        return Some(key);
    }
    let s = input.trim().to_ascii_lowercase();
    let s = match s.find("twitch.tv/") {
        Some(i) => &s[i + "twitch.tv/".len()..],
        None => &s,
    };
    let login = s.split(['/', '?', '#']).next()?;
    let valid = !login.is_empty() && login.len() <= 25 && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| login.to_string())
}

fn has_oauth_token(s: &St) -> bool {
    s.setting("oauth_token").is_some_and(|t| !t.is_empty())
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::parse_channel;
    use crate::youtube_fixture as fixture;

    #[test]
    fn parses_channel_input() {
        assert_eq!(parse_channel("shroud").as_deref(), Some("shroud"));
        assert_eq!(parse_channel(" yt:UCSJ4gkVC6NrvII8umztf0Ow").as_deref(), Some("yt:UCSJ4gkVC6NrvII8umztf0Ow")); // not lowercased
        assert_eq!(parse_channel("yt:nonsense"), None);
        assert_eq!(parse_channel("zx:some-one").as_deref(), Some("zx:some-one")); // its service isn't installed
        for typo in ["twitch:shroud", "youtube:foo", "zx:", "zx:a/b", "ZX:a"] {
            assert_eq!(parse_channel(typo), None, "{typo}");
        }
        assert_eq!(parse_channel("  Shroud ").as_deref(), Some("shroud"));
        assert_eq!(parse_channel("twitch.tv/some_one").as_deref(), Some("some_one"));
        assert_eq!(parse_channel("https://www.twitch.tv/Shroud/").as_deref(), Some("shroud"));
        assert_eq!(parse_channel("https://m.twitch.tv/shroud/videos?x=1").as_deref(), Some("shroud"));
        assert_eq!(parse_channel("https://twitch.tv/shroud?ref=x").as_deref(), Some("shroud"));
        assert_eq!(parse_channel(""), None);
        assert_eq!(parse_channel("https://twitch.tv/"), None);
        assert_eq!(parse_channel("bad name"), None);
        assert_eq!(parse_channel("https://example.com/shroud"), None);
        assert_eq!(parse_channel("https://kick.com/xQc").as_deref(), Some("kick:xqc"));
        assert_eq!(parse_channel("kick:some-one").as_deref(), Some("kick:some-one"));
        assert_eq!(parse_channel("web:example.tv-somebody").as_deref(), Some("web:example.tv-somebody"));
        assert_eq!(parse_channel("a".repeat(26).as_str()), None);
    }

    use axum::{
        Form, Json, Router,
        body::Body,
        extract::Query,
        http::{HeaderMap, Request, StatusCode, header},
        response::IntoResponse,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use tower::ServiceExt;

    pub(crate) struct Answer {
        pub(crate) status: StatusCode,
        pub(crate) headers: HeaderMap,
        pub(crate) body: String,
        /// The session cookie a login sets, as the browser sends it back.
        pub(crate) cookie: Option<String>,
    }

    impl Answer {
        pub(super) fn json(&self) -> Value {
            serde_json::from_str(&self.body).unwrap()
        }

        pub(super) fn header(&self, name: header::HeaderName) -> &str {
            self.headers[name].to_str().unwrap()
        }
    }

    /// One request through the router and login guard the server runs, as `cookie`'s session if any.
    pub(crate) async fn call(s: &crate::St, method: &str, path: &str, body: Option<Value>, cookie: Option<&str>) -> Answer {
        let mut req = Request::builder().method(method).uri(format!("/api{path}"));
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        send(s, req, body).await
    }

    /// `call` for a request with headers of its own.
    pub(super) async fn send(s: &crate::St, req: axum::http::request::Builder, body: Option<Value>) -> Answer {
        let req = match body {
            Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        };
        let res = super::guarded(s).with_state(s.clone()).oneshot(req.unwrap()).await.unwrap();
        let cookie = res.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()?.split(';').next().map(String::from));
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        Answer { status, headers, body: String::from_utf8_lossy(&bytes).into_owned(), cookie }
    }

    /// Saves the settings form, which the UI always sends whole, with these `fields` in it.
    pub(super) async fn save_settings(s: &crate::St, fields: Value) -> Answer {
        let mut form = json!({ "client_id": "", "client_secret": "", "oauth_token": "", "poll_interval_secs": 60,
            "download_path": crate::test_path("downloads") });
        form.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        call(s, "PUT", "/settings", Some(form), None).await
    }

    /// A state with both passwords set, and the cookies of an admin and a viewer.
    pub(super) async fn protected() -> (crate::St, String, String) {
        let s = crate::test_state();
        let set =
            call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "admin password", "viewer": "viewer password" })), None).await;
        let viewer = call(&s, "POST", "/auth/login", Some(json!({ "password": "viewer password" })), None).await;
        (s, set.cookie.unwrap(), viewer.cookie.unwrap())
    }

    pub(super) fn ids(answer: &Answer) -> Vec<i64> {
        answer.json().as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect()
    }

    /// The ids `GET path` lists, in its order.
    pub(super) async fn listed(s: &crate::St, path: &str) -> Vec<i64> {
        ids(&call(s, "GET", path, None, None).await)
    }

    /// A set of chat badges as Helix lists them, with one version.
    fn badge_set(set: &str, version: &str, title: &str) -> Value {
        json!({ "set_id": set, "versions": [{ "id": version, "image_url_1x": "https://img/1", "image_url_2x": "https://img/2",
            "image_url_4x": "https://img/4", "title": title, "description": title, "click_action": null, "click_url": null }] })
    }

    /// A state whose Twitch and YouTube are a mock server. On Twitch `vexaplays` is live as stream `s1`,
    /// `nobody` doesn't exist and device code `wait` isn't approved yet. On YouTube every handle leads to
    /// Lofi Girl, every channel's Live tab is Sky News', and videos are the `player` fixtures (live by default).
    pub(super) async fn platforms() -> crate::St {
        let user = |login: &str| {
            let name = if login == "vexaplays" { "VexaPlays" } else { login };
            json!({ "id": "41", "login": login, "display_name": name, "profile_image_url": "https://img/41.png" })
        };
        let app = Router::new()
            .route(
                "/twitch-id/oauth2/token",
                post(|Form(f): Form<HashMap<String, String>>| async move {
                    if f.get("device_code").is_some_and(|c| c == "wait") {
                        return (StatusCode::BAD_REQUEST, "authorization_pending").into_response();
                    }
                    Json(json!({ "access_token": "token", "refresh_token": "refresh", "expires_in": 14400 })).into_response()
                }),
            )
            .route("/twitch-id/oauth2/device", post(|| async { Json(json!({ "user_code": "ABCD-EFGH", "device_code": "wait" })) }))
            .route(
                "/helix/users",
                get(move |Query(q): Query<HashMap<String, String>>| async move {
                    // no login asked for: the connected account
                    let login = q.get("login").map_or("vexaplays", String::as_str);
                    Json(json!({ "data": if login == "nobody" { vec![] } else { vec![user(login)] } }))
                }),
            )
            .route(
                "/helix/streams",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let stream = json!({ "id": "s1", "user_id": "41", "user_login": "vexaplays", "user_name": "VexaPlays", "title": "Boss rush",
                        "game_name": "Elden Ring", "viewer_count": 120, "started_at": "2026-11-01T10:00:00Z" });
                    Json(json!({ "data": if q.get("user_login").is_some_and(|l| l == "vexaplays") { vec![stream] } else { vec![] } }))
                }),
            )
            .route(
                "/helix/chat/badges",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q["broadcaster_id"], "41");
                    Json(json!({ "data": [badge_set("subscriber", "12", "1-Year Subscriber")] }))
                }),
            )
            .route(
                "/helix/chat/badges/global",
                get(|| async { Json(json!({ "data": [badge_set("moderator", "1", "Moderator"), badge_set("subscriber", "12", "Subscriber")] })) }),
            )
            .route(
                "/helix/search/channels",
                get(|| async {
                    Json(json!({ "data": [{ "broadcaster_login": "vexaplays", "display_name": "VexaPlays", "is_live": true,
                        "thumbnail_url": "", "game_name": "Elden Ring", "title": "Boss rush" }] }))
                }),
            )
            .route(
                "/helix/channels/followed",
                get(|| async { Json(json!({ "data": [{ "broadcaster_login": "mossbeard", "broadcaster_name": "MossBeard" }], "pagination": {} })) }),
            )
            .route(
                "/youtubei/v1/player",
                post(|Json(b): Json<Value>| async move {
                    Json(fixture(match b["videoId"].as_str() {
                        Some("WUTDiO_fXdE") => "player_upcoming.json",
                        Some("Pw0wchRQJac") => "player_members.json",
                        Some("qL0wnGz_-wg") => "player_ended.json",
                        _ => "player_live.json",
                    }))
                }),
            )
            .route("/youtubei/v1/browse", post(|| async { Json(fixture("browse_streams.json")) }))
            .route("/api/search", get(|| async { Json(crate::kick::tests::json_fixture("search.json")) }))
            .route("/api/v2/channels/{slug}", get(crate::kick::tests::channel_answer))
            // a handle nobody has: YouTube answers 404
            .route(
                "/youtubei/v1/navigation/resolve_url",
                post(|body: String| async move {
                    if body.contains("@nobody") { StatusCode::NOT_FOUND.into_response() } else { Json(fixture("resolve_handle.json")).into_response() }
                }),
            );
        let s = crate::mock_state(&crate::test_serve(app).await);
        s.set_setting("client_id", "cid").unwrap();
        s.set_setting("client_secret", "secret").unwrap();
        s
    }

    /// A capture of `stream` running for `login` as history entry `id`; the receiver hears when it is killed.
    pub(super) fn running(s: &crate::St, login: &str, stream: &str, id: i64) -> tokio::sync::oneshot::Receiver<()> {
        let dir = crate::test_dir(&format!("running-{login}"));
        std::fs::write(dir.join("seg00000.ts"), "12345").unwrap();
        crate::capturing_into(s, login, id, stream, 1000, dir)
    }

    #[tokio::test]
    async fn guards_with_admin_and_viewer_logins() {
        let s = crate::test_state();
        // turning the login on logs the caller in, so they aren't locked out
        let on = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        assert_eq!(on.status, StatusCode::NO_CONTENT);
        let admin = on.cookie.expect("a session for the caller");
        assert_eq!(call(&s, "GET", "/settings", None, None).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&s, "GET", "/settings", None, Some(&admin)).await.status, StatusCode::OK);
        let viewer_password = Some(json!({ "viewer": "just watching" }));
        assert_eq!(call(&s, "PUT", "/security/passwords", viewer_password, Some(&admin)).await.status, StatusCode::NO_CONTENT);

        let wrong = call(&s, "POST", "/auth/login", Some(json!({ "password": "wrong horse" })), None).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
        let viewer = call(&s, "POST", "/auth/login", Some(json!({ "password": "just watching" })), None).await.cookie.unwrap();
        assert_eq!(call(&s, "GET", "/history", None, Some(&viewer)).await.status, StatusCode::OK);
        assert_eq!(call(&s, "PUT", "/channels/vexaplays/rules", Some(json!({})), Some(&viewer)).await.status, StatusCode::FORBIDDEN);
        assert_eq!(call(&s, "GET", "/auth/me", None, Some(&viewer)).await.json()["role"].as_str(), Some("viewer"));
        // the services' state, without the server's paths and setup
        let (as_viewer, as_admin) =
            (call(&s, "GET", "/settings", None, Some(&viewer)).await.json(), call(&s, "GET", "/settings", None, Some(&admin)).await.json());
        assert!(as_viewer["poll_interval_secs"].is_u64() && as_viewer["qualities"].is_array());
        for key in ["download_path", "root_folders", "filename_template", "folder_template_twitch", "log_level"] {
            assert!(as_viewer.get(key).is_none() && as_admin.get(key).is_some(), "{key}");
        }
        assert_eq!(call(&s, "GET", "/system", None, Some(&viewer)).await.status, StatusCode::FORBIDDEN);

        // a new viewer password signs the viewers out, not the admin
        let changed = Some(json!({ "viewer": "watching again" }));
        assert_eq!(call(&s, "PUT", "/security/passwords", changed, Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "GET", "/history", None, Some(&viewer)).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&s, "GET", "/history", None, Some(&admin)).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_body_held_back_is_let_in_by_the_login_there_is_when_it_arrives() {
        let s = crate::test_state();
        // a change whose handler leaves the login to the guard: its headers now, its body when `send` gets it
        let held = |cookie: Option<&str>| {
            let (send, body) = tokio::sync::oneshot::channel::<String>();
            let body = futures_util::stream::once(async move { body.await.map_err(|_| std::io::Error::other("never sent")) });
            let mut req = Request::put("/api/channels/vexa/rules").header(header::CONTENT_TYPE, "application/json");
            if let Some(cookie) = cookie {
                req = req.header(header::COOKIE, cookie);
            }
            let app = super::guarded(&s).with_state(s.clone());
            (send, tokio::spawn(app.oneshot(req.body(Body::from_stream(body)).unwrap())))
        };
        let rules = json!({ "min_minutes": 5 }).to_string();
        let headers_are_in = std::time::Duration::from_millis(50);

        // sent while nothing was protected, finished after a password was set
        let (send, early) = held(None);
        tokio::time::sleep(headers_are_in).await;
        let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
        send.send(rules.clone()).unwrap();
        assert_eq!(early.await.unwrap().unwrap().status(), StatusCode::UNAUTHORIZED);

        // sent with a session, finished after a new password ended it
        let (send, stolen) = held(Some(&admin));
        tokio::time::sleep(headers_are_in).await;
        let changed = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "battery staple" })), Some(&admin)).await;
        send.send(rules.clone()).unwrap();
        assert_eq!(stolen.await.unwrap().unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM channel_rules"), 0);

        // a body that comes goes through as before; one that never does ends the request
        let (send, own) = held(changed.cookie.as_deref());
        send.send(rules).unwrap();
        assert_eq!(own.await.unwrap().unwrap().status(), StatusCode::OK);
        let (_never_sent, never) = held(changed.cookie.as_deref());
        assert_eq!(never.await.unwrap().unwrap().status(), StatusCode::REQUEST_TIMEOUT);
    }

    /// Whoever reaches the port can ask these, so none of them may wait for a body that never comes, nor take a large one.
    #[tokio::test]
    async fn a_body_held_back_ends_a_request_without_a_login_too() {
        let s = crate::test_state();
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        let post = |path: &str, body: Body| {
            let req = Request::post(format!("/api/auth/{path}")).header(header::CONTENT_TYPE, "application/json").body(body).unwrap();
            super::guarded(&s).with_state(s.clone()).oneshot(req)
        };
        let open = ["login", "logout", "device", "device/token", "device/check", "device/approve", "device/deny"];
        let held = open.map(|path| {
            let started = futures_util::stream::once(async { Ok::<_, std::io::Error>("{") });
            post(path, Body::from_stream(futures_util::StreamExt::chain(started, futures_util::stream::pending())))
        });
        let answers = tokio::time::timeout(std::time::Duration::from_secs(10), futures_util::future::join_all(held));
        for (path, answer) in open.iter().zip(answers.await.expect("one waits on")) {
            assert_eq!(answer.unwrap().status(), StatusCode::REQUEST_TIMEOUT, "{path}");
        }
        let long = json!({ "password": "x".repeat(64 << 10) }).to_string();
        let refused = post("login", Body::from(long)).await.unwrap();
        assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let why = axum::body::to_bytes(refused.into_body(), usize::MAX).await.unwrap();
        assert_eq!(why, "The request is larger than 64 KB");
    }

    /// Both are let in before either has made its hash; the first one saved ends the other's session.
    #[tokio::test]
    async fn of_two_password_changes_at_once_one_counts() {
        let s = crate::test_state();
        let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
        let change = |password: &str| call(&s, "PUT", "/security/passwords", Some(json!({ "admin": password })), Some(&admin));
        let (one, other) = tokio::join!(change("battery staple"), change("someone else's"));
        let mut statuses = [one.status, other.status];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::UNAUTHORIZED]);
    }

    #[tokio::test]
    async fn the_session_cookie_is_secure_behind_an_https_proxy() {
        let s = crate::test_state();
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        // plain HTTP, in a LAN or without a proxy: the browser wouldn't send a secure cookie back
        for (proto, secure) in [(None, false), (Some("http"), false), (Some("HTTPS, http"), true)] {
            let mut req = Request::post("/api/auth/login");
            if let Some(proto) = proto {
                req = req.header("x-forwarded-proto", proto);
            }
            let login = send(&s, req, Some(json!({ "password": "correct horse" }))).await;
            assert_eq!(login.header(header::SET_COOKIE).ends_with("; Secure"), secure, "{proto:?}");
        }
    }

    /// As `main::serve` hands a request from `from` to the router.
    fn connected_from(mut req: axum::http::request::Builder, from: [u8; 4]) -> axum::http::request::Builder {
        req.extensions_mut().unwrap().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((from, 50000))));
        req
    }

    #[tokio::test]
    async fn wrong_passwords_lock_out_only_their_client() {
        let s = crate::test_state();
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        let login = async |from: [u8; 4], password: &str| {
            send(&s, connected_from(Request::post("/api/auth/login"), from), Some(json!({ "password": password }))).await.status
        };
        for _ in 0..5 {
            assert_eq!(login([10, 0, 0, 9], "guessing").await, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(login([10, 0, 0, 9], "correct horse").await, StatusCode::TOO_MANY_REQUESTS);
        // one entry per lock, not per attempt
        assert_eq!(
            crate::one::<String>(&s, "SELECT group_concat(text) FROM activity WHERE kind = 'login_locked'"),
            "Logins from 10.0.0.9 locked for 10 minutes after too many wrong passwords"
        );
        // everyone else still gets in
        assert_eq!(login([10, 0, 0, 2], "correct horse").await, StatusCode::OK);

        // the viewer password doesn't buy more guesses at the admin's
        call(&s, "PUT", "/security/passwords", Some(json!({ "viewer": "just watching" })), Some(&admin_cookie(&s).await)).await;
        for _ in 0..4 {
            assert_eq!(login([10, 0, 0, 3], "guessing").await, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(login([10, 0, 0, 3], "just watching").await, StatusCode::OK);
        assert_eq!(login([10, 0, 0, 3], "guessing").await, StatusCode::UNAUTHORIZED);
        assert_eq!(login([10, 0, 0, 3], "just watching").await, StatusCode::TOO_MANY_REQUESTS);

        // once the lock is over, a viewer login doesn't start another one
        s.login_failures.lock().unwrap().get_mut(&"10.0.0.3".parse().unwrap()).unwrap().1 -= 601;
        assert_eq!(login([10, 0, 0, 3], "just watching").await, StatusCode::OK);
        assert_eq!(login([10, 0, 0, 3], "correct horse").await, StatusCode::OK);
    }

    async fn admin_cookie(s: &crate::St) -> String {
        call(s, "POST", "/auth/login", Some(json!({ "password": "correct horse" })), None).await.cookie.unwrap()
    }

    #[tokio::test]
    async fn only_an_admin_hears_that_the_image_has_moved() {
        let mut s = crate::test_state();
        let old_image =
            async |s: &crate::St, cookie: Option<&str>| call(s, "GET", "/auth/me", None, cookie).await.json()["old_image"].clone();
        assert_eq!(old_image(&s, None).await, false);
        std::sync::Arc::get_mut(&mut s).unwrap().old_image = true;
        // without a password, everybody is an admin
        assert_eq!(old_image(&s, None).await, true);
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse", "viewer": "just watching" })), None).await;
        let viewer = call(&s, "POST", "/auth/login", Some(json!({ "password": "just watching" })), None).await.cookie.unwrap();
        assert_eq!(old_image(&s, None).await, false);
        assert_eq!(old_image(&s, Some(&viewer)).await, false);
        assert_eq!(old_image(&s, Some(&admin_cookie(&s).await)).await, true);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_burst_of_wrong_passwords_gets_five_checks() {
        let s = crate::test_state();
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        let tries = (0..40).map(|_| {
            let s = s.clone();
            tokio::spawn(async move {
                let req = connected_from(Request::post("/api/auth/login"), [10, 0, 0, 7]);
                send(&s, req, Some(json!({ "password": "guessing" }))).await.status
            })
        });
        let statuses = futures_util::future::join_all(tries).await;
        let checked = statuses.iter().filter(|s| *s.as_ref().unwrap() == StatusCode::UNAUTHORIZED).count();
        assert_eq!(checked, 5);
    }

    #[tokio::test]
    async fn the_proxy_header_counts_only_from_trusted_proxies() {
        let mut s = crate::test_state();
        let state = std::sync::Arc::get_mut(&mut s).unwrap();
        (state.proxy_header, state.trusted_proxies) = (Some("remote-user".into()), crate::auth::trusted_proxies("10.0.0.1"));
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        let settings = async |from: [u8; 4], host: &str| {
            let req = Request::get("/api/settings").header(header::HOST, host).header("remote-user", "alice");
            send(&s, connected_from(req, from), None).await.status
        };
        // through the proxy, under the name it is set up for
        assert_eq!(settings([10, 0, 0, 1], "tapedeck.example.com").await, StatusCode::OK);
        // straight to Tapedeck, the header is only a claim
        assert_eq!(settings([10, 0, 0, 9], "192.168.1.5:8080").await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn refuses_other_sites_and_addresses_they_could_take_over() {
        let s = crate::test_state();
        let from = async |method: &str, path: &str, host: &str, site: Option<&str>| {
            let mut req = Request::builder().method(method).uri(format!("/api{path}")).header(header::HOST, host);
            if let Some(site) = site {
                req = req.header("sec-fetch-site", site);
            }
            send(&s, req, None).await.status
        };
        // without a login, only addresses no other site can point at this server
        assert_eq!(from("GET", "/auth/me", "192.168.1.5:8080", None).await, StatusCode::OK);
        assert_eq!(from("GET", "/auth/me", "rebind.example.com:8080", None).await, StatusCode::FORBIDDEN);
        // a login guards every address
        call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await;
        assert_eq!(from("GET", "/auth/me", "tapedeck.example.com", None).await, StatusCode::OK);
        // a change sent from another site's page never goes through
        assert_eq!(from("POST", "/auth/logout", "192.168.1.5:8080", Some("cross-site")).await, StatusCode::FORBIDDEN);
        assert_eq!(from("POST", "/auth/logout", "192.168.1.5:8080", Some("same-origin")).await, StatusCode::NO_CONTENT);
    }

    /// An OpenID provider that logs everyone in as `u-1`, a member of `groups`, sent in the ID token or, with
    /// `userinfo_sub`, only from userinfo, which answers as that user. The authorization code is the nonce, so the ID
    /// token can carry it.
    pub(super) async fn mock_provider(groups: Value, userinfo_sub: Option<&'static str>) -> String {
        crate::test_serve(provider(groups, userinfo_sub)).await
    }

    fn provider(groups: Value, userinfo_sub: Option<&'static str>) -> Router {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64URL};
        let issuer = |h: &HeaderMap| format!("http://{}", h[header::HOST].to_str().unwrap());
        let (in_token, in_userinfo) = if userinfo_sub.is_some() { (Value::Null, groups) } else { (groups, Value::Null) };
        let discovery = move |h: HeaderMap| async move {
            let i = issuer(&h);
            Json(json!({ "issuer": i, "authorization_endpoint": format!("{i}/authorize?tenant=1"), "token_endpoint": format!("{i}/token"),
                "userinfo_endpoint": format!("{i}/userinfo"), "scopes_supported": ["openid", "profile", "groups"] }))
        };
        let token = move |h: HeaderMap, Form(f): Form<HashMap<String, String>>| async move {
            assert_eq!(
                (f["grant_type"].as_str(), f["client_secret"].as_str(), f["code_verifier"].len()),
                ("authorization_code", "sec", 43)
            );
            let claims = json!({ "iss": issuer(&h), "aud": ["tapedeck"], "exp": crate::now() + 60, "nonce": f["code"], "groups": in_token,
                "sub": "u-1", "preferred_username": "alice" });
            let part = |v: Value| B64URL.encode(v.to_string());
            Json(json!({ "id_token": format!("{}.{}.", part(json!({ "alg": "RS256" })), part(claims)), "access_token": "at" }))
        };
        let userinfo = move |h: HeaderMap| async move {
            assert_eq!(h[header::AUTHORIZATION], "Bearer at");
            Json(json!({ "sub": userinfo_sub, "groups": in_userinfo }))
        };
        Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/token", post(token))
            .route("/userinfo", get(userinfo))
    }

    /// What Settings saves for single sign-on with `provider`; an empty address turns it off.
    fn sso_setup(provider: &str) -> Value {
        json!({ "issuer": provider, "client_id": "tapedeck", "client_secret": "sec", "name": "Authentik", "groups_claim": "",
            "admin_group": "tapedeck-admins", "viewer_group": "tapedeck-viewers" })
    }

    /// Turns on single sign-on with `provider` (behind an admin password).
    pub(super) async fn sso(provider: &str) -> crate::St {
        let s = crate::test_state();
        let oidc = sso_setup(provider);
        assert_eq!(call(&s, "PUT", "/security/oidc", Some(oidc.clone()), None).await.body, "Set an admin password first");
        let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
        let saved = call(&s, "PUT", "/security/oidc", Some(oidc), Some(&admin)).await.json();
        assert_eq!(
            (&saved["client_secret_set"], &saved["groups_claim"], saved.get("client_secret")),
            (&json!(true), &json!("groups"), None)
        );
        s
    }

    /// The provider's redirect back after a login started with `/auth/oidc/start`; `state` replaces the real one.
    pub(super) async fn sso_callback(s: &crate::St, state: Option<&str>) -> Answer {
        sso_callback_after(s, "/auth/oidc/start", state).await
    }

    async fn sso_callback_after(s: &crate::St, start: &str, state: Option<&str>) -> Answer {
        let start = call(s, "GET", start, None, None).await;
        assert_eq!(start.status, StatusCode::SEE_OTHER);
        let url = reqwest::Url::parse(start.header(header::LOCATION)).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let sent = (q["tenant"].as_str(), q["redirect_uri"].as_str(), q["scope"].as_str(), q["code_challenge_method"].as_str());
        assert_eq!(sent, ("1", "http://localhost/api/auth/oidc/callback", "openid profile groups", "S256"));
        let back = format!("/auth/oidc/callback?code={}&state={}", q["nonce"], state.unwrap_or(&q["state"]));
        call(s, "GET", &back, None, start.cookie.as_deref()).await
    }

    #[tokio::test]
    async fn a_refused_sign_on_cant_add_log_lines() {
        // with single sign-on on: while it is off, the callback logs nothing at all
        let s = sso(&mock_provider(json!([]), None).await).await;
        let before = crate::logs::since(0).1;
        let forged = "x%0A2026-11-24%2012:00:00%20INFO%20%20Logged%20in%20as%20admin%20from%201.2.3.4";
        call(&s, "GET", &format!("/auth/oidc/callback?error_description={forged}"), None, None).await;
        let lines: Vec<_> =
            crate::logs::since(before).0.into_iter().filter(|l| l.text.contains("Logged in as admin from 1.2.3.4")).collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.contains(r"The provider refused the login: x\n2026-11-24"), "{}", lines[0].text);
        // nor push the others out: five failed logins of a client are logged, then none for ten minutes
        for _ in 0..20 {
            let refused = call(&s, "GET", "/auth/oidc/callback?error=flood-of-lines", None, None).await;
            assert_eq!(refused.header(header::LOCATION), "/login?error=The+provider+refused+the+login");
        }
        let logged = crate::logs::since(before).0.into_iter().filter(|l| l.text.contains("flood-of-lines")).count();
        assert_eq!(logged, 4); // the one above was the first

        // nor a client that only starts logins, here with a provider that is gone
        let provider = mock_provider(json!([]), None).await;
        let gone = sso(&provider).await;
        gone.set_setting("oidc_issuer", &format!("{provider}/flood-of-starts")).unwrap();
        for _ in 0..20 {
            assert_eq!(call(&gone, "GET", "/auth/oidc/start", None, None).await.status, StatusCode::SEE_OTHER);
        }
        let logged = crate::logs::since(before).0.into_iter().filter(|l| l.text.contains("flood-of-starts")).count();
        assert_eq!(logged, 5);
        // the password still lets them in
        assert_eq!(call(&s, "POST", "/auth/login", Some(json!({ "password": "correct horse" })), None).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn logs_in_with_single_sign_on() {
        let s = sso(&mock_provider(json!(["staff", "tapedeck-admins"]), None).await).await;
        assert_eq!(call(&s, "GET", "/auth/me", None, None).await.json()["oidc"], "Authentik");
        let forged = sso_callback(&s, Some("forged")).await;
        assert_eq!(forged.header(header::LOCATION), "/login?error=This+login+was+started+in+another+browser.+Try+again.");
        let done = sso_callback(&s, None).await;
        assert_eq!(done.header(header::LOCATION), "/");
        let session = done.cookie.unwrap();
        assert_eq!(call(&s, "GET", "/auth/me", None, Some(&session)).await.json()["role"], "admin");
        assert_eq!(call(&s, "GET", "/settings", None, Some(&session)).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn single_sign_on_leads_to_the_page_the_login_was_for() {
        let s = sso(&mock_provider(json!(["tapedeck-viewers"]), None).await).await;
        let leads = async |next: &str, state: Option<&str>| {
            let start = reqwest::Url::parse_with_params("http://x/auth/oidc/start", [("next", next)]).unwrap();
            let back = sso_callback_after(&s, &format!("{}?{}", start.path(), start.query().unwrap()), state).await;
            back.header(header::LOCATION).to_string()
        };
        assert_eq!(leads("/link?code=KQ7F-M2XD", None).await, "/link?code=KQ7F-M2XD");
        assert_eq!(leads("/library?q=Grüße&sort=a.b#top", None).await, "/library?q=Gr%C3%BC%C3%9Fe&sort=a.b#top");
        // only ever a page of this app: the first six are other sites to a browser, the last too long for the cookie
        let elsewhere = ["//evil.example", "/\\evil.example", "/\t/evil.example", "/.//evil.example", "https://evil.example/", "http://[x"];
        for next in elsewhere.into_iter().chain([format!("/{}", "a".repeat(4000)).as_str()]) {
            assert_eq!(leads(next, None).await, "/", "{next}");
        }
        // a login that failed is tried again, or the password taken: it still leads there
        let failed = leads("/link?code=KQ7F-M2XD", Some("forged")).await;
        assert!(failed.starts_with("/login?error=") && failed.ends_with("&next=%2Flink%3Fcode%3DKQ7F-M2XD"), "{failed}");
    }

    #[tokio::test]
    async fn a_single_sign_on_session_knows_its_user() {
        let s = sso(&mock_provider(json!(["tapedeck-viewers"]), None).await).await;
        let session = sso_callback(&s, None).await.cookie.unwrap();
        assert_eq!(call(&s, "GET", "/auth/me", None, Some(&session)).await.json()["name"], "alice");
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(user) FROM sessions"), "sso:u-1");
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(id || ' ' || name || ' ' || role) FROM users"), "sso:u-1 alice viewer");
        // a password login has no name
        assert!(call(&s, "GET", "/auth/me", None, Some(&admin_cookie(&s).await)).await.json()["name"].is_null());
    }

    #[tokio::test]
    async fn a_new_single_sign_on_setup_ends_the_old_ones_sessions() {
        let provider = mock_provider(json!(["tapedeck-admins"]), None).await;
        let s = sso(&provider).await;
        let admin = admin_cookie(&s).await;
        let set = async |setup: Value, cookie: &str| call(&s, "PUT", "/security/oidc", Some(setup), Some(cookie)).await.status;
        let status = async |cookie: &str| call(&s, "GET", "/settings", None, Some(cookie)).await.status;
        let with = |key: &str, value: &str| {
            let mut setup = sso_setup(&provider);
            setup[key] = json!(value);
            setup
        };
        let links = || crate::one::<i64>(&s, "SELECT (SELECT COUNT(*) FROM play_links) + (SELECT COUNT(*) FROM shares)");
        crate::seed(
            &s,
            "INSERT INTO play_links(token_hash, history_id, expires_at) VALUES ('mpv', 1, 9e9);
             INSERT INTO shares(id, token_hash, boxes, created_at) VALUES (1, 'aunt', '', 1);
             INSERT INTO share_items(share_id, position, history_id) VALUES (1, 0, 1)",
        );
        // nobody it let in can have made these yet
        assert_eq!((set(with("client_id", "tape"), &admin).await, links()), (StatusCode::OK, 2));
        set(sso_setup(&provider), &admin).await;
        let alice = sso_callback(&s, None).await.cookie.unwrap();
        // the button's name and the secret let in whom they let in before
        assert_eq!(set(with("name", "Pocket ID"), &admin).await, StatusCode::OK);
        assert_eq!(set(with("client_secret", "new"), &admin).await, StatusCode::OK);
        assert_eq!((status(&alice).await, links()), (StatusCode::OK, 2));
        assert_eq!(set(with("viewer_group", ""), &admin).await, StatusCode::OK);
        assert_eq!((status(&alice).await, status(&admin).await), (StatusCode::UNAUTHORIZED, StatusCode::OK));
        assert_eq!(links(), 0);

        // who changes it stays logged in, to see that it works
        set(sso_setup(&provider), &admin).await;
        let (alice, elsewhere) = (sso_callback(&s, None).await.cookie.unwrap(), sso_callback(&s, None).await.cookie.unwrap());
        assert_eq!(set(sso_setup(""), &alice).await, StatusCode::OK);
        assert_eq!((status(&alice).await, status(&elsewhere).await), (StatusCode::OK, StatusCode::UNAUTHORIZED));
    }

    #[tokio::test]
    async fn takes_sso_groups_from_userinfo_and_refuses_others() {
        let s = sso(&mock_provider(json!("tapedeck-viewers"), Some("u-1")).await).await;
        let session = sso_callback(&s, None).await.cookie.unwrap();
        assert_eq!(call(&s, "GET", "/auth/me", None, Some(&session)).await.json()["role"], "viewer");

        let s = sso(&mock_provider(json!(["staff"]), None).await).await;
        // signed in before they left the groups, as was someone else
        crate::seed(
            &s,
            "INSERT INTO sessions(token_hash, role, user, device, expires_at) VALUES
                ('laptop', 'admin', 'sso:u-1', NULL, 9e9), ('tv', 'admin', 'sso:u-1', 'TV', 9e9), ('other', 'admin', 'sso:u-2', NULL, 9e9);",
        );
        let refused = sso_callback(&s, None).await;
        assert!(refused.header(header::LOCATION).contains("neither+the+admin+nor+the+viewer+group"));
        assert!(refused.cookie.is_some_and(|c| c == "oidc=")); // only the login's own cookie, cleared
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(token_hash) FROM sessions WHERE user IS NOT NULL"), "other");

        // user info about someone else decides nothing
        let s = sso(&mock_provider(json!("tapedeck-admins"), Some("u-2")).await).await;
        let refused = sso_callback(&s, None).await;
        assert_eq!(refused.header(header::LOCATION), "/login?error=The+provider%27s+user+info+is+for+another+user");
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM users"), 0);
    }

    #[tokio::test]
    async fn single_sign_on_asks_only_the_provider_it_is_set_up_with() {
        // `/renamed` calls itself something else, and the token endpoint of `/plain` has no TLS
        let document = |h: HeaderMap, axum::extract::Path(tenant): axum::extract::Path<String>| async move {
            let here = format!("http://{}", h[header::HOST].to_str().unwrap());
            let (issuer, token) = match tenant.as_str() {
                "renamed" => (format!("{here}/elsewhere"), format!("{here}/token")),
                _ => (format!("{here}/{tenant}"), "http://id.example/token".to_string()),
            };
            Json(json!({ "issuer": issuer, "authorization_endpoint": format!("{here}/authorize"), "token_endpoint": token }))
        };
        let provider = crate::test_serve(Router::new().route("/{tenant}/.well-known/openid-configuration", get(document))).await;
        let (s, admin, _) = protected().await;
        let set = async |issuer: String| {
            let oidc = json!({ "issuer": issuer, "client_id": "tapedeck", "name": "", "groups_claim": "", "admin_group": "admins",
                "viewer_group": "" });
            call(&s, "PUT", "/security/oidc", Some(oidc), Some(&admin)).await
        };
        // without TLS, anyone between Tapedeck and the provider could answer in its place
        let refused = set("http://192.168.1.5:9000".into()).await;
        assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, "The issuer URL must start with https://"));
        let told = format!("The provider at this address calls itself {provider}/elsewhere: enter that as the issuer URL");
        assert_eq!(set(format!("{provider}/renamed")).await.body, told);
        let refused = set(format!("{provider}/plain")).await;
        assert_eq!(refused.body, "The provider's token and user info addresses must start with https://");
        assert_eq!(call(&s, "GET", "/security/oidc", None, Some(&admin)).await.json()["issuer"], "");

        // a setup saved by an earlier version starts no login
        s.set_setting("oidc_issuer", "http://192.168.1.5:9000").unwrap();
        s.set_setting("oidc_client_id", "tapedeck").unwrap();
        s.set_setting("oidc_admin_group", "admins").unwrap();
        let start = call(&s, "GET", "/auth/oidc/start", None, None).await;
        assert_eq!(start.header(header::LOCATION), "/login?error=Single+sign-on+failed.+The+server%27s+log+says+why.");

        // a slash at the end is the same issuer
        let s = sso(&format!("{}/", mock_provider(json!(["tapedeck-admins"]), None).await)).await;
        assert_eq!(sso_callback(&s, None).await.header(header::LOCATION), "/");
    }

    /// The provider answers when it likes: whoever runs it holds the request open past the session that sent it.
    #[tokio::test]
    async fn a_provider_that_answers_after_the_session_ended_isnt_saved() {
        // signed out, or no longer an admin
        for (meanwhile, refused) in
            [("DELETE FROM sessions", StatusCode::UNAUTHORIZED), ("UPDATE sessions SET role = 'viewer'", StatusCode::FORBIDDEN)]
        {
            let (s, admin, _) = protected().await;
            let state = s.clone();
            let document = move |h: HeaderMap| async move {
                crate::seed(&state, meanwhile);
                let here = format!("http://{}", h[header::HOST].to_str().unwrap());
                let (authorize, token) = (format!("{here}/authorize"), format!("{here}/token"));
                Json(json!({ "issuer": here, "authorization_endpoint": authorize, "token_endpoint": token }))
            };
            let provider = crate::test_serve(Router::new().route("/.well-known/openid-configuration", get(document))).await;
            let held = call(&s, "PUT", "/security/oidc", Some(sso_setup(&provider)), Some(&admin)).await;
            assert_eq!((held.status, s.setting("oidc_issuer")), (refused, None), "{meanwhile}");
        }
    }

    #[tokio::test]
    async fn a_login_the_provider_holds_ends_with_single_sign_on() {
        let (s, admin, _) = protected().await;
        let (state, cookie) = (s.clone(), admin.clone());
        let turned_off = axum::middleware::from_fn(move |req: Request<Body>, next: axum::middleware::Next| {
            let (state, cookie) = (state.clone(), cookie.clone());
            async move {
                if req.uri().path() == "/token" {
                    let off = call(&state, "PUT", "/security/oidc", Some(sso_setup("")), Some(&cookie)).await;
                    assert_eq!(off.status, StatusCode::OK);
                }
                next.run(req).await
            }
        });
        let provider = crate::test_serve(provider(json!(["tapedeck-admins"]), None).layer(turned_off)).await;
        call(&s, "PUT", "/security/oidc", Some(sso_setup(&provider)), Some(&admin)).await;
        let late = sso_callback(&s, None).await;
        assert_eq!(late.header(header::LOCATION), "/login?error=Single+sign-on+failed.+The+server%27s+log+says+why.");
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM sessions WHERE user IS NOT NULL"), 0);
    }

    /// A request as a linked device sends it: its token in the header, no cookie.
    async fn as_device(s: &crate::St, method: &str, path: &str, token: &str, range: Option<&str>) -> StatusCode {
        let mut req = Request::builder().method(method).uri(format!("/api{path}")).header(header::AUTHORIZATION, format!("Bearer {token}"));
        if let Some(range) = range {
            req = req.header(header::RANGE, range);
        }
        send(s, req, None).await.status
    }

    #[tokio::test]
    async fn links_a_device_by_code_and_lets_it_in_by_its_token() {
        let open = crate::test_state();
        let asked = call(&open, "POST", "/auth/device", Some(json!({ "name": "Kodi" })), None).await;
        assert_eq!(asked.status, StatusCode::NOT_FOUND, "nothing to link to without a login");

        let (s, admin, viewer) = protected().await;
        let video = crate::test_dir("device-media").join("rec.mp4");
        std::fs::write(&video, b"0123456789").unwrap();
        crate::saved(&s, 1, "chan", 0, &video);
        let asked = call(&s, "POST", "/auth/device", Some(json!({ "name": "Kodi Wohnzimmer" })), None).await.json();
        let (device_code, code) = (asked["device_code"].as_str().unwrap(), asked["user_code"].as_str().unwrap());
        assert_eq!((code.len(), &code[4..5]), (9, "-"));
        assert!(asked["verification_uri_complete"].as_str().unwrap().ends_with(&format!("/link?code={code}")));
        let poll = || call(&s, "POST", "/auth/device/token", Some(json!({ "device_code": device_code })), None);
        assert_eq!(poll().await.json()["error"], "authorization_pending");
        assert_eq!(poll().await.json()["error"], "slow_down");

        // confirming takes a login, and takes the code as typed
        assert_eq!(call(&s, "POST", "/auth/device/check", Some(json!({ "code": code })), None).await.status, StatusCode::UNAUTHORIZED);
        let typed = code.to_lowercase().replace('-', " ");
        let named = call(&s, "POST", "/auth/device/check", Some(json!({ "code": typed })), Some(&viewer)).await.json();
        assert_eq!(named, json!({ "name": "Kodi Wohnzimmer" }));
        // a viewer links a viewer, whatever it asks for
        let approved = call(&s, "POST", "/auth/device/approve", Some(json!({ "code": code, "role": "admin" })), Some(&viewer)).await;
        assert_eq!(approved.status, StatusCode::NO_CONTENT);
        let token = poll().await.json()["access_token"].as_str().unwrap().to_string();
        assert_eq!(poll().await.json()["error"], "expired_token", "the token is handed out once");

        // a player's request: the token as a header, a range of the file
        assert_eq!(as_device(&s, "GET", "/history/1/media", &token, Some("bytes=2-5")).await, StatusCode::PARTIAL_CONTENT);
        assert_eq!(as_device(&s, "DELETE", "/history/1", &token, None).await, StatusCode::FORBIDDEN, "a viewer changes nothing");
        let listed = call(&s, "GET", "/security/devices", None, Some(&admin)).await.json();
        assert_eq!((&listed[0]["name"], &listed[0]["role"]), (&json!("Kodi Wohnzimmer"), &json!("viewer")));
        assert!(listed[0]["last_used"].as_i64().is_some());
        let removed = call(&s, "DELETE", &format!("/security/devices/{}", listed[0]["id"]), None, Some(&admin)).await;
        assert_eq!(removed.status, StatusCode::NO_CONTENT);
        assert_eq!(as_device(&s, "GET", "/history/1/media", &token, None).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn one_address_gets_only_a_few_waiting_codes() {
        let (s, _, _) = protected().await;
        let ask = || async { call(&s, "POST", "/auth/device", Some(json!({ "name": "TV" })), None).await.status };
        for _ in 0..3 {
            assert_eq!(ask().await, StatusCode::OK);
        }
        assert_eq!(ask().await, StatusCode::TOO_MANY_REQUESTS);
        // another address still gets one
        crate::seed(&s, "UPDATE device_codes SET address = '203.0.113.7'");
        assert_eq!(ask().await, StatusCode::OK);
    }

    #[tokio::test]
    async fn turns_away_wrong_codes_and_denied_devices() {
        let (s, admin, _) = protected().await;
        let ask = || async { call(&s, "POST", "/auth/device", Some(json!({ "name": "TV" })), None).await.json() };
        let poll = |device_code: Value| call(&s, "POST", "/auth/device/token", Some(json!({ "device_code": device_code })), None);

        let denied = ask().await;
        let answer = call(&s, "POST", "/auth/device/deny", Some(json!({ "code": denied["user_code"] })), Some(&admin)).await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
        assert_eq!(poll(denied["device_code"].clone()).await.json()["error"], "access_denied");
        assert_eq!(poll(denied["device_code"].clone()).await.json()["error"], "expired_token");

        // an admin may link an admin; signing out the other browsers ends it too
        let linked = ask().await;
        let confirm = json!({ "code": linked["user_code"], "role": "admin" });
        assert_eq!(call(&s, "POST", "/auth/device/approve", Some(confirm), Some(&admin)).await.status, StatusCode::NO_CONTENT);
        let token = poll(linked["device_code"].clone()).await.json()["access_token"].as_str().unwrap().to_string();
        assert_eq!(as_device(&s, "GET", "/security/devices", &token, None).await, StatusCode::OK);
        assert_eq!(call(&s, "DELETE", "/security/sessions", None, Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(as_device(&s, "GET", "/security/devices", &token, None).await, StatusCode::UNAUTHORIZED);

        // a code confirmed before that, or before a password change, links nothing afterwards
        for end in [("DELETE", "/security/sessions", None), ("PUT", "/security/passwords", Some(json!({ "viewer": "another viewer" })))] {
            let waiting = ask().await;
            let confirm = json!({ "code": waiting["user_code"], "role": "admin" });
            assert_eq!(call(&s, "POST", "/auth/device/approve", Some(confirm), Some(&admin)).await.status, StatusCode::NO_CONTENT);
            assert_eq!(call(&s, end.0, end.1, end.2, Some(&admin)).await.status, StatusCode::NO_CONTENT);
            assert_eq!(poll(waiting["device_code"].clone()).await.json()["error"], "expired_token");
        }

        // wrong codes count like wrong passwords
        let wrong = || call(&s, "POST", "/auth/device/check", Some(json!({ "code": "AAAA-AAAA" })), Some(&admin));
        for _ in 0..5 {
            assert_eq!(wrong().await.status, StatusCode::NOT_FOUND);
        }
        assert_eq!(wrong().await.status, StatusCode::TOO_MANY_REQUESTS);
    }
}
