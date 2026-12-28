//! Instant go-live: Twitch pushes `stream.online` over EventSub, through a conduit (it works with the
//! app token and needs no public URL) whose one shard is our WebSocket. An event only has the channel
//! checked right away; polling stays the source of truth, so when any of this fails, recordings just
//! start at the next poll as before. Channels with the raids option also get `channel.raid`.

use crate::{St, db, now, twitch};
use futures_util::StreamExt;
use reqwest::Method;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio_tungstenite::tungstenite::Message;

type BoxErr = Box<dyn std::error::Error + Send + Sync>;

const SOCKET: &str = "wss://eventsub.wss.twitch.tv/ws";

/// How much later than announced a keepalive may come.
const GRACE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// How long a stream announced by EventSub counts as live while Helix doesn't list it yet.
const PENDING_SECS: i64 = 120;

#[derive(Debug, PartialEq)]
pub enum Event {
    Welcome { session_id: String, keepalive_secs: u64 },
    Keepalive,
    Online(twitch::StreamInfo),
    Raid { from: String, to: String },
    Reconnect { url: String },
    Revoked(String),
    Other,
}

/// One EventSub WebSocket message.
pub fn parse(text: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(text).ok()?;
    let payload = &v["payload"];
    Some(match v["metadata"]["message_type"].as_str()? {
        "session_welcome" => Event::Welcome {
            session_id: payload["session"]["id"].as_str()?.to_string(),
            keepalive_secs: payload["session"]["keepalive_timeout_seconds"].as_u64().unwrap_or(10),
        },
        "session_keepalive" => Event::Keepalive,
        "notification" if v["metadata"]["subscription_type"] == "stream.online" => {
            let e = &payload["event"];
            let field = |k: &str| e[k].as_str().unwrap_or_default().to_string();
            // title and game come with the next poll, once Helix lists the stream
            Event::Online(twitch::StreamInfo {
                id: field("id"),
                user_id: field("broadcaster_user_id"),
                user_login: field("broadcaster_user_login"),
                user_name: field("broadcaster_user_name"),
                title: String::new(),
                game_name: String::new(),
                viewer_count: 0,
                started_at: field("started_at"),
                language: String::new(),
            })
        }
        "notification" if v["metadata"]["subscription_type"] == "channel.raid" => Event::Raid {
            from: payload["event"]["from_broadcaster_user_login"].as_str()?.to_string(),
            to: payload["event"]["to_broadcaster_user_login"].as_str()?.to_string(),
        },
        "session_reconnect" => Event::Reconnect { url: payload["session"]["reconnect_url"].as_str()?.to_string() },
        "revocation" => Event::Revoked(payload["subscription"]["status"].as_str().unwrap_or_default().to_string()),
        _ => Event::Other,
    })
}

/// Which subscriptions to create (broadcaster ids) and delete (subscription ids), given the broadcasters
/// that should have one and `(subscription id, broadcaster id)` of the existing ones.
pub fn plan(wanted: &HashSet<String>, existing: &[(String, String)]) -> (Vec<String>, Vec<String>) {
    let have: HashSet<&String> = existing.iter().map(|(_, b)| b).collect();
    let mut create: Vec<String> = wanted.iter().filter(|b| !have.contains(b)).cloned().collect();
    create.sort();
    let delete = existing.iter().filter(|(_, b)| !wanted.contains(b)).map(|(id, _)| id.clone()).collect();
    (create, delete)
}

/// Adds streams EventSub announced to what Helix reported live, until Helix lists them itself (or
/// they are too old to trust). `pending` maps login to the stream and when it was announced.
pub fn merge_pending(live: &mut HashMap<String, twitch::StreamInfo>, pending: &mut HashMap<String, (twitch::StreamInfo, i64)>, now: i64) {
    pending.retain(|login, (stream, at)| {
        if live.contains_key(login) || now - *at > PENDING_SECS {
            return false;
        }
        live.insert(login.clone(), stream.clone());
        true
    });
}

pub async fn eventsub_loop(s: St) {
    loop {
        if s.setting("client_secret").is_some_and(|v| !v.is_empty())
            && let Err(e) = session(&s, SOCKET).await
        {
            warn!("eventsub: {e}");
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

async fn session(s: &St, socket: &str) -> Result<(), BoxErr> {
    let client_id = s.setting("client_id");
    let conduit = conduit(s).await?;
    let mut ws = crate::chat::connect(socket).await?;
    // the connection Twitch is about to close, on which events come until the one it named instead has its welcome
    let mut old: Option<crate::chat::Socket> = None;
    let mut keepalive = Duration::from_secs(10);
    let mut changes = s.events.subscribe();
    // counted from Twitch's last message, not from the loop's last turn, which Tapedeck's own changes take too
    let mut heard = tokio::time::Instant::now();
    loop {
        let next = async {
            tokio::select! {
                Some(Ok(text @ Message::Text(_))) = async { old.as_mut()?.next().await } => Some(Ok(text)),
                msg = ws.next() => msg,
            }
        };
        tokio::select! {
            msg = tokio::time::timeout_at(heard + keepalive + GRACE, next) => {
                heard = tokio::time::Instant::now();
                let text = match msg {
                    Err(_) => return Err("no keepalive from Twitch".into()),
                    Ok(Some(Ok(Message::Text(t)))) => t,
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) => return Err("disconnected".into()),
                    Ok(Some(Ok(_))) => continue,
                    Ok(Some(Err(e))) => return Err(e.into()),
                };
                match parse(&text) {
                    Some(Event::Welcome { session_id, keepalive_secs }) => {
                        keepalive = Duration::from_secs(keepalive_secs);
                        // Twitch closes a session that isn't assigned within 10 s
                        let shards = json!({ "conduit_id": conduit, "shards": [{ "id": "0", "transport": { "method": "websocket", "session_id": session_id } }] });
                        twitch::request(s, Method::PATCH, "eventsub/conduits/shards", &[], Some(&shards)).await?;
                        old = None;
                        sync(s, &conduit).await?;
                        info!("eventsub: connected");
                    }
                    Some(Event::Raid { from, to }) => {
                        info!("[{from}] raided {to}");
                        let s = s.clone();
                        tokio::spawn(async move { crate::channels::raided(&s, &from, &to).await });
                    }
                    Some(Event::Online(stream)) => {
                        info!("[{}] went live (EventSub)", stream.user_login);
                        let login = stream.user_login.clone();
                        s.pending_live.lock().unwrap().insert(login.clone(), (stream, now()));
                        let s = s.clone();
                        tokio::spawn(async move { crate::recorder::check(&s, &login).await });
                    }
                    Some(Event::Reconnect { url }) => old = Some(std::mem::replace(&mut ws, crate::chat::connect(&url).await?)),
                    Some(Event::Revoked(why)) => warn!("eventsub: a subscription was revoked ({why})"),
                    _ => {}
                }
            }
            what = changes.recv() => {
                // the conduit is the app's it was made with: the one there is now needs its own
                if matches!(what.as_deref(), Ok("settings") | Err(_)) && s.setting("client_id") != client_id {
                    return Ok(());
                }
                // the session itself is fine when this fails: the next change of the schedules tries again
                if matches!(what.as_deref(), Ok("schedules") | Err(_))
                    && let Err(e) = sync(s, &conduit).await
                {
                    warn!("eventsub: the subscriptions aren't up to date: {e}");
                }
            }
        }
    }
}

/// The conduit this app uses: the one remembered, else a new one. Another one the client has is another install's with
/// the same client ID, whose shard this one would take over; it is shared only when Twitch makes no new one (a client
/// has five at most), since that beats no EventSub at all.
async fn conduit(s: &St) -> Result<String, BoxErr> {
    let stored = s.setting("eventsub_conduit").unwrap_or_default();
    let listed = twitch::request(s, Method::GET, "eventsub/conduits", &[], None).await?;
    let ids: Vec<&str> = listed["data"].as_array().into_iter().flatten().filter_map(|c| c["id"].as_str()).collect();
    let id = match ids.iter().find(|id| **id == stored) {
        Some(id) => id.to_string(),
        None => match (twitch::request(s, Method::POST, "eventsub/conduits", &[], Some(&json!({ "shard_count": 1 }))).await, ids.first()) {
            (Ok(created), _) => created["data"][0]["id"].as_str().ok_or("Twitch created no conduit")?.to_string(),
            (Err(twitch::Error::Status(code, _)), Some(id)) if code.is_client_error() => id.to_string(),
            (Err(e), _) => return Err(e.into()),
        },
    };
    s.set_setting("eventsub_conduit", &id)?;
    Ok(id)
}

/// Makes the conduit's subscriptions match the scheduled channels: `stream.online` for each of them,
/// `channel.raid` for those that follow raids.
async fn sync(s: &St, conduit: &str) -> Result<(), BoxErr> {
    let mut logins: Vec<String> = db::schedules(&s.db.lock().unwrap(), None)?
        .into_iter()
        .map(|sch| sch.login)
        .filter(|l| crate::Platform::of(l) == crate::Platform::Twitch)
        .collect();
    logins.dedup();
    let mut online = HashSet::new();
    let mut raids = HashSet::new();
    for user in twitch::users(s, &logins).await? {
        if crate::channels::rules(&s.db.lock().unwrap(), &user.login).raids() {
            raids.insert(user.id.clone());
        }
        online.insert(user.id);
    }
    sync_type(s, conduit, "stream.online", "broadcaster_user_id", &online).await?;
    sync_type(s, conduit, "channel.raid", "from_broadcaster_user_id", &raids).await
}

async fn sync_type(s: &St, conduit: &str, kind: &str, condition: &str, wanted: &HashSet<String>) -> Result<(), BoxErr> {
    let mut existing = Vec::new();
    let mut after = String::new();
    loop {
        let mut query = vec![("type", kind)];
        if !after.is_empty() {
            query.push(("after", after.as_str()));
        }
        let page = twitch::request(s, Method::GET, "eventsub/subscriptions", &query, None).await?;
        for sub in page["data"].as_array().into_iter().flatten().filter(|sub| sub["transport"]["conduit_id"] == conduit) {
            if let (Some(id), Some(broadcaster)) = (sub["id"].as_str(), sub["condition"][condition].as_str()) {
                existing.push((id.to_string(), broadcaster.to_string()));
            }
        }
        match page["pagination"]["cursor"].as_str() {
            Some(cursor) if !cursor.is_empty() => after = cursor.to_string(),
            _ => break,
        }
    }
    let (create, delete) = plan(wanted, &existing);
    for id in delete {
        twitch::request(s, Method::DELETE, "eventsub/subscriptions", &[("id", &id)], None).await?;
    }
    for broadcaster in create {
        let mut sub = json!({ "type": kind, "version": "1", "transport": { "method": "conduit", "conduit_id": conduit } });
        sub["condition"][condition] = json!(broadcaster);
        twitch::request(s, Method::POST, "eventsub/subscriptions", &[], Some(&sub)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Event, conduit, merge_pending, parse, session};
    use crate::chat::tests::socket;
    use crate::twitch::{
        StreamInfo,
        tests::{data, mock_app, set, user_json},
    };
    use crate::until;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use tokio_tungstenite::tungstenite::Message;

    fn stream(login: &str, id: &str) -> StreamInfo {
        StreamInfo { id: id.into(), user_login: login.into(), ..Default::default() }
    }

    #[test]
    fn parses_eventsub_messages() {
        let welcome =
            r#"{"metadata":{"message_type":"session_welcome"},"payload":{"session":{"id":"AQoQ","keepalive_timeout_seconds":10}}}"#;
        assert_eq!(parse(welcome), Some(Event::Welcome { session_id: "AQoQ".into(), keepalive_secs: 10 }));
        let online = r#"{"metadata":{"message_type":"notification","subscription_type":"stream.online"},
            "payload":{"event":{"id":"9001","broadcaster_user_id":"1337","broadcaster_user_login":"cool_user",
            "broadcaster_user_name":"Cool_User","type":"live","started_at":"2026-10-31T19:00:00Z"}}}"#;
        let Some(Event::Online(s)) = parse(online) else { panic!("not an online event") };
        assert_eq!((s.id.as_str(), s.user_id.as_str(), s.user_login.as_str()), ("9001", "1337", "cool_user"));
        assert_eq!(parse(r#"{"metadata":{"message_type":"session_keepalive"},"payload":{}}"#), Some(Event::Keepalive));
        let reconnect = r#"{"metadata":{"message_type":"session_reconnect"},"payload":{"session":{"id":"AQoQ","status":"reconnecting",
            "keepalive_timeout_seconds":null,"reconnect_url":"wss://eventsub.wss.twitch.tv?challenge=x"}}}"#;
        assert_eq!(parse(reconnect), Some(Event::Reconnect { url: "wss://eventsub.wss.twitch.tv?challenge=x".into() }));
        assert_eq!(parse("not json"), None);
        let raid = r#"{"metadata":{"message_type":"notification","subscription_type":"channel.raid"},
            "payload":{"event":{"from_broadcaster_user_login":"cool_user","to_broadcaster_user_login":"cooler_user","viewers":9001}}}"#;
        assert_eq!(parse(raid), Some(Event::Raid { from: "cool_user".into(), to: "cooler_user".into() }));
    }

    #[test]
    fn counts_announced_streams_live_until_helix_catches_up() {
        let mut pending = HashMap::from([
            ("a".to_string(), (stream("a", "s1"), 1000)),
            ("b".to_string(), (stream("b", "s2"), 1000)),
            ("c".to_string(), (stream("c", "s3"), 800)),
        ]);
        let mut live = HashMap::from([("b".to_string(), stream("b", "s2"))]);
        merge_pending(&mut live, &mut pending, 1030);
        assert_eq!(live["a"].id, "s1"); // announced, Helix doesn't know yet
        assert!(!live.contains_key("c")); // too old to trust
        assert_eq!(pending.keys().collect::<Vec<_>>(), ["a"]); // b: Helix lists it now
    }

    fn sub(id: &str, conduit: &str, broadcaster: &str) -> Value {
        json!({ "id": id, "transport": { "conduit_id": conduit }, "condition": { "broadcaster_user_id": broadcaster } })
    }

    fn message(kind: &str, extra: Value) -> Message {
        let mut m = json!({ "metadata": { "message_type": kind }, "payload": {} });
        if let Value::Object(fields) = extra {
            for (k, v) in fields {
                m[if k == "subscription_type" { "metadata" } else { "payload" }][&k] = v;
            }
        }
        Message::text(m.to_string())
    }

    #[tokio::test]
    async fn subscribes_the_scheduled_channels_and_checks_a_channel_that_goes_live() {
        let (s, log) = mock_app(|req| match req {
            r if r.starts_with("GET /helix/eventsub/conduits") => data(json!([])),
            r if r.starts_with("POST /helix/eventsub/conduits") => data(json!([{ "id": "c1" }])),
            r if r.starts_with("GET /helix/users") => data(json!([user_json("1", "alice"), user_json("2", "bob")])),
            r if r.starts_with("GET /helix/eventsub/subscriptions?type=stream.online&after=p2") => data(json!([sub("s-bob", "c1", "2")])),
            r if r.starts_with("GET /helix/eventsub/subscriptions?type=stream.online") => {
                (200, json!({ "data": [sub("s-old", "c1", "9"), sub("foreign", "c9", "1")], "pagination": { "cursor": "p2" } }))
            }
            r if r.starts_with("GET /helix/eventsub/subscriptions") => data(json!([])),
            _ => (202, Value::Null),
        })
        .await;
        crate::seed(
            &s,
            r#"INSERT INTO schedules(login, kind, quality) VALUES ('alice', 'always', 'best'), ('bob', 'next', 'best'),
                    ('bob', 'always', 'best'), ('yt:UCx', 'always', 'best');
                   INSERT INTO channel_rules(login, rules) VALUES ('alice', '{"raids":true}');"#,
        );
        let (close, go) = tokio::sync::oneshot::channel::<()>();
        let url = socket(|mut ws| async move {
            ws.send(message("session_welcome", json!({ "session": { "id": "sess", "keepalive_timeout_seconds": 10 } }))).await.unwrap();
            let online = json!({ "subscription_type": "stream.online", "event": { "id": "s7", "broadcaster_user_login": "alice" } });
            ws.send(message("notification", online)).await.unwrap();
            let raid = json!({ "subscription_type": "channel.raid", "event": { "from_broadcaster_user_login": "bob", "to_broadcaster_user_login": "carol" } });
            ws.send(message("notification", raid)).await.unwrap();
            ws.send(message("revocation", json!({ "subscription": { "status": "authorization_revoked" } }))).await.unwrap();
            ws.send(Message::Ping(Default::default())).await.unwrap();
            let _ = go.await;
            ws.close(None).await.unwrap();
            while ws.next().await.is_some() {}
        })
        .await;
        let session = tokio::spawn({
            let s = s.clone();
            async move { session(&s, &url).await.map_err(|e| e.to_string()) }
        });
        until(|| s.pending_live.lock().unwrap().get("alice").is_some_and(|(st, _)| st.id == "s7")).await;
        until(|| log.lock().unwrap().iter().any(|r| r.starts_with("GET /helix/streams?") && r.contains("user_login=alice"))).await;
        s.changed("schedules"); // a schedule changed: subscriptions are synced again
        let raid_lists =
            || log.lock().unwrap().iter().filter(|r| r.starts_with("GET /helix/eventsub/subscriptions?type=channel.raid")).count();
        until(|| raid_lists() == 2).await;
        close.send(()).unwrap();
        assert_eq!(session.await.unwrap(), Err("disconnected".into()));

        assert_eq!(s.setting("eventsub_conduit").as_deref(), Some("c1"));
        let log = log.lock().unwrap();
        let find = |start: &str| log.iter().filter(|r| r.starts_with(start)).cloned().collect::<Vec<_>>();
        assert!(find("PATCH /helix/eventsub/conduits/shards")[0].contains(r#""conduit_id":"c1""#));
        assert!(find("PATCH /helix/eventsub/conduits/shards")[0].contains(r#""session_id":"sess""#));
        assert!(find("GET /helix/users")[0].starts_with("GET /helix/users?login=alice&login=bob Bearer"));
        assert_eq!(find("DELETE /helix/eventsub/subscriptions").len(), 2); // once per sync
        assert!(
            find("DELETE /helix/eventsub/subscriptions").iter().all(|r| r.starts_with("DELETE /helix/eventsub/subscriptions?id=s-old "))
        );
        let created = find("POST /helix/eventsub/subscriptions");
        assert_eq!(created.len(), 4);
        assert!(created[0].contains(r#""broadcaster_user_id":"1""#) && created[0].contains(r#""type":"stream.online""#));
        assert!(created[1].contains(r#""from_broadcaster_user_id":"1""#) && created[1].contains(r#""type":"channel.raid""#));
    }

    #[tokio::test]
    async fn moves_to_the_connection_twitch_names_without_missing_what_the_old_one_still_says() {
        let (s, log) = mock_app(|req| match req {
            r if r.contains("/helix/eventsub/conduits") => data(json!([{ "id": "c1" }])),
            _ => data(json!([])),
        })
        .await;
        let welcome = |id: &str| message("session_welcome", json!({ "session": { "id": id, "keepalive_timeout_seconds": 10 } }));
        let online = |id: &str, login: &str| {
            let event = json!({ "id": id, "broadcaster_user_login": login });
            message("notification", json!({ "subscription_type": "stream.online", "event": event }))
        };
        let heard = |login: &str| s.pending_live.lock().unwrap().contains_key(login);
        let (take_over, wait) = tokio::sync::oneshot::channel::<()>();
        let new = socket(move |mut ws| async move {
            wait.await.unwrap();
            ws.send(welcome("two")).await.unwrap();
            ws.send(online("s2", "bob")).await.unwrap();
            while ws.next().await.is_some() {}
        })
        .await;
        let (closed, old_closed) = tokio::sync::oneshot::channel::<()>();
        let old = socket(move |mut ws| async move {
            ws.send(welcome("one")).await.unwrap();
            ws.send(message("session_reconnect", json!({ "session": { "id": "one", "reconnect_url": new } }))).await.unwrap();
            ws.send(online("s1", "alice")).await.unwrap();
            while ws.next().await.is_some_and(|m| m.is_ok()) {}
            closed.send(()).unwrap();
        })
        .await;
        let session = tokio::spawn({
            let s = s.clone();
            async move { session(&s, &old).await.map_err(|e| e.to_string()) }
        });
        until(|| heard("alice")).await;
        take_over.send(()).unwrap();
        until(|| heard("bob")).await;
        old_closed.await.unwrap();
        assert!(!session.is_finished());
        session.abort();
        let shards: Vec<String> = log.lock().unwrap().iter().filter(|r| r.starts_with("PATCH ")).cloned().collect();
        assert!(shards.len() == 2 && shards[1].contains(r#""session_id":"two""#), "{shards:?}");
    }

    #[tokio::test]
    async fn notices_a_dead_socket_while_tapedeck_has_news_of_its_own() {
        let (s, _) = mock_app(|req| match req {
            r if r.contains("/helix/eventsub/conduits") => data(json!([{ "id": "c1" }])),
            _ => data(json!([])),
        })
        .await;
        let url = socket(|mut ws| async move {
            ws.send(message("session_welcome", json!({ "session": { "id": "sess", "keepalive_timeout_seconds": 0 } }))).await.unwrap();
            std::future::pending::<()>().await;
        })
        .await;
        let ended = async {
            tokio::select! {
                ended = session(&s, &url) => ended,
                // a running recording changes something at every poll
                () = async { loop { s.changed("history"); tokio::time::sleep(std::time::Duration::from_millis(50)).await; } } => unreachable!(),
            }
        };
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), ended).await;
        assert_eq!(ended.expect("still waiting").unwrap_err().to_string(), "no keepalive from Twitch");
    }

    #[tokio::test]
    async fn ends_the_session_once_there_is_another_client_id() {
        let (s, _) = mock_app(|_| data(json!([{ "id": "c1" }]))).await;
        let url = socket(|mut ws| async move { while ws.next().await.is_some() {} }).await;
        let session = tokio::spawn({
            let s = s.clone();
            async move { session(&s, &url).await.map_err(|e| e.to_string()) }
        });
        until(|| s.events.receiver_count() > 0).await;
        set(&s, &[("client_id", "another")]);
        s.changed("settings");
        assert_eq!(session.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn leaves_another_installs_conduit_alone_unless_twitch_makes_no_new_one() {
        let (s, _) = mock_app(|req| match req {
            r if r.starts_with("GET /helix/eventsub/conduits") => data(json!([{ "id": "theirs" }])),
            _ => data(json!([{ "id": "ours" }])),
        })
        .await;
        assert_eq!(conduit(&s).await.unwrap(), "ours");
        // Twitch in trouble says nothing about the limit
        for (status, message, stored) in [(500, "try again", None), (429, "conduit limit reached", Some("theirs"))] {
            let (s, _) = mock_app(move |req| match req {
                r if r.starts_with("GET /helix/eventsub/conduits") => data(json!([{ "id": "theirs" }])),
                _ => (status, json!({ "message": message })),
            })
            .await;
            assert_eq!(conduit(&s).await.ok().as_deref(), stored);
            assert_eq!(s.setting("eventsub_conduit").as_deref(), stored);
        }
    }

    #[tokio::test]
    async fn keeps_the_remembered_conduit_and_ends_when_twitch_closes_the_socket() {
        let (s, log) = mock_app(|_| data(json!([{ "id": "c1" }, { "id": "c2" }]))).await;
        set(&s, &[("eventsub_conduit", "c2")]);
        let url = socket(|mut ws| async move { ws.close(None).await.unwrap() }).await;
        assert_eq!(session(&s, &url).await.unwrap_err().to_string(), "disconnected");
        assert_eq!(s.setting("eventsub_conduit").as_deref(), Some("c2"));
        assert_eq!(log.lock().unwrap().len(), 2); // the token and the conduits list, nothing created
    }
}
