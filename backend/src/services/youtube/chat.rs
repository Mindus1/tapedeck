use crate::{
    Platform, St,
    chat::{Badge, ChatLine, HELD, pause},
    youtube::{Video, channel_id, innertube, live_video, video},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The continuation that opens a video's live chat, from `next`.
pub fn parse_chat_start(v: &Value) -> Option<String> {
    let chat = &v["contents"]["twoColumnWatchNextResults"]["conversationBar"]["liveChatRenderer"];
    chat["continuations"][0]["reloadContinuationData"]["continuation"].as_str().map(str::to_string)
}

/// One answer of `live_chat/get_live_chat`.
#[derive(Debug, Default)]
pub struct ChatPage {
    /// (message id, message)
    pub lines: Vec<(String, ChatLine)>,
    /// What to ask for next; none once the chat is over.
    pub next: Option<String>,
    /// How long to wait before asking.
    pub timeout_ms: u64,
    /// The first page offers the "Live chat" view, every message instead of "Top chat".
    pub all_messages: Option<String>,
}

pub fn parse_chat(v: &Value, now_ms: i64) -> Option<ChatPage> {
    let chat = &v["continuationContents"]["liveChatContinuation"];
    let continuation = chat["continuations"]
        .as_array()?
        .iter()
        .find_map(|c| ["invalidationContinuationData", "timedContinuationData", "reloadContinuationData"].iter().find_map(|k| c.get(k)));
    let views = &chat["header"]["liveChatHeaderRenderer"]["viewSelector"]["sortFilterSubMenuRenderer"]["subMenuItems"];
    let actions = chat["actions"].as_array().into_iter().flatten();
    Some(ChatPage {
        // a held message arrives as a placeholder and is replaced once let through
        lines: actions
            .filter_map(|a| a["addChatItemAction"]["item"].as_object().or(a["replaceChatItemAction"]["replacementItem"].as_object()))
            .filter_map(|item| parse_chat_item(item, now_ms))
            .collect(),
        next: continuation.and_then(|c| c["continuation"].as_str()).map(str::to_string),
        timeout_ms: continuation.and_then(|c| c["timeoutMs"].as_u64()).unwrap_or(5000),
        all_messages: views[1]["continuation"]["reloadContinuationData"]["continuation"].as_str().map(str::to_string),
    })
}

/// One page of `live_chat/get_live_chat_replay`: its messages, the next page, and where in the video
/// its last message is (ms). The replay follows the player: a page past what the player position lets
/// it serve has no messages, only a continuation that seeks on.
pub fn parse_replay(v: &Value) -> Option<(ChatPage, Option<i64>)> {
    let chat = v["continuationContents"]["liveChatContinuation"].as_object()?;
    let actions = chat.get("actions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let lines = actions
        .iter()
        .flat_map(|a| a["replayChatItemAction"]["actions"].as_array().into_iter().flatten())
        .filter_map(|a| a["addChatItemAction"]["item"].as_object())
        .filter_map(|item| parse_chat_item(item, 0))
        .collect();
    let offset = actions.last().and_then(|a| a["replayChatItemAction"]["videoOffsetTimeMsec"].as_str()?.parse().ok());
    let continuations = chat.get("continuations").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let next = ["liveChatReplayContinuationData", "playerSeekContinuationData"]
        .iter()
        .find_map(|k| continuations.iter().find_map(|c| c[k]["continuation"].as_str()));
    Some((ChatPage { lines, next: next.map(str::to_string), ..Default::default() }, offset))
}

/// Adds what a saved recording's chat lacks (its missed start, a dropped connection) from the video's
/// chat replay. Its "Top chat" view: the "Live chat" one isn't served to anonymous requests.
pub async fn backfill_chat(s: &St, job: &crate::jobs::Job) -> Result<(), crate::jobs::JobError> {
    use crate::jobs::JobError::Retry;
    let (file, video_id, started_at, ended_at): (String, String, i64, i64) = s.db.lock().unwrap().query_row(
        "SELECT file, stream_id, started_at, COALESCE(ended_at, started_at) FROM history WHERE id = ?1",
        [job.history_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    // a stream still live (a 24/7 one) or for members has no replay to read
    if video(s, &video_id).await.map_err(Retry)?.1 != Video::Over {
        return Ok(());
    }
    let next = innertube(s, "next", json!({ "videoId": video_id })).await.map_err(Retry)?;
    let Some(mut continuation) = parse_chat_start(&next) else { return Ok(()) }; // chat off for the replay
    let file = crate::chat::chat_file(Path::new(&file));
    let mut seen: HashSet<(i64, String)> = crate::chat::lines(&file).into_iter().map(|l| (l.t, l.user)).collect();
    let range = started_at * 1000..=ended_at * 1000;
    let mut missing = Vec::new();
    let (mut furthest, mut empty) = (None::<i64>, 0);
    // ponytail: reads the whole replay, a busy stream's hour in ~600 requests; seek to the missing
    // stretches if that gets too slow
    loop {
        // as the player asks: from a little before the last message it got
        let position = (furthest.unwrap_or(0) - 5000).max(0).to_string();
        let body = json!({ "continuation": continuation, "currentPlayerState": { "playerOffsetMs": position } });
        let ask = || async {
            let v = innertube(s, "live_chat/get_live_chat_replay", body.clone()).await?;
            parse_replay(&v).ok_or_else(|| String::from("no chat replay in YouTube's answer"))
        };
        let (page, last) = crate::chat::replay_page(ask).await?;
        // at the video's end the replay serves its last messages again and again, between pages that only seek on
        if last.is_some() && last <= furthest {
            break;
        }
        furthest = last.or(furthest);
        empty = if page.lines.is_empty() { empty + 1 } else { 0 };
        let past_end = page.lines.last().is_some_and(|(_, l)| l.t > *range.end());
        missing.extend(page.lines.into_iter().map(|(_, l)| l).filter(|l| range.contains(&l.t) && seen.insert((l.t, l.user.clone()))));
        match page.next {
            Some(next) if !past_end && empty < 20 => continuation = next,
            _ => break,
        }
    }
    crate::chat::append(&file, &missing)?;
    Ok(())
}

/// Text and emoji runs as text; a custom emoji becomes its `:name:`, with its image in `emoji`.
fn runs_text(v: &Value, emoji: &mut BTreeMap<String, String>) -> String {
    if let Some(text) = v["simpleText"].as_str() {
        return text.to_string();
    }
    let mut out = String::new();
    for run in v["runs"].as_array().into_iter().flatten() {
        if let Some(text) = run["text"].as_str() {
            out += text;
        } else if run["emoji"]["isCustomEmoji"].as_bool() == Some(true) {
            let name = run["emoji"]["shortcuts"][0].as_str().unwrap_or(":emoji:");
            if let Some(url) = run["emoji"]["image"]["thumbnails"].as_array().and_then(|t| t.last()?["url"].as_str()) {
                emoji.insert(name.to_string(), url.to_string());
            }
            out += name;
        } else if let Some(character) = run["emoji"]["emojiId"].as_str() {
            out += character;
        }
    }
    out
}

/// YouTube's author badges as Twitch-style `name/1`.
fn badges(v: &Value) -> String {
    let names = v.as_array().into_iter().flatten().filter_map(|b| {
        let b = &b["liveChatAuthorBadgeRenderer"];
        match b["icon"]["iconType"].as_str() {
            Some("OWNER") => Some("broadcaster/1"),
            Some("MODERATOR") => Some("moderator/1"),
            Some("VERIFIED") => Some("verified/1"),
            None if b["customThumbnail"].is_object() => Some("member/1"),
            _ => None,
        }
    });
    names.collect::<Vec<_>>().join(",")
}

/// The channel's own picture for its members, one per length of membership ("Member (1 year)").
fn member_badge(v: &Value) -> Option<Badge> {
    let b = v.as_array()?.iter().map(|b| &b["liveChatAuthorBadgeRenderer"]).find(|b| b["customThumbnail"].is_object())?;
    let url = b["customThumbnail"]["thumbnails"].as_array()?.last()?["url"].as_str()?;
    Some(Badge { url: url.into(), title: b["tooltip"].as_str().unwrap_or("Member").into() })
}

/// One chat item: messages, Super Chats, stickers, memberships and gifts; everything else is left out.
fn parse_chat_item(item: &serde_json::Map<String, Value>, now_ms: i64) -> Option<(String, ChatLine)> {
    let (renderer, r) = item.iter().next()?;
    // gifted memberships keep author and text in a header
    let author =
        if r["header"]["liveChatSponsorshipsHeaderRenderer"].is_object() { &r["header"]["liveChatSponsorshipsHeaderRenderer"] } else { r };
    let mut emoji = BTreeMap::new();
    let (kind, text) = match renderer.as_str() {
        "liveChatTextMessageRenderer" => (None, runs_text(&r["message"], &mut emoji)),
        "liveChatPaidMessageRenderer" => (Some("superchat"), runs_text(&r["message"], &mut emoji)),
        "liveChatPaidStickerRenderer" => {
            let label = r["sticker"]["accessibility"]["accessibilityData"]["label"].as_str().unwrap_or_default();
            (Some("sticker"), label.to_string())
        }
        "liveChatMembershipItemRenderer" => {
            // a milestone has a primary text ("Member for 42 months") and a message; a new member only a welcome
            let header = if r["headerPrimaryText"].is_object() { &r["headerPrimaryText"] } else { &r["headerSubtext"] };
            let text = [runs_text(header, &mut emoji), runs_text(&r["message"], &mut emoji)];
            (Some("member"), text.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "))
        }
        "liveChatSponsorshipsGiftPurchaseAnnouncementRenderer" => (Some("gift"), runs_text(&author["primaryText"], &mut emoji)),
        "giftMessageViewModel" => (Some("gift"), r["text"]["content"].as_str().unwrap_or_default().to_string()),
        _ => return None,
    };
    let t = r["timestampUsec"].as_str().and_then(|t| t.parse::<i64>().ok()).map_or(now_ms, |us| us / 1000);
    Some((
        r["id"].as_str()?.to_string(),
        ChatLine {
            t,
            user: author["authorName"]["simpleText"].as_str().unwrap_or_default().to_string(),
            text,
            badges: badges(&author["authorBadges"]),
            badge: member_badge(&author["authorBadges"]),
            src: Some("yt".into()),
            kind: kind.map(str::to_string),
            amount: r["purchaseAmountText"]["simpleText"].as_str().map(str::to_string),
            emoji,
            ..Default::default()
        },
    ))
}

/// Saves the chat of every running YouTube recording whose rules want it, one task per recording and what it follows: a
/// twin may change meanwhile.
pub async fn chat_loop(s: St) {
    let mut tasks: HashMap<(i64, Source), tokio::task::JoinHandle<()>> = HashMap::new();
    loop {
        let running: Vec<(i64, String, String, PathBuf, i64)> = s
            .recordings
            .lock()
            .unwrap()
            .values()
            .map(|r| (r.history_id, r.login.clone(), r.stream_id.clone(), r.dir.clone(), r.started_at))
            .collect();
        // a YouTube recording follows its own video's chat, another one its YouTube twin's live video
        let wanted: HashMap<(i64, Source), (PathBuf, i64)> = {
            let db = s.db.lock().unwrap();
            running
                .into_iter()
                .filter_map(|(id, login, video, dir, started_at)| {
                    let sources = crate::chat::sources(&login, &crate::channels::rules(&db, &login));
                    let source = if Platform::of(&login) == Platform::YouTube && !sources.is_empty() {
                        Source::Video(video)
                    } else {
                        Source::Channel(sources.into_iter().find(|k| k != &login && Platform::of(k) == Platform::YouTube)?)
                    };
                    Some(((id, source), (dir, started_at)))
                })
                .collect()
        };
        tasks.retain(|key, task| {
            let keep = wanted.contains_key(key);
            if !keep {
                task.abort();
            }
            keep
        });
        for (key, (dir, started_at)) in wanted {
            let source = key.1.clone();
            tasks.entry(key).or_insert_with(|| tokio::spawn(follow_source(s.clone(), source, dir, started_at)));
        }
        tokio::time::sleep(Duration::from_secs(if cfg!(test) { 1 } else { 5 })).await;
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    Video(String),
    Channel(String),
}

/// The video a channel is live with. Its next scheduled one has a chat too, but that is the waiting room's.
async fn live_now(s: &St, key: &str) -> Result<Option<String>, String> {
    let Some(id) = live_video(s, channel_id(key)).await? else { return Ok(None) };
    let live = matches!(video(s, &id).await?.1, Video::Live(_) | Video::Members { live: Some(_), .. });
    Ok(live.then_some(id))
}

/// A twin channel's chat comes from its live video, once it has one. Which video that is, is asked again whenever a
/// chat ends or fails: the recording goes on when its twin ends one broadcast and starts another.
/// `chat_loop` ends this task with its recording.
async fn follow_source(s: St, source: Source, dir: PathBuf, started_at: i64) {
    let mut failed = 0;
    loop {
        let video = match &source {
            Source::Video(video) => Ok(Some(video.clone())),
            Source::Channel(key) => live_now(&s, key).await.inspect_err(|e| warn!("youtube chat {key}: {e}")),
        };
        let wait = if let Ok(Some(video)) = video {
            let began = Instant::now();
            if let Err(e) = chat_session(&s, &video, &dir, started_at).await {
                warn!("youtube chat {video}: {e}");
            }
            // a stream without a chat fails every time, and is asked for with an answer of 400 KB
            failed = if began.elapsed() >= HELD { 0 } else { failed + 1 };
            pause(failed)
        } else {
            Duration::from_secs(60)
        };
        tokio::time::sleep(wait).await;
    }
}

async fn chat_session(s: &St, video: &str, dir: &Path, started_at: i64) -> Result<(), String> {
    // the first pages repeat recent messages: keep only newer ones than what's saved (a capture restart
    // reconnects) and than the recording itself
    let file = dir.join("chat.jsonl");
    let since = crate::chat::last_time(&file, Some("yt")).unwrap_or(0).max(started_at * 1000);
    let next = innertube(s, "next", json!({ "videoId": video })).await?;
    let mut continuation = parse_chat_start(&next).ok_or("the video has no live chat")?;
    let mut switched = false;
    let mut seen = HashSet::new();
    loop {
        let v = innertube(s, "live_chat/get_live_chat", json!({ "continuation": continuation })).await?;
        let page = parse_chat(&v, jiff::Timestamp::now().as_millisecond()).ok_or("no live chat in YouTube's answer")?;
        if let Some(all) = page.all_messages.filter(|_| !switched) {
            switched = true;
            continuation = all;
            continue;
        }
        // ponytail: ids only weed out the repeated first pages; forget them now and then
        if seen.len() > 10_000 {
            seen.clear();
        }
        for (id, line) in page.lines {
            if line.t > since && seen.insert(id) {
                crate::chat::append(&file, &[line]).map_err(|e| e.to_string())?;
            }
        }
        let Some(next) = page.next else { return Ok(()) };
        continuation = next;
        tokio::time::sleep(Duration::from_millis(page.timeout_ms.clamp(1000, 10_000))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::tests::{mock, player, watch};
    use crate::{channels::Rules, youtube_fixture as fixture};

    #[test]
    fn reads_live_chat() {
        let page = parse_chat(&fixture("live_chat.json"), 42).unwrap();
        assert_eq!((page.next.as_deref(), page.timeout_ms, page.all_messages), (Some("<continuation>"), 10_000, None));
        let ids: Vec<&str> = page.lines.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["msg1", "msg2", "msg3", "msg4", "msg5"]); // the placeholder for msg5 is skipped, its replacement kept
        let line = |id: &str| &page.lines.iter().find(|(i, _)| i == id).unwrap().1;
        assert_eq!((line("msg1").t, line("msg1").user.as_str(), line("msg1").src.as_deref()), (1793479609049, "@viewer1", Some("yt")));
        assert_eq!(line("msg2").badges, "moderator/1");
        assert_eq!(line("msg3").text, "chat text 🤣🤣"); // standard emoji stay characters
        assert_eq!((line("msg4").kind.as_deref(), line("msg4").t, line("msg4").text.as_str()), (Some("gift"), 42, "sent Go team!"));

        let timed = parse_chat(&fixture("live_chat_timed.json"), 0).unwrap();
        assert_eq!((timed.timeout_ms, timed.lines.len()), (5042, 0));
        assert!(parse_chat(&json!({}), 0).is_none());
    }

    #[test]
    fn reads_paid_messages_and_memberships() {
        let (page, offset) = parse_replay(&fixture("live_chat_replay.json")).unwrap();
        assert_eq!(page.next.as_deref(), Some("<continuation>"));
        assert!(offset.is_some());
        let lines: Vec<ChatLine> = page.lines.into_iter().map(|(_, l)| l).collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0].text, ":hand-pink-waving:");
        assert!(lines[0].emoji[":hand-pink-waving:"].contains("w48-h48"));
        assert_eq!((lines[1].badges.as_str(), lines[1].text.as_str()), ("member/1", ":_deadbeats::_deadbeats::_deadbeats:"));
        let badge = lines[1].badge.as_ref().unwrap();
        assert!(badge.url.contains("=s32-"), "the larger picture: {}", badge.url);
        assert_eq!(badge.title, "Member (1 year)");
        assert_eq!(lines[0].badge, None);
        assert_eq!((lines[2].kind.as_deref(), lines[2].amount.as_deref()), (Some("superchat"), Some("CA$10.00")));
        assert_eq!((lines[3].kind.as_deref(), lines[3].text.as_str()), (Some("member"), "Welcome to Emotive Dead Beat!!"));
        assert_eq!(lines[4].text, "Member for 42 months · chat text ");

        // past what the player position allows: no messages, a continuation that seeks on
        let seek = json!({ "continuationContents": { "liveChatContinuation": { "continuations": [{ "playerSeekContinuationData": { "continuation": "seek" } }] } } });
        let (page, offset) = parse_replay(&seek).unwrap();
        assert_eq!((page.lines.len(), page.next.as_deref(), offset), (0, Some("seek"), None));
    }

    /// A live chat page with the fixture's messages or none, and the continuation that follows it.
    fn chat_page(next: Option<&str>, messages: bool) -> Value {
        let mut v = if messages { fixture("live_chat.json") } else { json!({}) };
        let next: Vec<Value> =
            next.map(|c| json!({ "timedContinuationData": { "continuation": c, "timeoutMs": 0 } })).into_iter().collect();
        v["continuationContents"]["liveChatContinuation"]["continuations"] = json!(next);
        v
    }

    fn chat_users(file: &Path) -> Vec<String> {
        crate::chat::lines(file).into_iter().map(|l| l.user).collect()
    }

    #[tokio::test]
    async fn saves_new_live_chat_messages_once() {
        let s = mock(|endpoint, body| match (endpoint, body["continuation"].as_str()) {
            ("next", _) if body["videoId"] == "rFZHOHl-L8A" => Some(fixture("next_live.json")),
            ("next", _) => Some(json!({})),
            ("live_chat/get_live_chat", Some("<continuation>")) => {
                let mut top = chat_page(Some("top"), false);
                let views = json!([{}, { "continuation": { "reloadContinuationData": { "continuation": "all" } } }]);
                top["continuationContents"]["liveChatContinuation"]["header"]["liveChatHeaderRenderer"]["viewSelector"]
                    ["sortFilterSubMenuRenderer"]["subMenuItems"] = views;
                Some(top)
            }
            ("live_chat/get_live_chat", Some("all")) => Some(chat_page(Some("again"), true)),
            ("live_chat/get_live_chat", Some("again")) => Some(chat_page(Some("end"), true)), // the same messages again
            ("live_chat/get_live_chat", Some("end")) => Some(chat_page(None, false)),
            _ => None,
        })
        .await;
        let dir = crate::test_dir("yt-chat-session");
        // saved before the capture restarted
        let saved = ChatLine { t: 1793479609049, user: "@viewer1".into(), src: Some("yt".into()), ..Default::default() };
        crate::chat::append(&dir.join("chat.jsonl"), &[saved]).unwrap();
        chat_session(&s, "rFZHOHl-L8A", &dir, 0).await.unwrap();
        assert_eq!(chat_users(&dir.join("chat.jsonl")), ["@viewer1", "@viewer2", "@viewer3", "@viewer4", "@viewer5"]);
        assert_eq!(chat_session(&s, "noChat00000", &dir, 0).await, Err("the video has no live chat".into()));
    }

    #[tokio::test]
    async fn follows_the_chats_of_running_recordings() {
        let lofi = "yt:UCSJ4gkVC6NrvII8umztf0Ow";
        let s = mock(|endpoint, body| match (endpoint, body["continuation"].as_str()) {
            ("navigation/resolve_url", _) if body["url"] == "https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow/live" => {
                watch("rFZHOHl-L8A")
            }
            ("navigation/resolve_url", _) if body["url"] == "https://www.youtube.com/channel/UCscheduled/live" => watch("WUTDiO_fXdE"),
            ("player", _) => player(body),
            ("next", _) if body["videoId"] == "noChat00000" => Some(json!({})),
            ("next", _) => Some(fixture("next_live.json")),
            ("live_chat/get_live_chat", Some("<continuation>")) => Some(chat_page(None, true)),
            _ => None,
        })
        .await;
        // (login, video, twin, chat wanted)
        let recordings = [
            (lofi, "rFZHOHl-L8A", None, true),
            ("simulcast", "", Some(lofi), true), // a Twitch channel with a YouTube twin
            ("yt:quiet", "rFZHOHl-L8A", None, false),
            ("solo", "", None, true), // a Twitch channel without one
            ("yt:nochat", "noChat00000", None, true),
            ("offtwin", "", Some("yt:UCoMdktPbSTixAyNGwb-UYkQ"), true), // its twin's /live fails
            ("early", "", Some("yt:UCscheduled"), true),                // its twin has only a waiting room
        ];
        let mut dirs = Vec::new();
        for (id, (login, video, twin, chat)) in (1..).zip(recordings) {
            let dir = crate::test_dir(&format!("yt-chat-loop{id}"));
            crate::set_rules(
                &s,
                login,
                &Rules { chat: Some(chat), twins: twin.into_iter().map(String::from).collect(), ..Default::default() },
            );
            crate::capturing_into(&s, login, id, video, 0, dir.clone());
            dirs.push(dir);
        }
        let task = tokio::spawn(chat_loop(s.clone()));
        let saved = || dirs.iter().map(|dir| chat_users(&dir.join("chat.jsonl")).len()).collect::<Vec<_>>();
        crate::until(|| saved() == [5, 5, 0, 0, 0, 0, 0]).await;
        // another twin while it records: its chat from the loop's next round on
        crate::set_rules(&s, "offtwin", &Rules { twins: vec![lofi.into()], ..Default::default() });
        crate::until(|| saved() == [5, 5, 0, 0, 0, 5, 0]).await;
        task.abort();
    }

    #[tokio::test]
    async fn backfills_a_saved_chat_from_the_replay() {
        let s = mock(|endpoint, body| match (endpoint, body["continuation"].as_str()) {
            ("player", _) => player(body),
            ("next", _) => Some(fixture("next_live.json")),
            // as at the video's end: its last messages again and again, between pages that only seek on
            ("live_chat/get_live_chat_replay", Some("<continuation>" | "again")) => {
                let mut v = fixture("live_chat_replay.json");
                v["continuationContents"]["liveChatContinuation"]["continuations"] =
                    json!([{ "liveChatReplayContinuationData": { "continuation": "seek" } }]);
                Some(v)
            }
            ("live_chat/get_live_chat_replay", Some("seek")) => {
                let seek = json!([{ "playerSeekContinuationData": { "continuation": "again" } }]);
                Some(json!({ "continuationContents": { "liveChatContinuation": { "continuations": seek } } }))
            }
            _ => None,
        })
        .await;
        let dir = crate::test_dir("yt-backfill-chat");
        let video = dir.join("rec.mp4");
        // the ended stream's recording covers its first 25 minutes; @viewer9 wrote after them
        crate::exec(
            &s,
            "INSERT INTO history(id, login, stream_id, file, started_at, ended_at, status) VALUES
                    (1, 'yt:sky', 'qL0wnGz_-wg', ?1, 1793354460, 1793356000, 'done'),
                    (2, 'yt:lofi', 'rFZHOHl-L8A', ?1, 0, 0, 'done'),
                    (3, 'yt:gone', 'unknown0000', ?1, 0, 0, 'done')",
            [video.to_string_lossy()],
        );
        let file = crate::chat::chat_file(&video);
        let saved = ChatLine { t: 1793354466458, user: "@viewer8".into(), ..Default::default() };
        crate::chat::append(&file, &[saved]).unwrap();
        backfill_chat(&s, &crate::job("chat", 2)).await.unwrap(); // still live: no replay yet
        assert!(matches!(backfill_chat(&s, &crate::job("chat", 3)).await, Err(crate::jobs::JobError::Retry(_))));
        assert_eq!(chat_users(&file), ["@viewer8"]);
        tokio::time::timeout(Duration::from_secs(5), backfill_chat(&s, &crate::job("chat", 1))).await.expect("the replay ends").unwrap();
        let mut users = chat_users(&file);
        users.sort();
        assert_eq!(users, ["@viewer10", "@viewer11", "@viewer7", "@viewer8"]);
    }
}
