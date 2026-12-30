//! Notifications about what the activity log records, to ntfy, Discord, Telegram or any webhook.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

/// The settings rows this module reads; exported with the other settings.
pub const SETTING_KEYS: &[&str] = &["notify_targets"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Target {
    /// "ntfy", "discord", "telegram" or "webhook".
    pub kind: String,
    /// The ntfy topic URL, the Discord or other webhook URL, or the Telegram bot token.
    pub url: String,
    /// Telegram only.
    #[serde(default)]
    pub chat_id: String,
    /// Which groups of events it gets (see `group`).
    pub events: Vec<String>,
    /// Only about channels of these services ("twitch", "youtube", "kick") and these channels;
    /// with neither, about all.
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub channels: Vec<String>,
}

impl Target {
    fn covers(&self, login: &str) -> bool {
        // what is about no channel (a locked login) goes to every target that wants its group
        login.is_empty()
            || (self.services.is_empty() && self.channels.is_empty())
            || crate::Platform::of(login).settings_id().is_some_and(|id| self.services.iter().any(|s| s.eq_ignore_ascii_case(id)))
            || self.channels.iter().any(|c| c == login)
    }
}

/// The group an activity kind belongs to: "live" (a recording started), "saved", or "problems".
pub fn group(kind: &str) -> Option<&'static str> {
    match kind {
        "recording_started" | "raid" => Some("live"),
        "recording_saved" => Some("saved"),
        "recording_failed" | "damaged" | "disk" | "source_gone" | "login_locked" | "limit" | "finished_video" | "service_missing"
        | "extension_update" | "extension_failed" | "catalog_changed" => Some("problems"),
        _ => None,
    }
}

/// Where to POST and the JSON body. ntfy gets its JSON form (topic in the body), so all four are one
/// kind of request.
pub fn payload(t: &Target, kind: &str, login: &str, text: &str) -> Result<(String, Value), String> {
    let url = t.url.trim();
    Ok(match t.kind.as_str() {
        "ntfy" => {
            web_url(url)?;
            // the topic is the path's last part: without one, the server left over is "http:/"
            let (base, topic) = url
                .trim_end_matches('/')
                .rsplit_once('/')
                .filter(|(base, _)| web_url(base).is_ok())
                .ok_or("The ntfy URL needs a topic, like https://ntfy.sh/my-topic")?;
            (base.to_string(), json!({ "topic": topic, "title": "Tapedeck", "message": text, "tags": [kind] }))
        }
        // `@everyone` in a stream's title is only text, and more than 2000 characters are refused
        "discord" => (
            web_url(url)?,
            json!({ "content": unformatted(text).chars().take(2000).collect::<String>(), "username": "Tapedeck", "allowed_mentions": { "parse": [] } }),
        ),
        "telegram" if t.chat_id.trim().is_empty() => return Err("A Telegram target needs a chat ID".into()),
        "telegram" => (format!("https://api.telegram.org/bot{url}/sendMessage"), json!({ "chat_id": t.chat_id.trim(), "text": text })),
        "webhook" => (web_url(url)?, json!({ "event": kind, "login": login, "text": text, "at": crate::now() })),
        other => return Err(format!("Unknown notification kind {other}")),
    })
}

/// `text` for Discord, which takes Markdown: escaped, or a stream's title or what is new in an extension could show a link under
/// other words. An address stays as it is, since Discord makes a link of all of it, backslashes too.
fn unformatted(text: &str) -> String {
    let (mut out, mut address) = (String::with_capacity(text.len()), false);
    for (at, c) in text.char_indices() {
        address |= ["https://", "http://"].iter().any(|scheme| text[at..].starts_with(scheme));
        address &= c.is_ascii_alphanumeric() || "-._:/?#@!$&'()+,;=%".contains(c);
        if !address && r"\*_~`|[]<>#-".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The URL, if reqwest can send to it; it refuses anything else with nothing more than "builder error".
fn web_url(url: &str) -> Result<String, String> {
    match reqwest::Url::parse(url) {
        Ok(_) if crate::metadata_url(url) => Err(crate::METADATA_REFUSED.into()),
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.has_host() => Ok(url.to_string()),
        _ => Err("The URL should start with http:// or https://".into()),
    }
}

/// Why a notification didn't go out: what Settings' test shows, and what only the log gets. Whatever answered, and
/// how a connection failed, would let the test probe the server's network.
#[derive(Debug, Default)]
pub struct Failure {
    pub shown: String,
    pub detail: String,
    /// How long to wait before another try that may go through, if one may (`again`).
    pub again: Option<Duration>,
}

/// A target that can't be sent to as it is: all of that may show.
impl From<String> for Failure {
    fn from(shown: String) -> Self {
        Failure { shown, ..Default::default() }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.detail.as_str() {
            "" => f.write_str(&self.shown),
            detail => write!(f, "{}: {detail}", self.shown),
        }
    }
}

/// Why a request got no answer, without its URL: Telegram's holds the bot token.
fn send_error(e: reqwest::Error, again: Option<Duration>) -> Failure {
    let host = e.url().and_then(|u| u.host_str()).unwrap_or("the server").to_string();
    Failure { shown: format!("Couldn't reach {host}"), detail: crate::cause(e), again }
}

/// The wait before a notification is sent again, where the service doesn't say one: long enough for a short outage.
const WAIT: Duration = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_secs(30) };

/// The seconds a `Retry-After` names, within reason; services that limit their senders give no date there.
fn wait(retry_after: Option<&str>) -> Duration {
    retry_after.and_then(|secs| secs.parse().ok()).map_or(WAIT, |secs: u64| Duration::from_secs(secs.clamp(1, 60)))
}

/// Whether sending again may help, and after how long: the service is busy or failing, or there was no connection. Not
/// after a timeout, when the message may have arrived.
pub fn again(sent: &reqwest::Result<reqwest::Response>) -> Option<Duration> {
    match sent {
        Ok(res) if res.status() == reqwest::StatusCode::TOO_MANY_REQUESTS || res.status().is_server_error() => {
            Some(wait(res.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok())))
        }
        Ok(_) => None,
        Err(e) => e.is_connect().then_some(WAIT),
    }
}

/// The outcome of `send`, tried twice more while its failure says that may help. Several recordings that start at once
/// can be more messages than a service takes from one sender.
pub async fn retried<F: Future<Output = Result<(), Failure>>>(send: impl Fn() -> F) -> Result<(), Failure> {
    for _ in 0..2 {
        match send().await {
            Err(Failure { again: Some(wait), .. }) => tokio::time::sleep(wait).await,
            done => return done,
        }
    }
    send().await
}

pub fn targets(json: Option<String>) -> Vec<Target> {
    json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

pub async fn send(http: &reqwest::Client, t: &Target, kind: &str, login: &str, text: &str) -> Result<(), Failure> {
    let (url, body) = payload(t, kind, login, text)?;
    let sent = http.post(&url).json(&body).timeout(Duration::from_secs(15)).send().await;
    let again = again(&sent);
    let res = sent.map_err(|e| send_error(e, again))?;
    if !res.status().is_success() {
        return Err(Failure {
            shown: format!("{} answered {}", t.kind, res.status()),
            detail: res.text().await.unwrap_or_default().chars().take(200).collect(),
            again,
        });
    }
    Ok(())
}

/// Sends an activity entry to every target that wants its group and its channel.
pub async fn notify(http: reqwest::Client, targets: Vec<Target>, kind: String, login: String, text: String) {
    let Some(group) = group(&kind) else { return };
    let wanting = targets.iter().filter(|t| t.events.iter().any(|e| e == group) && t.covers(&login));
    // all at once: one that is tried again holds up no other
    let sending = wanting.map(|t| retried(|| send(&http, t, &kind, &login, &text)));
    for e in futures_util::future::join_all(sending).await.into_iter().filter_map(Result::err) {
        warn!("notify: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Target, WAIT, group, notify, payload, send, targets, wait};
    use crate::twitch::tests::serve;
    use axum::{http::StatusCode, response::IntoResponse};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    fn target(kind: &str, url: &str) -> Target {
        Target { kind: kind.into(), url: url.into(), chat_id: "42".into(), events: vec!["live".into()], ..Default::default() }
    }

    #[test]
    fn builds_requests_per_service() {
        let (url, body) = payload(&target("ntfy", "https://ntfy.sh/tapedeck-me/"), "recording_started", "vexa", "Vexa went live").unwrap();
        assert_eq!(url, "https://ntfy.sh");
        assert_eq!((body["topic"].as_str(), body["message"].as_str()), (Some("tapedeck-me"), Some("Vexa went live")));
        let (url, body) = payload(&target("telegram", "123:abc"), "recording_saved", "vexa", "saved").unwrap();
        assert_eq!(url, "https://api.telegram.org/bot123:abc/sendMessage");
        assert_eq!(body["chat_id"], "42");
        let discord = payload(&target("discord", "https://discord.com/api/webhooks/1/x"), "x", "", "hi").unwrap().1;
        assert_eq!((&discord["content"], &discord["allowed_mentions"]), (&json!("hi"), &json!({ "parse": [] })));
        assert!(payload(&target("ntfy", "ntfy"), "x", "", "hi").is_err());
        assert!(payload(&target("pager", "x"), "x", "", "hi").is_err());
        let nowhere = Target { chat_id: " ".into(), ..target("telegram", "123:abc") };
        assert_eq!(payload(&nowhere, "x", "", "hi").unwrap_err(), "A Telegram target needs a chat ID");
    }

    #[test]
    fn discord_gets_text_and_no_markdown() {
        let sent = |text: &str| {
            let (_, body) = payload(&target("discord", "https://discord.com/api/webhooks/1/x"), "x", "", text).unwrap();
            body["content"].as_str().unwrap().to_string()
        };
        assert_eq!(
            sent("New: [Get it](https://evil.example/a_b) **now** ||x||"),
            r"New: \[Get it\](https://evil.example/a_b) \*\*now\*\* \|\|x\|\|"
        );
        assert_eq!(sent(r"# _anna_ \ `x` ~~y~~ <@1> > - z"), r"\# \_anna\_ \\ \`x\` \~\~y\~\~ \<@1\> \> \- z");
        // an address is shown as one, whatever is in it, and ends where one does
        assert_eq!(sent("see http://nas/a-b_c#d now_"), r"see http://nas/a-b_c#d now\_");
        assert_eq!(sent("https://x.test/[y](https://evil.example)"), r"https://x.test/\[y\](https://evil.example)");
        // longer than Discord takes, it would not come at all
        assert_eq!(sent(&"_".repeat(1500)).chars().count(), 2000);
        // the others show text as it is
        assert_eq!(payload(&target("telegram", "123:abc"), "x", "", "a_b").unwrap().1["text"], "a_b");
    }

    #[test]
    fn refuses_urls_reqwest_cant_send_to() {
        let ntfy =
            |url: &str| payload(&target("ntfy", url), "x", "", "hi").map(|(url, body)| (url, body["topic"].as_str().unwrap().to_string()));
        let topic = Err("The ntfy URL needs a topic, like https://ntfy.sh/my-topic".to_string());
        for no_topic in ["http://10.0.0.127", "http://10.0.0.127:80", "https://ntfy.sh/", "https://ntfy.sh"] {
            assert_eq!(ntfy(no_topic), topic, "{no_topic}");
        }
        let at = |server: &str, topic: &str| Ok((server.to_string(), topic.to_string()));
        assert_eq!(ntfy("http://10.0.0.127:80/tapedeck"), at("http://10.0.0.127:80", "tapedeck"));
        assert_eq!(ntfy("http://10.0.0.127/tapedeck/"), at("http://10.0.0.127", "tapedeck"));
        assert_eq!(ntfy("https://example.com/ntfy/tapedeck"), at("https://example.com/ntfy", "tapedeck"));
        let refused = |kind: &str, url: &str| payload(&target(kind, url), "x", "", "hi").unwrap_err();
        for (kind, url) in [
            ("ntfy", "ntfy.sh/tapedeck"),
            ("ntfy", "ftp://ntfy.sh/tapedeck"),
            ("discord", "discord.com/api/webhooks/1/x"),
            ("webhook", "http://"),
        ] {
            assert_eq!(refused(kind, url), "The URL should start with http:// or https://", "{url}");
        }
    }

    #[tokio::test]
    async fn says_which_host_it_couldnt_reach_but_not_the_url() {
        let hook = target("webhook", "http://127.0.0.1:9/secret-token");
        let e = send(&reqwest::Client::new(), &hook, "x", "", "hi").await.unwrap_err();
        assert_eq!((e.shown.as_str(), e.again), ("Couldn't reach 127.0.0.1", Some(WAIT)));
        // the log gets why
        let e = e.to_string();
        assert!(e.starts_with("Couldn't reach 127.0.0.1: ") && !e.contains("secret") && !e.contains("error sending request"), "{e}");
    }

    #[test]
    fn waits_as_long_as_the_service_says() {
        let secs = |header: Option<&str>| wait(header).as_secs();
        assert_eq!([Some("3"), Some("0"), Some("86400")].map(secs), [3, 1, 60]);
        // none, or a date: the usual wait
        assert_eq!([None, Some("Wed, 21 Oct 2026 07:28:00 GMT")].map(wait), [WAIT; 2]);
    }

    #[tokio::test]
    async fn sends_again_what_a_busy_service_refused_but_not_what_it_wont_take() {
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let n = count.fetch_add(1, Relaxed);
            async move {
                match (uri.path(), n) {
                    ("/busy", 0) => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response(),
                    ("/busy", _) => StatusCode::NO_CONTENT.into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        let base = crate::test_serve(app).await;
        let asked = async |path: &str| {
            calls.store(0, Relaxed);
            let targets = vec![target("discord", &format!("{base}{path}"))];
            notify(reqwest::Client::new(), targets, "recording_started".into(), "vexa".into(), "Vexa went live".into()).await;
            calls.load(Relaxed)
        };
        let began = std::time::Instant::now();
        assert_eq!(asked("/busy").await, 2);
        assert!(began.elapsed() >= Duration::from_secs(1), "sooner than it was told");
        assert_eq!(asked("/gone").await, 1); // a deleted webhook stays deleted
    }

    #[test]
    fn groups_activity() {
        assert_eq!(group("recording_started"), Some("live"));
        assert_eq!(group("damaged"), Some("problems"));
        assert_eq!(group("login_locked"), Some("problems"));
        assert_eq!(group("limit"), Some("problems"));
        assert_eq!(group("finished_video"), Some("problems"));
        assert_eq!(group("cleanup"), None);
    }

    #[test]
    fn reads_targets_from_the_setting() {
        let json = r#"[{"kind":"discord","url":"https://discord.com/api/webhooks/1/x","events":["live"]}]"#;
        assert_eq!(
            targets(Some(json.into())),
            [Target { chat_id: String::new(), ..target("discord", "https://discord.com/api/webhooks/1/x") }]
        );
        assert!(targets(None).is_empty() && targets(Some("not json".into())).is_empty());
    }

    #[test]
    fn limits_targets_to_services_and_channels() {
        let only = |services: &[&str], channels: &[&str]| Target {
            services: services.iter().map(|s| s.to_string()).collect(),
            channels: channels.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        assert!(only(&[], &[]).covers("vexa"));
        let some = only(&["youtube"], &["kick:room"]);
        assert!(some.covers("yt:UC1") && some.covers("kick:room"));
        assert!(!some.covers("vexa") && !some.covers("kick:other"));
        assert!(some.covers("")); // about no channel: a locked login
        assert!(only(&[], &["vexa"]).covers("vexa"));
    }

    #[tokio::test]
    async fn sends_activity_to_the_targets_that_want_it() {
        let (base, log) = serve(|req| if req.contains("/broken") { (500, json!("oops")) } else { (200, Value::Null) }).await;
        let to = |kind: &str, path: &str, events: &str| Target { events: vec![events.into()], ..target(kind, &format!("{base}{path}")) };
        let elsewhere = Target { channels: vec!["other".into()], ..to("webhook", "/elsewhere", "live") };
        let targets = vec![to("webhook", "/hook", "live"), to("ntfy", "/topic", "saved"), to("discord", "/broken", "live"), elsewhere];
        let http = reqwest::Client::new();
        notify(http.clone(), targets.clone(), "recording_started".into(), "vexa".into(), "Vexa went live".into()).await;
        notify(http.clone(), targets.clone(), "cleanup".into(), "vexa".into(), "Cleaned up".into()).await; // in no group
        {
            let log = log.lock().unwrap();
            let to = |path: &str| log.iter().filter(|r| r.starts_with(&format!("POST {path} "))).collect::<Vec<_>>();
            let (hook, broken) = (to("/hook"), to("/broken"));
            // once where it went through, twice more where the service failed
            assert_eq!((hook.len(), broken.len(), log.len()), (1, 3, 4));
            assert!(hook[0].contains(r#""event":"recording_started""#) && hook[0].contains(r#""login":"vexa""#));
            assert!(broken[0].contains(r#""content":"Vexa went live""#));
        }
        assert_eq!(
            send(&http, &targets[2], "x", "", "hi").await.unwrap_err().to_string(),
            "discord answered 500 Internal Server Error: \"oops\""
        );
        send(&http, &targets[1], "recording_saved", "vexa", "Saved").await.unwrap();
        let ntfy = log.lock().unwrap().last().unwrap().clone();
        assert!(ntfy.starts_with("POST / ") && ntfy.contains(r#""topic":"topic""#));
    }
}
