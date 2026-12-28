pub mod chat;
pub mod eventsub;

use crate::{St, chat::Badge, now};
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
pub struct StreamInfo {
    pub id: String,
    pub user_id: String,
    pub user_login: String,
    pub user_name: String, // display name, e.g. "AnniTheDuck"
    pub title: String,
    pub game_name: String,
    pub viewer_count: u64,
    pub started_at: String,
    #[serde(default)]
    pub language: String, // "en", "de" …, a hint for transcription
}

impl StreamInfo {
    /// When it went live (unix seconds), if its platform says so.
    pub fn live_since(&self) -> Option<i64> {
        crate::rfc3339(&self.started_at).map(|t| t.as_second())
    }
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
}

pub const NOT_SET_UP: &str = "Twitch isn't set up yet: enter its Client ID and Secret under Settings › Services › Twitch";

fn client_id(s: &St) -> Result<String, String> {
    s.setting("client_id").filter(|id| !id.is_empty()).ok_or_else(|| NOT_SET_UP.into())
}

fn secret(s: &St) -> Option<String> {
    s.setting("client_secret").filter(|v| !v.is_empty())
}

/// What the device-code login asks the Twitch account for.
const SCOPES: &str = "user:read:follows";

/// The settings rows of the connected Twitch account; it is bound to this install, so backups leave it out.
const ACCOUNT_KEYS: [&str; 5] = ["twitch_user_token", "twitch_user_refresh", "twitch_user_expires", "twitch_user_login", "twitch_user_id"];

/// The connected Twitch account's login, if any.
pub fn account(s: &St) -> Option<String> {
    s.setting("twitch_user_login").filter(|l| !l.is_empty())
}

pub fn disconnect(s: &St) -> rusqlite::Result<()> {
    s.set_settings(&ACCOUNT_KEYS.map(|key| (key, String::new())))
}

#[derive(Deserialize)]
struct UserTokens {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
}

/// All three at once: a new access token beside the refresh token that was used up for it would end the login.
fn store_tokens(s: &St, t: &UserTokens) -> Result<(), String> {
    let expires = (now() + t.expires_in - 60).to_string();
    let (token, refresh) = (t.access_token.clone(), t.refresh_token.clone());
    let rows = [("twitch_user_token", token), ("twitch_user_refresh", refresh), ("twitch_user_expires", expires)];
    s.set_settings(&rows).map_err(|e| e.to_string())
}

/// The connected account's access token, refreshed when it is about to expire (they last 4 hours) or when it is the
/// one Twitch just `rejected`.
async fn user_token(s: &St, client_id: &str, rejected: Option<&str>) -> Result<String, String> {
    // a refresh token is good only once: a request that waited here takes the token the one before it stored
    let _refreshing = s.refreshing.lock().await;
    let token = s.setting("twitch_user_token").filter(|t| !t.is_empty()).ok_or("No Twitch account connected")?;
    let expires: i64 = s.setting("twitch_user_expires").and_then(|e| e.parse().ok()).unwrap_or(0);
    if now() < expires && rejected != Some(token.as_str()) {
        return Ok(token);
    }
    let refresh = s.setting("twitch_user_refresh").unwrap_or_default();
    let secret = secret(s).unwrap_or_default();
    let mut form = vec![("client_id", client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh.as_str())];
    if !secret.is_empty() {
        form.push(("client_secret", &secret));
    }
    let res = send(s, s.http.post(format!("{}/oauth2/token", s.urls.twitch_id)).form(&form)).await?;
    match res.status().as_u16() {
        200..=299 => {}
        // the refresh token was used up or revoked; anything else is Twitch's trouble, and the next request tries again
        400 | 401 => return Err("The Twitch login expired; connect the account again in Settings".into()),
        _ => return Err(format!("Twitch didn't renew the login ({})", res.status())),
    }
    let tokens: UserTokens = res.json().await.map_err(|e| e.to_string())?;
    store_tokens(s, &tokens)?;
    Ok(tokens.access_token)
}

/// Starts the device-code login: `{ user_code, verification_uri, device_code, interval, expires_in }`.
pub async fn device_start(s: &St) -> Result<Value, String> {
    let client_id = client_id(s)?;
    let res = s
        .http
        .post(format!("{}/oauth2/device", s.urls.twitch_id))
        .form(&[("client_id", client_id.as_str()), ("scopes", SCOPES)])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("Twitch refused the login ({}): {}", res.status(), res.text().await.unwrap_or_default()));
    }
    res.json().await.map_err(|e| e.to_string())
}

/// One check whether the user approved the login: the account's login once they did, `None` while pending.
pub async fn device_poll(s: &St, device_code: &str) -> Result<Option<String>, String> {
    let client_id = client_id(s)?;
    let form = [
        ("client_id", client_id.as_str()),
        ("scopes", SCOPES),
        ("device_code", device_code),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ];
    let res = s.http.post(format!("{}/oauth2/token", s.urls.twitch_id)).form(&form).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        let body = res.text().await.unwrap_or_default();
        return if body.contains("authorization_pending") { Ok(None) } else { Err(format!("Twitch login failed: {body}")) };
    }
    let tokens: UserTokens = res.json().await.map_err(|e| e.to_string())?;
    // the account connected before: its name mustn't stay beside the new one's tokens should the next request fail
    disconnect(s).map_err(|e| e.to_string())?;
    store_tokens(s, &tokens)?;
    let me = helix::<User>(s, "users", &[]).await?.into_iter().next().ok_or("Twitch returned no user")?;
    s.set_settings(&[("twitch_user_login", me.login.clone()), ("twitch_user_id", me.id)]).map_err(|e| e.to_string())?;
    Ok(Some(me.login))
}

/// Sends a request the poll depends on, and notes whether Twitch answered it, whatever it said (`sites::heard`).
async fn send(s: &St, request: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    let answer = request.send().await;
    crate::sites::heard(s, answer.is_ok());
    answer.map_err(|e| format!("Twitch didn't answer: {}", crate::cause(e)))
}

/// App access token (client credentials), cached until shortly before it expires.
async fn token(s: &St, client_id: &str, secret: &str) -> Result<String, String> {
    let mut cached = s.token.lock().await;
    if let Some((token, expires)) = cached.as_ref()
        && Instant::now() < *expires
    {
        return Ok(token.clone());
    }
    let form = [("client_id", client_id), ("client_secret", secret), ("grant_type", "client_credentials")];
    let res = send(s, s.http.post(format!("{}/oauth2/token", s.urls.twitch_id)).form(&form)).await?;
    if !res.status().is_success() {
        return Err(format!("Twitch auth failed ({}), check Client ID / Secret", res.status()));
    }
    let t: Token = res.json().await.map_err(|e| e.to_string())?;
    let expires = Instant::now() + Duration::from_secs(t.expires_in.saturating_sub(60));
    *cached = Some((t.access_token.clone(), expires));
    Ok(t.access_token)
}

/// Why a Helix request failed: Helix's HTTP status and what it said, or another failure's message.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Status(reqwest::StatusCode, String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Status(status, body) => write!(f, "Twitch API error {status}: {body}"),
            Error::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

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

/// A Helix request with the app token (or, without a client secret, the connected account's token); the
/// JSON reply, or `Null` for an empty one. Requests about the account itself always use its token.
pub async fn request(s: &St, method: Method, path: &str, query: &[(&str, &str)], body: Option<&Value>) -> Result<Value, Error> {
    let client_id = client_id(s)?;
    let about_account = path == "channels/followed" || (path == "users" && query.is_empty());
    let secret = secret(s).filter(|_| !about_account);
    if secret.is_none() && s.setting("twitch_user_token").is_none_or(|t| t.is_empty()) {
        return Err(Error::Other("Twitch Client Secret not set, and no Twitch account connected".into()));
    }
    let mut rejected: Option<String> = None;
    for attempt in 0..2 {
        let token = match &secret {
            Some(secret) => token(s, &client_id, secret).await?,
            None => user_token(s, &client_id, rejected.as_deref()).await?,
        };
        let mut req = s
            .http
            .request(method.clone(), format!("{}/{path}", s.urls.helix))
            .query(query)
            // a connection that stalls would hold up the poll, and every recording being saved (its VOD lookup)
            .timeout(std::time::Duration::from_secs(20))
            .header("Client-Id", &client_id)
            .bearer_auth(&token);
        if let Some(body) = body {
            req = req.json(body);
        }
        let res = send(s, req).await?;
        if res.status().as_u16() == 401 && attempt == 0 {
            *s.token.lock().await = None; // revoked/expired token: fetch a new one and retry once
            rejected = Some(token);
            continue;
        }
        if !res.status().is_success() {
            let status = res.status();
            return Err(Error::Status(status, res.text().await.unwrap_or_default()));
        }
        let text = res.text().await.map_err(|e| e.to_string())?;
        return if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| Error::Other(e.to_string())) };
    }
    Err(Error::Other("Twitch API unauthorized".into()))
}

async fn helix<T: DeserializeOwned>(s: &St, path: &str, query: &[(&str, &str)]) -> Result<Vec<T>, Error> {
    let mut page = request(s, Method::GET, path, query, None).await?;
    serde_json::from_value(page["data"].take()).map_err(|e| Error::Other(e.to_string()))
}

/// Live streams of the given logins, keyed by login. Offline channels are absent.
pub async fn live_streams(s: &St, logins: &[String]) -> Result<HashMap<String, StreamInfo>, String> {
    let mut out = HashMap::new();
    for chunk in logins.chunks(100) {
        let mut query = vec![("first", "100")];
        query.extend(chunk.iter().map(|l| ("user_login", l.as_str())));
        for stream in helix::<StreamInfo>(s, "streams", &query).await? {
            out.insert(stream.user_login.clone(), stream);
        }
    }
    Ok(out)
}

#[derive(Deserialize, Serialize)]
pub struct User {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub profile_image_url: String,
    /// The channel's page, where its extension names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ChannelResult {
    pub broadcaster_login: String,
    pub display_name: String,
    pub is_live: bool,
    pub thumbnail_url: String, // profile picture
    pub game_name: String,
    pub title: String,
    /// A pasted YouTube video link: the video, and its start when it is scheduled.
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub starts_at: Option<i64>,
    /// A pasted YouTube link to a live stream that has ended, which can be downloaded (`POST /vods`).
    #[serde(default)]
    pub past: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Followed {
    pub broadcaster_login: String,
    pub broadcaster_name: String,
}

/// The channels the connected account follows, most recently followed first (at most 500).
pub async fn followed(s: &St) -> Result<Vec<Followed>, String> {
    let user_id = s.setting("twitch_user_id").filter(|id| !id.is_empty()).ok_or("No Twitch account connected")?;
    let mut out = Vec::new();
    let mut after = String::new();
    while out.len() < 500 {
        let mut query = vec![("user_id", user_id.as_str()), ("first", "100")];
        if !after.is_empty() {
            query.push(("after", after.as_str()));
        }
        let mut page = request(s, Method::GET, "channels/followed", &query, None).await?;
        let found: Vec<Followed> = serde_json::from_value(page["data"].take()).map_err(|e| e.to_string())?;
        let empty = found.is_empty();
        out.extend(found);
        match page["pagination"]["cursor"].as_str() {
            Some(cursor) if !cursor.is_empty() && !empty => after = cursor.to_string(),
            _ => break,
        }
    }
    Ok(out)
}

/// Channels whose name matches `query`, as Twitch ranks them (live ones first).
pub async fn search_channels(s: &St, query: &str) -> Result<Vec<ChannelResult>, String> {
    Ok(helix(s, "search/channels", &[("query", query), ("first", "8")]).await?)
}

#[derive(Deserialize)]
pub struct Video {
    pub id: String,
    /// The stream it is the past broadcast of; a highlight or an upload has none.
    pub stream_id: Option<String>,
    pub created_at: String,
    // the rest is for a VOD that is listed or downloaded on its own
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub user_login: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub title: String,
    /// Like `3h8m33s` (`secs`).
    #[serde(default)]
    pub duration: String,
    /// With `%{width}` and `%{height}` to fill in.
    #[serde(default)]
    pub thumbnail_url: String,
}

/// Seconds of a video's `duration`, which Helix writes like `3h8m33s`; 0 for anything else.
pub fn secs(duration: &str) -> i64 {
    let (mut total, mut number) = (0, 0);
    for c in duration.chars() {
        let unit = match c {
            '0'..='9' => {
                number = number * 10 + i64::from(c as u8 - b'0');
                continue;
            }
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return 0,
        };
        total += number * unit;
        number = 0;
    }
    total
}

/// Those of the videos `ids` (at most 100, Helix's limit) that Twitch has.
async fn videos(s: &St, ids: &[String]) -> Result<Vec<Video>, String> {
    let query: Vec<(&str, &str)> = ids.iter().map(|id| ("id", id.as_str())).collect();
    match helix(s, "videos", &query).await {
        // Helix's answer when it has none of them
        Err(Error::Status(reqwest::StatusCode::NOT_FOUND, _)) => Ok(Vec::new()),
        answer => Ok(answer?),
    }
}

/// The VOD `id`, if Twitch has it.
pub async fn video(s: &St, id: &str) -> Result<Option<Video>, String> {
    Ok(videos(s, &[id.to_string()]).await?.into_iter().next())
}

/// Which of the VODs `ids` Twitch no longer has. A request that fails says nothing.
pub async fn missing_videos(s: &St, ids: &[String]) -> Result<Vec<String>, String> {
    let kept = videos(s, ids).await?;
    Ok(ids.iter().filter(|id| !kept.iter().any(|v| &v.id == *id)).cloned().collect())
}

/// The past broadcasts (VODs) Twitch keeps of a channel, newest first.
pub async fn archives(s: &St, user_id: &str) -> Result<Vec<Video>, String> {
    // ponytail: the latest 100, one page; Helix pages further if a channel ever keeps more
    Ok(helix(s, "videos", &[("user_id", user_id), ("type", "archive"), ("first", "100")]).await?)
}

/// The past broadcast (VOD) Twitch keeps of stream `stream_id`, if the channel stores them.
pub async fn archive_video(s: &St, user_id: &str, stream_id: &str) -> Result<Option<Video>, String> {
    Ok(archives(s, user_id).await?.into_iter().find(|v| v.stream_id.as_deref() == Some(stream_id)))
}

/// The Client ID of Twitch's own web player; its GraphQL API takes no other.
const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";

/// The categories VOD `video_id` showed, as `(seconds into it, game)`. Helix has no chapters, so they come
/// from Twitch's GraphQL API. Empty when it showed only one.
pub async fn vod_categories(s: &St, video_id: &str) -> Result<Vec<(i64, String)>, String> {
    let query = "query($id: ID!) { video(id: $id) { moments(momentRequestType: VIDEO_CHAPTER_MARKERS) {
        edges { node { type positionMilliseconds description } } } } }";
    let res = s
        .http
        .post(&s.urls.gql)
        .header("Client-Id", WEB_CLIENT_ID)
        .json(&serde_json::json!({ "query": query, "variables": { "id": video_id } }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("Twitch GraphQL error {}", res.status()));
    }
    game_changes(&res.json().await.map_err(|e| e.to_string())?)
}

fn game_changes(reply: &Value) -> Result<Vec<(i64, String)>, String> {
    if let Some(error) = reply["errors"][0]["message"].as_str() {
        return Err(format!("Twitch GraphQL error: {error}"));
    }
    let edges = reply["data"]["video"]["moments"]["edges"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(edges
        .iter()
        .map(|e| &e["node"])
        .filter(|n| n["type"] == "GAME_CHANGE")
        .filter_map(|n| Some((n["positionMilliseconds"].as_i64()? / 1000, n["description"].as_str()?.to_string())))
        .collect())
}

/// A page of a VOD's chat replay.
pub struct Comments {
    /// When the VOD began, in unix seconds.
    pub start: i64,
    /// How long the VOD is, in seconds. An offset past it gets an error from Twitch, not the last messages.
    pub length: i64,
    /// `(seconds into the VOD, message)`, oldest first.
    pub lines: Vec<(i64, crate::chat::ChatLine)>,
    pub more: bool,
}

/// About 60 messages of VOD `video_id`'s chat replay, from a little before `offset` seconds into it. Only by offset:
/// paging with the replay's cursor takes Twitch's integrity check. `None` when the VOD or its replay is gone.
pub async fn vod_comments(s: &St, video_id: &str, offset: i64) -> Result<Option<Comments>, String> {
    let query = "query($id: ID!, $offset: Int) { video(id: $id) { createdAt lengthSeconds comments(contentOffsetSeconds: $offset) {
        edges { node { contentOffsetSeconds createdAt commenter { login displayName }
            message { userColor fragments { text emote { emoteID } } userBadges { setID version } } } }
        pageInfo { hasNextPage } } } }";
    let res = s
        .http
        .post(&s.urls.gql)
        .header("Client-Id", WEB_CLIENT_ID)
        .json(&serde_json::json!({ "query": query, "variables": { "id": video_id, "offset": offset } }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("Twitch GraphQL error {}", res.status()));
    }
    comments(&res.json().await.map_err(|e| e.to_string())?)
}

fn comments(reply: &Value) -> Result<Option<Comments>, String> {
    if let Some(error) = reply["errors"][0]["message"].as_str() {
        return Err(format!("Twitch GraphQL error: {error}"));
    }
    let video = &reply["data"]["video"];
    let (Some(created), Some(comments)) = (video["createdAt"].as_str(), video["comments"].as_object()) else { return Ok(None) };
    let start = created.parse::<jiff::Timestamp>().map_err(|e| e.to_string())?.as_second();
    let edges = comments.get("edges").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let lines = edges.iter().filter_map(|e| Some((e["node"]["contentOffsetSeconds"].as_i64()?, comment_line(&e["node"])?))).collect();
    let more = comments.get("pageInfo").is_some_and(|p| p["hasNextPage"] == true);
    Ok(Some(Comments { start, length: video["lengthSeconds"].as_i64().unwrap_or(i64::MAX), lines, more }))
}

/// A replay's message as the live chat saves its own: emotes as IRC writes them (`id:start-end`, in characters),
/// badges as `set/version`.
fn comment_line(node: &Value) -> Option<crate::chat::ChatLine> {
    let t = crate::rfc3339(node["createdAt"].as_str()?)?.as_millisecond();
    let commenter = &node["commenter"];
    let user = commenter["displayName"].as_str().filter(|n| !n.is_empty()).or(commenter["login"].as_str())?.to_string();
    let message = &node["message"];
    let mut text = String::new();
    let mut emotes: Vec<(&str, Vec<String>)> = Vec::new();
    for fragment in message["fragments"].as_array()? {
        let piece = fragment["text"].as_str().unwrap_or_default();
        let at = text.chars().count();
        if let Some(id) = fragment["emote"]["emoteID"].as_str()
            && !piece.is_empty()
        {
            let range = format!("{at}-{}", at + piece.chars().count() - 1);
            match emotes.iter_mut().find(|(known, _)| *known == id) {
                Some((_, ranges)) => ranges.push(range),
                None => emotes.push((id, vec![range])),
            }
        }
        text.push_str(piece);
    }
    let badges = message["userBadges"].as_array().into_iter().flatten();
    let badges: Vec<String> = badges
        .filter_map(|b| Some((b["setID"].as_str()?, b["version"].as_str()?)))
        .filter(|(set, _)| !set.is_empty())
        .map(|(set, version)| format!("{set}/{version}"))
        .collect();
    Some(crate::chat::ChatLine {
        t,
        user,
        color: message["userColor"].as_str().unwrap_or_default().to_string(),
        text,
        emotes: emotes.iter().map(|(id, ranges)| format!("{id}:{}", ranges.join(","))).collect::<Vec<_>>().join("/"),
        badges: badges.join(","),
        ..Default::default()
    })
}

/// The Twitch users of these logins; unknown ones are left out.
pub async fn users(s: &St, logins: &[String]) -> Result<Vec<User>, String> {
    let mut out = Vec::new();
    for chunk in logins.chunks(100) {
        let query: Vec<(&str, &str)> = chunk.iter().map(|l| ("login", l.as_str())).collect();
        out.extend(helix::<User>(s, "users", &query).await?);
    }
    Ok(out)
}

/// The Twitch user for `login`, or `None` if the channel doesn't exist.
pub async fn user(s: &St, login: &str) -> Result<Option<User>, String> {
    Ok(helix::<User>(s, "users", &[("login", login)]).await?.into_iter().next())
}

/// The chat badges channel `user_id` and all of Twitch have today, by the `set/version` a chat line names them with.
pub async fn badges(s: &St, user_id: &str) -> Result<HashMap<String, Badge>, String> {
    #[derive(Deserialize)]
    struct Set {
        set_id: String,
        versions: Vec<Version>,
    }
    #[derive(Deserialize)]
    struct Version {
        id: String,
        image_url_2x: String,
        title: String,
    }
    let channel = [("broadcaster_id", user_id)];
    let (global, own) = tokio::try_join!(helix::<Set>(s, "chat/badges/global", &[]), helix::<Set>(s, "chat/badges", &channel))?;
    // the channel's own come last: its subscriber badges replace Twitch's plain ones
    let versions = global.into_iter().chain(own).flat_map(|set| set.versions.into_iter().map(move |v| (set.set_id.clone(), v)));
    Ok(versions.map(|(set, v)| (format!("{set}/{}", v.id), Badge { url: v.image_url_2x, title: v.title })).collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    /// What a mock server was asked: one `METHOD /path?query authorization body` line per request.
    pub(crate) type Log = Arc<Mutex<Vec<String>>>;

    /// Serves the reply `answer` gives each request's log line (`Null`: an empty body); its address and log.
    pub(crate) async fn serve(answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) -> (String, Log) {
        let (answer, log) = (Arc::new(answer), Log::default());
        let seen = log.clone();
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let (answer, seen) = (answer.clone(), seen.clone());
            async move {
                let (parts, body) = req.into_parts();
                let auth = parts.headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                let line = format!("{} {} {auth} {}", parts.method, parts.uri, String::from_utf8_lossy(&body));
                seen.lock().unwrap().push(line.clone());
                let (status, reply) = answer(&line);
                (axum::http::StatusCode::from_u16(status).unwrap(), if reply.is_null() { String::new() } else { reply.to_string() })
            }
        });
        (crate::test_serve(app).await, log)
    }

    /// A state with a Client ID whose Twitch and YouTube requests go to `serve(answer)`.
    pub(crate) async fn mock(answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) -> (St, Log) {
        let (base, log) = serve(answer).await;
        let s = crate::mock_state(&base);
        s.set_setting("client_id", "cid").unwrap();
        (s, log)
    }

    /// `mock` with an app's Client Secret, whose token request it answers itself.
    pub(crate) async fn mock_app(answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) -> (St, Log) {
        let (s, log) = mock(move |req| if req.contains("oauth2/token") { app_token() } else { answer(req) }).await;
        s.set_setting("client_secret", "sec").unwrap();
        (s, log)
    }

    pub(crate) fn set(s: &St, settings: &[(&str, &str)]) {
        for (k, v) in settings {
            s.set_setting(k, v).unwrap();
        }
    }

    pub(crate) fn data(items: Value) -> (u16, Value) {
        (200, json!({ "data": items }))
    }

    pub(crate) fn app_token() -> (u16, Value) {
        (200, json!({ "access_token": "app", "expires_in": 3600 }))
    }

    pub(crate) fn user_json(id: &str, login: &str) -> Value {
        json!({ "id": id, "login": login, "display_name": login, "profile_image_url": "" })
    }

    pub(crate) fn stream_json(login: &str, id: &str) -> Value {
        json!({ "id": id, "user_id": "1", "user_login": login, "user_name": login, "title": "Day 4", "game_name": "Elden Ring",
                "viewer_count": 9, "started_at": "2026-10-31T19:00:00Z" })
    }

    fn user_tokens(access: &str) -> (u16, Value) {
        (200, json!({ "access_token": access, "refresh_token": "r2", "expires_in": 14400 }))
    }

    #[tokio::test]
    async fn retries_once_with_a_new_app_token_when_twitch_rejects_one() {
        let tokens = AtomicUsize::new(0);
        let (s, log) = mock(move |req| match req {
            r if r.contains("oauth2/token") => {
                (200, json!({ "access_token": format!("app{}", tokens.fetch_add(1, Relaxed)), "expires_in": 3600 }))
            }
            r if r.contains("Bearer app0") => (401, Value::Null),
            _ => data(json!([user_json("1", "vexa")])),
        })
        .await;
        set(&s, &[("client_secret", "sec")]);
        assert_eq!(user(&s, "vexa").await.unwrap().unwrap().id, "1");
        assert_eq!(users(&s, &["vexa".into()]).await.unwrap().len(), 1);
        let log = log.lock().unwrap();
        assert_eq!(log.iter().filter(|r| r.contains("oauth2/token")).count(), 2); // the new token is cached
        assert!(log[0].contains("client_secret=sec") && log[0].contains("grant_type=client_credentials"));
        assert!(log.last().unwrap().starts_with("GET /helix/users?login=vexa Bearer app1"));
    }

    #[tokio::test]
    async fn reports_why_a_request_failed() {
        let (s, _) = mock(|req| match req {
            r if r.contains("oauth2/device") => (400, json!("invalid client")),
            r if r.contains("client_secret=bad") => (400, Value::Null),
            r if r.contains("oauth2/token") => app_token(),
            r if r.contains("/helix/videos") => (500, json!("down")),
            r if r.contains("/helix/streams") => (401, Value::Null),
            _ => (204, Value::Null),
        })
        .await;
        set(&s, &[("client_id", "")]);
        assert_eq!(user(&s, "vexa").await.err().unwrap(), super::NOT_SET_UP);
        set(&s, &[("client_id", "cid")]);
        assert_eq!(device_start(&s).await.unwrap_err(), "Twitch refused the login (400 Bad Request): \"invalid client\"");
        assert_eq!(user(&s, "vexa").await.err().unwrap(), "Twitch Client Secret not set, and no Twitch account connected");
        set(&s, &[("client_secret", "bad")]);
        assert!(user(&s, "vexa").await.err().unwrap().starts_with("Twitch auth failed (400"));
        set(&s, &[("client_secret", "sec")]);
        assert_eq!(archive_video(&s, "1", "s1").await.err().unwrap(), "Twitch API error 500 Internal Server Error: \"down\"");
        assert!(live_streams(&s, &["vexa".into()]).await.err().unwrap().starts_with("Twitch API error 401"));
        assert_eq!(request(&s, Method::DELETE, "eventsub/subscriptions", &[("id", "x")], None).await, Ok(Value::Null));
    }

    #[tokio::test]
    async fn uses_the_account_token_without_a_client_secret_and_refreshes_it() {
        let (s, log) = mock(|req| match req {
            r if r.contains("oauth2/token") => user_tokens("user2"),
            r if r.contains("/helix/streams") && r.contains("Bearer user1") => (401, Value::Null),
            r if r.contains("/helix/streams") => data(json!([stream_json("vexa", "s1")])),
            _ => data(json!([])),
        })
        .await;
        set(&s, &[("twitch_user_token", "user1"), ("twitch_user_refresh", "r1"), ("twitch_user_expires", &(now() + 3600).to_string())]);
        assert!(search_channels(&s, "vex").await.unwrap().is_empty());
        assert_eq!(live_streams(&s, &["vexa".into()]).await.unwrap()["vexa"].id, "s1"); // rejected: refreshed and retried
        assert_eq!((s.setting("twitch_user_token").unwrap(), s.setting("twitch_user_refresh").unwrap()), ("user2".into(), "r2".into()));
        assert!(s.setting("twitch_user_expires").unwrap().parse::<i64>().unwrap() > now() + 14000);
        let refresh = log.lock().unwrap().iter().find(|r| r.contains("oauth2/token")).cloned().unwrap();
        assert!(refresh.contains("grant_type=refresh_token") && refresh.contains("refresh_token=r1") && !refresh.contains("client_secret"));
    }

    #[tokio::test]
    async fn requests_at_the_same_time_refresh_the_account_token_once() {
        let refreshes = AtomicUsize::new(0);
        let (s, log) = mock(move |req| match req {
            r if r.contains("oauth2/token") => {
                // a refresh token is good once
                let n = refreshes.fetch_add(1, Relaxed) + 1;
                let unused = r.contains(&format!("refresh_token=r{n}"));
                if unused { user_tokens(&format!("user{}", n + 1)) } else { (400, Value::Null) }
            }
            r if r.contains("/helix/streams") && r.contains("Bearer user2") => (401, Value::Null),
            _ => data(json!([])),
        })
        .await;
        let refreshed = || log.lock().unwrap().iter().filter(|r| r.contains("oauth2/token")).count();
        set(&s, &[("twitch_user_token", "user1"), ("twitch_user_refresh", "r1"), ("twitch_user_expires", "0")]);
        let (one, other) = tokio::join!(search_channels(&s, "vex"), search_channels(&s, "ann"));
        assert!(one.unwrap().is_empty() && other.unwrap().is_empty());
        assert_eq!((refreshed(), s.setting("twitch_user_token").unwrap()), (1, "user2".into()));

        // both are refused with the same token
        let logins = ["vexa".to_string()];
        let (one, other) = tokio::join!(live_streams(&s, &logins), live_streams(&s, &logins));
        assert!(one.unwrap().is_empty() && other.unwrap().is_empty());
        assert_eq!((refreshed(), s.setting("twitch_user_token").unwrap()), (2, "user3".into()));
    }

    #[tokio::test]
    async fn asks_to_connect_again_only_when_twitch_refused_the_refresh_token() {
        let refreshes = AtomicUsize::new(0);
        let (s, _) = mock(move |_| match refreshes.fetch_add(1, Relaxed) {
            0 => (503, Value::Null),
            1 => (429, Value::Null),
            _ => (400, json!({ "status": 400, "message": "Invalid refresh token" })),
        })
        .await;
        set(&s, &[("twitch_user_token", "user1"), ("twitch_user_refresh", "r1"), ("twitch_user_expires", "0")]);
        let failed = async || search_channels(&s, "vex").await.err().unwrap();
        assert_eq!(failed().await, "Twitch didn't renew the login (503 Service Unavailable)");
        assert_eq!(failed().await, "Twitch didn't renew the login (429 Too Many Requests)");
        assert_eq!(failed().await, "The Twitch login expired; connect the account again in Settings");
    }

    #[tokio::test]
    async fn asks_for_a_hundred_logins_at_a_time() {
        let (s, log) = mock_app(|req| match req {
            r if r.contains("user_login=c0&") => data(json!([stream_json("c0", "s0")])),
            r if r.contains("/helix/streams") => data(json!([stream_json("c149", "s149")])),
            r if r.contains("login=c0&") => data(json!([user_json("1", "c0")])),
            _ => data(json!([user_json("2", "c149")])),
        })
        .await;
        let logins: Vec<String> = (0..150).map(|i| format!("c{i}")).collect();
        let live = live_streams(&s, &logins).await.unwrap();
        assert_eq!((live["c0"].id.as_str(), live["c149"].id.as_str(), live.len()), ("s0", "s149", 2));
        let found: Vec<String> = users(&s, &logins).await.unwrap().into_iter().map(|u| u.login).collect();
        assert_eq!(found, ["c0", "c149"]);
        for request in ["GET /helix/streams?first=100&", "GET /helix/users?login="] {
            assert_eq!(log.lock().unwrap().iter().filter(|r| r.starts_with(request)).count(), 2, "{request}");
        }
    }

    #[tokio::test]
    async fn an_empty_page_ends_the_followed_channels_whatever_its_cursor() {
        let (s, log) = mock(|_| (200, json!({ "data": [], "pagination": { "cursor": "more" } }))).await;
        set(&s, &[("twitch_user_id", "7"), ("twitch_user_token", "user1"), ("twitch_user_expires", "99999999999")]);
        let followed = tokio::time::timeout(Duration::from_secs(5), followed(&s)).await.expect("pages without end");
        assert!(followed.unwrap().is_empty());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn pages_through_followed_channels_with_the_account_token() {
        let followed_json =
            |n: usize| json!((0..n).map(|i| json!({ "broadcaster_login": format!("f{i}"), "broadcaster_name": "F" })).collect::<Vec<_>>());
        let (s, log) = mock(move |req| match req {
            r if r.contains("oauth2/token") => user_tokens("user2"),
            r if r.contains("after=p2") => data(followed_json(1)),
            _ => (200, json!({ "data": followed_json(100), "pagination": { "cursor": "p2" } })),
        })
        .await;
        assert_eq!(followed(&s).await.err().unwrap(), "No Twitch account connected");
        set(&s, &[("twitch_user_id", "7"), ("twitch_user_token", "user1"), ("client_secret", "sec")]);
        assert_eq!(followed(&s).await.unwrap().len(), 101);
        let log = log.lock().unwrap();
        // the expired account token is refreshed with the client secret; no app token for the account's own data
        assert!(log[0].contains("grant_type=refresh_token") && log[0].contains("client_secret=sec"));
        assert!(log[1].starts_with("GET /helix/channels/followed?user_id=7&first=100 Bearer user2"));
        assert!(log[2].starts_with("GET /helix/channels/followed?user_id=7&first=100&after=p2"));
        assert_eq!(log.len(), 3);
    }

    #[tokio::test]
    async fn tells_which_vods_twitch_no_longer_has() {
        let vod = |id: &str| json!({ "id": id, "stream_id": "s1", "created_at": "2026-10-30T19:00:00Z" });
        let (s, _) = mock_app(move |req| match req {
            r if r.contains("/helix/videos?id=v1&id=v2&id=v3") => data(json!([vod("v1"), vod("v3")])),
            // Helix's answer when it has none of the ids
            r if r.contains("/helix/videos?id=v4") => (404, json!({ "error": "Not Found", "status": 404, "message": "" })),
            _ => (500, json!("down")),
        })
        .await;
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(missing_videos(&s, &ids(&["v1", "v2", "v3"])).await.unwrap(), ["v2"]);
        assert_eq!(missing_videos(&s, &ids(&["v4"])).await.unwrap(), ["v4"]);
        // a request that failed says nothing about the VOD
        assert!(missing_videos(&s, &ids(&["v5"])).await.is_err());
    }

    #[test]
    fn reads_vod_lengths() {
        assert_eq!((secs("3h8m33s"), secs("47m2s"), secs("9s"), secs("12h")), (11313, 2822, 9, 43200));
        assert_eq!((secs(""), secs("1:02:03"), secs("soon")), (0, 0, 0));
    }

    #[tokio::test]
    async fn finds_the_vod_of_a_stream() {
        let (s, _) = mock_app(|req| match req {
            r if r.contains("/helix/videos?user_id=1&type=archive&first=100") => data(json!([
                { "id": "v1", "stream_id": "s1", "created_at": "2026-10-30T19:00:00Z" },
                { "id": "v2", "stream_id": null, "created_at": "2026-10-31T19:00:00Z" },
            ])),
            _ => data(json!([])),
        })
        .await;
        assert_eq!(archive_video(&s, "1", "s1").await.unwrap().unwrap().id, "v1");
        assert!(archive_video(&s, "1", "s2").await.unwrap().is_none());
        assert!(user(&s, "nobody").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn reads_the_categories_of_a_vod() {
        let (s, log) = mock(|req| match req {
            r if r.contains(r#""id":"v1""#) => data(json!({ "video": { "moments": { "edges": [
                { "node": { "type": "GAME_CHANGE", "positionMilliseconds": 0, "description": "Just Chatting" } },
                { "node": { "type": "HIGHLIGHT", "positionMilliseconds": 5000, "description": "Clip" } },
                { "node": { "type": "GAME_CHANGE", "positionMilliseconds": 3_600_500, "description": "Elden Ring" } },
            ] } } })),
            r if r.contains(r#""id":"v2""#) => data(json!({ "video": null })), // deleted
            _ => (200, json!({ "errors": [{ "message": "service timeout" }] })),
        })
        .await;
        let categories = vod_categories(&s, "v1").await.unwrap();
        assert_eq!(categories, [(0, "Just Chatting".to_string()), (3600, "Elden Ring".to_string())]);
        assert!(log.lock().unwrap()[0].starts_with("POST /gql"));
        assert!(vod_categories(&s, "v2").await.unwrap().is_empty());
        assert_eq!(vod_categories(&s, "v3").await.unwrap_err(), "Twitch GraphQL error: service timeout");
    }

    #[tokio::test]
    async fn connects_an_account_by_device_code() {
        let (s, log) = mock(|req| match req {
            r if r.contains("oauth2/device") => {
                (200, json!({ "user_code": "ABCD", "device_code": "dev", "interval": 5, "expires_in": 1800 }))
            }
            r if r.contains("device_code=waiting") => (400, json!({ "message": "authorization_pending" })),
            r if r.contains("device_code=denied") => (400, json!({ "message": "access_denied" })),
            r if r.contains("device_code=dev") => user_tokens("user1"),
            r if r.contains("/helix/users Bearer user1") => data(json!([user_json("7", "vexa")])),
            _ => (500, Value::Null),
        })
        .await;
        set(&s, &[("client_secret", "sec")]);
        assert_eq!(device_start(&s).await.unwrap()["user_code"], "ABCD");
        assert!(log.lock().unwrap()[0].contains("scopes=user%3Aread%3Afollows"));
        assert_eq!(device_poll(&s, "waiting").await, Ok(None));
        assert!(device_poll(&s, "denied").await.unwrap_err().contains("access_denied"));
        assert_eq!(device_poll(&s, "dev").await, Ok(Some("vexa".into())));
        assert_eq!((account(&s).as_deref(), s.setting("twitch_user_id").as_deref()), (Some("vexa"), Some("7")));
        disconnect(&s).unwrap();
        assert_eq!((account(&s), s.setting("twitch_user_token").as_deref()), (None, Some("")));
    }

    #[tokio::test]
    async fn an_account_that_isnt_known_yet_doesnt_go_by_the_name_of_the_one_before() {
        let (s, _) = mock(|req| match req {
            r if r.contains("oauth2/token") => user_tokens("new"),
            _ => (503, Value::Null),
        })
        .await;
        set(&s, &[("twitch_user_token", "old"), ("twitch_user_login", "vexa"), ("twitch_user_id", "7")]);
        assert!(device_poll(&s, "dev").await.is_err());
        assert_eq!((account(&s), s.setting("twitch_user_id")), (None, Some(String::new())));
    }
}
