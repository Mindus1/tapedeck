//! The chats of saved recordings in a database of their own (`CONFIG_DIR/chat.db`), to search what was written. It is
//! made from the recordings' `.chat.jsonl` files and holds nothing else: deleted, it is built again at the next start.
//! It has its own connection, so neither indexing nor a search ever holds the lock recording waits on.

use crate::{St, chat::ChatLine};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{collections::HashSet, path::Path};

// `messages.id` is `key(history id, line)`, so a recording's messages are one range of rowids: no index of their own,
// and a search can go on to the next recording without reading the rest of this one's matches. Diacritics count, as
// they do in a recording's own search (`matches`).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY, t INTEGER NOT NULL, user TEXT NOT NULL, text TEXT NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    user, text, content='messages', content_rowid='id', tokenize='unicode61 remove_diacritics 0');
CREATE TRIGGER IF NOT EXISTS message_added AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, user, text) VALUES (new.id, new.user, new.text);
END;
CREATE TRIGGER IF NOT EXISTS message_removed AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, user, text) VALUES ('delete', old.id, old.user, old.text);
END;
-- what of each recording is indexed: its chat file's size and time then, so a file that changed is read again
CREATE TABLE IF NOT EXISTS recordings(history_id INTEGER PRIMARY KEY, size INTEGER NOT NULL, mtime INTEGER NOT NULL, messages INTEGER NOT NULL);
";

/// The lines of one recording a key has room for.
// ponytail: a chat's lines past 16.7 million aren't indexed; a wider key if a stream ever writes that many
const LINES: i64 = 1 << 24;

/// The key's upper bits count recordings down from here, so the one added last has the smallest keys: FTS5 reads its
/// matches fastest in rising key order, and a search wants the newest first.
const TOP: i64 = (1 << 39) - 1;

fn key(history_id: i64, line: i64) -> i64 {
    (TOP - history_id) << 24 | line
}

fn recording_of(key: i64) -> i64 {
    TOP - (key >> 24)
}

/// The first and last key a recording's messages can have.
fn keys(history_id: i64) -> (i64, i64) {
    (key(history_id, 0), key(history_id, LINES - 1))
}

/// The index's file and the ones SQLite keeps beside it (`-wal`, `-shm`).
fn with_end(file: &Path, end: &str) -> std::path::PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Deletes the index's files.
fn delete(file: &Path) {
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(with_end(file, end));
    }
}

/// Opens the index in `file` (`None`: in memory). One that can't be opened or read is deleted and started again.
pub fn open(file: Option<&Path>) -> Connection {
    let ready = |file: Option<&Path>| {
        let db = file.map_or_else(Connection::open_in_memory, Connection::open)?;
        // rebuilt from the chat files if a crash loses its last writes: speed counts for more than their safety
        db.execute_batch(&format!("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; {SCHEMA}"))?;
        Ok::<_, rusqlite::Error>(db)
    };
    ready(file).unwrap_or_else(|e| {
        warn!("chat index: {e}; starting it again");
        file.inspect(|f| delete(f));
        ready(file).or_else(|_| ready(None)).expect("cannot create the chat index")
    })
}

/// Whether chats are indexed for search (Settings › Library and storage).
pub fn enabled(s: &St) -> bool {
    s.setting("chat_search").as_deref() != Some("false")
}

/// `text` in lowercase, as FTS5 folds it: the sigma that ends a Greek word is the same letter as any other.
fn folded(text: &str) -> String {
    text.to_lowercase().replace('ς', "σ")
}

/// The words of a search or a message: its runs of letters and digits, `folded`. FTS5 splits text the same way.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(folded).collect()
}

/// Whether a searched word also finds the words that go on from it (`mess` finds `messmer`): from three letters. A
/// shorter one has to be the whole word, since few letters start too many words to look through.
fn open_ended(word: &str) -> bool {
    word.chars().count() >= 3
}

/// An FTS5 query for the messages that have every one of `words`.
fn query(words: &[String]) -> String {
    let terms: Vec<String> = words.iter().map(|w| if open_ended(w) { format!("\"{w}\"*") } else { format!("\"{w}\"") }).collect();
    terms.join(" ")
}

/// A message's text with the words a search found (as `query` finds them) wrapped in `[[` `]]`. A long message starts
/// shortly before the first of them.
fn snippet(text: &str, words: &[String]) -> String {
    let found = |word: &str| {
        let word = folded(word);
        words.iter().any(|w| if open_ended(w) { word.starts_with(w.as_str()) } else { word == *w })
    };
    let mut marked = String::new();
    let mut first = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let word = c.is_alphanumeric();
        let (run, after) = rest.split_at(rest.find(|c: char| c.is_alphanumeric() != word).unwrap_or(rest.len()));
        if word && found(run) {
            first.get_or_insert(marked.len());
            marked += &format!("[[{run}]]");
        } else {
            marked += run;
        }
        rest = after;
    }
    // the row that shows it has room for a line: what was found has to be within it
    let before = &marked[..first.unwrap_or(0)];
    match before.char_indices().rev().nth(24) {
        Some((cut, _)) if before.chars().count() > 40 => {
            let space = before[cut..].char_indices().find(|(_, c)| c.is_whitespace());
            let cut = space.map_or(cut, |(at, space)| cut + at + space.len_utf8());
            format!("…{}", &marked[cut..])
        }
        _ => marked,
    }
}

/// Whether a message has every one of `words` (from `words`), anywhere in its text or its author's name. Wider than the
/// index's match, so what a search across the Library found is found again in its recording.
pub fn matches(line: &ChatLine, words: &[String]) -> bool {
    let (text, user) = (folded(&line.text), folded(&line.user));
    words.iter().all(|w| text.contains(w) || user.contains(w))
}

/// Puts a saved recording's chat into the index as its file is now. One whose file is as it was indexed is left alone,
/// and so is one whose video isn't there either: its drive isn't mounted. One that has no chat file (any more) loses its
/// messages.
pub fn index_one(s: &St, id: i64) -> rusqlite::Result<()> {
    // one at a time: two writing the same recording's keys would collide, and `clear` waits for the one in flight
    let _one = s.chat_indexing.lock().unwrap();
    if !enabled(s) {
        return Ok(());
    }
    let saved: Option<(Option<String>, bool)> =
        s.db.lock()
            .unwrap()
            .query_row("SELECT file, deleted_at IS NOT NULL FROM history WHERE id = ?1 AND status = 'done'", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
    let file = match saved {
        // in the trash its files are elsewhere: what is indexed stays for when it comes back
        Some((_, true)) => return Ok(()),
        Some((Some(file), false)) => file,
        _ => return remove(s, id),
    };
    let chat = crate::chat::chat_file(Path::new(&file));
    let stamp = std::fs::metadata(&chat).ok().map_or((0, 0), |m| {
        let changed = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        (m.len() as i64, changed.map_or(0, |d| d.as_secs() as i64))
    });
    let indexed = s
        .chat_db
        .lock()
        .unwrap()
        .query_row("SELECT size, mtime FROM recordings WHERE history_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if indexed == Some(stamp) || indexed.is_some() && !chat.exists() && !Path::new(&file).exists() {
        return Ok(());
    }
    let mut lines = crate::chat::lines(&chat);
    lines.truncate(LINES as usize);
    remove(s, id)?;
    // a few thousand at a time, so a search doesn't wait for a whole chat
    for (chunk, first) in lines.chunks(5000).zip((0..).step_by(5000)) {
        let mut db = s.chat_db.lock().unwrap();
        let tx = db.transaction()?;
        {
            let mut insert = tx.prepare_cached("INSERT INTO messages(id, t, user, text) VALUES (?1, ?2, ?3, ?4)")?;
            for (line, n) in chunk.iter().zip(first..) {
                insert.execute(params![key(id, n), line.t, line.user, line.text])?;
            }
        }
        tx.commit()?;
        drop(db);
        // a mutex isn't fair: without a pause this takes it again at once, and a search waits for the whole chat after all
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    s.chat_db.lock().unwrap().execute(
        "INSERT INTO recordings(history_id, size, mtime, messages) VALUES (?1, ?2, ?3, ?4)",
        params![id, stamp.0, stamp.1, lines.len() as i64],
    )?;
    // deleted meanwhile: its messages were taken out before the last of them were in, and its id is the next recording's
    let there = "SELECT EXISTS(SELECT 1 FROM history WHERE id = ?1 AND status = 'done')";
    if !s.db.lock().unwrap().query_row(there, [id], |r| r.get(0))? {
        return remove(s, id);
    }
    debug!("chat index: {} messages of recording {id}", lines.len());
    Ok(())
}

/// Takes a recording's messages out of the index.
pub fn remove(s: &St, id: i64) -> rusqlite::Result<()> {
    let db = s.chat_db.lock().unwrap();
    let (first, last) = keys(id);
    db.execute("DELETE FROM messages WHERE id BETWEEN ?1 AND ?2", [first, last])?;
    db.execute("DELETE FROM recordings WHERE history_id = ?1", [id])?;
    Ok(())
}

/// Indexes every saved recording whose chat isn't in the index as its file is now, the newest first, and takes out the
/// recordings that are gone. Reads files and writes for as long as that takes: call it on a blocking thread.
pub fn sweep(s: &St) {
    // every recording there is, and whether its chat is one to index
    let recordings = || -> rusqlite::Result<Vec<(i64, bool)>> {
        let db = s.db.lock().unwrap();
        db.prepare(&format!("SELECT id, {INDEXED} FROM history ORDER BY started_at DESC"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    };
    let Ok(all) = recordings() else { return };
    for (id, _) in all.iter().filter(|(_, indexed)| *indexed) {
        if !enabled(s) {
            return;
        }
        if let Err(e) = index_one(s, *id) {
            warn!("chat index: recording {id}: {e}");
        }
    }
    // asked again: a recording saved while the others were read in is not one that is gone
    let Ok(all) = recordings() else { return };
    let there: HashSet<i64> = all.into_iter().map(|(id, _)| id).collect();
    let known: rusqlite::Result<Vec<i64>> =
        (|| s.chat_db.lock().unwrap().prepare("SELECT history_id FROM recordings")?.query_map([], |r| r.get(0))?.collect())();
    for id in known.unwrap_or_default().into_iter().filter(|id| !there.contains(id)) {
        let _ = remove(s, id);
    }
}

/// Which `history` rows have a chat to index, an SQL condition: saved, and not in the trash, where its files are
/// elsewhere.
const INDEXED: &str = "(status = 'done' AND file IS NOT NULL AND deleted_at IS NULL)";

/// Indexes one recording's chat (`index_one`) without the caller waiting for it.
pub fn index_later(s: &St, id: i64) {
    let s = s.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = index_one(&s, id) {
            warn!("chat index: recording {id}: {e}");
        }
    });
}

/// Empties the index: its file is deleted and started again, which takes no longer for a large one, where deleting
/// its messages would hold up everything else that asks the index for minutes.
pub fn clear(s: &St) {
    // not while a chat is being read in, which would go on writing into the new index
    let _one = s.chat_indexing.lock().unwrap();
    let mut db = s.chat_db.lock().unwrap();
    let file = db.path().filter(|path| !path.is_empty()).map(std::path::PathBuf::from);
    // the one in memory takes its place first, which closes the file
    *db = open(None);
    if let Some(file) = file {
        delete(&file);
        *db = open(Some(&file));
    }
}

/// How far the index is: its messages and size on disk, and how many of the saved recordings are in it.
#[derive(Serialize, Debug, PartialEq)]
pub struct Status {
    pub messages: i64,
    pub bytes: u64,
    pub indexed: i64,
    pub total: i64,
}

pub fn status(s: &St) -> rusqlite::Result<Status> {
    let total = s.db.lock().unwrap().query_row(&format!("SELECT COUNT(*) FROM history WHERE {INDEXED}"), [], |r| r.get(0))?;
    let (indexed, messages) =
        s.chat_db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*), COALESCE(SUM(messages), 0) FROM recordings", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let file = s.config_dir.join(FILE);
    let bytes = ["", "-wal"].iter().filter_map(|end| std::fs::metadata(with_end(&file, end)).ok()).map(|m| m.len()).sum();
    Ok(Status { messages, bytes, indexed, total })
}

pub const FILE: &str = "chat.db";

/// A recording whose chat has what was searched for: its first such message, with the words found wrapped in `[[` `]]`,
/// and how many more it has (`MORE` at most).
#[derive(Debug, PartialEq)]
pub struct Found {
    pub history_id: i64,
    /// When the message was written, milliseconds since the epoch.
    pub t: i64,
    pub user: String,
    pub snippet: String,
    pub more: u32,
}

/// A search looks at this many recordings and says of each how many more messages it has, up to `MORE`.
const RECORDINGS: usize = 20;
const MORE: u32 = 99;
/// After this many matches in one recording it goes on to the next without reading the rest. Reading on is cheap (a
/// hundred thousand in 50 ms); starting again past them is cheaper only for a recording with far more, since a word
/// that may go on (`open_ended`) has FTS5 gather all its matches anew each time.
const SKIP: u32 = 20_000;
/// Measured on 5 million messages: a word a third of them have takes 50 to 80 ms, two such words 300 ms.
// ponytail: past this it stops starting again and answers with the recordings it has; an index of prefixes
// (fts5's `prefix=`) if a far larger Library makes common words slow
const BUDGET: std::time::Duration = std::time::Duration::from_secs(1);

/// The recordings whose chat has every word of `text`, from the one added last back, each with its first such message;
/// none of the `trashed` ones, which the index still has. The matches are read in key order, so the newest recording comes
/// first and reading stops once there are enough.
pub fn search(db: &Connection, text: &str, trashed: &HashSet<i64>) -> rusqlite::Result<Vec<Found>> {
    let words = words(text);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let query = query(&words);
    let mut matches = db.prepare_cached("SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1 AND rowid >= ?2 ORDER BY rowid")?;
    // each recording's first match and how many it has, as far as they were read
    let mut found: Vec<(i64, u32)> = Vec::new();
    let mut wanted = RECORDINGS;
    let mut from = 0;
    let started = std::time::Instant::now();
    'index: loop {
        let mut rows = matches.query(params![query, from])?;
        loop {
            let Some(row) = rows.next()? else { break 'index };
            let key: i64 = row.get(0)?;
            match found.last_mut() {
                Some((first, n)) if recording_of(*first) == recording_of(key) => {
                    *n += 1;
                    if *n >= SKIP {
                        if started.elapsed() > BUDGET {
                            break 'index;
                        }
                        from = keys(recording_of(key)).1 + 1;
                        break;
                    }
                }
                _ if wanted == 0 => break 'index,
                _ => {
                    found.push((key, 1));
                    wanted -= !trashed.contains(&recording_of(key)) as usize;
                }
            }
        }
    }
    let mut message = db.prepare_cached("SELECT t, user, text FROM messages WHERE id = ?1")?;
    found
        .into_iter()
        .filter(|(key, _)| !trashed.contains(&recording_of(*key)))
        .map(|(key, n)| {
            let (t, user, text): (i64, String, String) = message.query_row([key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(Found { history_id: recording_of(key), t, user, snippet: snippet(&text, &words), more: (n - 1).min(MORE) })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chat::tests::write_chat, one, seed, test_path, test_state};

    /// A saved recording `id` whose chat file has these `(seconds after 1000, author, text)`.
    fn recording(s: &St, id: i64, name: &str, chat: &[(i64, &str, &str)]) -> std::path::PathBuf {
        let video = test_path(&format!("chat-index-{name}.mp4"));
        std::fs::write(&video, "").unwrap();
        write_chat(&video, &chat.iter().map(|&(at, user, text)| ((1000 + at) * 1000, user, text)).collect::<Vec<_>>());
        crate::saved(s, id, "vexa", 1000, &video);
        video.with_extension("chat.jsonl")
    }

    fn find(s: &St, text: &str) -> Vec<(i64, String, String, u32)> {
        let found = search(&s.chat_db.lock().unwrap(), text, &HashSet::new()).unwrap();
        found.into_iter().map(|f| (f.history_id, f.user, f.snippet, f.more)).collect()
    }

    #[test]
    fn splits_what_is_typed_as_the_index_splits_messages() {
        assert_eq!(words("What a SAVE?! moss_beard"), ["what", "a", "save", "moss", "beard"]);
        // a short word has to be whole, a longer one may go on; nothing typed can be read as FTS5's own syntax
        assert_eq!(query(&words("gg messmer")), "\"gg\" \"messmer\"*");
        assert_eq!(query(&words("\"NEAR( col:x ^y\" OR")), "\"near\"* \"col\"* \"x\" \"y\" \"or\"");
        assert!(words(" ?! \0 ").is_empty());
        let line = ChatLine { user: "Moss_Beard".into(), text: "MESSMER is down".into(), ..Default::default() };
        assert!(matches(&line, &words("mess moss")) && matches(&line, &words("own")), "anywhere in the text or the name");
        assert!(!matches(&line, &words("messmer up")));
    }

    // SQLite takes the sigma a Greek word ends with for any other
    #[test]
    fn a_word_that_ends_in_a_sigma_is_found_by_either() {
        let s = test_state();
        let line = ChatLine { user: "nikos".into(), text: "ΚΑΛΟΣ, καλος".into(), ..Default::default() };
        recording(&s, 1, "sigma", &[(1, &line.user, &line.text)]);
        sweep(&s);
        for typed in ["καλος", "καλοσ", "ΚΑΛΟΣ"] {
            assert_eq!(find(&s, typed), [(1, "nikos".to_string(), "[[ΚΑΛΟΣ]], [[καλος]]".to_string(), 0)], "{typed}");
            assert!(matches(&line, &words(typed)), "{typed}");
        }
    }

    #[test]
    fn what_is_in_the_trash_takes_no_place_among_the_found() {
        let s = test_state();
        let trashed: HashSet<i64> = (2..=RECORDINGS as i64 + 5).collect();
        for id in std::iter::once(1).chain(trashed.iter().copied()) {
            recording(&s, id, &id.to_string(), &[(1, "ann", "lol")]);
        }
        sweep(&s);
        let found = search(&s.chat_db.lock().unwrap(), "lol", &trashed).unwrap();
        assert_eq!(found.iter().map(|f| f.history_id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn a_recording_deleted_while_it_is_indexed_leaves_nothing() {
        let s = test_state();
        recording(&s, 1, "deleted", &[(1, "ann", "lol")]);
        let index = s.chat_db.lock().unwrap();
        let indexing = std::thread::spawn({
            let s = s.clone();
            move || index_one(&s, 1).unwrap()
        });
        while s.chat_indexing.try_lock().is_ok() {
            std::thread::yield_now();
        }
        // it knows the recording by then, and waits for the index
        std::thread::sleep(std::time::Duration::from_millis(100));
        seed(&s, "DELETE FROM history WHERE id = 1");
        drop(index);
        indexing.join().unwrap();
        assert!(find(&s, "lol").is_empty());
        assert_eq!(status(&s).unwrap().indexed, 0);
    }

    #[test]
    fn finds_each_recordings_first_message_and_counts_the_rest() {
        let s = test_state();
        recording(
            &s,
            1,
            "one",
            &[(5, "moss", "hello"), (10, "moss", "Messmer is down"), (20, "vexa_fan", "messmer again"), (30, "ann", "gg")],
        );
        recording(&s, 2, "two", &[(7, "ann", "no way, Messmers flame")]);
        recording(&s, 3, "three", &[(1, "messy", "nothing here")]);
        for id in 1..=3 {
            index_one(&s, id).unwrap();
        }
        // the one added last first; an author's name counts too
        assert_eq!(
            find(&s, "messmer"),
            [
                (2, "ann".to_string(), "no way, [[Messmers]] flame".to_string(), 0),
                (1, "moss".to_string(), "[[Messmer]] is down".to_string(), 1)
            ]
        );
        assert_eq!(find(&s, "mess").iter().map(|f| f.0).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(find(&s, "again messmer").iter().map(|f| f.0).collect::<Vec<_>>(), [1], "every word, in any order");
        assert!(find(&s, "g").is_empty(), "a short word is no start of a longer one");
        assert_eq!(find(&s, "gg"), [(1, "ann".to_string(), "[[gg]]".to_string(), 0)]);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history"), 3);
        assert_eq!(status(&s).unwrap(), Status { messages: 6, bytes: 0, indexed: 3, total: 3 });
    }

    #[test]
    fn reads_a_changed_chat_again_and_forgets_what_is_gone() {
        let s = test_state();
        let chat = recording(&s, 1, "changed", &[(5, "moss", "first")]);
        recording(&s, 2, "kept", &[(5, "moss", "kept")]);
        let away = recording(&s, 3, "away", &[(5, "moss", "away")]);
        sweep(&s);
        assert_eq!(find(&s, "first").len(), 1);
        // YouTube's replay fills a chat in after the recording was saved
        std::fs::write(&chat, std::fs::read_to_string(&chat).unwrap().replace("first", "second") + "\n").unwrap();
        index_one(&s, 1).unwrap();
        assert_eq!((find(&s, "first").len(), find(&s, "second").len()), (0, 1));
        // a recording removed, one whose chat file is gone, and one whose drive isn't there
        seed(&s, "DELETE FROM history WHERE id = 2");
        std::fs::remove_file(&chat).unwrap();
        std::fs::remove_file(&away).unwrap();
        std::fs::remove_file(test_path("chat-index-away.mp4")).unwrap();
        sweep(&s);
        assert_eq!((find(&s, "kept").len(), find(&s, "second").len(), find(&s, "away").len()), (0, 0, 1));
        assert_eq!(status(&s).unwrap(), Status { messages: 1, bytes: 0, indexed: 2, total: 2 });
    }

    #[test]
    fn keeps_a_recording_in_the_trash_as_it_was_indexed() {
        let s = test_state();
        let chat = recording(&s, 1, "trashed", &[(5, "moss", "hello")]);
        sweep(&s);
        // the trash moves its files away
        seed(&s, "UPDATE history SET deleted_at = 99 WHERE id = 1");
        std::fs::remove_file(&chat).unwrap();
        sweep(&s);
        assert_eq!(find(&s, "hello").len(), 1, "there again as soon as it is restored");
        assert_eq!(status(&s).unwrap(), Status { messages: 1, bytes: 0, indexed: 1, total: 0 });
    }

    #[test]
    fn indexes_nothing_while_chat_search_is_off() {
        let s = test_state();
        recording(&s, 1, "off", &[(5, "moss", "hello")]);
        seed(&s, "INSERT INTO settings(key, value) VALUES ('chat_search', 'false')");
        sweep(&s);
        assert!(find(&s, "hello").is_empty());
        seed(&s, "DELETE FROM settings WHERE key = 'chat_search'");
        sweep(&s);
        clear(&s);
        assert!(find(&s, "hello").is_empty());
    }

    #[test]
    fn marks_the_words_found_and_starts_a_long_message_near_them() {
        let found = words("mess gg");
        assert_eq!(snippet("GG, Messmer's down. gg?", &found), "[[GG]], [[Messmer]]'s down. [[gg]]?");
        assert_eq!(snippet("eggs and a message", &found), "eggs and a [[message]]", "a word starts with it, or is it");
        assert_eq!(snippet("nothing of it", &found), "nothing of it", "found by its author's name");
        // cut after a space of any width, never inside a character
        let wide = format!("{}\u{3000}メスマー", "あ".repeat(45));
        assert_eq!(snippet(&wide, &words("メスマー")), "…[[メスマー]]");
        let long = format!("{}and then Messmer fell", "so ".repeat(30));
        assert_eq!(snippet(&long, &found), "…so so so so so and then [[Messmer]] fell");
    }

    #[test]
    fn a_recording_with_thousands_of_matches_does_not_hide_the_ones_before_it() {
        let s = test_state();
        let busy: Vec<(i64, String)> = (0..i64::from(SKIP) + 500).map(|n| (n, format!("lol {n}"))).collect();
        let busy: Vec<(i64, &str, &str)> = busy.iter().map(|(at, text)| (*at, "moss", text.as_str())).collect();
        recording(&s, 1, "older", &[(1, "ann", "lol")]);
        recording(&s, 2, "busy", &busy);
        recording(&s, 3, "newer", &[(1, "ann", "lol"), (2, "ann", "lol again")]);
        sweep(&s);
        assert_eq!(find(&s, "lol").iter().map(|f| (f.0, f.3)).collect::<Vec<_>>(), [(3, 1), (2, MORE), (1, 0)]);
    }

    #[test]
    fn a_recordings_keys_are_one_range_and_the_newest_recording_comes_first() {
        assert_eq!(recording_of(key(7, 3)), 7);
        assert_eq!(keys(7).1 - keys(7).0, LINES - 1);
        assert!(keys(8).1 < keys(7).0);
        assert!(keys(1).0 > 0 && key(i64::from(u32::MAX), 0) > 0);
    }
}
