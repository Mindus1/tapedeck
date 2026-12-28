//! An extension's program as `program capture`: one process for each part of a recording, its video on stdout as yt-dlp's.
//! What it needs comes in over stdin, which stays open: closed, it ends the capture.

use super::{Program, process::Seen};
use crate::{St, logs::Logged, recorder};
use serde_json::json;
use std::{path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin},
    sync::{mpsc, watch},
};

/// How long a capture or a chat may take to end once it is told to.
pub(super) const GOODBYE: Duration = Duration::from_secs(5);

/// What a running capture is told.
pub enum Control {
    /// The address it asked for, or that there is none to be had.
    Renewed(Option<String>),
    Close,
}

/// A running capture.
pub(super) struct Running {
    tell: mpsc::UnboundedSender<Control>,
    /// Whether it was told to end.
    told: watch::Sender<bool>,
    /// It asks for one address at a time.
    renewing: bool,
}

/// Starts the capture of `key`'s stream, piped into the segmenter that fills `part_dir`.
pub fn spawn(
    s: &St,
    program: &Arc<Program>,
    key: &str,
    quality: &str,
    stream_id: &str,
    part_dir: &Path,
) -> std::io::Result<(Child, Child)> {
    std::fs::create_dir_all(part_dir)?;
    std::fs::create_dir_all(&program.data)?;
    let job = json!({
        "channel": key.strip_prefix(&program.manifest.key_prefix).unwrap_or(key),
        "quality": quality,
        "stream": stream_id,
        "capture": program.live(key).map(|(_, back)| back.capture).unwrap_or_default(),
        "settings": super::settings(s, program.manifest),
        "data": program.data.to_string_lossy(),
    });
    let mut capture = super::process::command(&program.path, &program.data, "capture").logged().spawn()?;
    let stdout: Stdio = capture.stdout.take().unwrap().try_into()?;
    let segmenter = recorder::spawn_dying_segmenter(part_dir, stdout)?;
    let (tell, told) = mpsc::unbounded_channel();
    tokio::spawn(control(capture.stdin.take().unwrap(), job.to_string(), told));
    let running = Running { tell, told: watch::Sender::new(false), renewing: false };
    s.extensions.captures.lock().unwrap().insert(key.to_string(), running);
    Ok((capture, segmenter))
}

/// Writes what the capture is told, until it is closed.
async fn control(mut stdin: ChildStdin, job: String, mut told: mpsc::UnboundedReceiver<Control>) {
    let mut line = job;
    loop {
        if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
        match told.recv().await {
            Some(Control::Renewed(capture)) => line = json!({ "capture": capture }).to_string(),
            Some(Control::Close) | None => return,
        }
    }
}

/// Whether the capture of `key` that has just started is told to end.
pub fn told_to_end(s: &St, key: &str) -> Option<watch::Receiver<bool>> {
    Some(s.extensions.captures.lock().unwrap().get(key)?.told.subscribe())
}

/// Ready once a capture that was told to end has had its time for it.
pub async fn overdue(told: &mut watch::Receiver<bool>) {
    if told.wait_for(|told| *told).await.is_err() {
        // nobody can tell it any more
        std::future::pending::<()>().await;
    }
    tokio::time::sleep(GOODBYE).await;
}

/// Tells the capture of `key`, if one runs, to end: its stdin closes, and `recorder::run` sees that it does.
pub(super) fn close(s: &St, key: &str) {
    if let Some(running) = s.extensions.captures.lock().unwrap().remove(key) {
        let _ = running.tell.send(Control::Close);
        let _ = running.told.send(true);
    }
}

/// Ends a capture that is stopped: in its own time first, so its last seconds are whole.
pub async fn end(s: &St, key: &str, capture: &mut Child) {
    close(s, key);
    let _ = tokio::time::timeout(GOODBYE, capture.wait()).await;
}

/// Whether a line of a capture's log asks for a new address instead, which is then on its way.
pub fn asks_to_renew(s: &St, key: &str, line: &str) -> bool {
    let asks = line.starts_with('{') && serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| v["renew"] == true);
    let first = |running: &mut Running| (!std::mem::replace(&mut running.renewing, true)).then(|| running.tell.clone());
    let asked = if asks { s.extensions.captures.lock().unwrap().get_mut(key).and_then(first) } else { None };
    if let Some(asked) = asked {
        let (s, key) = (s.clone(), key.to_string());
        tokio::spawn(async move {
            // the one that is installed now, which an update may have changed
            let seen = match s.extensions.of_key(&key) {
                Some(program) => program.renew(&s, &key).await,
                None => None,
            };
            renewed(&s, &key, &asked, seen);
        });
    }
    asks
}

/// Tells the capture that `asked` for a new address what came of it, if it still runs: the channel's next one may run by
/// now, and would take an address it didn't ask for as the answer to its own request.
fn renewed(s: &St, key: &str, asked: &mpsc::UnboundedSender<Control>, seen: Option<Seen>) {
    let mut captures = s.extensions.captures.lock().unwrap();
    let Some(running) = captures.get_mut(key).filter(|running| running.tell.same_channel(asked)) else { return };
    running.renewing = false;
    let address = match seen {
        Some(Seen::Missing) => {
            drop(captures);
            return close(s, key);
        }
        Some(Seen::Live(_, back)) => Some(back.capture),
        _ => None,
    };
    let _ = running.tell.send(Control::Renewed(address));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        one, seed,
        services::extension::{process::Back, tests::scripted},
        until,
    };
    use std::time::Instant;

    #[tokio::test]
    async fn an_address_reaches_only_the_capture_that_asked_for_it() {
        let s = crate::test_state();
        let live = |capture: &str| Some(Seen::Live(Default::default(), Back { capture: capture.into(), ..Default::default() }));
        let begin = || {
            let (tell, told) = mpsc::unbounded_channel();
            let running = Running { tell: tell.clone(), told: watch::Sender::new(false), renewing: true };
            s.extensions.captures.lock().unwrap().insert("demo:a".into(), running);
            (tell, told)
        };
        let (first, _told) = begin();
        // it ended while its answer was on the way, and the channel's next capture has asked for an address of its own
        let (second, mut told) = begin();
        renewed(&s, "demo:a", &first, live("old"));
        assert!(told.try_recv().is_err());
        renewed(&s, "demo:a", &first, Some(Seen::Missing));
        assert!(told.try_recv().is_err());
        renewed(&s, "demo:a", &second, live("new"));
        assert!(matches!(told.try_recv(), Ok(Control::Renewed(Some(address))) if address == "new"));
        assert!(!s.extensions.captures.lock().unwrap()["demo:a"].renewing);
        renewed(&s, "demo:a", &second, Some(Seen::Missing));
        assert!(matches!(told.try_recv(), Ok(Control::Close)));
    }

    /// A channel of `id` that is live, whose capture runs `code`; its recording's part folder.
    async fn recording(s: &crate::St, id: &str, code: &str) -> std::sync::Arc<super::Program> {
        let serve = "if sys.argv[1] == 'serve':\n    for line in lines:\n        for asked in line.get('check', []):\n\
                     \x20           say(id=line['id'], channel=asked['channel'], state='live', stream=dict(id='1', capture='first'))\n\
                     \x20       if 'check' in line: say(id=line['id'], done=True)\n\
                     \x20       if 'renew' in line: say(id=line['id'], channel=line['renew'], state='live', stream=dict(id='1', capture='second'))\n\
                     \x20   sys.exit()\n";
        let program = scripted(s, id, &format!("{serve}{code}"));
        seed(s, &format!("INSERT INTO schedules(login, kind, quality) VALUES ('{id}:a', 'always', 'best')"));
        crate::recorder::tick(s, None).await.unwrap();
        until(|| !s.recordings.lock().unwrap().is_empty()).await;
        program
    }

    fn stop(s: &crate::St) {
        let kill = s.recordings.lock().unwrap().values_mut().next().unwrap().kill.take();
        kill.unwrap().send(()).unwrap();
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn a_stream_that_cant_be_opened_restarts_without_a_word() {
        let (s, _) = crate::test_library("extension-blocked");
        recording(&s, "india2", "sys.exit('blocked')\n").await;
        let closed = || one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NULL") == 0;
        until(closed).await;
        crate::recorder::tick(&s, None).await.unwrap();
        until(closed).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts"), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity WHERE kind = 'recording_started'"), 1);
        // and what it says in the end is why, not that a drive is missing
        assert!(crate::finalize::claim_finalize(&s, 1));
        crate::finalize::finalize(&s, 1).await;
        let error = one::<String>(&s, "SELECT error FROM history");
        assert!(error.contains("blocked") && !error.contains(crate::finalize::NO_FOLDER), "{error}");
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn a_capture_that_doesnt_end_when_told_is_ended() {
        let (s, _) = crate::test_library("extension-stubborn");
        let program = recording(&s, "yankee", "open('started', 'w').close()\ntime.sleep(120)\n").await;
        until(|| program.data.join("started").exists()).await;
        let told = Instant::now();
        stop(&s);
        until(|| s.recordings.lock().unwrap().is_empty()).await;
        let took = told.elapsed();
        assert!((super::GOODBYE..Duration::from_secs(20)).contains(&took), "{took:?}");
        assert!(s.extensions.captures.lock().unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn a_capture_gets_its_job_a_new_address_and_time_to_end() {
        let (s, _) = crate::test_library("extension-renews");
        let code = "job = next(lines)\nprint('{\"renew\": true}', file=sys.stderr, flush=True)\nrenewed = next(lines)\n\
                    json.dump([job['channel'], job['quality'], job['stream'], job['capture'], renewed['capture']], open('job', 'w'))\n\
                    os.rename('job', 'told')\nfor line in lines: pass\nopen('ended', 'w').close()\n";
        let program = recording(&s, "zebra", code).await;
        until(|| program.data.join("told").exists()).await;
        let told = std::fs::read_to_string(program.data.join("told")).unwrap();
        assert_eq!(told, r#"["a", "best", "1", "first", "second"]"#);
        let asked = Instant::now();
        stop(&s);
        until(|| s.recordings.lock().unwrap().is_empty()).await;
        assert!(program.data.join("ended").exists() && asked.elapsed() < super::GOODBYE, "it ended by itself");
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NULL"), 0);
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn a_capture_that_goes_on_through_a_break_is_ended() {
        let (s, _) = crate::test_library("extension-deaf");
        // live once, held from then on; the capture reads nothing, and says so many times that it wants a new address
        let code = "if sys.argv[1] == 'serve':\n    n = 0\n    for line in lines:\n        for asked in line.get('check', []):\n\
                    \x20           n += 1\n            state = dict(state='live', stream=dict(id='1')) if n == 1 else dict(state='held', reason='private')\n\
                    \x20           say(id=line['id'], channel=asked['channel'], **state)\n\
                    \x20       if 'check' in line: say(id=line['id'], done=True)\n\
                    \x20       if 'renew' in line:\n            open('renewals', 'a').write('x')\n            time.sleep(1)\n\
                    \x20           say(id=line['id'], channel=line['renew'], state='unknown')\n    sys.exit()\n\
                    sys.stderr.buffer.write(b'\\xff\\n' + b'{\"renew\": true}\\n' * 1000)\nsys.stderr.flush()\ntime.sleep(120)\n";
        let program = scripted(&s, "bravo2", code);
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('bravo2:a', 'always', 'best')");
        crate::recorder::tick(&s, None).await.unwrap();
        until(|| !s.recordings.lock().unwrap().is_empty()).await;
        until(|| program.data.join("renewals").exists()).await;
        tokio::time::sleep(Duration::from_secs(7)).await; // asked again once the answer to that is 5 s old
        crate::recorder::tick(&s, None).await.unwrap();
        let told = Instant::now();
        until(|| s.recordings.lock().unwrap().is_empty()).await;
        assert!(told.elapsed() < Duration::from_secs(12), "{:?}", told.elapsed());
        assert_eq!(std::fs::read(program.data.join("renewals")).unwrap().len(), 1, "one address at a time");
    }
}
