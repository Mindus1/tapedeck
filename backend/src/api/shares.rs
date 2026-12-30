//! Links that open recordings without a login: a player's (`auth::play_link`), and the share links an admin gives to someone
//! without an account, which may have a password, an end or none, and what they show beside the video.
use super::recordings::*;
use super::*;
use aws_lc_rs::hmac;
use axum::http::{Extensions, HeaderMap};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64URL};

/// What a share link can show beside the video, by the names in `shares.boxes`. What isn't among a link's isn't sent.
const BOXES: [&str; 9] = ["chat", "highlights", "chapters", "viewers", "gaps", "transcript", "subtitles", "summary", "clips"];

/// How many links that still work open each recording.
pub(super) const PER_RECORDING: &str = "SELECT i.history_id, COUNT(DISTINCT s.id) FROM share_items i JOIN shares s ON s.id = i.share_id
    WHERE s.expires_at IS NULL OR s.expires_at > unixepoch() GROUP BY i.history_id";

const LINK_NOT_FOUND: &str = "Link not found";

/// A recording, or one of its clips.
#[derive(Deserialize, PartialEq)]
struct ItemIn {
    history: i64,
    clip: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct ShareIn {
    /// In the order they are shown in.
    items: Vec<ItemIn>,
    /// When it ends; `null`: never. It has to be said: a link that never ends shouldn't come from a forgotten field.
    #[serde(deserialize_with = "Option::deserialize")]
    expires_at: Option<i64>,
    #[serde(default)]
    note: String,
    /// Absent: unchanged, empty: removed, else the new one.
    password: Option<String>,
    #[serde(default)]
    download: bool,
    boxes: Vec<String>,
}

#[derive(Serialize)]
struct ItemOut {
    history_id: i64,
    clip_id: Option<i64>,
    title: Option<String>,
    display_name: String,
    started_at: i64,
    /// The recording's: one still going shows live, one that failed not until it is saved after all.
    status: String,
    /// In the trash: the link leaves it out until it is restored.
    trashed: bool,
    clip_name: Option<String>,
    /// The clip's stretch of the recording's video, in seconds.
    clip_range: Option<(f64, f64)>,
}

#[derive(Serialize)]
pub(super) struct ShareOut {
    id: i64,
    /// Opens it. Not known of a link made before they were kept.
    token: Option<String>,
    note: String,
    password: bool,
    download: bool,
    boxes: Vec<String>,
    created_at: i64,
    expires_at: Option<i64>,
    opens: i64,
    opened_at: Option<i64>,
    items: Vec<ItemOut>,
}

/// The links that still work, newest first: all, those that open a recording, or one of them.
fn shares(db: &rusqlite::Connection, history: Option<i64>, id: Option<i64>) -> rusqlite::Result<Vec<ShareOut>> {
    let mut out: Vec<ShareOut> = Vec::new();
    let mut found = db.prepare(
        "SELECT s.id, s.token, s.note, s.password IS NOT NULL, s.download, s.boxes, s.created_at, s.expires_at, s.opens, s.opened_at,
                i.history_id, i.clip_id, h.title, COALESCE(h.display_name, h.login), h.started_at, h.deleted_at IS NOT NULL, c.name, c.start, c.end,
                h.status
         FROM shares s JOIN share_items i ON i.share_id = s.id JOIN history h ON h.id = i.history_id LEFT JOIN clips c ON c.id = i.clip_id
         WHERE (s.expires_at IS NULL OR s.expires_at > ?1) AND (?2 IS NULL OR s.id = ?2)
           AND (?3 IS NULL OR s.id IN (SELECT share_id FROM share_items WHERE history_id = ?3))
         ORDER BY s.created_at DESC, s.id DESC, i.position, i.id",
    )?;
    let mut rows = found.query(params![crate::now(), id, history])?;
    while let Some(r) = rows.next()? {
        let item = ItemOut {
            history_id: r.get(10)?,
            clip_id: r.get(11)?,
            title: r.get(12)?,
            display_name: r.get(13)?,
            started_at: r.get(14)?,
            trashed: r.get(15)?,
            clip_name: r.get(16)?,
            clip_range: r.get::<_, Option<f64>>(17)?.zip(r.get(18)?),
            status: r.get(19)?,
        };
        let id = r.get(0)?;
        match out.last_mut().filter(|last| last.id == id) {
            Some(share) => share.items.push(item),
            None => out.push(ShareOut {
                id,
                token: r.get(1)?,
                note: r.get(2)?,
                password: r.get(3)?,
                download: r.get(4)?,
                boxes: listed(&r.get::<_, String>(5)?),
                created_at: r.get(6)?,
                expires_at: r.get(7)?,
                opens: r.get(8)?,
                opened_at: r.get(9)?,
                items: vec![item],
            }),
        }
    }
    Ok(out)
}

fn listed(boxes: &str) -> Vec<String> {
    boxes.split(',').filter(|b| !b.is_empty()).map(String::from).collect()
}

#[derive(Deserialize)]
pub(super) struct SharesQuery {
    history: Option<i64>,
}

pub(super) async fn list_shares(State(s): State<St>, Query(q): Query<SharesQuery>) -> ApiResult<Vec<ShareOut>> {
    Ok(Json(shares(&s.db.lock().unwrap(), q.history, None)?))
}

pub(super) async fn create_share(State(s): State<St>, headers: HeaderMap, Json(b): Json<ShareIn>) -> ApiResult<ShareOut> {
    save(&s, &headers, None, b).await
}

/// Changes a link as a whole, but for its password, which stays unless a new one is given.
pub(super) async fn edit_share(
    State(s): State<St>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(b): Json<ShareIn>,
) -> ApiResult<ShareOut> {
    save(&s, &headers, Some(id), b).await
}

async fn save(s: &St, headers: &HeaderMap, id: Option<i64>, b: ShareIn) -> ApiResult<ShareOut> {
    let note = b.note.trim();
    if note.chars().count() > 200 || note.chars().any(char::is_control) {
        return Err(bad("A note is one line of at most 200 characters"));
    }
    if b.expires_at.is_some_and(|at| at <= crate::now()) {
        return Err(bad("A link's end has to be in the future"));
    }
    if b.items.is_empty() {
        return Err(bad("A link needs a recording to open"));
    }
    if let Some(unknown) = b.boxes.iter().find(|b| !BOXES.contains(&b.as_str())) {
        return Err(bad(format!("Unknown box: {unknown}")));
    }
    let boxes: Vec<&str> = BOXES.into_iter().filter(|known| b.boxes.iter().any(|b| b == known)).collect();
    let password = match b.password {
        // off the runtime's threads: a hash is made to take its time
        Some(password) if !password.is_empty() => Some(Some(tokio::task::spawn_blocking(move || auth::hash_password(&password)).await?)),
        Some(_) => Some(None),
        None => None,
    };
    let db = s.db.lock().unwrap();
    // it waits for `db` while a password change ends the links: none is made after that with an ended session
    auth::still_allowed(s, &db, headers, auth::Role::Admin)?;
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM share_items WHERE share_id IN (SELECT id FROM shares WHERE expires_at <= ?1)", [crate::now()])?;
    let id = match id {
        Some(id) => id,
        None => {
            let token = auth::random_token();
            tx.execute(
                "INSERT INTO shares(token_hash, token, boxes, created_at) VALUES (?1, ?2, '', ?3)",
                params![auth::token_hash(&token), token, crate::now()],
            )?;
            tx.last_insert_rowid()
        }
    };
    let changed = tx.execute(
        "UPDATE shares SET note = ?2, download = ?3, boxes = ?4, expires_at = ?5 WHERE id = ?1",
        params![id, note, b.download, boxes.join(","), b.expires_at],
    )?;
    if changed == 0 {
        return Err(not_found(LINK_NOT_FOUND));
    }
    if let Some(password) = password {
        tx.execute("UPDATE shares SET password = ?2 WHERE id = ?1", params![id, password])?;
    }
    // an item that stays keeps its id, which whoever is watching it asks with
    tx.execute("UPDATE share_items SET position = -1 WHERE share_id = ?1", [id])?;
    for (position, item) in b.items.iter().enumerate().filter(|(i, item)| !b.items[..*i].contains(item)) {
        let position = position as i64;
        let place = "UPDATE share_items SET position = ?4 WHERE share_id = ?1 AND history_id = ?2 AND clip_id IS ?3";
        if tx.execute(place, params![id, item.history, item.clip, position])? == 0 {
            shareable(&tx, item)?;
            tx.execute(
                "INSERT INTO share_items(share_id, history_id, clip_id, position) VALUES (?1, ?2, ?3, ?4)",
                params![id, item.history, item.clip, position],
            )?;
        }
    }
    tx.execute("DELETE FROM share_items WHERE share_id = ?1 AND position = -1", [id])?;
    tx.commit()?;
    s.changed("history"); // the lists say which recordings are shared
    Ok(Json(shares(&db, None, Some(id))?.pop().ok_or_else(|| not_found(LINK_NOT_FOUND))?))
}

/// Whether a link can open it: a recording that is running, being joined or saved and isn't in the trash, or a clip of a
/// saved one.
fn shareable(db: &rusqlite::Connection, item: &ItemIn) -> Result<(), ApiError> {
    let (status, trashed, file): (String, bool, Option<String>) = db
        .query_row("SELECT status, deleted_at IS NOT NULL, file FROM history WHERE id = ?1", [item.history], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?
        .ok_or_else(|| not_found("Recording not found"))?;
    let opens = match status.as_str() {
        "recording" | "processing" => item.clip.is_none(),
        "done" => file.is_some_and(|f| f.ends_with(".mp4")),
        _ => false,
    };
    if !opens || trashed {
        return Err(conflict("Only running and saved recordings can be shared"));
    }
    if let Some(clip) = item.clip
        && db.query_row("SELECT 1 FROM clips WHERE id = ?1 AND history_id = ?2", [clip, item.history], |_| Ok(())).optional()?.is_none()
    {
        return Err(not_found("Clip not found"));
    }
    Ok(())
}

pub(super) async fn delete_share(State(s): State<St>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if s.db.lock().unwrap().execute("DELETE FROM share_items WHERE share_id = ?1", [id])? == 0 {
        return Err(not_found(LINK_NOT_FOUND));
    }
    s.changed("history");
    Ok(StatusCode::NO_CONTENT)
}

/// What a link opens: a recording outside the trash, or one of its clips.
struct Target {
    history_id: i64,
    clip_id: Option<i64>,
    expires_at: Option<i64>,
    /// None: a player's link, which is only for the video.
    share: Option<Share>,
}

struct Share {
    id: i64,
    item: i64,
    password: Option<String>,
    download: bool,
    boxes: Vec<String>,
}

impl Target {
    fn shows(&self, what: &str) -> bool {
        self.share.as_ref().is_some_and(|share| share.boxes.iter().any(|b| b == what))
    }
}

fn expired() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, "This link has expired".into())
}

fn not_shared() -> ApiError {
    not_found("Not shared with this link")
}

/// What `token` opens. A share link's may name one of its videos after a dot; without it, the first one is meant.
fn target(db: &rusqlite::Connection, token: &str) -> Result<Target, ApiError> {
    if let Some((history_id, expires_at)) = auth::play_target(db, token)? {
        return Ok(Target { history_id, clip_id: None, expires_at: Some(expires_at), share: None });
    }
    let (token, item) = match token.split_once('.') {
        Some((token, item)) => (token, Some(item.parse::<i64>().map_err(|_| expired())?)),
        None => (token, None),
    };
    db.query_row(
        "SELECT i.history_id, i.clip_id, s.expires_at, s.id, i.id, s.password, s.download, s.boxes
         FROM shares s JOIN share_items i ON i.share_id = s.id JOIN history h ON h.id = i.history_id
         WHERE s.token_hash = ?1 AND (s.expires_at IS NULL OR s.expires_at > ?2) AND h.deleted_at IS NULL AND (?3 IS NULL OR i.id = ?3)
         ORDER BY i.position, i.id LIMIT 1",
        params![auth::token_hash(token), crate::now(), item],
        |r| {
            let share =
                Share { id: r.get(3)?, item: r.get(4)?, password: r.get(5)?, download: r.get(6)?, boxes: listed(&r.get::<_, String>(7)?) };
            Ok(Target { history_id: r.get(0)?, clip_id: r.get(1)?, expires_at: r.get(2)?, share: Some(share) })
        },
    )
    .optional()?
    .ok_or_else(expired)
}

/// What a browser's proof that it gave a link's password signs: another password ends it.
fn signed(share: i64, password: &str) -> Vec<u8> {
    format!("{share} {password}").into_bytes()
}

/// Whether the browser may see what the link opens. Its proof is signed with a key that only this process has, so a copy of
/// the database is of no use to make one, and a restart asks for the password again.
fn unlocked(s: &St, headers: &HeaderMap, t: &Target) -> bool {
    let Some((share, password)) = t.share.as_ref().and_then(|share| Some((share.id, share.password.as_ref()?))) else { return true };
    let shown = auth::cookie(headers, &format!("share-{share}")).and_then(|cookie| B64URL.decode(cookie).ok());
    shown.is_some_and(|tag| hmac::verify(&s.share_key, &signed(share, password), &tag).is_ok())
}

/// What a link opens for whoever may see it: one with a password only once it was given.
fn opened(s: &St, headers: &HeaderMap, token: &str) -> Result<Target, ApiError> {
    let t = target(&s.db.lock().unwrap(), token)?;
    if unlocked(s, headers, &t) { Ok(t) } else { Err(ApiError(StatusCode::FORBIDDEN, "This link needs its password".into())) }
}

/// `opened`, for one of the boxes beside the video, and the part of the video it is about.
fn boxed(s: &St, headers: &HeaderMap, token: &str, what: &[&str]) -> Result<(Target, Stretch), ApiError> {
    let t = opened(s, headers, token)?;
    if !what.iter().any(|what| t.shows(what)) {
        return Err(not_shared());
    }
    let part = stretch(&s.db.lock().unwrap(), &t)?;
    Ok((t, part))
}

/// The part of the recording's video a link shows; nothing of it for a clip whose stretch a cut took out of the video.
fn stretch(db: &rusqlite::Connection, t: &Target) -> Result<Stretch, ApiError> {
    let Some(clip) = t.clip_id else { return Ok(Stretch::ALL) };
    let (from, to, length): (f64, f64, f64) = db
        .query_row(
            concat!(
                "SELECT c.start, c.end, ",
                video_secs!(),
                " FROM clips c JOIN history ON history.id = c.history_id WHERE c.id = ?1 AND c.history_id = ?2"
            ),
            [clip, t.history_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(expired)?;
    // the length is counted in whole seconds and can differ from the file's by a little (`clipOutside` in the web)
    Ok(if from < 0.0 || to > length + 2.0 { Stretch { from: 0.0, to: 0.0 } } else { Stretch { from, to } })
}

/// What is known beside the video, cut to a clip's stretch of it, and how many seconds of the stream that is. The summary
/// is of the whole recording, which a clip's link doesn't show.
fn cut_to(mut b: Beside, secs: i64, part: Stretch) -> (Beside, i64) {
    if part.to.is_infinite() {
        return (b, secs);
    }
    b.summary = None;
    let (from, to) = (part.from as i64, part.to.ceil() as i64);
    for chapters in [&mut b.chapters, &mut b.titles] {
        chapters.retain_mut(|c| {
            (c.start, c.end) = (c.start.max(from) - from, c.end.min(to) - from);
            c.end > c.start
        });
    }
    b.chapters = finalize::without_lone_chapter(b.chapters);
    // the viewers and gaps go by the stream's time, which runs on where the video has a gap
    let spans = spans(&b);
    let began = capture::wall_offset(from, &spans);
    let ended = if to > from { capture::wall_offset(to - 1, &spans) + 1 } else { began };
    b.viewers.retain(|(at, _)| (began..ended).contains(at));
    b.viewers.iter_mut().for_each(|(at, _)| *at -= began);
    b.gaps.retain_mut(|g| {
        (g.from, g.to, g.at) = (g.from.max(began) - began, g.to.min(ended) - began, (g.at - from).max(0));
        g.to > g.from
    });
    (b, ended - began)
}

fn spans(b: &Beside) -> Vec<capture::Gap> {
    b.gaps.iter().map(|g| (g.from, g.to, g.filled)).collect()
}

/// Takes the gaps out. The viewers then go by the video's time, as nothing says any more where the stream's runs on.
fn without_gaps(mut b: Beside, secs: i64) -> (Beside, i64) {
    let spans = spans(&b);
    b.viewers.iter_mut().for_each(|(at, _)| *at = capture::video_offset(*at, &spans));
    b.gaps.clear();
    (b, capture::video_offset(secs, &spans))
}

/// How a link's video is called, how long it is and how its recording is getting on; None once it is gone.
fn about(db: &rusqlite::Connection, history_id: i64, clip_id: Option<i64>) -> rusqlite::Result<Option<Value>> {
    // a recording still going has no length yet, and `video_secs!` counts it as 0
    let recording = concat!(
        "SELECT title, COALESCE(display_name, login), started_at, iif(ended_at IS NULL, NULL, ",
        video_secs!(),
        "), status FROM history WHERE id = ?1"
    );
    let found = db.query_row(recording, [history_id], |r| {
        let (title, channel, started_at): (Option<String>, String, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
        let (length, status): (Option<f64>, String) = (r.get(3)?, r.get(4)?);
        Ok(json!({ "title": title, "channel": channel, "started_at": started_at, "length": length, "status": status, "clip": null }))
    });
    let Some(mut about) = found.optional()? else { return Ok(None) };
    if let Some(clip) = clip_id {
        let of = "SELECT name, end - start FROM clips WHERE id = ?1 AND history_id = ?2";
        let found: Option<(String, f64)> = db.query_row(of, [clip, history_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((name, secs)) = found else { return Ok(None) };
        (about["clip"], about["length"]) = (json!({ "name": name }), json!(secs));
    }
    Ok(Some(about))
}

fn has_lines(db: &rusqlite::Connection, id: i64, part: Stretch) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM transcript_segments WHERE history_id = ?1 AND start_ms < ?2 AND end_ms > ?3)",
        params![id, part.to * 1000.0, part.from * 1000.0],
        |r| r.get(0),
    )
}

/// What a link opens: of a share link with a password only that it has one, until it was given.
pub(super) async fn play_info(State(s): State<St>, Path(token): Path<String>, headers: HeaderMap) -> ApiResult<Value> {
    let (mut info, clips_of) = read_info(&s, &headers, &token)?;
    if let Some(id) = clips_of {
        let Json(clips) = list_clips(State(s), Path(id)).await?;
        // never a file's path
        let shown = |c: &ClipOut| json!({ "id": c.id, "start": c.start, "end": c.end, "name": c.name, "bytes": c.bytes });
        info["clips"] = clips.iter().map(shown).collect();
    }
    Ok(Json(info))
}

/// `play_info` but for the clips, and the recording whose clips belong in it.
fn read_info(s: &St, headers: &HeaderMap, token: &str) -> Result<(Value, Option<i64>), ApiError> {
    let capturing: Vec<i64> = s.recordings.lock().unwrap().keys().copied().collect(); // let go before `db` is locked
    let db = s.db.lock().unwrap();
    let t = target(&db, token)?;
    if !unlocked(s, headers, &t) {
        return Ok((json!({ "locked": true }), None));
    }
    // it or its clip may have been deleted since the token was checked
    let mut info = about(&db, t.history_id, t.clip_id)?.ok_or_else(expired)?;
    let part = stretch(&db, &t)?;
    let spoken = has_lines(&db, t.history_id, part)?;
    info["expires_at"] = json!(t.expires_at);
    info["subtitles"] = json!(spoken && t.clip_id.is_none() && (t.share.is_none() || t.shows("subtitles")));
    let Some(share) = &t.share else { return Ok((info, None)) };

    // the page asks for the link itself once, for one of its videos as often as it is picked or changes
    if !token.contains('.') {
        db.execute("UPDATE shares SET opens = opens + 1, opened_at = ?2 WHERE id = ?1", params![share.id, crate::now()])?;
    }
    let (login, user_id, started_at, ended_at): (String, Option<String>, i64, i64) = db.query_row(
        "SELECT login, user_id, started_at, COALESCE(ended_at, ?2) FROM history WHERE id = ?1",
        [t.history_id, crate::now()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    // what the player has to know of the file; a clip has no previews (`play_preview`)
    let file: Value = db.query_row(
        concat!("SELECT quality, resolution, iif(?2, 0, previews), previews_at, ", stream_start!(), " FROM history WHERE id = ?1"),
        params![t.history_id, t.clip_id.is_some()],
        |r| {
            let (quality, resolution): (Option<String>, Option<String>) = (r.get(0)?, r.get(1)?);
            let (previews, previews_at, stream_started_at): (i64, i64, Option<i64>) = (r.get(2)?, r.get(3)?, r.get(4)?);
            Ok(json!({ "quality": quality, "resolution": resolution, "previews": previews, "previews_at": previews_at,
                "stream_started_at": stream_started_at }))
        },
    )?;
    let whole = beside(&db, t.history_id, &login, started_at, ended_at)?;
    let (mut known, mut stream_secs) = cut_to(whole, ended_at - started_at, part);
    if !t.shows("gaps") {
        (known, stream_secs) = without_gaps(known, stream_secs);
    }
    if !t.shows("chapters") {
        (known.chapters, known.titles) = Default::default();
    }
    if !t.shows("viewers") {
        known.viewers.clear();
    }
    if !t.shows("summary") {
        known.summary = None;
    }
    let mut videos = Vec::new();
    let items: Vec<(i64, i64, Option<i64>)> = db
        .prepare(
            "SELECT i.id, i.history_id, i.clip_id FROM share_items i JOIN history h ON h.id = i.history_id
             WHERE i.share_id = ?1 AND h.deleted_at IS NULL ORDER BY i.position, i.id",
        )?
        .query_map([share.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, history_id, clip_id) in items {
        if let Some(mut video) = about(&db, history_id, clip_id)? {
            video["id"] = json!(id);
            videos.push(video);
        }
    }
    let twins = channels::rules(&db, &login).twins;
    let more = json!({
        "item": share.item, "items": videos, "boxes": share.boxes, "download": share.download && info["status"] == "done",
        "capturing": capturing.contains(&t.history_id), "login": login, "user_id": user_id, "stream_secs": stream_secs, "services": services_of(&login, &twins),
        "chat": t.shows("chat"), "highlights": t.shows("highlights"),
        "transcript": spoken && t.shows("transcript"), "clips": [],
    });
    for more in [more, file, json!(known)] {
        info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    }
    Ok((info, (t.clip_id.is_none() && t.shows("clips")).then_some(t.history_id)))
}

/// What the page has to know of the services a recording's chat and gaps can be from: not which others are installed.
fn services_of(login: &str, twins: &[String]) -> Vec<Value> {
    let mut platforms = Platform::BUILT_IN.to_vec();
    for p in [login].into_iter().chain(twins.iter().map(String::as_str)).map(Platform::of) {
        if !platforms.contains(&p) {
            platforms.push(p);
        }
    }
    let shown = |p: &Platform| json!({ "id": p.id(), "name": p.name(), "prefix": p.prefix(), "built_in": Platform::BUILT_IN.contains(p), "icon": p.icon(), "held": p.held_texts() });
    platforms.iter().map(shown).collect()
}

#[derive(Deserialize)]
pub(super) struct Unlock {
    password: String,
}

/// Opens a link's password for this browser, until it is closed. A wrong one counts like a wrong login.
pub(super) async fn play_unlock(
    State(s): State<St>,
    Path(token): Path<String>,
    headers: HeaderMap,
    extensions: Extensions,
    Json(b): Json<Unlock>,
) -> Result<Response, ApiError> {
    let t = target(&s.db.lock().unwrap(), &token)?;
    let Some((share, password)) = t.share.and_then(|share| Some((share.id, share.password?))) else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let attempt = auth::Attempt::start(&s, &headers, &extensions)?;
    if auth::check_password(b.password, vec![((), password.clone())]).await.is_none() {
        attempt.failed(&s);
        return Err(ApiError(StatusCode::FORBIDDEN, auth::WRONG_PASSWORD.into()));
    }
    attempt.take_back(&s);
    let tag = B64URL.encode(hmac::sign(&s.share_key, &signed(share, &password)));
    let cookie = format!("share-{share}={tag}; HttpOnly; SameSite=Strict; Path=/api/play{}", auth::secure(&headers));
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

pub(super) async fn play_media(
    State(s): State<St>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let t = opened(&s, &headers, &token)?;
    let download = q.download && t.share.is_some_and(|share| share.download);
    if let Some(clip) = t.clip_id {
        return shared_clip(&s, t.history_id, clip, download, req).await?.ok_or_else(expired);
    }
    let mut res = history_media(State(s), Path(t.history_id), Query(MediaQuery { download }), req).await?;
    // the link's address stays the same when a cut replaces the file: whoever kept some of the old one has to ask
    res.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-cache"));
    Ok(res)
}

/// A clip's file, if it is one of this recording's.
async fn shared_clip(s: &St, history: i64, clip: i64, download: bool, req: axum::extract::Request) -> Result<Option<Response>, ApiError> {
    let found =
        s.db.lock().unwrap().query_row("SELECT 1 FROM clips WHERE id = ?1 AND history_id = ?2", [clip, history], |_| Ok(())).optional()?;
    match found {
        Some(()) => Ok(Some(clip_file(State(s.clone()), Path(clip), Query(MediaQuery { download }), req).await?)),
        None => Ok(None),
    }
}

/// A sheet of the small frames that the player's seek bar shows. A clip's link has none: a sheet has the frames of a quarter of
/// an hour, which are more than the clip's. Nor has any those that `previews` doesn't count: what a cut took out of the video
/// is on the old sheets until the new ones are made.
pub(super) async fn play_preview(
    State(s): State<St>,
    Path((token, sheet)): Path<(String, u32)>,
    headers: HeaderMap,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let t = opened(&s, &headers, &token)?;
    let counted = "SELECT 1 FROM history WHERE id = ?1 AND previews >= ?2";
    if t.clip_id.is_some() || s.db.lock().unwrap().query_row(counted, params![t.history_id, sheet], |_| Ok(())).optional()?.is_none() {
        return Err(not_shared());
    }
    preview_sheet(State(s), Path((t.history_id, sheet)), req).await
}

/// One of the recording's clips, from the box that lists them.
pub(super) async fn play_clip(
    State(s): State<St>,
    Path((token, clip)): Path<(String, i64)>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let (t, _) = boxed(&s, &headers, &token, &["clips"])?;
    if t.clip_id.is_some() {
        return Err(not_shared());
    }
    let download = q.download && t.share.is_some_and(|share| share.download);
    shared_clip(&s, t.history_id, clip, download, req).await?.ok_or_else(not_shared)
}

pub(super) async fn play_subtitles(State(s): State<St>, Path(token): Path<String>, headers: HeaderMap) -> Result<Response, ApiError> {
    let t = opened(&s, &headers, &token)?;
    if t.clip_id.is_some() || (t.share.is_some() && !t.shows("subtitles")) {
        return Err(not_shared());
    }
    subtitles(State(s), Path(t.history_id)).await
}

pub(super) async fn play_live(
    State(s): State<St>,
    Path(token): Path<String>,
    headers: HeaderMap,
    query: Query<LiveQuery>,
) -> Result<Response, ApiError> {
    let id = whole(&s, &headers, &token)?;
    live_playlist(State(s), Path(id), query).await
}

pub(super) async fn play_segment(
    State(s): State<St>,
    Path((token, part, name)): Path<(String, String, String)>,
    headers: HeaderMap,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let id = whole(&s, &headers, &token)?;
    segment(State(s), Path((id, part, name)), req).await
}

/// The recording a link opens, for the parts of one that isn't saved yet: a clip's link opens only the clip.
fn whole(s: &St, headers: &HeaderMap, token: &str) -> Result<i64, ApiError> {
    let t = opened(s, headers, token)?;
    if t.clip_id.is_some() { Err(not_shared()) } else { Ok(t.history_id) }
}

pub(super) async fn play_chat(
    State(s): State<St>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ChatQuery>,
) -> ApiResult<Vec<ChatOut>> {
    let (t, part) = boxed(&s, &headers, &token, &["chat"])?;
    replay(&s, t.history_id, q, part).await
}

pub(super) async fn play_chat_find(
    State(s): State<St>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Query(q): Query<SearchQuery>,
) -> ApiResult<Vec<ChatOut>> {
    let (t, part) = boxed(&s, &headers, &token, &["chat"])?;
    find(&s, t.history_id, q, part).await
}

pub(super) async fn play_badges(State(s): State<St>, Path(token): Path<String>, headers: HeaderMap) -> Result<Response, ApiError> {
    let (t, _) = boxed(&s, &headers, &token, &["chat"])?;
    Ok(chat_badges(State(s), Path(t.history_id)).await?.into_response())
}

/// How busy the chat was, where the chat is shared, and its highlights, where they are.
pub(super) async fn play_heatmap(State(s): State<St>, Path(token): Path<String>, headers: HeaderMap) -> ApiResult<Heatmap> {
    let (t, part) = boxed(&s, &headers, &token, &["chat", "highlights"])?;
    let Json(mut heat) = heatmap(&s, t.history_id, part).await?;
    if !t.shows("chat") {
        (heat.counts, heat.paid) = Default::default();
    }
    if !t.shows("highlights") {
        heat.highlights.clear();
    }
    Ok(Json(heat))
}

pub(super) async fn play_transcript(State(s): State<St>, Path(token): Path<String>, headers: HeaderMap) -> ApiResult<Vec<Line>> {
    let (t, part) = boxed(&s, &headers, &token, &["transcript"])?;
    let Json(mut lines) = transcript(State(s), Path(t.history_id)).await?;
    let (from, to) = ((part.from * 1000.0) as i64, (part.to * 1000.0) as i64);
    lines.retain_mut(|l| {
        (l.start_ms, l.end_ms) = (l.start_ms.max(from) - from, l.end_ms.min(to) - from);
        l.end_ms > l.start_ms
    });
    Ok(Json(lines))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Answer, call, protected, send};
    use crate::{capturing_into, one, seed, test_dir};
    use axum::http::{Request, StatusCode, header};
    use serde_json::{Value, json};

    /// Saved recording 1, "Boss rush" by VexaPlays, an hour long with a transcript, and its 10 s clip 1, "Boss fight".
    fn shareable(name: &str) -> crate::St {
        let s = crate::test_state();
        let dir = test_dir(name);
        let (video, clip) = (dir.join("a.mp4"), dir.join("a_clip.mp4"));
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(&clip, b"clip").unwrap();
        let path = |p: &std::path::Path| p.display().to_string().replace('\'', "''");
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, display_name, started_at, ended_at, status, title, file)
                    VALUES (1, 'vexa', 'VexaPlays', 1000, 4600, 'done', 'Boss rush', '{}');
                 INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (1, 0, 1000, 'hello'), (1, 19000, 22000, 'the boss');
                 INSERT INTO clips(id, history_id, start, end, file, name, created_at) VALUES (1, 1, 20, 30, '{}', 'Boss fight', 0);",
                path(&video),
                path(&clip)
            ),
        );
        s
    }

    const ALL: [&str; 9] = super::BOXES;

    /// A link to `items` for a week that shows everything, with `more` over it.
    fn link(items: Value, more: Value) -> Value {
        let mut link = json!({ "items": items, "expires_at": crate::now() + 7 * 86400, "boxes": ALL });
        link.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        link
    }

    async fn share(s: &crate::St, items: Value, more: Value) -> Value {
        let answer = call(s, "POST", "/shares", Some(link(items, more)), None).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()
    }

    fn token(share: &Value) -> &str {
        share["token"].as_str().unwrap()
    }

    async fn play(s: &crate::St, token: &str, path: &str) -> Answer {
        call(s, "GET", &format!("/play/{token}/{path}"), None, None).await
    }

    const DEAD: (StatusCode, &str) = (StatusCode::FORBIDDEN, "This link has expired");

    #[tokio::test]
    async fn a_shared_link_opens_its_recording_until_its_end() {
        let s = shareable("share-recording");
        let shared = share(&s, json!([{ "history": 1 }]), json!({})).await;
        let (token, expires_at) = (token(&shared), &shared["expires_at"]);

        let info = play(&s, token, "info").await.json();
        for (key, value) in [
            ("title", json!("Boss rush")),
            ("channel", json!("VexaPlays")),
            ("started_at", json!(1000)),
            ("length", json!(3600.0)),
            ("clip", json!(null)),
            ("status", json!("done")),
            ("subtitles", json!(true)),
            ("expires_at", expires_at.clone()),
            ("download", json!(false)),
        ] {
            assert_eq!(info[key], value, "{key}");
        }
        let media = play(&s, token, "media").await;
        assert_eq!((media.status, media.body.as_str()), (StatusCode::OK, "video"));
        assert_eq!(media.header(header::CACHE_CONTROL), "no-cache"); // a trim or split replaces the file under this address
        assert!(play(&s, token, "subtitles.vtt").await.body.contains("hello"));
        // it is saved: there are no parts to follow any more
        for path in ["live.m3u8", "segments/p1/seg00000.ts"] {
            assert_eq!(play(&s, token, path).await.status, StatusCode::NOT_FOUND, "{path}");
        }
        // using it doesn't keep it alive for longer
        assert_eq!(one::<i64>(&s, "SELECT expires_at FROM shares"), expires_at.as_i64().unwrap());

        seed(&s, "UPDATE shares SET expires_at = 5");
        for path in ["info", "media", "subtitles.vtt", "live.m3u8", "chat?from=0&to=9", "transcript"] {
            let answer = play(&s, token, path).await;
            assert_eq!((answer.status, answer.body.as_str()), DEAD, "{path}");
        }
        // one without an end goes on, one that ended is gone from the lists
        let forever = share(&s, json!([{ "history": 1 }]), json!({ "expires_at": null })).await;
        assert_eq!(forever["expires_at"], json!(null));
        assert_eq!(play(&s, self::token(&forever), "media").await.status, StatusCode::OK);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM shares"), 1);
    }

    #[tokio::test]
    async fn a_link_shows_only_the_boxes_it_has() {
        let s = shareable("share-boxes");
        seed(
            &s,
            r#"UPDATE history SET summary = '{"summary": "A boss falls", "moments": []}' WHERE id = 1;
               INSERT INTO stream_events(history_id, at, title, game_name, viewer_count) VALUES (1, 1000, 'One', 'Quest', 10), (1, 2000, 'Two', 'Chess', 20);
               INSERT INTO gaps(history_id, from_at, to_at, cause, filled) VALUES (1, 3000, 3060, 'offline', 0);
               INSERT INTO channel_rules(login, rules) VALUES ('vexa', '{"track_titles": true}');"#,
        );
        let file: String = one(&s, "SELECT file FROM history WHERE id = 1");
        let line = |t: i64, text: &str| json!({ "t": t, "user": "ann", "color": "", "text": text, "emotes": "", "badges": "" }).to_string();
        let chat = [line(1_005_000, "first"), line(1_025_000, "in the clip")].join("\n");
        std::fs::write(crate::chat::chat_file(std::path::Path::new(&file)), chat).unwrap();

        // everything, and nothing that says where it is on the server
        let all = share(&s, json!([{ "history": 1 }]), json!({})).await;
        let info = play(&s, token(&all), "info").await;
        assert!(!info.body.contains("a_clip.mp4") && !info.body.contains("share-boxes"), "{}", info.body);
        let info = info.json();
        let sizes = ["chapters", "titles", "viewers", "gaps", "clips"].map(|key| info[key].as_array().unwrap().len());
        assert_eq!((sizes, &info["summary"]["summary"], &info["transcript"]), ([2, 2, 2, 1, 1], &json!("A boss falls"), &json!(true)));
        assert_eq!(play(&s, token(&all), "chat?from=0&to=60").await.json().as_array().unwrap().len(), 2);
        assert_eq!(play(&s, token(&all), "chat/search?q=clip").await.json()[0]["at"], json!(25.0));
        assert_eq!(play(&s, token(&all), "heatmap").await.json()["counts"], json!([2]));
        assert_eq!(play(&s, token(&all), "transcript").await.json().as_array().unwrap().len(), 2);
        assert_eq!(play(&s, token(&all), "clips/1").await.body, "clip");
        assert_eq!(play(&s, token(&all), "clips/9").await.status, StatusCode::NOT_FOUND);

        // without any of them, neither the page's data nor their own routes have them
        let bare = share(&s, json!([{ "history": 1 }]), json!({ "boxes": [] })).await;
        let info = play(&s, token(&bare), "info").await.json();
        for key in ["chapters", "titles", "viewers", "gaps", "clips"] {
            assert_eq!(info[key], json!([]), "{key}");
        }
        assert_eq!(
            (&info["summary"], &info["transcript"], &info["chat"], &info["subtitles"]),
            (&json!(null), &json!(false), &json!(false), &json!(false))
        );
        assert_eq!(info["boxes"], json!([]));
        for path in ["chat?from=0&to=60", "chat/search?q=clip", "chat/badges", "heatmap", "transcript", "subtitles.vtt", "clips/1"] {
            assert_eq!(play(&s, token(&bare), path).await.status, StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(play(&s, token(&bare), "media").await.status, StatusCode::OK);
        // the highlights alone don't tell how busy the chat was
        let highlights = share(&s, json!([{ "history": 1 }]), json!({ "boxes": ["highlights"] })).await;
        assert_eq!(play(&s, token(&highlights), "heatmap").await.json()["counts"], json!([]));

        // a clip's link: only what is in its 10 seconds, counted from its start
        let clip = share(&s, json!([{ "history": 1, "clip": 1 }]), json!({})).await;
        let media = play(&s, token(&clip), "media").await;
        assert_eq!((media.status, media.body.as_str()), (StatusCode::OK, "clip"));
        let info = play(&s, token(&clip), "info").await.json();
        assert_eq!((&info["clip"], &info["length"], &info["subtitles"]), (&json!({ "name": "Boss fight" }), &json!(10.0), &json!(false)));
        assert_eq!((&info["summary"], &info["clips"], &info["stream_secs"]), (&json!(null), &json!([]), &json!(10)));
        assert_eq!(info["chapters"], json!([])); // one has nothing to jump between
        assert_eq!((&info["viewers"], &info["gaps"]), (&json!([]), &json!([])));
        let said = play(&s, token(&clip), "chat?from=0&to=60").await.json();
        assert_eq!((said.as_array().unwrap().len(), &said[0]["text"], &said[0]["at"]), (1, &json!("in the clip"), &json!(5.0)));
        assert_eq!(play(&s, token(&clip), "chat/search?q=first").await.json(), json!([]));
        assert_eq!(play(&s, token(&clip), "transcript").await.json(), json!([{ "start_ms": 0, "end_ms": 2000, "text": "the boss" }]));
        for path in ["subtitles.vtt", "live.m3u8", "segments/p1/seg00000.ts", "clips/1"] {
            let answer = play(&s, token(&clip), path).await;
            assert_eq!((answer.status, answer.body.as_str()), (StatusCode::NOT_FOUND, "Not shared with this link"), "{path}");
        }
        // a cut took its stretch out of the video: nothing there is about it any more
        seed(&s, "UPDATE clips SET start = -30, end = -20");
        assert_eq!(play(&s, token(&clip), "chat?from=0&to=60").await.json(), json!([]));
        let info = play(&s, token(&clip), "info").await.json();
        assert_eq!((&info["chapters"], &info["transcript"]), (&json!([]), &json!(false)));
    }

    #[tokio::test]
    async fn a_link_opens_the_previews_of_its_video_but_none_for_a_clip() {
        let s = shareable("share-previews");
        let sheets = std::path::PathBuf::from(one::<String>(&s, "SELECT file FROM history WHERE id = 1")).with_extension("previews");
        std::fs::create_dir(&sheets).unwrap();
        for sheet in ["sheet001.jpg", "sheet002.jpg"] {
            std::fs::write(sheets.join(sheet), sheet).unwrap();
        }
        seed(&s, "UPDATE history SET previews = 1, previews_at = 77, resolution = '1080p60', quality = 'best' WHERE id = 1");
        let bare = share(&s, json!([{ "history": 1 }]), json!({ "boxes": [] })).await;
        let info = play(&s, token(&bare), "info").await.json();
        assert_eq!((&info["previews"], &info["previews_at"]), (&json!(1), &json!(77)));
        assert_eq!((&info["resolution"], &info["quality"]), (&json!("1080p60"), &json!("best")));
        let sheet = play(&s, token(&bare), "previews/1?v=77").await;
        assert_eq!((sheet.status, sheet.body.as_str()), (StatusCode::OK, "sheet001.jpg"));
        assert!(sheet.header(header::CACHE_CONTROL).starts_with("private"));
        // left from before a cut, whose frames the recording no longer has
        assert_eq!(play(&s, token(&bare), "previews/2").await.status, StatusCode::NOT_FOUND);

        let clip = share(&s, json!([{ "history": 1, "clip": 1 }]), json!({})).await;
        assert_eq!(play(&s, token(&clip), "info").await.json()["previews"], json!(0));
        assert_eq!(play(&s, token(&clip), "previews/1").await.status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_clip_across_a_gap_has_its_viewers_and_gap() {
        use super::*;
        let gap = |from, to, at| GapOut { from, to, cause: "offline".into(), held: None, filled: false, at };
        let chapter = |start, end, title: &str| finalize::Chapter { start, end, title: title.into() };
        // the video goes on at 100 after the minute the capture missed; the clip is its seconds 90 to 110
        let whole = Beside {
            chapters: vec![chapter(0, 95, "Quest"), chapter(95, 300, "Chess"), chapter(300, 940, "Quest")],
            titles: vec![],
            viewers: vec![(80, 1), (95, 2), (130, 3), (165, 4), (175, 5)],
            gaps: vec![gap(100, 160, 100), gap(500, 510, 440)],
            summary: Some(json!({})),
        };
        let (part, secs) = cut_to(whole, 1000, Stretch { from: 90.0, to: 110.0 });
        assert_eq!((secs, &part.viewers[..]), (80, &[(5, 2), (40, 3), (75, 4)][..]));
        assert_eq!(part.chapters.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>(), [(0, 5), (5, 20)]);
        assert_eq!(part.gaps.iter().map(|g| (g.from, g.to, g.at)).collect::<Vec<_>>(), [(10, 70, 10)]);
        assert!(part.summary.is_none());
        // without the gap, what was counted during it is where the video goes on
        let (part, secs) = without_gaps(part, secs);
        assert_eq!((secs, part.viewers, part.gaps.len()), (20, vec![(5, 2), (10, 3), (15, 4)], 0));
    }

    #[tokio::test]
    async fn a_password_protects_all_that_a_link_opens() {
        let s = shareable("share-password");
        let shared = share(&s, json!([{ "history": 1 }]), json!({ "password": "hunter2", "download": true })).await;
        let token = token(&shared);
        assert_eq!(shared["password"], json!(true));
        assert!(!one::<String>(&s, "SELECT password FROM shares").contains("hunter2"));
        assert_eq!(play(&s, token, "info").await.json(), json!({ "locked": true }));
        let paths = [
            "media",
            "media?download=true",
            "live.m3u8",
            "segments/p1/seg00000.ts",
            "subtitles.vtt",
            "chat?from=0&to=9",
            "chat/search?q=a",
            "chat/badges",
            "heatmap",
            "transcript",
            "clips/1",
            "previews/1",
        ];
        for path in paths {
            let answer = play(&s, token, path).await;
            assert_eq!((answer.status, answer.body.as_str()), (StatusCode::FORBIDDEN, "This link needs its password"), "{path}");
        }
        assert_eq!(one::<i64>(&s, "SELECT opens FROM shares"), 0);

        let unlock =
            async |password: &str| call(&s, "POST", &format!("/play/{token}/unlock"), Some(json!({ "password": password })), None).await;
        let wrong = unlock("hunter3").await;
        assert_eq!((wrong.status, wrong.body.as_str(), wrong.cookie), (StatusCode::FORBIDDEN, "Wrong password", None));
        let cookie = unlock("hunter2").await.cookie.unwrap();
        let with = async |cookie: &str, path: &str| call(&s, "GET", &format!("/play/{token}/{path}"), None, Some(cookie)).await;
        assert_eq!(with(&cookie, "info").await.json()["title"], json!("Boss rush"));
        assert_eq!(one::<i64>(&s, "SELECT opens FROM shares"), 1);
        for path in ["media", "subtitles.vtt", "transcript", "clips/1"] {
            assert_eq!(with(&cookie, path).await.status, StatusCode::OK, "{path}");
        }
        // it is this link's only, and nobody can write one
        let other = share(&s, json!([{ "history": 1 }]), json!({ "password": "hunter2" })).await;
        assert_eq!(
            call(&s, "GET", &format!("/play/{}/media", self::token(&other)), None, Some(&cookie)).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(with("share-1=AAAA", "media").await.status, StatusCode::FORBIDDEN);
        // another password ends it, none opens the link to everyone
        let edit = async |more: Value| {
            call(&s, "PUT", &format!("/shares/{}", shared["id"]), Some(link(json!([{ "history": 1 }]), more)), None).await
        };
        assert_eq!(edit(json!({})).await.json()["password"], json!(true));
        assert_eq!(with(&cookie, "media").await.status, StatusCode::OK);
        edit(json!({ "password": "another" })).await;
        assert_eq!(with(&cookie, "media").await.status, StatusCode::FORBIDDEN);
        assert_eq!(edit(json!({ "password": "" })).await.json()["password"], json!(false));
        assert_eq!(play(&s, token, "media").await.status, StatusCode::OK);
        assert_eq!(unlock("anything").await.status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn wrong_link_passwords_count_like_wrong_logins() {
        let s = shareable("share-guesses");
        let shared = share(&s, json!([{ "history": 1 }]), json!({ "password": "hunter2" })).await;
        let unlock = async |password: &str| {
            call(&s, "POST", &format!("/play/{}/unlock", token(&shared)), Some(json!({ "password": password })), None).await.status
        };
        // the right one in between takes back no wrong one, or whoever knows it could go on guessing the admin's
        for (password, answer) in [
            ("1", StatusCode::FORBIDDEN),
            ("2", StatusCode::FORBIDDEN),
            ("hunter2", StatusCode::NO_CONTENT),
            ("3", StatusCode::FORBIDDEN),
            ("4", StatusCode::FORBIDDEN),
            ("5", StatusCode::FORBIDDEN),
            ("hunter2", StatusCode::TOO_MANY_REQUESTS),
        ] {
            assert_eq!(unlock(password).await, answer, "{password}");
        }
        assert_eq!(call(&s, "POST", "/auth/login", Some(json!({ "password": "x" })), None).await.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(one::<String>(&s, "SELECT text FROM activity").contains("locked for 10 minutes"));
    }

    #[tokio::test]
    async fn downloads_only_where_the_link_allows_it() {
        let s = shareable("share-download");
        let name = |answer: Answer| answer.headers.get(header::CONTENT_DISPOSITION).map(|v| v.to_str().unwrap().to_string());
        let own = name(call(&s, "GET", "/history/1/media?download=true", None, None).await);
        assert_eq!(own.as_deref(), Some("attachment; filename=\"a.mp4\""));
        let allowed = share(&s, json!([{ "history": 1 }]), json!({ "download": true })).await;
        let refused = share(&s, json!([{ "history": 1 }]), json!({})).await;
        assert_eq!(name(play(&s, token(&allowed), "media?download=true").await), own);
        assert_eq!(name(play(&s, token(&allowed), "media").await), None);
        let own = name(call(&s, "GET", "/clips/1/file?download=true", None, None).await);
        assert_eq!(name(play(&s, token(&allowed), "clips/1?download=true").await), own);
        for path in ["media?download=true", "clips/1?download=true"] {
            let answer = play(&s, token(&refused), path).await;
            assert_eq!((answer.status, name(answer)), (StatusCode::OK, None), "{path}");
        }
        assert_eq!(play(&s, token(&allowed), "info").await.json()["download"], json!(true));
    }

    #[tokio::test]
    async fn a_running_recording_is_watched_live_and_saved_under_the_same_link() {
        let s = shareable("share-running");
        let dir = test_dir("share-running-parts");
        let sql = |p: &std::path::Path| p.display().to_string().replace('\'', "''");
        // a part as its capture leaves it: two segments of 6 s
        let part = |name: &str| {
            let part = dir.join(name);
            std::fs::create_dir(&part).unwrap();
            std::fs::write(part.join("index.m3u8"), "#EXTM3U\n#EXTINF:6.000,\nseg00000.ts\n#EXTINF:6.000,\nseg00001.ts\n").unwrap();
            std::fs::write(part.join("seg00000.ts"), format!("video of {name}")).unwrap();
            sql(&part)
        };
        let started = crate::now() - 600;
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, display_name, started_at, status, title, file)
                    VALUES (2, 'moss', 'Moss', {started}, 'recording', 'Garden', '{}');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (2, 1, '{}', {started});
                 INSERT INTO stream_events(history_id, at, title, game_name, viewer_count)
                    VALUES (2, {started}, 'Garden', 'Quest', 10), (2, {started} + 60, 'Garden', 'Chess', 20);",
                sql(&dir),
                part("p1")
            ),
        );
        let said = json!({ "t": (started + 5) * 1000, "user": "ann", "color": "", "text": "hello", "emotes": "", "badges": "" });
        std::fs::write(dir.join("chat.jsonl"), said.to_string()).unwrap();

        // together with a saved one
        let shared = share(&s, json!([{ "history": 2 }, { "history": 1 }]), json!({ "download": true })).await;
        assert_eq!((&shared["items"][0]["status"], &shared["items"][1]["status"]), (&json!("recording"), &json!("done")));
        let get = async |path: &str| play(&s, token(&shared), path).await;
        let info = async || {
            let answer = get("info").await;
            assert!(!answer.body.contains("share-running"), "{}", answer.body); // where it is on the server
            answer.json()
        };
        let unsaved = async || {
            for path in ["media", "media?download=true"] {
                let answer = get(path).await;
                assert_eq!((answer.status, answer.body.as_str()), (StatusCode::NOT_FOUND, "No finished recording"), "{path}");
            }
        };

        // while it records: what there is so far, and which boxes were chosen though they have nothing yet
        seed(&s, &format!("UPDATE history SET stream_started_at = {started} - 60 WHERE id = 2"));
        let _running = capturing_into(&s, "moss", 2, "s2", started, dir.to_path_buf());
        let now = info().await;
        assert_eq!((&now["capturing"], &now["stream_started_at"]), (&json!(true), &json!(started - 60)));
        assert_eq!((&now["status"], &now["length"], &now["download"]), (&json!("recording"), &json!(null), &json!(false)));
        assert_eq!((&now["items"][0]["status"], &now["items"][1]["status"]), (&json!("recording"), &json!("done")));
        assert_eq!((now["viewers"].as_array().unwrap().len(), now["chapters"].as_array().unwrap().len()), (2, 2));
        assert!(now["stream_secs"].as_i64().unwrap() >= 600, "{}", now["stream_secs"]);
        assert_eq!((&now["boxes"], &now["transcript"], &now["summary"]), (&json!(ALL), &json!(false), &json!(null)));
        assert_eq!(get("chat?from=0&to=60").await.json()[0]["text"], json!("hello"));
        assert_eq!(get("heatmap").await.json()["counts"], json!([1]));
        let playlist = get("live.m3u8").await.body;
        assert!(playlist.contains("\nsegments/p1/seg00001.ts\n") && !playlist.contains("ENDLIST"), "{playlist}");
        assert_eq!(get("segments/p1/seg00000.ts").await.body, "video of p1");
        for path in ["segments/p1/index.m3u8", "segments/..%2Fp1/seg00000.ts", "segments/p1/..%2Fchat.jsonl"] {
            assert_eq!(get(path).await.status, StatusCode::BAD_REQUEST, "{path}");
        }
        unsaved().await;
        // the other one is saved, and has none of this one's parts
        let saved = format!("{}.{}", token(&shared), now["items"][1]["id"]);
        assert_eq!(play(&s, &saved, "media").await.body, "video");
        for path in ["live.m3u8", "segments/p1/seg00000.ts"] {
            assert_eq!(play(&s, &saved, path).await.status, StatusCode::NOT_FOUND, "{path}");
        }

        // its stream is gone for a minute
        s.recordings.lock().unwrap().clear();
        let now = info().await;
        assert_eq!((&now["status"], &now["capturing"]), (&json!("recording"), &json!(false)));
        seed(
            &s,
            &format!(
                "UPDATE recording_parts SET ended_at = {started} + 100;
                 INSERT INTO gaps(history_id, from_at, to_at, cause) VALUES (2, {started} + 100, {started} + 160, 'interrupted');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at) VALUES (2, 2, '{}', {started} + 160);",
                part("p2")
            ),
        );
        let now = info().await;
        assert_eq!((&now["status"], &now["gaps"][0]["from"], &now["gaps"][0]["to"]), (&json!("recording"), &json!(100), &json!(160)));
        let playlist = get("live.m3u8").await.body;
        assert!(playlist.contains("#EXT-X-DISCONTINUITY\n") && playlist.contains("segments/p2/seg00001.ts"), "{playlist}");

        // over: its parts can be watched to their end while they are joined
        seed(
            &s,
            &format!(
                "UPDATE recording_parts SET ended_at = {started} + 400 WHERE idx = 2;
                 UPDATE history SET status = 'processing', ended_at = {started} + 400 WHERE id = 2;"
            ),
        );
        let now = info().await;
        assert_eq!((&now["status"], &now["length"], &now["stream_secs"]), (&json!("processing"), &json!(340.0), &json!(400)));
        assert!(get("live.m3u8").await.body.ends_with("#EXT-X-ENDLIST\n"));
        unsaved().await;

        // it couldn't be joined
        seed(&s, "UPDATE history SET status = 'failed', error = 'share-running: no room' WHERE id = 2");
        let now = info().await;
        assert_eq!((&now["status"], &now["title"], &now["download"]), (&json!("failed"), &json!("Garden"), &json!(false)));
        assert_eq!(get("live.m3u8").await.status, StatusCode::NOT_FOUND);
        unsaved().await;

        // and was in the end
        let mp4 = dir.join("garden.mp4");
        std::fs::write(&mp4, b"all of it").unwrap();
        seed(
            &s,
            &format!(
                "UPDATE history SET status = 'done', error = NULL, file = '{}' WHERE id = 2;
                 INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (2, 0, 1000, 'hello');",
                sql(&mp4)
            ),
        );
        let now = info().await;
        assert_eq!((&now["status"], &now["download"], &now["transcript"]), (&json!("done"), &json!(true), &json!(true)));
        assert_eq!(get("media").await.body, "all of it");
        assert_eq!(get("live.m3u8").await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn one_link_opens_several_videos() {
        let s = shareable("share-several");
        let second = test_dir("share-several-2").join("b.mp4");
        std::fs::write(&second, b"second").unwrap();
        let path = second.display().to_string().replace('\'', "''");
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, display_name, started_at, ended_at, status, title, file) VALUES
                    (2, 'moss', 'Moss', 9000, 9060, 'done', 'Garden', '{path}'), (3, 'moss', 'Moss', 9100, 9160, 'done', 'Not shared', '{path}')"
            ),
        );
        let shared = share(&s, json!([{ "history": 2 }, { "history": 1, "clip": 1 }, { "history": 2 }]), json!({})).await;
        let token = token(&shared);
        let names = async || -> Vec<Value> {
            let info = play(&s, token, "info").await.json();
            info["items"].as_array().unwrap().iter().map(|item| item["title"].clone()).collect()
        };
        // each once, in the order they were given
        assert_eq!(names().await, ["Garden", "Boss rush"]);
        let info = play(&s, token, "info").await.json();
        let item = |i: usize| info["items"][i]["id"].as_i64().unwrap();
        assert_eq!((&info["title"], info["item"].as_i64()), (&json!("Garden"), Some(item(0))));
        assert_eq!(play(&s, token, "media").await.body, "second");
        assert_eq!(play(&s, &format!("{token}.{}", item(1)), "media").await.body, "clip");
        // asking for one of its videos opens the link no second time
        let opens = one::<i64>(&s, "SELECT opens FROM shares");
        assert_eq!(play(&s, &format!("{token}.{}", item(1)), "info").await.json()["clip"]["name"], json!("Boss fight"));
        assert_eq!(one::<i64>(&s, "SELECT opens FROM shares"), opens);
        // only its own: neither another link's, nor what is none
        let other = share(&s, json!([{ "history": 3 }]), json!({})).await;
        let theirs = play(&s, self::token(&other), "info").await.json()["item"].as_i64().unwrap();
        for item in [theirs.to_string(), "99".into(), "x".into(), String::new()] {
            assert_eq!(play(&s, &format!("{token}.{item}"), "media").await.status, StatusCode::FORBIDDEN, "{item}");
        }
        // each of its recordings has it among its links
        for (history, links) in [(1, 1), (2, 1), (3, 1)] {
            assert_eq!(call(&s, "GET", &format!("/shares?history={history}"), None, None).await.json().as_array().unwrap().len(), links);
            assert_eq!(call(&s, "GET", &format!("/history/{history}"), None, None).await.json()["shares"], json!(links));
        }

        // in the trash it is left out, and the rest goes on
        seed(&s, "UPDATE history SET deleted_at = 1 WHERE id = 2");
        assert_eq!(names().await, ["Boss rush"]);
        assert_eq!(play(&s, &format!("{token}.{}", item(0)), "media").await.status, StatusCode::FORBIDDEN);
        seed(&s, "UPDATE history SET deleted_at = NULL WHERE id = 2");
        // reordered, one taken out and one added: what stays keeps its number, for whoever is watching it
        let changed = link(json!([{ "history": 3 }, { "history": 2 }]), json!({ "note": " For Ann " }));
        let answer = call(&s, "PUT", &format!("/shares/{}", shared["id"]), Some(changed), None).await.json();
        assert_eq!((&answer["note"], &answer["token"]), (&json!("For Ann"), &shared["token"]));
        assert_eq!(names().await, ["Not shared", "Garden"]);
        assert_eq!(play(&s, token, "info").await.json()["items"][1]["id"], json!(item(0)));
        // deleted for good, the other one is left; the link goes with its last one
        assert_eq!(call(&s, "DELETE", "/history/3?delete_file=false", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(names().await, ["Garden"]);
        assert_eq!(call(&s, "DELETE", "/history/2?delete_file=false", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!((play(&s, token, "info").await.status, one::<i64>(&s, "SELECT COUNT(*) FROM shares")), (StatusCode::FORBIDDEN, 0));
    }

    #[tokio::test]
    async fn shares_are_listed_and_revoked() {
        let s = shareable("share-list");
        let whole = share(&s, json!([{ "history": 1 }]), json!({ "expires_at": crate::now() + 60 })).await;
        let clip = share(&s, json!([{ "history": 1, "clip": 1 }]), json!({ "boxes": ["clips", "chat"], "download": true })).await;
        call(&s, "POST", "/history/1/play-link", None, None).await; // a player's, not shared
        seed(
            &s,
            "INSERT INTO shares(id, token_hash, boxes, created_at, expires_at) VALUES (9, 'old', '', 1, 5);
             INSERT INTO share_items(share_id, position, history_id) VALUES (9, 0, 1)",
        );
        play(&s, token(&clip), "info").await;
        let listed = call(&s, "GET", "/shares", None, None).await.json();
        let rows = listed.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((&rows[0]["token"], &rows[1]["token"]), (&clip["token"], &whole["token"]));
        assert_eq!((&rows[0]["boxes"], &rows[0]["opens"], &rows[1]["opens"]), (&json!(["chat", "clips"]), &json!(1), &json!(0)));
        assert!(rows[0]["opened_at"].as_i64().unwrap() >= crate::now() - 5);
        let item = &rows[0]["items"][0];
        assert_eq!(
            (&item["title"], &item["clip_name"], &item["clip_range"]),
            (&json!("Boss rush"), &json!("Boss fight"), &json!([20.0, 30.0]))
        );
        assert!(call(&s, "GET", "/shares?history=2", None, None).await.json().as_array().unwrap().is_empty());

        let revoke = async || call(&s, "DELETE", &format!("/shares/{}", clip["id"]), None, None).await.status;
        assert_eq!(revoke().await, StatusCode::NO_CONTENT);
        assert_eq!(play(&s, token(&clip), "info").await.status, StatusCode::FORBIDDEN);
        assert_eq!(play(&s, token(&whole), "info").await.status, StatusCode::OK);
        assert_eq!(revoke().await, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn checks_a_share() {
        let s = shareable("share-checks");
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, file) VALUES
                (2, 'vexa', 0, 'failed', 'parts'), (3, 'vexa', 0, 'done', 'b.mp4'), (4, 'vexa', 0, 'recording', 'parts');
             INSERT INTO clips(id, history_id, start, end, file, name, created_at)
                VALUES (2, 3, 0, 5, 'b_clip.mp4', '', 0), (3, 4, 0, 5, 'c_clip.mp4', '', 0);
             UPDATE history SET deleted_at = 1 WHERE id = 3;",
        );
        let ours = json!([{ "history": 1 }]);
        let neither = "Only running and saved recordings can be shared";
        for (items, more, code, why) in [
            (json!([{ "history": 2 }]), json!({}), StatusCode::CONFLICT, neither),
            (json!([{ "history": 1 }, { "history": 3 }]), json!({}), StatusCode::CONFLICT, neither),
            (json!([{ "history": 4, "clip": 3 }]), json!({}), StatusCode::CONFLICT, neither),
            (json!([{ "history": 9 }]), json!({}), StatusCode::NOT_FOUND, "Recording not found"),
            (json!([{ "history": 1, "clip": 2 }]), json!({}), StatusCode::NOT_FOUND, "Clip not found"),
            (json!([]), json!({}), StatusCode::BAD_REQUEST, "A link needs a recording to open"),
            (ours.clone(), json!({ "expires_at": 5 }), StatusCode::BAD_REQUEST, "A link's end has to be in the future"),
            (ours.clone(), json!({ "note": "two\nlines" }), StatusCode::BAD_REQUEST, "A note is one line of at most 200 characters"),
            (ours.clone(), json!({ "boxes": ["chat", "bookmarks"] }), StatusCode::BAD_REQUEST, "Unknown box: bookmarks"),
        ] {
            let answer = call(&s, "POST", "/shares", Some(link(items, more)), None).await;
            assert_eq!((answer.status, answer.body.as_str()), (code, why));
        }
        // a link that never ends has to be asked for
        let mut endless = link(ours.clone(), json!({}));
        endless.as_object_mut().unwrap().remove("expires_at");
        assert_eq!(call(&s, "POST", "/shares", Some(endless), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(call(&s, "PUT", "/shares/7", Some(link(ours, json!({}))), None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM shares") + one::<i64>(&s, "SELECT COUNT(*) FROM share_items"), 0);
    }

    #[tokio::test]
    async fn a_trashed_recordings_link_is_dead() {
        let s = shareable("share-trashed");
        let shared = share(&s, json!([{ "history": 1 }]), json!({})).await;
        let player = call(&s, "POST", "/history/1/play-link", None, None).await.json();
        seed(&s, "UPDATE history SET deleted_at = 1 WHERE id = 1");
        for token in [token(&shared), token(&player)] {
            let answer = play(&s, token, "media").await;
            assert_eq!((answer.status, answer.body.as_str()), DEAD);
        }
        // gone for good: its id may be the next recording's
        seed(&s, "UPDATE history SET deleted_at = NULL WHERE id = 1");
        assert_eq!(call(&s, "DELETE", "/history/1", None, None).await.status, StatusCode::NO_CONTENT);
        for table in ["play_links", "shares", "share_items"] {
            assert_eq!(one::<i64>(&s, &format!("SELECT COUNT(*) FROM {table}")), 0, "{table}");
        }
    }

    #[tokio::test]
    async fn deleting_a_clip_ends_its_links() {
        let s = shareable("share-clip-deleted");
        let clip = share(&s, json!([{ "history": 1, "clip": 1 }]), json!({})).await;
        let both = share(&s, json!([{ "history": 1, "clip": 1 }, { "history": 1 }]), json!({})).await;
        assert_eq!(call(&s, "DELETE", "/clips/1", None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(play(&s, token(&clip), "media").await.status, StatusCode::FORBIDDEN);
        assert_eq!(play(&s, token(&both), "media").await.body, "video");
    }

    #[tokio::test]
    async fn a_link_whose_clip_is_no_longer_its_clip_has_expired() {
        for (why, meanwhile) in [
            ("deleted between the token's check and the clip's read", "DELETE FROM clips WHERE id = 1"),
            (
                "its id went to another recording's clip",
                "INSERT INTO history(id, login, started_at, status, file) VALUES (2, 'vexa', 0, 'done', 'b.mp4');
                 INSERT INTO clips(id, history_id, start, end, file, name, created_at) VALUES (2, 2, 0, 5, 'b_clip.mp4', 'Other', 0);
                 UPDATE share_items SET clip_id = 2;",
            ),
        ] {
            let s = shareable("share-clip-race");
            let clip = share(&s, json!([{ "history": 1, "clip": 1 }]), json!({})).await;
            seed(&s, meanwhile);
            for path in ["info", "media", "transcript"] {
                let answer = play(&s, token(&clip), path).await;
                assert_eq!((answer.status, answer.body.as_str()), DEAD, "{path}: {why}");
            }
        }
    }

    #[tokio::test]
    async fn share_links_end_with_the_logins_unless_they_are_kept() {
        let (s, admin, viewer) = protected().await;
        seed(&s, "INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 0, 'done', 'a.mp4')");
        // what was shared is the admins' to know and to change
        for (method, path) in [("GET", "/shares"), ("POST", "/shares"), ("PUT", "/shares/1"), ("DELETE", "/shares/1")] {
            assert_eq!(call(&s, method, path, None, Some(&viewer)).await.status, StatusCode::FORBIDDEN, "{method}");
        }
        assert_eq!(call(&s, "GET", "/history/1", None, Some(&viewer)).await.json().get("shares"), None);
        let links = || (one::<i64>(&s, "SELECT COUNT(*) FROM shares"), one::<i64>(&s, "SELECT COUNT(*) FROM play_links"));
        let password = json!({ "viewer": "watching again" });
        for (method, path, body) in [("PUT", "/security/passwords", Some(password)), ("DELETE", "/security/sessions", None)] {
            for (query, left) in [("?keep_shares=true", (1, 0)), ("", (0, 0))] {
                seed(&s, "DELETE FROM share_items");
                call(&s, "POST", "/shares", Some(link(json!([{ "history": 1 }]), json!({}))), Some(&admin)).await;
                call(&s, "POST", "/history/1/play-link", None, Some(&admin)).await;
                assert_eq!(links(), (1, 1));
                let answer = call(&s, method, &format!("{path}{query}"), body.clone(), Some(&admin)).await;
                assert_eq!((answer.status, links()), (StatusCode::NO_CONTENT, left), "{path}{query}");
            }
        }
    }

    #[tokio::test]
    async fn the_cookie_of_a_link_stays_with_its_routes() {
        let s = shareable("share-cookie");
        let shared = share(&s, json!([{ "history": 1 }]), json!({ "password": "hunter2" })).await;
        let request = Request::post(format!("/api/play/{}/unlock", token(&shared))).header("x-forwarded-proto", "https");
        let answer = send(&s, request, Some(json!({ "password": "hunter2" }))).await;
        let cookie = answer.headers[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.ends_with("; HttpOnly; SameSite=Strict; Path=/api/play; Secure"), "{cookie}");
    }
}
