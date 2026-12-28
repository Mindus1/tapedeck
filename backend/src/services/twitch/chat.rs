//! A Twitch recording's chat for what its live chat couldn't have: the stretches filled in from the VOD (a missed
//! start, a capture that dropped) or a whole past stream downloaded from it, from the VOD's chat replay.

use crate::{
    St,
    chat::ChatLine,
    jobs::{Job, JobError},
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

/// Between two requests: a busy stream's hour is some hundred of them.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 250 });

/// By then (seconds) a recording's chat is joined: `chat::session` looks for new ones every 5. The replay is read this far
/// into what follows a stretch, and `missing` leaves out what the live chat has.
const JOINED: i64 = 10;

/// Adds the replay's messages for the recording's parts from the VOD to its chat. A VOD that is gone, or whose replay
/// is, adds nothing.
pub async fn backfill_chat(s: &St, job: &Job) -> Result<(), JobError> {
    let (file, vod_id, stretches) = {
        let db = s.db.lock().unwrap();
        let (file, vod_id): (String, Option<String>) =
            db.query_row("SELECT file, vod_id FROM history WHERE id = ?1", [job.history_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let stretches: Vec<(i64, i64)> = db
            .prepare("SELECT started_at, COALESCE(ended_at, started_at) FROM recording_parts WHERE history_id = ?1 AND from_vod = 1")?
            .query_map([job.history_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        (file, vod_id, stretches)
    };
    let Some(vod_id) = vod_id else { return Ok(()) };
    let mut replayed = Vec::new();
    for (from, to) in stretches {
        match replay(s, &vod_id, from, to + JOINED).await? {
            Some(lines) => replayed.extend(lines),
            None => return Ok(()),
        }
    }
    let file = crate::chat::chat_file(Path::new(&file));
    crate::chat::append(&file, &missing(replayed, &crate::chat::lines(&file)))?;
    Ok(())
}

/// The replay's messages written from `from` to `to` (unix seconds), from offset to offset; `None` when the VOD or its
/// replay is gone.
async fn replay(s: &St, vod_id: &str, from: i64, to: i64) -> Result<Option<Vec<ChatLine>>, JobError> {
    let page = |offset| crate::chat::replay_page(move || crate::twitch::vod_comments(s, vod_id, offset));
    // the first answer says when the VOD began, which the stretch's offset is counted from
    let Some(first) = page(0).await? else { return Ok(None) };
    // not past the VOD's end, where Twitch answers with an error: a stretch filled in at the stream's end may begin a
    // few seconds after what Twitch calls the VOD's length
    let (start, length) = (first.start, first.length);
    let mut offset = (from - start).clamp(0, length);
    let mut out = Vec::new();
    loop {
        tokio::time::sleep(PAUSE).await;
        let Some(comments) = page(offset).await? else { return Ok(None) };
        let last = comments.lines.last().map(|(secs, _)| *secs);
        out.extend(comments.lines.into_iter().map(|(_, l)| l).filter(|l| (from * 1000..=to * 1000).contains(&l.t)));
        match last {
            // the offset too: a page that doesn't move on is otherwise asked for again past the stretch's end
            Some(last) if comments.more && last <= to - start && offset < (to - start).min(length) => {
                offset = last.max(offset + 1).min(length)
            }
            _ => return Ok(Some(out)),
        }
    }
}

/// The replayed messages the chat doesn't have yet, by time and name, each with the badges of its writer's message in
/// the live chat nearest in time where there is one: the replay leaves out the channel's subscriber badge.
fn missing(replayed: Vec<ChatLine>, saved: &[ChatLine]) -> Vec<ChatLine> {
    let mut seen: HashSet<(i64, String)> = saved.iter().map(|l| (l.t, l.user.clone())).collect();
    let mut by_user: HashMap<&str, Vec<&ChatLine>> = HashMap::new();
    for line in saved {
        by_user.entry(line.user.as_str()).or_default().push(line);
    }
    let mut out: Vec<ChatLine> = replayed.into_iter().filter(|l| seen.insert((l.t, l.user.clone()))).collect();
    for line in &mut out {
        if let Some(nearest) = by_user.get(line.user.as_str()).and_then(|own| own.iter().min_by_key(|o| (o.t - line.t).abs())) {
            line.badges.clone_from(&nearest.badges);
        }
    }
    out.sort_by_key(|l| l.t);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed;
    use crate::twitch::tests::{data, mock};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn line(t: i64, user: &str, badges: &str) -> ChatLine {
        ChatLine { t, user: user.into(), badges: badges.into(), text: "hi".into(), ..Default::default() }
    }

    #[test]
    fn adds_only_what_the_chat_lacks_with_its_writers_badges() {
        let saved = [line(5_000, "vexa", ""), line(90_000, "moss", "subscriber/12,premium/1"), line(400_000, "moss", "subscriber/13")];
        let replayed =
            vec![line(5_000, "vexa", ""), line(10_000, "moss", "premium/1"), line(10_000, "moss", "premium/1"), line(7_000, "ann", "")];
        let added: Vec<(i64, String, String)> = missing(replayed, &saved).into_iter().map(|l| (l.t, l.user, l.badges)).collect();
        assert_eq!(
            added,
            [(7_000, String::from("ann"), String::new()), (10_000, String::from("moss"), String::from("subscriber/12,premium/1"))],
            "the same message once, and badges from the nearest of its writer's live messages"
        );
    }

    fn comment(secs: i64, at: &str, user: &str, fragments: Value) -> Value {
        let badges = json!([{ "setID": "", "version": "" }, { "setID": "premium", "version": "1" }]);
        let message = json!({ "userColor": "#1E90FF", "fragments": fragments, "userBadges": badges });
        let commenter = json!({ "login": user.to_lowercase(), "displayName": user });
        json!({ "node": { "contentOffsetSeconds": secs, "createdAt": at, "commenter": commenter, "message": message } })
    }

    fn page(more: bool, edges: Vec<Value>) -> (u16, Value) {
        let comments = json!({ "edges": edges, "pageInfo": { "hasNextPage": more } });
        data(json!({ "video": { "createdAt": "2026-12-01T10:00:00Z", "lengthSeconds": 300, "comments": comments } }))
    }

    #[tokio::test]
    async fn fills_the_chat_of_the_stretches_from_the_vod() {
        let start = 1_796_119_200; // 2026-12-01T10:00:00Z
        let kappa = json!([
            { "text": "üb ", "emote": null }, { "text": "Kappa", "emote": { "emoteID": "25" } },
            { "text": " ", "emote": null }, { "text": "Kappa", "emote": { "emoteID": "25" } }
        ]);
        let failed = AtomicBool::new(false);
        let (s, log) = mock(move |req| match req {
            r if r.contains(r#""id":"gone""#) => data(json!({ "video": null })),
            // one page fails once: what was read before it isn't lost
            r if r.contains(r#""offset":60"#) && !failed.swap(true, Ordering::Relaxed) => (503, Value::Null),
            r if r.contains(r#""offset":0"#) => page(
                true,
                vec![
                    comment(10, "2026-12-01T10:00:10.250Z", "Moss", json!([{ "text": "hi", "emote": null }])),
                    comment(50, "2026-12-01T10:00:50Z", "Vexa", json!([{ "text": "saved", "emote": null }])),
                    comment(60, "2026-12-01T10:01:00Z", "Ann", kappa.clone()),
                ],
            ),
            r if r.contains(r#""offset":60"#) => page(
                true,
                vec![
                    comment(60, "2026-12-01T10:01:00Z", "Ann", json!([{ "text": "üb Kappa Kappa" }])),
                    comment(105, "2026-12-01T10:01:45Z", "Seam", json!([{ "text": "just after it" }])),
                    comment(120, "2026-12-01T10:02:00Z", "Late", json!([{ "text": "past the stretch" }])),
                ],
            ),
            r if r.contains(r#""offset":290"#) => {
                page(true, vec![comment(304, "2026-12-01T10:05:04Z", "Over", json!([{ "text": "the end", "emote": null }]))])
            }
            r if r.contains(r#""offset":300"#) => {
                page(false, vec![comment(290, "2026-12-01T10:04:50Z", "Tail", json!([{ "text": "bye", "emote": null }]))])
            }
            // as Twitch answers an offset past the VOD's end
            _ => (200, json!({ "errors": [{ "message": "service error", "path": ["video", "comments"] }] })),
        })
        .await;
        let dir = crate::test_dir("twitch-replay");
        let video = dir.join("rec.mp4");
        let live = [line((start + 50) * 1000, "Vexa", ""), line((start + 150) * 1000, "Moss", "subscriber/12,premium/1")];
        crate::chat::append(&video.with_extension("chat.jsonl"), &live).unwrap();
        seed(
            &s,
            &format!(
                "INSERT INTO history(id, login, started_at, status, file, vod_id) VALUES (1, 'chan', {start}, 'done', '{}', 'v1'),
                    (2, 'chan', {start}, 'done', '{}', 'gone');
                 INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES
                    (1, 1, 'v1', {start}, {}, 1), (1, 2, 'p2', {}, {}, 0), (2, 1, 'v1', {start}, {}, 1);",
                video.display(),
                dir.join("gone.mp4").display(),
                start + 100,
                start + 100,
                start + 200,
                start + 100,
            ),
        );
        backfill_chat(&s, &crate::job("chat", 1)).await.unwrap();
        let lines = crate::chat::lines(&video.with_extension("chat.jsonl"));
        let added: Vec<_> = lines[2..].iter().map(|l| (l.t - start * 1000, &*l.user, &*l.text, &*l.emotes, &*l.badges)).collect();
        assert_eq!(
            added,
            [
                (10_250, "Moss", "hi", "", "subscriber/12,premium/1"),
                (60_000, "Ann", "üb Kappa Kappa", "25:3-7,9-13", "premium/1"),
                (105_000, "Seam", "just after it", "", "premium/1")
            ],
            "the stretch's messages that weren't saved, those before the live chat was joined, and nothing later"
        );
        assert!(log.lock().unwrap().iter().all(|r| !r.contains("after")), "no cursor asked for");

        // a VOD that is gone adds nothing, and isn't an error
        backfill_chat(&s, &crate::job("chat", 2)).await.unwrap();
        assert!(!dir.join("gone.chat.jsonl").exists());

        // a stretch from the stream's end is asked for no further than the VOD's 300 s, wherever it begins
        for (id, from, users) in [(3, 307, vec![]), (4, 290, vec!["Tail", "Over"])] {
            let video = dir.join(format!("tail{id}.mp4"));
            seed(
                &s,
                &format!(
                    "INSERT INTO history(id, login, started_at, status, file, vod_id) VALUES ({id}, 'chan', {start}, 'done', '{}', 'v1');
                     INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at, from_vod) VALUES ({id}, 1, 'v1', {}, {}, 1);",
                    video.display(),
                    start + from,
                    start + 315,
                ),
            );
            backfill_chat(&s, &crate::job("chat", id)).await.unwrap();
            let lines = crate::chat::lines(&video.with_extension("chat.jsonl"));
            assert_eq!(lines.iter().map(|l| &*l.user).collect::<Vec<_>>(), users);
        }
    }
}
