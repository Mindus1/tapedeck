use super::*;

/// What a link to a past stream names. Only this id goes on to the platform and to streamlink, never the text that
/// was entered, so a link can't reach another host or add arguments.
#[derive(Debug, PartialEq)]
enum Link {
    /// Twitch's video id.
    Twitch(String),
    /// Kick's video uuid.
    Kick(String),
    /// YouTube's video id, which may be a past stream or not.
    YouTube(String),
}

/// `twitch.tv/videos/<digits>`, `kick.com/<channel>/videos/<uuid>` or a link to a YouTube video (`watch?v=`, `/live/`,
/// `youtu.be/`), with or without the scheme, `www.` (or Twitch's `m.`), a query or a fragment. Nothing else is a VOD link.
fn vod_link(input: &str) -> Option<Link> {
    let rest = match input.trim().split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return None,
        None => input.trim(),
    };
    if let Some(youtube::Input::Video(id)) = youtube::parse_input(rest) {
        return Some(Link::YouTube(id));
    }
    let (host, path) = rest.split_once('/')?;
    let mut parts = path.split(['?', '#']).next()?.trim_end_matches('/').split('/');
    match host.to_ascii_lowercase().as_str() {
        "twitch.tv" | "www.twitch.tv" | "m.twitch.tv" => match (parts.next()?, parts.next()?, parts.next()) {
            ("videos", id, None) if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) => {
                Some(Link::Twitch(id.to_string()))
            }
            _ => None,
        },
        "kick.com" | "www.kick.com" => match (parts.next()?, parts.next()?, parts.next()?, parts.next()) {
            (_, "videos", id, None) if kick::is_uuid(id) => Some(Link::Kick(id.to_ascii_lowercase())),
            _ => None,
        },
        _ => None,
    }
}

/// A past stream its platform still has (a VOD), and what the Library knows of it.
#[derive(Serialize)]
pub(super) struct VodOut {
    login: String,
    display_name: String,
    /// Twitch's video id, Kick's video uuid, YouTube's video id.
    id: String,
    /// Its address, which `POST /vods` takes.
    link: String,
    title: String,
    started_at: i64,
    secs: i64,
    thumbnail_url: String,
    /// Its stream is still running: there is nothing whole to download yet.
    live: bool,
    /// The recording the Library has of this stream (not one in the trash).
    history_id: Option<i64>,
    /// That recording is still being recorded or downloaded.
    unfinished: bool,
    /// `started_at` is only as near as the service says ("3 hours ago" on a YouTube channel's Live tab).
    approximate: bool,
    #[serde(skip)]
    stream_id: Option<String>,
    #[serde(skip)]
    user_id: Option<String>,
}

/// `live_now`: the id of the stream the channel is live with.
fn twitch_vod(v: twitch::Video, live_now: Option<&str>) -> VodOut {
    VodOut {
        display_name: crate::display_name(&v.user_login, &v.user_name),
        link: format!("https://www.twitch.tv/videos/{}", v.id),
        started_at: crate::rfc3339(&v.created_at).map_or(0, |t| t.as_second()),
        secs: twitch::secs(&v.duration),
        thumbnail_url: v.thumbnail_url.replace("%{width}", "320").replace("%{height}", "180"),
        live: v.stream_id.is_some() && v.stream_id.as_deref() == live_now,
        history_id: None,
        unfinished: false,
        approximate: false,
        user_id: Some(v.user_id).filter(|id| !id.is_empty()),
        login: v.user_login,
        id: v.id,
        title: v.title,
        stream_id: v.stream_id,
    }
}

/// None for a list entry without the id its address takes.
fn kick_vod(login: &str, name: &str, v: kick::Vod) -> Option<VodOut> {
    let uuid = v.uuid?;
    Some(VodOut {
        login: login.to_string(),
        display_name: crate::display_name(login, name),
        link: format!("https://kick.com/{}/videos/{uuid}", kick::slug(login)),
        id: uuid,
        title: v.title,
        started_at: v.start,
        secs: v.secs,
        thumbnail_url: v.thumbnail,
        live: v.live,
        history_id: None,
        unfinished: false,
        approximate: false,
        stream_id: Some(v.stream_id),
        user_id: None,
    })
}

/// A YouTube recording's stream id is its video's, so one recorded live counts as in the Library.
fn youtube_vod(login: &str, name: &str, past: youtube::PastStream, approximate: bool) -> VodOut {
    VodOut {
        login: login.to_string(),
        display_name: crate::display_name(login, name),
        link: format!("https://www.youtube.com/watch?v={}", past.id),
        title: past.title,
        started_at: past.started_at,
        secs: past.secs,
        thumbnail_url: past.thumbnail,
        live: false,
        history_id: None,
        unfinished: false,
        approximate,
        stream_id: Some(past.id.clone()),
        user_id: Some(youtube::channel_id(login).to_string()),
        id: past.id,
    }
}

/// Marks a VOD the Library has a recording of, by the VOD's or its stream's id. One that failed doesn't count: its
/// stream is still missing.
fn known(db: &rusqlite::Connection, vod: &mut VodOut) -> rusqlite::Result<()> {
    let found: Option<(i64, String)> = db
        .query_row(
            "SELECT id, status FROM history WHERE login = ?1 AND deleted_at IS NULL AND status != 'failed' AND (vod_id = ?2 OR stream_id = ?3)
             ORDER BY id DESC LIMIT 1",
            params![vod.login, vod.id, vod.stream_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    vod.history_id = found.as_ref().map(|(id, _)| *id);
    vod.unfinished = found.is_some_and(|(_, status)| matches!(status.as_str(), "recording" | "processing"));
    Ok(())
}

async fn by_link(s: &St, link: &str) -> Result<VodOut, ApiError> {
    let Some(link) = vod_link(link) else {
        return Err(bad("That is no link to a VOD. Tapedeck takes twitch.tv/videos/…, kick.com/…/videos/… and links to YouTube videos"));
    };
    let mut vod = match link {
        Link::Twitch(id) => {
            let video =
                twitch::video(s, &id).await.map_err(upstream)?.ok_or_else(|| not_found("Twitch has no VOD with this id (any more)"))?;
            let live = twitch::live_streams(s, std::slice::from_ref(&video.user_login)).await.map_err(upstream)?;
            let live_now = live.get(&video.user_login).map(|stream| stream.id.clone());
            twitch_vod(video, live_now.as_deref())
        }
        Link::Kick(uuid) => {
            let found = kick::video(s, &uuid).await.map_err(upstream)?;
            let (login, name, mut video) = found.ok_or_else(|| not_found("Kick has no VOD with this id (any more)"))?;
            // the id that was asked for, whatever the answer calls it
            video.uuid = Some(uuid);
            kick_vod(&login, &name, video).expect("a VOD with its uuid")
        }
        Link::YouTube(id) => {
            let past =
                youtube::past(s, &id).await.map_err(upstream)?.ok_or_else(|| not_found("That YouTube video is no past live stream"))?;
            if past.members && youtube::cookies_file(s).is_none() {
                return Err(bad("That stream is for channel members only. Add cookies.txt under Settings to download it."));
            }
            youtube_vod(&format!("{}{}", youtube::PREFIX, past.channel), &past.author, past.stream, false)
        }
    };
    known(&s.db.lock().unwrap(), &mut vod)?;
    Ok(vod)
}

async fn of_channel(s: &St, channel: &str) -> Result<Vec<VodOut>, ApiError> {
    let login = parse_channel(channel).ok_or_else(|| bad("Invalid channel name"))?;
    let mut vods: Vec<VodOut> = match Platform::of(&login) {
        Platform::Twitch => {
            let logins = [login.clone()];
            let (user, live) = tokio::try_join!(twitch::user(s, &login), twitch::live_streams(s, &logins)).map_err(upstream)?;
            let user = user.ok_or_else(|| not_found(format!("Twitch channel '{login}' not found")))?;
            let live_now = live.get(&login).map(|stream| stream.id.clone());
            let videos = twitch::archives(s, &user.id).await.map_err(upstream)?;
            videos.into_iter().map(|v| twitch_vod(v, live_now.as_deref())).collect()
        }
        Platform::Kick => {
            let videos = kick::videos(s, &login).await.map_err(upstream)?;
            videos.into_iter().filter_map(|v| kick_vod(&login, kick::slug(&login), v)).collect()
        }
        Platform::YouTube => {
            let (channel, past) = youtube::past_streams(s, youtube::channel_id(&login)).await.map_err(upstream)?;
            let name = channel.handle.unwrap_or(channel.title);
            past.into_iter().map(|p| youtube_vod(&login, &name, p, true)).collect()
        }
        Platform::Other => return Err(bad("Past streams of other sites can't be listed")),
        Platform::Extension(manifest) => return Err(bad(format!("{} keeps no past streams", manifest.name))),
        Platform::Missing(_) => return Err(bad(NOT_INSTALLED)),
    };
    let db = s.db.lock().unwrap();
    for vod in &mut vods {
        known(&db, vod)?;
    }
    Ok(vods)
}

#[derive(Deserialize)]
pub(super) struct VodsQuery {
    link: Option<String>,
    channel: Option<String>,
}

/// The VOD a `link` names, or the VODs a `channel`'s platform still has, newest first.
pub(super) async fn list_vods(State(s): State<St>, Query(q): Query<VodsQuery>) -> ApiResult<Vec<VodOut>> {
    match (q.link, q.channel) {
        (Some(link), _) => Ok(Json(vec![by_link(&s, &link).await?])),
        (None, Some(channel)) => Ok(Json(of_channel(&s, &channel).await?)),
        (None, None) => Err(bad("Give a link or a channel")),
    }
}

#[derive(Deserialize)]
pub(super) struct Download {
    link: String,
    quality: String,
}

/// Queues the download of a VOD as a recording of its own: it is in the Library at once, as one being saved, and the
/// `vod` job fills it (`finalize::download_vod`). `processing`, never `recording`: the poller continues those.
pub(super) async fn download_vod(State(s): State<St>, Json(b): Json<Download>) -> ApiResult<Value> {
    let vod = by_link(&s, &b.link).await?;
    check_quality(&s, &vod.login, &b.quality)?;
    if vod.live {
        return Err(conflict("This stream is still live. Its VOD can be downloaded once it has ended."));
    }
    let platform = Platform::of(&vod.login);
    let at = crate::local(vod.started_at);
    let layout = naming::Layout::of(&s, platform, storage::root_of_channel(&s, &vod.login));
    let fields = naming::Fields {
        platform,
        channel: &vod.display_name,
        login: &vod.login,
        title: &vod.title,
        game: "",
        stream_id: vod.stream_id.as_deref().unwrap_or(&vod.id),
        quality: &b.quality,
        at,
    };
    let dir = layout.place(&s.db.lock().unwrap(), &fields)?;
    // made now, so the folder of the next download in the queue gets a name of its own (`naming::unique`)
    std::fs::create_dir_all(&dir)?;
    let added = {
        let db = s.db.lock().unwrap();
        // not while the stream's recording or an earlier download of this VOD is unfinished: two requests at once too
        let added = db.execute(
            "INSERT INTO history(login, stream_id, title, quality, file, started_at, ended_at, status, display_name, stream_started_at, user_id, vod_id,
                                 downloaded_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, 'processing', ?8, ?6, ?9, ?10, ?11 WHERE NOT EXISTS(
                SELECT 1 FROM history WHERE login = ?1 AND deleted_at IS NULL AND status IN ('recording', 'processing')
                  AND (vod_id = ?10 OR stream_id = ?2))",
            params![
                vod.login,
                vod.stream_id,
                vod.title,
                b.quality,
                dir.to_string_lossy(),
                vod.started_at,
                vod.started_at + vod.secs,
                vod.display_name,
                vod.user_id,
                vod.id,
                crate::now()
            ],
        )?;
        (added > 0).then(|| db.last_insert_rowid())
    };
    let Some(id) = added else {
        let _ = std::fs::remove_dir(&dir);
        return Err(conflict("This stream is being recorded or downloaded already"));
    };
    s.set_progress(id, crate::Step::Downloading, 0);
    let (state, login) = (s.clone(), vod.login.clone());
    tokio::spawn(async move { super::schedules::remember_picture(&state, &login).await });
    jobs::enqueue(&s, "vod", id)?;
    s.changed("history");
    Ok(Json(json!({ "id": id })))
}

#[cfg(test)]
mod tests {
    use super::{Link, vod_link};
    use crate::api::tests::*;
    use crate::one;
    use crate::twitch::tests::{data, mock_app};
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    const UUID: &str = "b054e4a9-f252-4a42-95b9-deeaf14ecc9b";

    #[test]
    fn reads_vod_links() {
        let twitch = Some(Link::Twitch("2923224397".into()));
        for link in [
            "https://www.twitch.tv/videos/2923224397",
            "HTTPS://www.twitch.tv/videos/2923224397",
            "twitch.tv/videos/2923224397",
            " http://m.twitch.tv/videos/2923224397?t=1h2m3s ",
            "https://WWW.Twitch.tv/videos/2923224397/#x",
        ] {
            assert_eq!(vod_link(link), twitch, "{link}");
        }
        let youtube = Some(Link::YouTube("qL0wnGz_-wg".into()));
        for link in ["https://youtu.be/qL0wnGz_-wg", "youtube.com/watch?v=qL0wnGz_-wg&t=5", "https://www.youtube.com/live/qL0wnGz_-wg"] {
            assert_eq!(vod_link(link), youtube, "{link}");
        }
        let kick = Some(Link::Kick(UUID.into()));
        assert_eq!(vod_link(&format!("https://kick.com/xqc/videos/{UUID}")), kick);
        assert_eq!(vod_link(&format!("www.kick.com/xQc/videos/{}?x=1", UUID.to_uppercase())), kick);
        // a channel, another host that only looks alike, another page, ids that aren't ids, arguments
        for link in [
            "https://www.twitch.tv/vexaplays",
            "ftp://www.twitch.tv/videos/1",
            "https://www.twitch.tv/vexaplays/videos",
            "https://twitch.tv.evil.com/videos/1",
            "https://evil.com/twitch.tv/videos/1",
            "https://clips.twitch.tv/videos/1",
            "https://www.twitch.tv/videos/12ab",
            "https://www.twitch.tv/videos/1/more",
            "https://www.twitch.tv/videos/1 --output=/etc/passwd",
            "https://www.twitch.tv/videos/",
            "--http-proxy=evil twitch.tv/videos/1",
            "https://kick.com/xqc",
            "https://kick.com/video/b054e4a9-f252-4a42-95b9-deeaf14ecc9b",
            "https://kick.com/xqc/videos/../../x",
            "https://kick.com/xqc/videos/b054e4a9-f252-4a42-95b9-deeaf14ecc9",
            "https://kick.com/xqc/clips/b054e4a9-f252-4a42-95b9-deeaf14ecc9b",
            "https://www.youtube.com/@LofiGirl",
            "https://www.youtube.com/watch?v=short",
            "https://youtube.com.evil.com/watch?v=qL0wnGz_-wg",
            "",
        ] {
            assert_eq!(vod_link(link), None, "{link}");
        }
    }

    fn twitch_video(id: &str, stream: &str) -> Value {
        json!({ "id": id, "stream_id": stream, "user_id": "1", "user_login": "vexa", "user_name": "Vexa", "title": format!("Stream {stream}"),
            "created_at": "2026-11-01T10:00:00Z", "duration": "1h2m3s", "thumbnail_url": "https://cdn/x-%{width}x%{height}.jpg" })
    }

    /// Twitch with VODs v1–v3 of streams s1–s3 by Vexa, who is live with s3; Kick with the fixtures' videos. The
    /// download path is a folder here.
    async fn vods(name: &str) -> crate::St {
        let (s, _) = mock_app(|req| match req {
            r if r.contains("/helix/videos?id=9") => (404, json!({ "error": "Not Found", "status": 404, "message": "" })),
            r if r.contains("/helix/videos?id=3") => data(json!([twitch_video("3", "s3")])),
            r if r.contains("/helix/videos?id=2") => data(json!([twitch_video("2", "s2")])),
            r if r.contains("/helix/videos?id=1") => data(json!([twitch_video("1", "s1")])),
            r if r.contains("/helix/videos?user_id=1&type=archive") => {
                data(json!([twitch_video("3", "s3"), twitch_video("2", "s2"), twitch_video("1", "s1")]))
            }
            r if r.contains("/helix/users?login=vexa") => data(json!([crate::twitch::tests::user_json("1", "vexa")])),
            r if r.contains("/helix/streams") => {
                data(json!([{ "id": "s3", "user_id": "1", "user_login": "vexa", "user_name": "Vexa", "title": "Live",
                "game_name": "Chess", "viewer_count": 5, "started_at": "2026-11-03T10:00:00Z" }]))
            }
            r if r.contains("/api/v2/channels/xqc/videos") => (200, crate::kick::tests::json_fixture("videos.json")),
            r if r.contains(&format!("/api/v1/video/{UUID}")) => (200, crate::kick::tests::json_fixture("video.json")),
            r if r.contains("/api/v1/video/") => (404, json!({ "message": "No query results" })),
            // YouTube: Sky News' Live tab, and the fixtures' videos by id
            r if r.contains("/youtubei/v1/browse") => (200, crate::youtube_fixture("browse_streams.json")),
            r if r.contains("/youtubei/v1/player") => {
                match crate::youtube::tests::player(&serde_json::from_str(&r[r.find('{').unwrap()..]).unwrap()) {
                    Some(v) => (200, v),
                    None => (500, json!("down")),
                }
            }
            _ => (500, json!("down")),
        })
        .await;
        s.set_setting("download_path", &crate::test_path(name).to_string_lossy()).unwrap();
        s
    }

    #[tokio::test]
    async fn shows_a_vod_before_downloading_it() {
        let s = vods("vods-shown").await;
        let shown = call(&s, "GET", "/vods?link=https://www.twitch.tv/videos/1", None, None).await.json();
        assert_eq!(
            shown[0],
            json!({ "login": "vexa", "display_name": "Vexa", "id": "1", "link": "https://www.twitch.tv/videos/1", "title": "Stream s1",
                "started_at": 1793527200, "secs": 3723, "thumbnail_url": "https://cdn/x-320x180.jpg", "live": false, "history_id": null,
                "unfinished": false, "approximate": false })
        );
        // the Library has a recording of that stream already: the answer names it
        crate::seed(&s, "INSERT INTO history(id, login, stream_id, started_at, status) VALUES (7, 'vexa', 's1', 0, 'done')");
        assert_eq!(call(&s, "GET", "/vods?link=twitch.tv/videos/1", None, None).await.json()[0]["history_id"], json!(7));
        // Kick's, by the uuid in its address; the channel is the one the answer names, whatever the link says
        let kick = call(&s, "GET", &format!("/vods?link=https://kick.com/someone/videos/{UUID}"), None, None).await.json();
        assert_eq!(
            (&kick[0]["login"], &kick[0]["display_name"], &kick[0]["id"], &kick[0]["secs"], &kick[0]["live"]),
            (&json!("kick:xqc"), &json!("xQc"), &json!(UUID), &json!(39006), &json!(false))
        );
        assert_eq!(kick[0]["link"], json!(format!("https://kick.com/xqc/videos/{UUID}")));
        // one that failed isn't there: its stream can be picked again
        crate::seed(&s, "UPDATE history SET status = 'failed' WHERE id = 7");
        assert_eq!(call(&s, "GET", "/vods?link=HTTPS://www.twitch.tv/videos/1", None, None).await.json()[0]["history_id"], json!(null));
        // gone, and no VOD link at all
        let gone = call(&s, "GET", "/vods?link=twitch.tv/videos/9", None, None).await;
        assert_eq!((gone.status, gone.body.as_str()), (StatusCode::NOT_FOUND, "Twitch has no VOD with this id (any more)"));
        let unknown = call(&s, "GET", "/vods?link=https://kick.com/xqc/videos/00000000-0000-4000-8000-000000000000", None, None).await;
        assert_eq!((unknown.status, unknown.body.as_str()), (StatusCode::NOT_FOUND, "Kick has no VOD with this id (any more)"));
        assert_eq!(call(&s, "GET", "/vods?link=https://twitch.tv.evil.com/videos/1", None, None).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(call(&s, "GET", "/vods", None, None).await.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn lists_a_channels_vods_and_marks_those_in_the_library() {
        let s = vods("vods-listed").await;
        crate::seed(
            &s,
            "INSERT INTO history(id, login, stream_id, started_at, status, vod_id, deleted_at) VALUES (1, 'vexa', 's1', 0, 'done', NULL, NULL),
                (2, 'vexa', NULL, 0, 'processing', '2', NULL), (3, 'kick:xqc', '135345088', 0, 'done', NULL, 5)",
        );
        let listed = call(&s, "GET", "/vods?channel=vexa", None, None).await.json();
        let rows: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|v| (v["id"].as_str().unwrap(), &v["live"], &v["history_id"], &v["unfinished"]))
            .collect();
        // the stream that is live now, one being downloaded, and one the Library has
        assert_eq!(
            rows,
            [
                ("3", &json!(true), &json!(null), &json!(false)),
                ("2", &json!(false), &json!(2), &json!(true)),
                ("1", &json!(false), &json!(1), &json!(false))
            ]
        );
        let kick = call(&s, "GET", "/vods?channel=kick:xqc", None, None).await.json();
        // the one in the trash doesn't count as there
        assert_eq!((&kick[0]["live"], &kick[1]["live"], &kick[1]["history_id"]), (&json!(true), &json!(false), &json!(null)));
        assert_eq!(kick[1]["link"], json!("https://kick.com/xqc/videos/c4a80015-c8ac-47a9-a980-ffa277755103"));
        let site = call(&s, "GET", "/vods?channel=web:room", None, None).await;
        assert_eq!((site.status, site.body.as_str()), (StatusCode::BAD_REQUEST, "Past streams of other sites can't be listed"));
        // YouTube's from the channel's Live tab: the ended ones, dated as the tab says ("3 hours ago"), one recorded live
        crate::seed(
            &s,
            "INSERT INTO history(id, login, stream_id, started_at, status) VALUES (4, 'yt:UCoMdktPbSTixAyNGwb-UYkQ', 'l-z5wPukE48', 0, 'done')",
        );
        let youtube = call(&s, "GET", "/vods?channel=yt:UCoMdktPbSTixAyNGwb-UYkQ", None, None).await.json();
        let rows: Vec<_> =
            youtube.as_array().unwrap().iter().map(|v| (v["id"].as_str().unwrap(), &v["history_id"], &v["approximate"])).collect();
        assert_eq!(rows, [("qL0wnGz_-wg", &json!(null), &json!(true)), ("l-z5wPukE48", &json!(4), &json!(true))]);
        assert_eq!(
            (&youtube[0]["display_name"], &youtube[0]["link"], &youtube[0]["secs"]),
            (&json!("@SkyNews"), &json!("https://www.youtube.com/watch?v=qL0wnGz_-wg"), &json!(2187))
        );
    }

    #[tokio::test]
    async fn downloads_a_past_youtube_stream_and_refuses_other_videos() {
        let s = vods("vods-youtube").await;
        let post = |link: &str| call(&s, "POST", "/vods", Some(json!({ "link": link, "quality": "720p" })), None);
        // named by its handle like a live recording (the fixture has no profile link, so its channel id)
        let shown = call(&s, "GET", "/vods?link=https://youtu.be/qL0wnGz_-wg", None, None).await.json();
        assert_eq!(
            (&shown[0]["login"], &shown[0]["display_name"], &shown[0]["secs"], &shown[0]["started_at"], &shown[0]["approximate"]),
            (&json!("yt:UCoMdktPbSTixAyNGwb-UYkQ"), &json!("@UCoMdktPbSTixAyNGwb-UYkQ"), &json!(2186), &json!(1793453853), &json!(false))
        );
        // still live, announced, removed: no past stream; members-only needs the cookies live recording uses
        for (id, status) in
            [("rFZHOHl-L8A", StatusCode::NOT_FOUND), ("WUTDiO_fXdE", StatusCode::NOT_FOUND), ("removed0000", StatusCode::NOT_FOUND)]
        {
            let refused = post(&format!("https://www.youtube.com/watch?v={id}")).await;
            assert_eq!((refused.status, refused.body.as_str()), (status, "That YouTube video is no past live stream"), "{id}");
        }
        let members = post("https://youtu.be/Pw0wchRQJac").await;
        assert_eq!(
            (members.status, members.body.as_str()),
            (StatusCode::BAD_REQUEST, "That stream is for channel members only. Add cookies.txt under Settings to download it.")
        );
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history") + one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        // an ended one becomes a recording of its channel, on its stream's day, with the video's id as its stream's
        let queued = post("https://www.youtube.com/live/qL0wnGz_-wg").await;
        assert_eq!(queued.status, StatusCode::OK, "{}", queued.body);
        let row = "SELECT concat_ws(' ', login, stream_id, vod_id, started_at, ended_at, status) FROM history";
        let recording = "yt:UCoMdktPbSTixAyNGwb-UYkQ qL0wnGz_-wg qL0wnGz_-wg 1793453853 1793456039 processing";
        assert_eq!(one::<String>(&s, row), recording);
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind) FROM jobs"), "vod");
    }

    #[tokio::test]
    async fn queues_a_vod_download_as_a_recording() {
        let s = vods("vods-queued").await;
        let post = |link: &str, quality: &str| call(&s, "POST", "/vods", Some(json!({ "link": link, "quality": quality })), None);
        let queued = post("https://www.twitch.tv/videos/1", "best").await;
        assert_eq!(queued.status, StatusCode::OK, "{}", queued.body);
        let id = queued.json()["id"].as_i64().unwrap();
        // one being saved, never `recording`: the poller would take that for a capture to continue
        let row = "SELECT concat_ws(' ', login, status, stream_id, vod_id, started_at, ended_at, user_id) FROM history";
        assert_eq!(one::<String>(&s, row), "vexa processing s1 1 1793527200 1793530923 1");
        // in the channel's folder by the templates, there already so the next one gets its own
        let file = one::<String>(&s, "SELECT file FROM history");
        assert!(std::path::Path::new(&file).is_dir() && file.replace('\\', "/").contains("/Twitch/Vexa/Vexa_2026-1"), "{file}");
        // cleanup counts its age from now, not from the day of its stream
        assert!(one::<i64>(&s, "SELECT downloaded_at FROM history") >= crate::now() - 5);
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind || ':' || state) FROM jobs"), "vod:queued");
        // not twice at once, not while its stream is live or being recorded, and only in a quality the service has
        assert_eq!(post("twitch.tv/videos/1", "best").await.status, StatusCode::CONFLICT);
        assert_eq!(
            post("twitch.tv/videos/3", "best").await.body,
            "This stream is still live. Its VOD can be downloaded once it has ended."
        );
        crate::seed(&s, "INSERT INTO history(login, stream_id, started_at, status) VALUES ('vexa', 's2', 0, 'recording')");
        assert_eq!(post("twitch.tv/videos/2", "best").await.status, StatusCode::CONFLICT);
        assert_eq!(post("twitch.tv/videos/1", "4k").await.body, "Unknown quality");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 1);
        // once it is saved, the same VOD can be downloaded again (the list warned)
        crate::seed(&s, &format!("UPDATE history SET status = 'done' WHERE id = {id}"));
        assert_eq!(post("twitch.tv/videos/1", "best").await.status, StatusCode::OK);
        let kick = post(&format!("https://kick.com/xqc/videos/{UUID}"), "best").await;
        assert_eq!(kick.status, StatusCode::OK, "{}", kick.body);
        assert_eq!(
            one::<String>(&s, &format!("SELECT login || ' ' || vod_id || ' ' || stream_id FROM history WHERE id = {}", kick.json()["id"])),
            format!("kick:xqc {UUID} 136597226")
        );
    }
}
