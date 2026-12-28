//! An extension's program as `program chat`: one process for each channel whose chat a recording saves, which sends every
//! message as a line of JSON. Like a capture's, its stdin stays open, and closed, it ends the process.

use super::{
    Program,
    capture::GOODBYE,
    process::{clean, command, https, log, text},
};
use crate::{
    St,
    chat::{ChatLine, HELD, last_time, pause, save, sources},
    logs::{Logged, next_line},
    services::Platform,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::mpsc,
};

/// The longest line it may send, and how many in a minute: far more than the busiest chat has. A program caught in a loop
/// would fill the disk.
const LINE: u64 = 64 * 1024;
const FLOOD: u32 = if cfg!(test) { 1000 } else { 60_000 };
/// How often the chat of a stream is asked about whether it is still that stream.
const LOOK: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// A recording whose folder a channel's chat goes to.
struct Recorded {
    dir: PathBuf,
    started_at: i64,
}

/// Saves the chats of extensions' channels that are being recorded, or are the twin of one that is: a task for each.
pub async fn chat_loop(s: St) {
    // a task ends once its sender is gone
    let mut tasks: HashMap<(i64, String), mpsc::Sender<()>> = HashMap::new();
    loop {
        let wanted = wanted(&s);
        tasks.retain(|task, _| wanted.contains_key(task));
        for (task, recorded) in wanted {
            tasks.entry(task).or_insert_with_key(|(_, key)| {
                let (going_on, over) = mpsc::channel(1);
                tokio::spawn(follow(s.clone(), key.clone(), recorded, over));
                going_on
            });
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// The running recordings by their id, each with the channels of extensions whose chat it saves.
fn wanted(s: &St) -> HashMap<(i64, String), Recorded> {
    let running: Vec<(i64, String, PathBuf, i64)> =
        s.recordings.lock().unwrap().values().map(|r| (r.history_id, r.login.clone(), r.dir.clone(), r.started_at)).collect();
    let db = s.db.lock().unwrap();
    let mut wanted = HashMap::new();
    for (id, login, dir, started_at) in running {
        let channels = sources(&login, &crate::channels::rules(&db, &login));
        for key in channels.into_iter().filter(|key| matches!(Platform::of(key), Platform::Extension(manifest) if manifest.chat)) {
            wanted.insert((id, key), Recorded { dir: dir.clone(), started_at });
        }
    }
    wanted
}

/// Runs the program for the chat of `key` whenever the channel is live, until the recording is `over`.
async fn follow(s: St, key: String, recorded: Recorded, mut over: mpsc::Receiver<()>) {
    let mut failed = 0;
    loop {
        // the one that is installed now, which an update may have changed
        let program = s.extensions.of_key(&key);
        let live = match &program {
            // a twin may not be polled at all
            Some(program) => match program.look_up(&s, &key).await {
                Ok(_) => program.live(&key),
                Err(e) => {
                    debug!("[{key}] chat: {e}");
                    None
                }
            },
            None => None,
        };
        let wait = if let (Some(program), Some((stream, back))) = (&program, live) {
            let began = Instant::now();
            if let Err(e) = session(&s, program, &key, (&stream.id, &back.chat), &recorded, &mut over).await {
                warn!("[{key}] chat: {e}");
            }
            failed = if began.elapsed() >= HELD { 0 } else { failed + 1 };
            pause(failed)
        } else {
            Duration::from_secs(60)
        };
        let replaced = async {
            match &program {
                Some(program) => program.over().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = over.recv() => return,
            // what the old one did says nothing about the new one
            () = replaced => failed = 0,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// One run of the program for the chat of `key`, whose stream has this id and what the check wants back for its chat.
async fn session(
    s: &St,
    program: &Program,
    key: &str,
    (stream, chat): (&str, &str),
    recorded: &Recorded,
    over: &mut mpsc::Receiver<()>,
) -> Result<(), String> {
    let manifest = program.manifest;
    // what is saved already, or was written before the recording: many chats begin with their latest messages
    let since = last_time(&recorded.dir.join("chat.jsonl"), Some(&manifest.prefix)).unwrap_or(0).max(recorded.started_at * 1000);
    let job = json!({
        "channel": key.strip_prefix(&manifest.key_prefix).unwrap_or(key),
        "stream": stream,
        "chat": chat,
        "since": since as f64 / 1000.0,
        "settings": super::settings(s, manifest),
        "data": program.data.to_string_lossy(),
    });
    let _ = std::fs::create_dir_all(&program.data);
    let start = command(&program.path, &program.data, "chat").logged().spawn();
    let mut child = start.map_err(|e| format!("the extension's program can't start: {e}"))?;
    let pid = child.id();
    let (mut stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    tokio::spawn(log(s.clone(), manifest, child.stderr.take().unwrap()));

    let dirs = vec![recorded.dir.clone()];
    let messages = async {
        let (mut from, mut line, mut told) = (BufReader::new(stdout), Vec::new(), false);
        let (mut minute, mut lines) = (Instant::now(), 0);
        while let Ok(true) = next_line(&mut from, &mut line, LINE).await {
            if minute.elapsed() >= Duration::from_secs(60) {
                (minute, lines) = (Instant::now(), 0);
            }
            lines += 1;
            if lines > FLOOD {
                return Err(format!("the extension's program sent more than {FLOOD} lines in a minute"));
            }
            let message = serde_json::from_slice(&line).ok().and_then(|said| parse_message(&said, &manifest.prefix, now()));
            match message {
                Some(message) if message.t > since => save(s, Some(&dirs), key, &message),
                Some(_) => {}
                // once is enough: a chat has thousands of lines
                None if !line.is_empty() && !std::mem::replace(&mut told, true) => {
                    warn!("[{key}] chat: extension {} sent a line that isn't a message", manifest.name);
                }
                None => {}
            }
        }
        Ok(())
    };
    let told_to_end = async {
        let job = async {
            let _ = stdin.write_all(format!("{job}\n").as_bytes()).await;
            let _ = stdin.flush().await;
            std::future::pending::<()>().await
        };
        let another_stream = async {
            while program.live(key).is_none_or(|(now, _)| now.id == stream) {
                tokio::time::sleep(LOOK).await;
            }
        };
        tokio::select! {
            () = job => {}
            _ = over.recv() => {}
            () = another_stream => {}
            // the next version goes on with it
            () = program.over() => {}
        }
        drop(stdin);
        tokio::time::sleep(GOODBYE).await;
    };
    let flood = tokio::select! {
        read = messages => read,
        () = told_to_end => Ok(()),
    };
    // a flood has nobody reading it any more, so there is nothing to wait for
    let status = tokio::time::timeout(if flood.is_ok() { GOODBYE } else { Duration::ZERO }, child.wait()).await;
    crate::recorder::kill_group(pid).await;
    let _ = child.kill().await;
    flood?;
    match status {
        Ok(Ok(status)) if !status.success() => Err(format!("the extension's program stopped: {status}")),
        _ => Ok(()),
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// A message as a program sends it, for the chat with the mark `src`. One without a time was written `now`, and so was one
/// from the future, as a chat is as long as its last message says; clocks may differ by a little.
pub fn parse_message(said: &Value, src: &str, now: i64) -> Option<ChatLine> {
    let user = clean(&text(&said["user"]), 100);
    let words = clean(&text(&said["text"]), 2000);
    let amount = Some(clean(&text(&said["amount"]), 40)).filter(|amount| !amount.is_empty());
    let kind = said["kind"].as_str().filter(|kind| ["member", "gift"].contains(kind)).or(amount.as_ref().map(|_| "superchat"));
    if user.is_empty() || (words.is_empty() && kind.is_none()) {
        return None;
    }
    let hex = |color: &String| color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit());
    let badge = |name: &&str| (1..=30).contains(&name.len()) && name.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let badges = said["badges"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(badge).take(10);
    // a picture stands for a whole word
    let emoji = said["emoji"].as_object().into_iter().flatten().filter(|(name, _)| words.split_whitespace().any(|w| w.contains(*name)));
    Some(ChatLine {
        t: said["sent_at"].as_f64().map(|at| (at * 1000.0).round() as i64).filter(|at| *at < now + 60_000).unwrap_or(now),
        color: Some(text(&said["color"])).filter(hex).unwrap_or_default(),
        badges: badges.collect::<Vec<_>>().join(","),
        emoji: emoji.filter(|(name, _)| !name.is_empty()).filter_map(|(name, url)| Some((name.clone(), https(url)?))).collect(),
        src: Some(src.to_string()),
        kind: kind.map(str::to_string),
        user,
        text: words,
        amount,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        channels::Rules,
        chat::lines,
        services::extension::tests::{channels, demo, scripted},
        until,
    };

    const NOW: i64 = 1_793_548_900_000;

    #[test]
    fn reads_what_a_program_says_was_written() {
        let read = |said: Value| parse_message(&said, "demo", NOW);
        let full = read(json!({ "sent_at": 1793548812.345, "user": " Mia ", "text": "gg :wave:\n<3", "color": "#1E90ff",
            "badges": ["moderator", "a,b", 7, "member"], "new": true,
            "emoji": { ":wave:": "https://demo.example/wave.png", "<3": "http://demo.example/heart.png", ":other:": "https://demo.example/x.png" } }))
        .unwrap();
        let expected = ChatLine {
            t: 1_793_548_812_345,
            user: "Mia".into(),
            color: "#1E90ff".into(),
            text: "gg :wave: <3".into(),
            badges: "moderator,member".into(),
            src: Some("demo".into()),
            // only what is in the text, and only over https
            emoji: [(":wave:".to_string(), "https://demo.example/wave.png".to_string())].into(),
            ..Default::default()
        };
        assert_eq!(full, expected);
        // without a time, and with one in milliseconds, which is one far in the future: a chat that long would fill the memory
        for at in [json!(null), json!("soon"), json!(NOW), json!(1e300)] {
            assert_eq!(read(json!({ "sent_at": at, "user": "Mia", "text": "gg" })).unwrap().t, NOW, "{at}");
        }
        let ahead = json!({ "sent_at": NOW / 1000 + 5, "user": "Mia", "text": "gg" });
        assert_eq!(read(ahead).unwrap().t, NOW + 5000, "its clock is a little ahead");
        assert_eq!(read(json!({ "user": "Mia", "text": "gg", "color": "red" })).unwrap().color, "");
        let kind = |said: Value| read(said).map(|m| (m.kind.unwrap_or_default(), m.amount.unwrap_or_default()));
        assert_eq!(kind(json!({ "user": "Mia", "amount": "5 €" })), Some(("superchat".into(), "5 €".into())));
        assert_eq!(kind(json!({ "user": "Mia", "kind": "gift", "amount": 5 })), Some(("gift".into(), "5".into())));
        assert_eq!(kind(json!({ "user": "Mia", "text": "Hi", "kind": "member" })), Some(("member".into(), String::new())));
        assert_eq!(kind(json!({ "user": "Mia", "text": "Hi", "kind": "banner" })), Some(Default::default()));
        for nothing in [json!({ "user": "Mia" }), json!({ "text": "Hi" }), json!([]), json!(null), json!({ "user": {}, "text": [] })] {
            assert_eq!(read(nothing.clone()), None, "{nothing}");
        }
    }

    /// Its channels are live with the stream that the file `stream` names, 7 without one.
    const SERVE: &str = "if sys.argv[1] == 'serve':\n    for line in lines:\n\
        \x20       now = open('stream').read() if os.path.exists('stream') else '7'\n\
        \x20       for name in [asked['channel'] for asked in line.get('check', [])] + ([line['renew']] if 'renew' in line else []):\n\
        \x20           say(id=line['id'], channel=name, state='live', stream=dict(id=now, chat='room of ' + name))\n\
        \x20       if 'check' in line: say(id=line['id'], done=True)\n    sys.exit()\njob = next(lines)\n";

    #[tokio::test]
    #[ignore = "runs python"]
    async fn saves_the_chat_of_a_recorded_channel_and_of_a_twin() {
        let s = crate::test_state();
        let code = "with open(job['channel'] + ' part', 'w') as part: json.dump(job, part)\nos.rename(part.name, job['channel'])\n\
                    say(user='Bo', text='before it began', sent_at=job['since'] - 1)\nprint('nonsense')\n\
                    say(user='Mia', text='Hi', sent_at=job['since'] + 1)\n\
                    for line in lines: pass\nopen(job['channel'] + ' ended', 'w').close()\n";
        let program = scripted(&s, "juliet3", &format!("{SERVE}{code}"));
        let dirs = ["anna", "vexa", "off"].map(|name| crate::test_dir(&format!("extension-chat-{name}")));
        crate::set_rules(&s, "vexa", &Rules { twins: vec!["juliet3:bob".into()], ..Default::default() });
        crate::set_rules(&s, "juliet3:off", &Rules { chat: Some(false), ..Default::default() });
        for (id, login) in [(1, "juliet3:anna"), (2, "vexa"), (3, "juliet3:off")] {
            crate::capturing_into(&s, login, id, "7", id * 1000, dirs[id as usize - 1].clone());
        }
        let task = tokio::spawn(chat_loop(s.clone()));
        let saved = || dirs.each_ref().map(|dir| lines(&dir.join("chat.jsonl")).iter().map(|l| (l.user.clone(), l.t)).collect::<Vec<_>>());
        let mia = |t: i64| vec![("Mia".to_string(), t)];
        until(|| saved() == [mia(1_001_000), mia(2_001_000), vec![]]).await;
        let job: Value = serde_json::from_slice(&std::fs::read(program.data.join("anna")).unwrap()).unwrap();
        assert_eq!((&job["stream"], &job["chat"], &job["since"]), (&json!("7"), &json!("room of anna"), &json!(1000.0)));
        assert!(!program.data.join("off").exists(), "its rules say no");

        // each is told to end: with its stream, with its recording, and by an update
        let ended = |name: &str| program.data.join(format!("{name} ended"));
        std::fs::write(program.data.join("stream"), "8").unwrap();
        program.renew(&s, "juliet3:anna").await.unwrap();
        until(|| ended("anna").exists()).await;
        std::fs::remove_file(ended("anna")).unwrap();
        std::fs::remove_file(program.data.join("anna")).unwrap();
        until(|| program.data.join("anna").exists()).await;
        s.recordings.lock().unwrap().remove(&1);
        until(|| ended("anna").exists()).await;
        assert!(!ended("bob").exists());
        scripted(&s, "juliet3", SERVE);
        until(|| ended("bob").exists()).await;
        task.abort();
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_chat_that_starts_again_saves_nothing_twice() {
        let s = crate::test_state();
        // as many chats do, it begins with what was written last; and it ends with an error
        let code = "for at in (1, 2, job['since'] + 1): say(user='Mia', text='Hi', sent_at=at)\nsys.exit('kicked out')\n";
        let program = scripted(&s, "kilo3", &format!("{SERVE}{code}"));
        let dir = crate::test_dir("extension-chat-again");
        crate::capturing_into(&s, "kilo3:anna", 1, "7", 1, dir.clone());
        let recorded = Recorded { dir: dir.clone(), started_at: 1 };
        let (_going_on, mut over) = mpsc::channel(1);
        for times in [&[2000, 2000][..], &[2000, 2000, 3000]] {
            let ended = session(&s, &program, "kilo3:anna", ("7", ""), &recorded, &mut over).await;
            assert!(ended.unwrap_err().starts_with("the extension's program stopped: exit"));
            assert_eq!(lines(&dir.join("chat.jsonl")).iter().map(|l| l.t).collect::<Vec<_>>(), times);
        }
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_program_caught_in_a_loop_is_ended() {
        let s = crate::test_state();
        let program = scripted(&s, "oscar4", &format!("{SERVE}while True: say(user='Mia', text='Hi')\n"));
        let dir = crate::test_dir("extension-chat-flood");
        crate::capturing_into(&s, "oscar4:anna", 1, "7", 1, dir.clone());
        let (_going_on, mut over) = mpsc::channel(1);
        let recorded = Recorded { dir: dir.clone(), started_at: 1 };
        let ended = session(&s, &program, "oscar4:anna", ("7", ""), &recorded, &mut over).await;
        assert_eq!(ended.unwrap_err(), "the extension's program sent more than 1000 lines in a minute");
        assert_eq!(lines(&dir.join("chat.jsonl")).len(), 1000);
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn the_example_saves_a_chat() {
        let s = crate::test_state();
        let files = json!({ "anna": { "live": true, "id": "1", "video": "x" }, "anna.chat": "{\"user\": \"Bo\", \"text\": \"before\"}\n" });
        let (server, files) = channels(files).await;
        demo(&s, &server);
        let dir = crate::test_dir("extension-chat-example");
        crate::capturing_into(&s, "demo:anna", 1, "1", 1, dir.clone());
        let task = tokio::spawn(chat_loop(s.clone()));
        // one after the other, as nothing tells from when on it reads them
        let saved = || lines(&dir.join("chat.jsonl"));
        for n in 1..100 {
            let chat = files.lock().unwrap()["anna.chat"].as_str().unwrap().to_string();
            files.lock().unwrap()["anna.chat"] = json!(format!("{chat}{}\n", json!({ "user": "Mia", "text": n })));
            tokio::time::sleep(Duration::from_millis(200)).await;
            if saved().len() > 3 {
                break;
            }
        }
        let saved = saved();
        let numbers: Vec<i64> = saved.iter().map(|l| l.text.parse().unwrap()).collect();
        assert!(numbers.len() > 3 && numbers.windows(2).all(|two| two[1] == two[0] + 1), "{numbers:?}");
        assert!(saved.iter().all(|l| l.src.as_deref() == Some("demo") && l.t > NOW - 90 * 86_400_000), "{saved:?}");
        task.abort();
    }
}
