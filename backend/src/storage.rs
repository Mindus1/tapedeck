//! Storage that looks after itself: the trash, cleanup rules per channel, the archive folder and the
//! free-space trend. `maintenance_loop` does the daily part and queues the night's transcodes and checks.

use crate::{
    Platform, St, Step,
    jobs::{self, Job, JobError},
    now,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The storage settings' rows; exported with the other settings.
pub const SETTING_KEYS: &[&str] = &[
    "transcode_codec",
    "transcode_encoder",
    "transcode_args",
    "transcode_when",
    "transcode_hours",
    "transcode_same",
    "transcode_auto",
    "archive_path",
    "archive_after_days",
    "previews_path",
    "previews_hq",
    "root_folders",
    "chat_search",
];

/// Days a recording stays in the trash before it is deleted for good.
pub const TRASH_DAYS: i64 = 7;

/// A channel's cleanup rules; each is off while `None`. A channel's 0 is off too, whatever its service sets: `or`
/// keeps it, and `expired` takes it for none.
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Debug)]
pub struct Policy {
    pub keep_days: Option<i64>,
    pub keep_last: Option<i64>,
    pub max_gb: Option<f64>,
    /// Watched to (nearly) the end this many days ago.
    pub watched_days: Option<i64>,
}

impl Policy {
    /// This policy with the limits it leaves unset taken from `defaults`.
    pub fn or(self, defaults: &Policy) -> Policy {
        Policy {
            keep_days: self.keep_days.or(defaults.keep_days),
            keep_last: self.keep_last.or(defaults.keep_last),
            max_gb: self.max_gb.or(defaults.max_gb),
            watched_days: self.watched_days.or(defaults.watched_days),
        }
    }
}

/// A recording as cleanup sees it.
pub struct Candidate {
    pub id: i64,
    /// When it was recorded, or downloaded from its VOD.
    pub since: i64,
    pub bytes: i64,
    pub watched_at: Option<i64>,
}

/// The limit of a channel's rules that lets a recording go, named as in `Policy`.
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(tag = "why", content = "limit", rename_all = "snake_case")]
pub enum Reason {
    KeepDays(i64),
    WatchedDays(i64),
    KeepLast(i64),
    MaxGb(f64),
}

/// The recordings (newest first; one somebody wants kept is never passed in) that a channel's rules let go, and why. The
/// newest are kept first, and one the age or watched rule lets go doesn't count toward the number or size
/// limits. Once one is over a limit, every older one is too, even a smaller one that would still fit. The
/// newest stays when it alone is over the size limit: a limit below one stream's size would otherwise let
/// every recording go the night after it was saved.
pub fn expired(p: &Policy, recordings: &[Candidate], now: i64) -> Vec<(i64, Reason)> {
    // a limit of 0 is none: taken as a number, it would let go of everything
    let set = |limit: Option<i64>| limit.filter(|n| *n > 0);
    let (keep_last, max_gb) = (set(p.keep_last), p.max_gb.filter(|gb| *gb > 0.0));
    let older_than = |days: Option<i64>, at: Option<i64>| set(days).filter(|d| at.is_some_and(|at| now - at > d.saturating_mul(86400)));
    let (mut count, mut bytes) = (0, 0);
    let mut over_limit = None;
    let mut out = Vec::new();
    for r in recordings {
        let aged = older_than(p.keep_days, Some(r.since))
            .map(Reason::KeepDays)
            .or_else(|| older_than(p.watched_days, r.watched_at).map(Reason::WatchedDays));
        if aged.is_none() && over_limit.is_none() {
            let over_size = |gb: &f64| count > 0 && (bytes + r.bytes) as f64 > gb * 1e9;
            over_limit = keep_last.filter(|n| count >= *n).map(Reason::KeepLast).or(max_gb.filter(over_size).map(Reason::MaxGb));
        }
        if let Some(why) = aged.or(over_limit) {
            out.push((r.id, why));
        } else {
            count += 1;
            bytes += r.bytes;
        }
    }
    out
}

/// Days until the disk is full, from a least-squares line through daily `(unix time, free bytes)`
/// samples, oldest first. `None` with fewer than 3 samples or while free space isn't shrinking.
pub fn days_until_full(samples: &[(i64, i64)]) -> Option<f64> {
    if samples.len() < 3 {
        return None;
    }
    let n = samples.len() as f64;
    let day = |t: i64| t as f64 / 86400.0;
    let mean_day = samples.iter().map(|(t, _)| day(*t)).sum::<f64>() / n;
    let mean_free = samples.iter().map(|(_, f)| *f as f64).sum::<f64>() / n;
    let (cov, var) = samples.iter().fold((0.0, 0.0), |(c, v), (t, f)| {
        let dx = day(*t) - mean_day;
        (c + dx * (*f as f64 - mean_free), v + dx * dx)
    });
    let per_day = cov / var;
    let free = samples.last()?.1 as f64;
    (var > 0.0 && per_day < 0.0).then_some(free / -per_day)
}

/// Whether `name`, in the same folder, belongs to the recording `stem`: the video or its folder of parts,
/// and everything named after it (thumbnail, chat, subtitles, .nfo, previews, clips).
pub fn belongs(name: &str, stem: &str) -> bool {
    name == stem || name.starts_with(&format!("{stem}.")) || name.starts_with(&format!("{stem}_clip_"))
}

/// The files in `dir` that belong to the recording named `stem` (`belongs`).
pub(crate) fn files_of(dir: &Path, stem: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.filter_map(Result::ok).filter(|e| e.file_name().to_str().is_some_and(|n| belongs(n, stem))).map(|e| e.path()).collect()
}

/// The name a recording's files are named after: its video's without the extension, or its folder of parts'.
pub(crate) fn stem(file: &Path, folder: bool) -> String {
    let name = if folder { file.file_name() } else { file.file_stem() };
    name.unwrap_or_default().to_string_lossy().into_owned()
}

/// The files of the recording whose video, or folder of parts, is `file`, that one among them.
pub(crate) fn siblings(file: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(_)) = (file.parent(), file.file_name()) else { return Vec::new() };
    // Told by the name, not the disk, where the folder may be gone: a dot in a folder's name starts no extension, and
    // without what follows it the name would stand for every recording that begins the same.
    let video = file.extension().is_some_and(|ext| ext == "mp4" || ext == "ts");
    files_of(dir, &stem(file, !video))
}

/// A folder setting; empty means unset.
pub fn folder_setting(s: &St, key: &str) -> Option<PathBuf> {
    s.setting(key).filter(|p| !p.trim().is_empty()).map(PathBuf::from)
}

/// Which of `roots` `file` is in: the deepest when they nest, as a disk mounted inside another one's folder does.
pub fn root_of(file: &Path, roots: &[PathBuf]) -> Option<usize> {
    (0..roots.len()).filter(|&i| file.starts_with(&roots[i])).max_by_key(|&i| roots[i].components().count())
}

/// The root folders recordings go into: the download path, which an install always has, then the ones added to it
/// (`root_folders`, a JSON list). A service or a channel picks one with its rules (`Rules::root`).
pub fn roots(s: &St) -> Vec<PathBuf> {
    let download = folder_setting(s, "download_path").unwrap_or_else(|| "recordings".into());
    let more: Vec<PathBuf> = s.setting("root_folders").and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
    std::iter::once(download).chain(more).collect()
}

/// The root a recording goes into: the first of `wanted` (its channel's, then its service's) that is still one of
/// `roots`, else the first root.
pub fn root_for<'a>(roots: &[PathBuf], wanted: impl IntoIterator<Item = Option<&'a str>>) -> PathBuf {
    let listed = |wanted: &str| roots.iter().find(|root| *root == Path::new(wanted));
    wanted.into_iter().flatten().find_map(listed).unwrap_or(&roots[0]).clone()
}

/// The root a channel's recordings go into, by its rules and its service's.
pub fn root_of_channel(s: &St, login: &str) -> PathBuf {
    let (own, service) = {
        let db = s.db.lock().unwrap();
        (crate::channels::own_rules(&db, login).root, crate::channels::service_rules(&db, Platform::of(login)).root)
    };
    root_for(&roots(s), [own.as_deref(), service.as_deref()])
}

/// The root folders and the archive folder, as set.
pub struct Folders {
    pub roots: Vec<PathBuf>,
    pub archive: Option<PathBuf>,
}

impl Folders {
    pub fn read(s: &St) -> Self {
        Folders { roots: roots(s), archive: folder_setting(s, "archive_path") }
    }

    /// The roots, then the archive folder.
    fn all(&self) -> Vec<PathBuf> {
        self.roots.iter().chain(&self.archive).cloned().collect()
    }

    /// The saved recordings the tables have in one of these folders, the newest first.
    fn inside(&self, s: &St, folder: &Path) -> Vec<PathBuf> {
        let files: Vec<String> =
            s.db.lock()
                .unwrap()
                .prepare(
                    "SELECT file FROM history
                     WHERE file IS NOT NULL AND status IN ('done', 'failed') AND deleted_at IS NULL ORDER BY id DESC",
                )
                .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
                .unwrap_or_default();
        let all = self.all();
        files.into_iter().map(PathBuf::from).filter(|f| root_of(f, &all).is_some_and(|i| all[i] == folder)).collect()
    }

    /// Whether one of these folders is there to move recordings into. The mount point of a disk that isn't mounted is a
    /// folder too, and what went into it would be on the disk below, out of sight once the right one is back. So its
    /// recordings tell: one that is there is enough in the archive folder, while a root goes on being recorded into, onto the
    /// disk below then, and needs half of a few from all over it. Reads the disk.
    // ponytail: a disk that is away before anything went onto it isn't noticed; a marker file in each folder would tell
    pub fn there(&self, s: &St, folder: &Path) -> bool {
        const ASKED: usize = 20;
        if !folder.is_dir() {
            return false;
        }
        if self.archive.as_deref() == Some(folder) {
            return !self.away(s, folder);
        }
        let inside = self.inside(s, folder);
        let asked: Vec<&PathBuf> = inside.iter().step_by(inside.len().div_ceil(ASKED).max(1)).collect();
        asked.iter().filter(|file| file.exists()).count() * 2 >= asked.len()
    }

    /// Whether none of the recordings in one of these folders is there, as when its disk is away. Reads the disk.
    pub fn away(&self, s: &St, folder: &Path) -> bool {
        let inside = self.inside(s, folder);
        !inside.is_empty() && !inside.iter().any(|file| file.exists())
    }

    /// Whether `file` is in the archive folder, and not in a root inside it; None while none is set.
    pub fn archived(&self, file: Option<&Path>) -> Option<bool> {
        self.archive.as_ref()?;
        Some(file.is_some_and(|f| root_of(f, &self.all()) == Some(self.roots.len())))
    }
}

/// A saved recording that isn't in the trash: its channel, the channel's name and its file.
pub fn saved(db: &Connection, id: i64) -> rusqlite::Result<Option<(String, String, Option<String>)>> {
    db.query_row(
        "SELECT login, COALESCE(display_name, login), file FROM history WHERE id = ?1 AND status = 'done' AND deleted_at IS NULL",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
}

/// `<root>/.trash/<id>`, where root is the root or the archive folder the file is in (else its own folder), so
/// moving there is a rename on the same disk whatever the folder template.
fn trash_dir(s: &St, file: &Path, id: i64) -> PathBuf {
    let roots = Folders::read(s).all();
    let root = root_of(file, &roots).map(|i| roots[i].as_path());
    root.or(file.parent()).unwrap_or(Path::new("/")).join(".trash").join(id.to_string())
}

/// A disk recordings are kept on: the first folder on it (its free-space samples are kept by that one), and every
/// root and the archive folder that are on it.
pub struct Place {
    pub kind: &'static str,
    pub path: PathBuf,
    pub folders: Vec<PathBuf>,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

/// One per disk: the download path's, then those of the other roots and of the archive folder that are on yet
/// another one, however many folders share a disk.
pub fn places(s: &St) -> Vec<Place> {
    let Folders { roots, archive } = Folders::read(s);
    let mut places: Vec<Place> = Vec::new();
    let folders = roots.into_iter().map(|root| ("download", root)).chain(archive.map(|a| ("archive", a)));
    for (kind, folder) in folders {
        // the download path's disk always shows; a folder that isn't there (yet) has no disk to show
        if !places.is_empty() && !folder.is_dir() {
            continue;
        }
        match places.iter_mut().find(|p| same_disk(&p.path, &folder)) {
            Some(place) => place.folders.push(folder),
            None => {
                let stats = fs4::statvfs(&folder).ok();
                let (free, total) = (stats.as_ref().map(|st| st.available_space()), stats.as_ref().map(|st| st.total_space()));
                places.push(Place { kind, path: folder.clone(), folders: vec![folder], free, total });
            }
        }
    }
    places
}

/// The same device, which bind mounts and subfolders share, and as large: Unraid's user shares are all on its one
/// "shfs" device, each as large as the disks it spans.
// ponytail: two shares on different disks of exactly the same size read as one disk; the mount table would tell them apart
#[cfg(unix)]
pub(crate) fn same_disk(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let total = |folder: &Path| fs4::statvfs(folder).ok().map(|st| st.total_space());
    matches!((a.metadata(), b.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev()) && total(a) == total(b)
}

/// The same drive or share; Rust has no stable volume id here, and free space differs between two reads while
/// a recording writes.
#[cfg(not(unix))]
pub(crate) fn same_disk(a: &Path, b: &Path) -> bool {
    let drive = |p: &Path| std::path::absolute(p).ok()?.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
    drive(a) == drive(b)
}

/// Where a trashed recording's files are: the `.trash/<id>` in one of the folders above its file. Looked for, not
/// worked out again: the roots may have changed since it went there, and 0.1.5 put it two folders up.
fn trashed(file: &Path, id: i64) -> Option<PathBuf> {
    file.ancestors().skip(1).map(|above| above.join(".trash").join(id.to_string())).find(|dir| dir.is_dir())
}

/// `files` paired with their place in the folder `to`, under the same names.
fn into_folder(files: &[PathBuf], to: &Path) -> Vec<(PathBuf, PathBuf)> {
    files.iter().map(|f| (f.clone(), to.join(f.file_name().unwrap_or_default()))).collect()
}

/// Moves each of a recording's files to the path paired with it, all in one folder. On one disk that is a rename; on
/// another every file is copied first, telling `copied` how far it is, and true says the originals are still there: the
/// caller removes them once the recording points to the copies.
pub(crate) fn move_files(files: &[(PathBuf, PathBuf)], copied: impl FnMut(u64, u64)) -> std::io::Result<bool> {
    for (i, (from, to)) in files.iter().enumerate() {
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        match std::fs::rename(from, to) {
            Ok(()) => {}
            Err(_) if i == 0 => {
                copy_files(files, copied)?;
                return Ok(true);
            }
            // one that won't go (open elsewhere, on Windows) takes the others back
            Err(e) => {
                files[..i].iter().for_each(|(from, to)| drop(std::fs::rename(to, from)));
                return Err(e);
            }
        }
    }
    Ok(false)
}

/// Why a file isn't written, or a recording not copied.
pub const NO_ROOM: &str = "There is too little room on the disk";

/// Fails where writing `bytes` to `file`, whose folder may not be there yet, would end the captures on its disk
/// (`capture::no_room_for`): asked before anything of it is written.
pub(crate) fn room_for(file: &Path, bytes: u64) -> std::io::Result<()> {
    let dir = file.ancestors().skip(1).find(|dir| dir.is_dir());
    if dir.is_some_and(|dir| crate::capture::no_room_for(dir, bytes)) {
        return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, NO_ROOM));
    }
    Ok(())
}

/// Copies each file to the path paired with it, telling `copied` the bytes on the disk so far and in all. If one fails,
/// the copies made go again, so the recording stays as it was.
pub(crate) fn copy_files(files: &[(PathBuf, PathBuf)], mut copied: impl FnMut(u64, u64)) -> std::io::Result<()> {
    let size = |f: &PathBuf| if f.is_dir() { crate::capture::folder_size(f) } else { f.metadata().map(|m| m.len()).unwrap_or(0) };
    let total: u64 = files.iter().map(|(from, _)| size(from)).sum();
    // by a run that was stopped: written over, so their room counts, and gone with the others if this one fails
    let mut made: Vec<PathBuf> = files.iter().map(|(_, copy)| copy.clone()).filter(|copy| copy.exists()).collect();
    let there: u64 = made.iter().map(size).sum();
    let mut done = 0;
    let room = files.first().map_or(Ok(()), |(_, copy)| room_for(copy, total.saturating_sub(there)));
    let result = room.and_then(|()| {
        files.iter().try_for_each(|(from, copy)| {
            if let Some(dir) = copy.parent() {
                std::fs::create_dir_all(dir)?;
            }
            made.push(copy.clone());
            copy_tree(from, copy, &mut |n| {
                done += n;
                copied(done, total);
            })
        })
    });
    if result.is_err() {
        made.iter().for_each(|c| drop(remove_tree(c)));
    }
    result
}

/// How much of a copy may wait in memory for the disk: little enough for a slow one to take in a second or so.
const SYNC_EVERY: u64 = 32 << 20;

fn copy_tree(from: &Path, to: &Path, copied: &mut impl FnMut(u64)) -> std::io::Result<()> {
    use std::io::{Read, Write};
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        return std::fs::read_dir(from)?.try_for_each(|e| {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()), copied)
        });
    }
    let (mut src, mut dst) = (std::fs::File::open(from)?, std::fs::File::create(to)?);
    let mut buf = vec![0; 8 << 20];
    let mut unsynced = 0;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            // on the disk before the originals go
            dst.sync_all()?;
            copied(unsynced);
            return Ok(());
        }
        dst.write_all(&buf[..n])?;
        unsynced += n as u64;
        // Written out as it goes: gigabytes left in memory would all go to the disk ahead of the database's next commit,
        // which holds up every request until they are there.
        if unsynced >= SYNC_EVERY {
            dst.sync_data()?;
            copied(unsynced);
            unsynced = 0;
        }
    }
}

pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}

/// A rename, or copy and delete when `to` is on another disk.
fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            move_path(&entry.path(), &to.join(entry.file_name()))?;
        }
        std::fs::remove_dir(from)
    } else {
        move_by_copy(from, to)
    }
}

/// Moves a file to another disk. It gets its name there only once it is whole and on the disk: a copy cut short, by a full
/// disk or a stopped server, would be in the way of the next try, and stand for the file once the original is gone. It
/// doesn't ask for room (`room_for`): a move taken back (`move_back`) mustn't be refused by the disk the file just left.
fn move_by_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let part = crate::naming::beside(to, "part");
    copy_tree(from, &part, &mut |_| {}).and_then(|()| std::fs::rename(&part, to)).inspect_err(|_| drop(std::fs::remove_file(&part)))?;
    std::fs::remove_file(from)
}

/// Takes a move back as far as it got. What is still at its old place never moved: whatever has its new name is
/// something else, and must not go over it.
fn move_back(from: &Path, to: &Path) {
    if from.is_dir() && to.is_dir() {
        let entries = std::fs::read_dir(to).into_iter().flatten().filter_map(Result::ok);
        entries.for_each(|e| move_back(&from.join(e.file_name()), &e.path()));
        let _ = std::fs::remove_dir(to);
    } else if from.symlink_metadata().is_err() {
        let _ = move_path(to, from);
    }
}

/// Moves each path to the one paired with it. When one won't go, it and those before it go back, so a recording's files
/// are never left in two places; the error comes with the path that didn't.
fn move_all(moves: &[(PathBuf, PathBuf)]) -> Result<(), (PathBuf, std::io::Error)> {
    for (i, (from, to)) in moves.iter().enumerate() {
        if let Err(e) = move_path(from, to) {
            moves[..=i].iter().for_each(|(from, to)| move_back(from, to));
            return Err((from.clone(), e));
        }
    }
    Ok(())
}

pub(crate) fn file_of(s: &St, id: i64) -> rusqlite::Result<Option<PathBuf>> {
    let file: Option<String> = s.db.lock().unwrap().query_row("SELECT file FROM history WHERE id = ?1", [id], |r| r.get(0))?;
    Ok(file.map(PathBuf::from))
}

/// Moves a recording's files to the trash, once its jobs are gone; `restore` brings them back until the trash is
/// emptied (without queuing anything again: the nightly run does as usual).
pub async fn trash(s: &St, id: i64) -> Result<(), String> {
    // a second request while its files move (a double click) leaves them to the first; a restore or purge holds it too
    let Some(_held) = hold(s, id) else {
        let trashed = s.db.lock().unwrap().query_row("SELECT deleted_at IS NOT NULL FROM history WHERE id = ?1", [id], |r| r.get(0));
        return if trashed.unwrap_or(true) { Ok(()) } else { Err(BUSY.into()) };
    };
    without_jobs(s, id, move_to_trash).await
}

/// Removes a recording's rows and leaves its files where they are, once its jobs are gone as for the trash: one that ran
/// on would rewrite a file that was to stay as it is, and save its result to the recording SQLite gives the id next.
pub async fn remove(s: &St, id: i64) -> Result<(), String> {
    let Some(_held) = hold(s, id) else { return Err(BUSY.into()) };
    without_jobs(s, id, forget).await
}

/// Stops a recording's jobs and has it `leave`: into the trash, or out of the tables.
async fn without_jobs(s: &St, id: i64, leave: fn(&St, i64) -> Result<(), String>) -> Result<(), String> {
    // marked first, so no job is queued or started for it while its files move
    {
        let db = s.db.lock().unwrap();
        if let Some(why) = busy(&db, id).map_err(|e| e.to_string())? {
            return Err(why.into());
        }
        // no job, so nothing would stop it: it would lose its video halfway, or be listed under an id the next recording gets
        if s.progress.lock().unwrap().get(&id).is_some_and(|p| p.step == Step::Clipping) {
            return Err(CLIPPING.into());
        }
        db.execute("UPDATE history SET deleted_at = ?2 WHERE id = ?1", params![id, now()]).map_err(|e| e.to_string())?;
    }
    crate::jobs::cancel(s, id).await;
    // a past stream still downloading: no job goes on with it, and one in progress couldn't be deleted once restored
    let cancelled = "UPDATE history SET status = 'failed', error = 'The download was cancelled' WHERE id = ?1 AND status = 'processing'";
    let _ = s.db.lock().unwrap().execute(cancelled, [id]);
    // its files may have to be copied to another disk: off the runtime's threads
    let moving = tokio::task::spawn_blocking({
        let s = s.clone();
        move || leave(&s, id)
    });
    let left = moving.await.unwrap_or_else(|e| Err(e.to_string()));
    if left.is_err() {
        let _ = s.db.lock().unwrap().execute("UPDATE history SET deleted_at = NULL WHERE id = ?1", [id]);
    }
    left
}

/// Whether the recording's files still have to follow a cut (`cut::finish`).
pub fn cut_pending(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(concat!("SELECT ", cut_pending!("?1")), [id], |r| r.get(0))
}

/// Why none of a recording's files may go or come right now, if so: they are on their way to the archive folder or to the
/// current folders, which no one may stop halfway or take a file from, or don't match the tables after a cut. Ask it with
/// the lock held that the change is made under: a move begins by claiming its job.
pub fn busy(db: &Connection, id: i64) -> rusqlite::Result<Option<&'static str>> {
    if cut_pending(db, id)? || crate::relayout::running(db, id)? {
        return Ok(Some(BUSY));
    }
    let archiving = "SELECT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?1 AND kind = 'archive' AND state = 'running')";
    Ok(db.query_row(archiving, [id], |r| r.get::<_, bool>(0))?.then_some(MOVING))
}

/// Why a recording can't be trashed or restored right now: another of the two, or its deletion, is underway, or a cut or a
/// move to the current folders is swapping its files.
pub const BUSY: &str = "The recording's files are being moved or deleted right now";

pub const CLIPPING: &str = "A clip is being cut from the recording";

/// Why `restore` leaves a recording in the trash: its files would go over those of a recording that took the name since.
pub const IN_THE_WAY: &str = "Another recording has this one's name now, and restoring would overwrite it";

/// A recording whose files are being moved into or out of the trash, or deleted: no other of the three may start on it
/// meanwhile. Released when dropped.
struct Held<'a>(&'a St, i64);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.trashing.lock().unwrap().remove(&self.1);
    }
}

/// Claims the recording, unless another move or deletion has it.
fn hold(s: &St, id: i64) -> Option<Held<'_>> {
    // `then`, not `then_some`: a guard made for a failed claim would release the holder's
    s.trashing.lock().unwrap().insert(id).then(|| Held(s, id))
}

fn move_to_trash(s: &St, id: i64) -> Result<(), String> {
    if let Some(file) = file_of(s, id).map_err(|e| e.to_string())? {
        let dir = trash_dir(s, &file, id);
        move_all(&into_folder(&siblings(&file), &dir)).map_err(|(path, e)| {
            // empty again, unless something else was in it
            let _ = std::fs::remove_dir(&dir);
            format!("Cannot move {} to the trash: {e}", path.display())
        })?;
    }
    Ok(())
}

pub fn restore(s: &St, id: i64) -> Result<(), String> {
    // held while its files come back, so emptying the trash leaves it alone
    let Some(_held) = hold(s, id) else { return Err(BUSY.into()) };
    if let Some(file) = file_of(s, id).map_err(|e| e.to_string())?
        && let Some(dir) = trashed(&file, id)
    {
        let folder = file.parent().unwrap_or(Path::new("/"));
        let files: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().filter_map(Result::ok).map(|e| e.path()).collect();
        let back = into_folder(&files, folder);
        if back.iter().any(|(_, to)| to.symlink_metadata().is_ok()) {
            return Err(IN_THE_WAY.into());
        }
        move_all(&back).map_err(|(from, e)| format!("Cannot restore {}: {e}", from.display()))?;
        let _ = std::fs::remove_dir(&dir);
    }
    s.db.lock().unwrap().execute("UPDATE history SET deleted_at = NULL WHERE id = ?1", [id]).map_err(|e| e.to_string())?;
    Ok(())
}

/// Removes a recording's rows; its files stay where they are. A job that runs for it isn't stopped: `remove` does that
/// first. `BUSY` while a cut still has to swap them: the job would go with the rows.
pub fn forget(s: &St, id: i64) -> Result<(), String> {
    remove_rows(s, id).map_err(|e| e.to_string())?.then_some(()).ok_or(BUSY.into())
}

fn remove_rows(s: &St, id: i64) -> rusqlite::Result<bool> {
    let previews = {
        let db = s.db.lock().unwrap();
        if cut_pending(&db, id)? {
            return Ok(false);
        }
        crate::library::previews_root(&db)
    };
    // Previews in their own folder go with the row; next to the video they stay with its files. Without the lock, since a
    // share takes its time, and before the row, whose id the next recording may get.
    if let Some(root) = previews {
        let _ = std::fs::remove_dir_all(root.join(id.to_string()));
    }
    {
        let db = s.db.lock().unwrap();
        // all or none: SQLite may give the id to the next recording, which would find whatever a delete left behind as
        // its own (a play link that opens it, another one's parts)
        let tx = db.unchecked_transaction()?;
        tx.execute("UPDATE activity SET history_id = NULL WHERE history_id = ?1", [id])?;
        tx.execute("DELETE FROM history WHERE id = ?1", [id])?;
        for table in [
            "play_links",
            "share_items",
            "stream_events",
            "recording_parts",
            "gaps",
            "transcript_segments",
            "jobs",
            "clips",
            "watch_progress",
            "stars",
            "bookmarks",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE history_id = ?1"), [id])?;
        }
        tx.commit()?;
    }
    // SQLite may give the id to the next recording, which mustn't find this one's categories or chat under it, nor a
    // fetch skipped or a join stopped for this one
    s.categories.lock().unwrap().remove(&id);
    s.skip_fetch.lock().unwrap().remove(&id);
    s.stop_join.lock().unwrap().remove(&id);
    crate::chat_index::remove(s, id)?;
    Ok(true)
}

/// Deletes a trashed recording for good. One that is gone or no longer in the trash is left alone.
pub fn purge(s: &St, id: i64) -> Result<(), String> {
    // its files are still on their way (or coming back): what isn't moved yet would stay behind without a recording
    let Some(_held) = hold(s, id) else { return Ok(()) };
    let trashed_file: Option<Option<String>> =
        s.db.lock()
            .unwrap()
            .query_row("SELECT file FROM history WHERE id = ?1 AND deleted_at IS NOT NULL", [id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
    let Some(file) = trashed_file else { return Ok(()) };
    if let Some(file) = file.map(PathBuf::from) {
        while let Some(dir) = trashed(&file, id) {
            // a folder that stays keeps its recording in the trash, to be tried again; the path only goes to the log,
            // since viewers see the error but not the server's folders
            if let Err(e) = std::fs::remove_dir_all(&dir)
                && dir.exists()
            {
                warn!("trash: can't delete {}: {e}", dir.display());
                return Err(e.to_string());
            }
        }
    }
    forget(s, id)
}

/// How far emptying the trash is; it stays readable once done, so the UI can say how it went.
#[derive(Serialize, Clone, Default)]
pub struct Emptying {
    pub running: bool,
    /// Counts the runs, so the UI can tell an answer about an earlier one from one about this one.
    pub run: u64,
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    /// Why the first one that failed couldn't be deleted.
    pub error: Option<String>,
}

/// How far removing a channel is. It goes from `St::removing` once done, unless a recording couldn't be moved: then it
/// stays (not `running`) until the channel is removed again, so the UI can say why recordings are left.
#[derive(Serialize, Clone, Default)]
pub struct Removing {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    /// Why the first one that failed couldn't be moved.
    pub error: Option<String>,
}

/// Why a channel's recording couldn't go to the trash, without the server's folders.
pub const FAILED_MOVE: &str = "A recording's files couldn't be moved to the trash";

/// How long a recording still being recorded or saved is waited for before it is looked at again.
const RECHECK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 5000 });

/// Moves the recordings `login` has now to the trash, one after another, counting them in `s.removing`. One still being
/// recorded or saved, moving to another folder, with files to swap or with a clip being cut from it is trashed once that
/// is done, with a split's second half; a VOD download that waits or runs goes at once (`trash` stops it). One that fails is tried once.
pub async fn remove_channel(s: &St, login: &str) {
    struct Ended<'a>(&'a St, &'a str);
    impl Drop for Ended<'_> {
        // also when it panics: the channel could never be removed again otherwise
        fn drop(&mut self) {
            {
                let mut removing = self.0.removing.lock().unwrap();
                match removing.get_mut(self.1) {
                    Some(r) if r.failed > 0 => r.running = false,
                    _ => drop(removing.remove(self.1)),
                }
            }
            self.0.changed("history");
            self.0.changed("schedules");
        }
    }
    let _ended = Ended(s, login);
    let mut tried = HashSet::new();
    let mut told = Instant::now();
    // A recording made after this began (the channel scheduled again) isn't this removal's, unless one that is was split
    // since. Splits done earlier don't count: SQLite may have given their second's id to a new recording.
    let began = now();
    let last: i64 =
        s.db.lock().unwrap().query_row("SELECT COALESCE(MAX(id), 0) FROM history WHERE login = ?1", [login], |r| r.get(0)).unwrap_or(0);
    loop {
        let left: Vec<(i64, bool)> = s
            .db
            .lock()
            .unwrap()
            .prepare(
                concat!(
                    "SELECT id, (status IN ('recording', 'processing')
                                 AND NOT EXISTS(SELECT 1 FROM jobs WHERE history_id = history.id AND kind = 'vod' AND state IN ('queued', 'running')))
                             OR EXISTS(SELECT 1 FROM jobs WHERE history_id = history.id AND kind IN ('archive', 'relayout') AND state = 'running')
                             OR ",
                    cut_pending!("history.id"),
                    " FROM history WHERE login = ?1 AND deleted_at IS NULL
                      AND (id <= ?2 OR id IN (SELECT c.arg ->> '$.swap.second' FROM jobs c
                                              WHERE c.history_id <= ?2 AND (c.state != 'done' OR c.updated_at >= ?3)))
                      ORDER BY id"
                ),
            )
            .and_then(|mut st| st.query_map(params![login, last, began], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        let left: Vec<_> = left.into_iter().filter(|(id, _)| !tried.contains(id)).collect();
        if left.is_empty() {
            break;
        }
        if let Some(r) = s.removing.lock().unwrap().get_mut(login) {
            r.total = r.done + r.failed + left.len();
        }
        let mut waiting = left.iter().any(|(_, busy)| *busy);
        for &(id, _) in left.iter().filter(|(_, busy)| !busy) {
            let moved = trash(s, id).await;
            // a clip being cut, or busy since the list was read: waited for like the others
            if moved.as_ref().is_err_and(|why| [BUSY, MOVING, CLIPPING].contains(&why.as_str())) {
                waiting = true;
                continue;
            }
            tried.insert(id);
            if let Some(r) = s.removing.lock().unwrap().get_mut(login) {
                match moved {
                    Ok(()) => r.done += 1,
                    Err(why) => {
                        // the path only goes to the log: viewers see the error, not the server's folders
                        warn!("removing {login}: recording {id}: {why}");
                        r.failed += 1;
                        r.error.get_or_insert(FAILED_MOVE.into());
                    }
                }
            }
            tell(s, &mut told);
        }
        // without any to wait for the list is read again at once: a split may have ended while the others moved
        if waiting {
            s.changed("history");
            tokio::time::sleep(RECHECK).await;
        }
    }
}

/// Says the recordings changed, at most every half second: the UI reloads 200 ms after the last change it hears of, so a
/// faster stream would hold it off.
fn tell(s: &St, told: &mut Instant) {
    if told.elapsed() >= Duration::from_millis(500) {
        s.changed("history");
        *told = Instant::now();
    }
}

/// Deletes these trashed recordings for good, one after another (blocking), counting them in `s.emptying`.
pub fn empty(s: &St, ids: &[i64]) {
    struct Ended<'a>(&'a St);
    impl Drop for Ended<'_> {
        // also when a purge panics: nothing else would let the trash be emptied again
        fn drop(&mut self) {
            self.0.emptying.lock().unwrap().running = false;
            self.0.changed("history");
        }
    }
    let _ended = Ended(s);
    let mut told = Instant::now();
    for &id in ids {
        let purged = purge(s, id);
        {
            let mut e = s.emptying.lock().unwrap();
            e.done += 1;
            if let Err(why) = purged {
                e.failed += 1;
                e.error.get_or_insert(why);
            }
        }
        tell(s, &mut told);
    }
}

/// A channel's recordings that cleanup may let go, newest first: finished, not `kept!`, not in the trash, and not a
/// video YouTube removed. A Twitch or Kick VOD that ran out doesn't keep its recording: they all do.
pub fn candidates(db: &Connection, login: &str) -> rusqlite::Result<Vec<Candidate>> {
    db.prepare(
        // a past stream downloaded from its VOD is as old as its download: it was just asked for. Watched by an admin
        // (the admin password's key or an admin user), who sets the rules: a viewer's watching mustn't let go of what
        // no admin has seen
        concat!(
            "SELECT id, COALESCE(downloaded_at, started_at) AS since, COALESCE(bytes, 0),
                (SELECT MAX(w.updated_at) FROM watch_progress w WHERE w.history_id = history.id
                    AND w.viewer IN (SELECT 'admin' UNION ALL SELECT id FROM users WHERE role = 'admin') AND ",
            watched!(),
            ")
         FROM history
         WHERE login = ?1 AND status IN ('done', 'failed') AND file IS NOT NULL AND deleted_at IS NULL
           AND NOT ",
            kept!(),
            " AND (source_gone_at IS NULL OR login NOT LIKE 'yt:%')
         ORDER BY since DESC"
        ),
    )?
    .query_map([login], |r| Ok(Candidate { id: r.get(0)?, since: r.get(1)?, bytes: r.get(2)?, watched_at: r.get(3)? }))?
    .collect()
}

/// The cleanup rules a channel is under: its own, then its service's defaults.
pub fn policy(db: &Connection, login: &str) -> rusqlite::Result<Policy> {
    Ok(own_policy(db, login)?.or(&service_policy(db, Platform::of(login))))
}

pub fn service_policy(db: &Connection, platform: Platform) -> Policy {
    crate::channels::service_row(db, platform, "retention")
}

pub fn own_policy(db: &Connection, login: &str) -> rusqlite::Result<Policy> {
    Ok(db
        .query_row("SELECT keep_days, keep_last, max_gb, watched_days FROM retention WHERE login = ?1", [login], |r| {
            Ok(Policy { keep_days: r.get(0)?, keep_last: r.get(1)?, max_gb: r.get(2)?, watched_days: r.get(3)? })
        })
        .optional()?
        .unwrap_or_default())
}

pub async fn maintenance_loop(s: St) {
    loop {
        let today = crate::local(now()).date().to_string();
        if s.setting("maintained_on").as_deref() != Some(today.as_str()) {
            let _ = s.set_setting("maintained_on", &today);
            daily(&s).await;
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

async fn daily(s: &St) {
    sample_free_space(s);
    let trash = s.clone();
    let _ = tokio::task::spawn_blocking(move || empty_trash(&trash)).await;
    crate::finalize::remove_saved_parts(s).await;
    crate::youtube::check_sources(s).await;
    check_vods(s).await;
    clean_up(s).await;
    archive(s);
    queue_checks(s);
    note_resolutions(s).await;
    let index = s.clone();
    let _ = tokio::task::spawn_blocking(move || crate::chat_index::sweep(&index)).await;
    s.changed("history");
    crate::services::extension::store::check_updates(s).await;
}

/// Notes that a recording's original (its YouTube video, its Twitch or Kick VOD) was looked for, and whether it is
/// `gone`: since now, or since it was first missed. `None`: the request failed, which says nothing, so the mark stays
/// as it was.
pub fn note_source(s: &St, id: i64, gone: Option<bool>) {
    let _ = s.db.lock().unwrap().execute(
        "UPDATE history SET source_checked_at = ?2,
            source_gone_at = CASE WHEN ?3 IS NULL THEN source_gone_at WHEN ?3 THEN COALESCE(source_gone_at, ?2) END
         WHERE id = ?1",
        params![id, now(), gone],
    );
}

/// Looks again at the VODs of saved Twitch and Kick recordings, least recently checked first, and marks those whose
/// VOD is gone. Quietly, unlike a video removed from YouTube: a VOD running out is what happens to all. Marked ones
/// are looked at again too, so a mark from an answer that was wrong doesn't stay.
async fn check_vods(s: &St) {
    // ponytail: 100 a day (Helix takes that many ids at once); a big library gets round to each one every few days
    let rows: Vec<(i64, String, String)> =
        s.db.lock()
            .unwrap()
            .prepare(
                "SELECT id, login, vod_id FROM history
                 WHERE status = 'done' AND deleted_at IS NULL AND vod_id IS NOT NULL
                 ORDER BY COALESCE(source_checked_at, 0) LIMIT 100",
            )
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default();
    let of = |platform| rows.iter().filter(move |(_, login, _)| Platform::of(login) == platform);
    // A recording whose request failed still counts as looked at: the next days begin with others, and a service
    // that keeps failing doesn't use up the hundred.
    let ids: Vec<String> = of(Platform::Twitch).map(|(_, _, vod)| vod.clone()).collect();
    if !ids.is_empty() {
        let missing = crate::twitch::missing_videos(s, &ids).await.ok();
        for (id, _, vod) in of(Platform::Twitch) {
            note_source(s, *id, missing.as_ref().map(|missing| missing.contains(vod)));
        }
    }
    for (id, _, vod) in of(Platform::Kick) {
        note_source(s, *id, crate::kick::video_gone(s, vod).await.ok());
    }
}

/// Saved videos from before resolutions were noted.
async fn note_resolutions(s: &St) {
    let videos: Vec<(i64, String)> = s
        .db
        .lock()
        .unwrap()
        .prepare("SELECT id, file FROM history WHERE status = 'done' AND deleted_at IS NULL AND file LIKE '%.mp4' AND resolution IS NULL")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default();
    for (id, file) in videos {
        let _ = crate::transcode::note_resolution(s, id, Path::new(&file)).await;
    }
}

fn sample_free_space(s: &St) {
    let places = places(s);
    let db = s.db.lock().unwrap();
    let day = crate::local(now()).date().to_string();
    for p in places {
        let Some(free) = p.free else { continue };
        let _ = db.execute(
            "INSERT OR REPLACE INTO storage_samples(disk, day, at, free) VALUES (?1, ?2, ?3, ?4)",
            params![p.path.to_string_lossy(), day, now(), free as i64],
        );
    }
    let _ = db.execute("DELETE FROM storage_samples WHERE at < ?1", [now() - 60 * 86400]);
}

/// The free-space samples of the last 30 days of the disk `folder` is on, oldest first. They are kept by the
/// folder, so another download path or archive folder starts a trend of its own.
pub fn recent_samples(db: &Connection, folder: &Path) -> rusqlite::Result<Vec<(i64, i64)>> {
    db.prepare("SELECT at, free FROM storage_samples WHERE disk = ?1 AND at >= ?2 ORDER BY at")?
        .query_map(params![folder.to_string_lossy(), now() - 30 * 86400], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

fn empty_trash(s: &St) {
    let trashed: Vec<(i64, Option<String>)> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT id, file FROM history WHERE deleted_at < ?1")
            .and_then(|mut st| st.query_map([now() - TRASH_DAYS * 86400], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
    for (id, file) in trashed {
        // Without a `.trash` above its file, the disk its files went to the trash on isn't there: forgotten now, they would
        // take up space on it for good, with nothing to say whose they are. Emptying the trash by hand still removes it.
        let away = file.is_some_and(|file| !Path::new(&file).ancestors().skip(1).any(|above| above.join(".trash").is_dir()));
        if !away {
            let _ = purge(s, id);
        }
    }
}

/// What a channel's rules let go at `at`.
fn let_go(db: &Connection, login: &str, at: i64) -> rusqlite::Result<Vec<(i64, Reason)>> {
    Ok(expired(&policy(db, login)?, &candidates(db, login)?, at))
}

/// Whether cleanup can move a recording. One whose file isn't there frees no space, and its disk may only be away: nothing
/// would move, and once the trash forgot the recording, its files would stay on that disk unknown. Reads the disk.
pub fn there(s: &St, id: i64) -> bool {
    file_of(s, id).is_ok_and(|file| file.is_some_and(|file| file.exists()))
}

/// Whether someone wants a recording `kept!`.
fn kept(s: &St, id: i64) -> bool {
    let kept = concat!("SELECT ", kept!(), " FROM history WHERE id = ?1");
    s.db.lock().unwrap().query_row(kept, [id], |r| r.get(0)).unwrap_or(true)
}

/// When the day began, or the one in `days` begins. Cleanup counts ages up to here, whenever in the day it runs: it takes
/// what the day before showed for the night, and nothing that only got old enough since.
pub fn start_of_day(days: i64) -> i64 {
    let now = crate::local(now());
    now.checked_add(jiff::Span::new().days(days)).and_then(|day| day.start_of_day()).unwrap_or(now).timestamp().as_second()
}

/// What tonight's cleanup lets go of a channel's recordings, as the rules and stars are now. It moves those whose file is
/// `there`, which this doesn't look at: a disk that hangs would hold up whoever asks.
pub fn tonight(db: &Connection, login: &str) -> rusqlite::Result<Vec<(i64, Reason)>> {
    let_go(db, login, start_of_day(1))
}

/// The channels with recordings outside the trash.
pub fn recorded_channels(db: &Connection) -> rusqlite::Result<Vec<String>> {
    db.prepare("SELECT DISTINCT login FROM history WHERE deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect()
}

async fn clean_up(s: &St) {
    let channels: Vec<(String, String)> =
        s.db.lock()
            .unwrap()
            .prepare(
                "SELECT r.login, COALESCE((SELECT display_name FROM history WHERE login = r.login ORDER BY id DESC LIMIT 1), r.login)
             FROM (SELECT DISTINCT login FROM history WHERE deleted_at IS NULL) r",
            )
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
    for (login, name) in channels {
        let Ok(gone) = let_go(&s.db.lock().unwrap(), &login, start_of_day(0)) else { continue };
        let mut moved = 0;
        for (id, _) in gone {
            // the ones before it took their time to move, and someone may have starred or shared it since
            moved += (there(s, id) && !kept(s, id) && trash(s, id).await.is_ok()) as usize;
        }
        if moved > 0 {
            s.activity("cleanup", &login, None, format!("{name}: cleanup moved {} to the trash", recordings(moved)));
        }
    }
}

/// "1 recording", "3 recordings", as the activity texts say it (format.ts reads them back to translate them).
pub(crate) fn recordings(n: usize) -> String {
    format!("{n} recording{}", if n == 1 { "" } else { "s" })
}

pub const MOVING: &str = "The recording is moving to the archive folder";

/// Queues the move of finished recordings older than `archive_after_days` to the archive folder; each one is a
/// job of its own (`archive_one`).
fn archive(s: &St) {
    let folders = Folders::read(s);
    let days = s.setting("archive_after_days").and_then(|d| d.parse::<i64>().ok()).filter(|d| *d > 0);
    let (Some(root), Some(days)) = (&folders.archive, days) else { return };
    let there = folders.there(s, root);
    if there {
        // as Retry does, for each that failed only because it wasn't
        let again = "UPDATE jobs SET state = 'queued', attempts = 0, not_before = 0, error = NULL
                     WHERE kind = 'archive' AND state = 'failed' AND error = ?1";
        let _ = s.db.lock().unwrap().execute(again, [ARCHIVE_AWAY]);
    }
    let rows: Vec<(i64, String, String, String)> =
        s.db.lock()
            .unwrap()
            // one whose move failed waits for Retry under Activity, rather than copying onto a full disk every night
            .prepare(
                "SELECT id, file, login, COALESCE(display_name, login) FROM history
                 WHERE status = 'done' AND deleted_at IS NULL AND file IS NOT NULL AND COALESCE(downloaded_at, started_at) < ?1
                   AND NOT EXISTS(SELECT 1 FROM jobs WHERE history_id = history.id AND kind = 'archive' AND state = 'failed')",
            )
            .and_then(|mut st| {
                st.query_map([now() - days.saturating_mul(86400)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect()
            })
            .unwrap_or_default();
    let mut due = rows.iter().filter(|(_, file, ..)| folders.archived(Some(Path::new(file))) == Some(false)).peekable();
    if !there && let Some((id, _, login, name)) = due.peek() {
        // the next daily run finds them all again, where their jobs would each fail
        return archive_failed(s, login, name, *id, ARCHIVE_AWAY);
    }
    let _ = jobs::enqueue_all(s, "archive", &due.map(|(id, ..)| *id).collect::<Vec<_>>());
}

/// Where a recording's files go below the archive folder: the folders below its root come along
/// (Twitch/<channel>/…); a recording from a folder that is no root any more keeps just its channel folder.
fn archive_folder(file: &Path, archive: &Path, roots: &[PathBuf]) -> PathBuf {
    let folder = file.parent().unwrap_or(Path::new(""));
    let below = root_of(file, roots).and_then(|i| folder.strip_prefix(&roots[i]).ok()).or(folder.file_name().map(Path::new));
    archive.join(below.unwrap_or(Path::new("")))
}

/// Moves a saved recording and its files to the archive folder, showing how far it is like a clip being cut
/// (`Step::Archiving`); trash and clips wait until it is done. A failed copy leaves it where it was.
pub async fn archive_one(s: &St, job: &Job) -> Result<(), JobError> {
    let id = job.history_id;
    let folders = Folders::read(s);
    let root = folders.archive.as_deref().ok_or_else(|| JobError::Fatal("No archive folder is set".into()))?;
    let row = saved(&s.db.lock().unwrap(), id)?;
    // gone, in the trash, or already there: nothing to move
    let Some((login, name, Some(file))) = row else { return Ok(()) };
    let file = PathBuf::from(file);
    if folders.archived(Some(&file)) == Some(true) {
        return Ok(());
    }
    // Saving the setting made it, so its disk isn't mounted: made again, it would be on the one below, and the original gone.
    if !folders.there(s, root) {
        archive_failed(s, &login, &name, id, ARCHIVE_AWAY);
        return Err(JobError::Retry(ARCHIVE_AWAY.into()));
    }
    let to = archive_folder(&file, root, &folders.roots);
    if !s.begin_progress(id, Step::Archiving) {
        return Err(JobError::Retry("A clip is being cut from the recording".into()));
    }
    let moved = {
        let _moving = Working(s, id, Step::Archiving);
        move_recording(s, job, &file, &to).await
    };
    match moved {
        Ok(()) => {
            s.activity("archived", &login, Some(id), format!("{name}: moved to the archive folder"));
            Ok(())
        }
        Err(reason) => {
            error!("archive {}: {reason}", file.display());
            archive_failed(s, &login, &name, id, &reason);
            Err(JobError::Fatal(reason))
        }
    }
}

const ARCHIVE_FAILED: &str = "couldn't move to the archive folder";
const ARCHIVE_AWAY: &str = "The archive folder isn't there. Is its drive connected?";

/// A dead archive disk fails every move: one problem every 12 hours says so, the failed jobs list each.
fn archive_failed(s: &St, login: &str, name: &str, id: i64, reason: &str) {
    let said: bool =
        s.db.lock()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM activity WHERE kind = 'disk' AND text LIKE '%: ' || ?1 || ':%' AND at > ?2)",
                params![ARCHIVE_FAILED, now() - 12 * 3600],
                |r| r.get(0),
            )
            .unwrap_or(false);
    if !said {
        s.activity("disk", login, Some(id), format!("{name}: {ARCHIVE_FAILED}: {reason}"));
    }
}

/// Ends a job's progress on a recording (a move to the archive folder, a cut) however the job ends, stopped included.
pub(crate) struct Working<'a>(pub &'a St, pub i64, pub Step);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.end_progress(self.1, self.2);
    }
}

/// What an archive job notes before its first file moves: a run after it was stopped may replace the copies it made, and
/// goes on where the video has moved already.
const ARCHIVE_BEGUN: &str = r#"{"begun":true}"#;

async fn move_recording(s: &St, job: &Job, file: &Path, to: &Path) -> Result<(), String> {
    let id = job.history_id;
    // one that left this folder for the archive earlier, under a name that was free here again: its files would be replaced
    let name = to.join(file.file_stem().unwrap_or_default());
    let taken = crate::naming::named(&s.db.lock().unwrap(), &name, Some(id)).map_err(|e| e.to_string())?;
    if taken {
        return Err("Another recording in the archive folder has this name".into());
    }
    let begun = job.arg.as_deref() == Some(ARCHIVE_BEGUN);
    let new = to.join(file.file_name().unwrap_or_default());
    let files = siblings(file);
    // a folder that can't be listed (its disk isn't mounted) has nothing to move, and the recording would point to the archive
    if !files.iter().any(|f| f.file_name() == file.file_name()) {
        let bytes: Option<i64> =
            s.db.lock().unwrap().query_row("SELECT bytes FROM history WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
        // unless a run that was stopped before the tables followed moved it: then it is there whole, where a copy that was
        // cut short is smaller
        let moved = begun && std::fs::metadata(&new).is_ok_and(|m| Some(m.len() as i64) == bytes);
        if !moved {
            return Err(format!("{} isn't there", file.display()));
        }
    }
    let (st, pairs) = (s.clone(), into_folder(&files, to));
    // a recording removed from the library keeps its files, which a move would overwrite: the database doesn't know them
    if !begun && let Some((_, there)) = pairs.iter().find(|(_, to)| to.symlink_metadata().is_ok()) {
        return Err(format!("{} is there already", there.display()));
    }
    s.db.lock().unwrap().execute("UPDATE jobs SET arg = ?2 WHERE id = ?1", params![job.id, ARCHIVE_BEGUN]).map_err(|e| e.to_string())?;
    let began = std::time::Instant::now();
    let copied = move |done, total| st.set_copied(id, Step::Archiving, done, total, began);
    // another disk can mean minutes of copying
    let old = file.to_path_buf();
    let moved = tokio::task::spawn_blocking(move || {
        let originals_left = move_files(&pairs, copied)?;
        // the renames on the disk before the tables point to them
        for file in [&old, &new] {
            crate::cut::sync_folder(file);
        }
        Ok::<_, std::io::Error>(originals_left)
    });
    let originals_left = moved.await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    point_to(&s.db.lock().unwrap(), id, file, to).map_err(|e| e.to_string())?;
    if originals_left {
        // ponytail: a crash right here leaves the originals behind (space, not data); the recording already points to the copies
        tokio::task::spawn_blocking(move || {
            for f in files.iter().filter(|f| f.exists()) {
                if let Err(e) = remove_tree(f) {
                    warn!("archive: {} was copied but stays where it was: {e}", f.display());
                }
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Points a recording and its clips to their files in `to`, all or none: once the recording does, no later run looks at
/// its clips again.
fn point_to(db: &Connection, id: i64, file: &Path, to: &Path) -> rusqlite::Result<()> {
    let name = |f: &Path| to.join(f.file_name().unwrap_or_default()).to_string_lossy().into_owned();
    let tx = db.unchecked_transaction()?;
    tx.execute("UPDATE history SET file = ?2 WHERE id = ?1", params![id, name(file)])?;
    let clips: Vec<(i64, String)> = tx
        .prepare("SELECT id, file FROM clips WHERE history_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (clip, path) in clips {
        tx.execute("UPDATE clips SET file = ?2 WHERE id = ?1", params![clip, name(Path::new(&path))])?;
    }
    tx.commit()
}

/// Whether a service's or channel's rules pick a codec.
fn rules_codec(db: &Connection) -> bool {
    let channel = "SELECT EXISTS(SELECT 1 FROM channel_rules WHERE json_extract(rules, '$.transcode_codec') IS NOT NULL)";
    Platform::all().into_iter().any(|p| crate::channels::service_rules(db, p).transcode_codec.is_some())
        || db.query_row(channel, [], |r| r.get(0)).unwrap_or(true)
}

/// Night transcodes of what isn't transcoded yet and is transcoded automatically (`transcode::automatic`), and
/// integrity checks of the files checked longest ago.
fn queue_checks(s: &St) {
    // a channel's or service's rules can pick a codec while Settings has none
    let settings_codec = s.setting("transcode_codec").is_some_and(|c| !c.is_empty());
    type Rows = Vec<(i64, String)>;
    let (transcode, verify): (Rows, Rows) = {
        let db = s.db.lock().unwrap();
        let codec = settings_codec || rules_codec(&db);
        let mp4 = "status = 'done' AND deleted_at IS NULL AND file LIKE '%.mp4'";
        let left = crate::transcode::LEFT_TO_TRANSCODE;
        let untranscoded = format!("SELECT id, login FROM history WHERE {mp4} AND damaged IS NULL AND {left}");
        let unchecked = format!("SELECT id, file FROM history WHERE {mp4} AND COALESCE(checked_at, 0) < ?1 ORDER BY checked_at");
        (
            if codec {
                db.prepare(&untranscoded).and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()).unwrap_or_default()
            } else {
                Vec::new()
            },
            db.prepare(&unchecked)
                .and_then(|mut st| st.query_map([now() - 30 * 86400], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
                .unwrap_or_default(),
        )
    };
    let automatic = |login: &str| !crate::transcode::options(s, login).codec.is_empty() && crate::transcode::automatic(s, login);
    let transcode: Vec<i64> = transcode.iter().filter(|(_, login)| automatic(login)).map(|(id, _)| *id).collect();
    let _ = jobs::enqueue_all(s, "transcode", &transcode);
    // one whose file isn't there can't be judged (its disk may be away), nor may it keep the others' places
    let verify: Vec<i64> = verify.iter().filter(|(_, file)| Path::new(file).exists()).take(10).map(|(id, _)| *id).collect();
    let _ = jobs::enqueue_all(s, "verify", &verify);
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Policy, Reason, belongs, days_until_full, expired};
    use crate::{St, now, one};
    use rusqlite::params;
    use std::path::{Path, PathBuf};

    const DAY: i64 = 86400;

    /// Runs the queued moves to the archive folder, as the job worker would.
    async fn run_archive_jobs(s: &St) {
        for id in crate::all(s, "SELECT history_id FROM jobs WHERE kind = 'archive' AND state = 'queued' ORDER BY id") {
            let _ = super::archive_one(s, &crate::job("archive", id)).await;
        }
    }

    /// A saved recording `<root>/Chan/<stem>.mp4` with its chat and a clip, started `age_days` ago.
    fn recording(s: &St, root: &Path, id: i64, stem: &str, age_days: i64) -> PathBuf {
        let folder = root.join("Chan");
        std::fs::create_dir_all(&folder).unwrap();
        for name in [format!("{stem}.mp4"), format!("{stem}.chat.jsonl"), format!("{stem}_clip_0-5.mp4")] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        let video = folder.join(format!("{stem}.mp4"));
        crate::exec(
            s,
            "INSERT INTO history(id, login, display_name, started_at, status, file) VALUES (?1, 'chan', 'Chan', ?2, 'done', ?3)",
            params![id, now() - age_days * DAY, video.to_string_lossy()],
        );
        video
    }

    /// A folder with recordings, which is no root, and the archive folder they go to once they are 3 days old.
    fn archiving() -> (St, PathBuf, PathBuf) {
        let (s, root, archive) = (crate::test_state(), crate::test_dir("recordings"), crate::test_dir("archive"));
        s.set_setting("archive_path", &archive.to_string_lossy()).unwrap();
        s.set_setting("archive_after_days", "3").unwrap();
        (s, root, archive)
    }

    #[tokio::test]
    async fn trashes_restores_and_purges_a_recording_with_its_files() {
        let (s, root) = crate::test_library("trash");
        let video = recording(&s, &root, 1, "rec", 1);
        let folder = video.parent().unwrap();
        std::fs::create_dir_all(folder.join("rec.previews")).unwrap();
        std::fs::write(folder.join("rec.previews/sheet001.jpg"), b"x").unwrap();
        std::fs::write(folder.join("other.mp4"), b"x").unwrap();
        let trash = root.join(".trash/1");
        let jobs = |s: &crate::St| one::<i64>(s, "SELECT COUNT(*) FROM jobs");

        // its queued and failed jobs go along (a failed one could be retried), and none is queued while it is in the trash
        crate::jobs::enqueue(&s, "verify", 1).unwrap();
        crate::seed(&s, "INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('previews', 1, 'failed', 0, 0)");
        super::trash(&s, 1).await.unwrap();
        crate::jobs::enqueue(&s, "previews", 1).unwrap();
        assert_eq!(jobs(&s), 0);
        assert!(!video.exists() && trash.join("rec.mp4").exists() && trash.join("rec.previews/sheet001.jpg").exists());
        assert!(trash.join("rec_clip_0-5.mp4").exists() && folder.join("other.mp4").exists());
        assert!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history WHERE id = 1").is_some());

        super::restore(&s, 1).unwrap();
        assert!(video.exists() && folder.join("rec.chat.jsonl").exists() && folder.join("rec.previews/sheet001.jpg").exists());
        assert!(!trash.exists());
        assert!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history WHERE id = 1").is_none());
        assert_eq!(jobs(&s), 0, "a restore queues nothing by itself");

        super::trash(&s, 1).await.unwrap();
        crate::seed(&s, "INSERT INTO bookmarks(viewer, history_id, t, note, created_at) VALUES ('admin', 1, 0, '', 0)");
        super::purge(&s, 1).unwrap();
        assert!(!trash.exists() && !video.exists());
        let left = "SELECT (SELECT COUNT(*) FROM history) + (SELECT COUNT(*) FROM jobs) + (SELECT COUNT(*) FROM bookmarks)";
        assert_eq!(one::<i64>(&s, left), 0);
    }

    // what was in the trash when emptying began may have changed by its turn
    fn trash_of_three(name: &str) -> (St, PathBuf) {
        let s = crate::test_state();
        let root = crate::test_dir(name);
        for id in 1..=3 {
            std::fs::create_dir_all(root.join(format!(".trash/{id}"))).unwrap();
        }
        let file = |id: i64| root.join(format!("vexa/{id}.mp4")).display().to_string();
        let rows = "INSERT INTO history(id, login, started_at, status, file, deleted_at) VALUES (?1, 'vexa', 0, 'done', ?2, ?3)";
        for (id, deleted_at) in [(1, Some(1)), (2, None), (3, Some(1))] {
            crate::exec(&s, rows, params![id, file(id), deleted_at]);
        }
        (s, root)
    }

    #[test]
    fn emptying_the_trash_leaves_what_was_restored_gone_or_still_moving() {
        let (s, root) = trash_of_three("trash-changed");
        // 2 was restored, 9 is gone, 3's files are still moving
        s.trashing.lock().unwrap().insert(3);
        super::empty(&s, &[1, 2, 9, 3]);
        let left: Vec<i64> = crate::all(&s, "SELECT id FROM history");
        assert_eq!(left, [2, 3]);
        assert!(!root.join(".trash/1").exists() && root.join(".trash/2").exists() && root.join(".trash/3").exists());
        let e = s.emptying.lock().unwrap().clone();
        assert_eq!((e.running, e.done, e.failed), (false, 4, 0));
    }

    #[cfg(unix)]
    #[test]
    fn a_recording_whose_files_cant_be_deleted_stays_in_the_trash() {
        use std::os::unix::fs::PermissionsExt;
        let (s, root) = trash_of_three("trash-stuck");
        std::fs::write(root.join(".trash/3/3.mp4"), "video").unwrap();
        // nothing in 3's folder can be removed
        std::fs::set_permissions(root.join(".trash/3"), std::fs::Permissions::from_mode(0o555)).unwrap();
        super::empty(&s, &[1, 3]);
        std::fs::set_permissions(root.join(".trash/3"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE deleted_at IS NOT NULL"), 1);
        let e = s.emptying.lock().unwrap().clone();
        assert_eq!((e.done, e.failed), (2, 1));
        // the reason, without the server's folders
        assert!(e.error.as_deref().is_some_and(|why| !why.contains(&*root.to_string_lossy())), "{:?}", e.error);
    }

    #[test]
    fn moves_a_folder_into_an_existing_one() {
        let dir = crate::test_path("merge");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/new.ts"), b"x").unwrap();
        std::fs::write(dir.join("b/old.ts"), b"x").unwrap();
        super::move_path(&dir.join("a"), &dir.join("b")).unwrap();
        assert!(!dir.join("a").exists() && dir.join("b/new.ts").exists() && dir.join("b/old.ts").exists());
    }

    #[tokio::test]
    async fn a_trash_that_fails_halfway_takes_its_files_back() {
        let (s, root) = crate::test_library("trash-halfway");
        let video = recording(&s, &root, 1, "rec", 1);
        // a folder where one of its files would go
        std::fs::create_dir_all(root.join(".trash/1/rec_clip_0-5.mp4/full")).unwrap();
        assert!(super::trash(&s, 1).await.is_err());
        for name in ["rec.mp4", "rec.chat.jsonl", "rec_clip_0-5.mp4"] {
            assert!(video.with_file_name(name).is_file(), "{name}");
        }
        assert!(!root.join(".trash/1/rec.mp4").exists() && !root.join(".trash/1/rec.chat.jsonl").exists());
        assert_eq!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history WHERE id = 1"), None);
    }

    #[tokio::test]
    async fn a_folder_that_moves_only_halfway_comes_back_whole() {
        let (s, root) = crate::test_library("trash-half-a-folder");
        let previews = recording(&s, &root, 1, "rec", 1).with_extension("previews");
        std::fs::create_dir_all(&previews).unwrap();
        for sheet in ["sheet001.jpg", "sheet002.jpg"] {
            std::fs::write(previews.join(sheet), sheet).unwrap();
        }
        // a folder where the second would go
        std::fs::create_dir_all(root.join(".trash/1/rec.previews/sheet002.jpg/full")).unwrap();
        assert!(super::trash(&s, 1).await.is_err());
        for sheet in ["sheet001.jpg", "sheet002.jpg"] {
            assert_eq!(std::fs::read_to_string(previews.join(sheet)).unwrap(), sheet);
        }
    }

    #[test]
    fn a_file_has_its_name_on_another_disk_only_once_it_is_whole() {
        let dir = crate::test_path("move-by-copy");
        let (from, to, part) = (dir.join("rec.mp4"), dir.join("moved.mp4"), dir.join("moved.mp4.part"));
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(&from, b"video").unwrap();
        // something keeps the copy from being written: nothing may have the name, or the next try would find it in the way
        assert!(super::move_by_copy(&from, &to).is_err());
        assert!(from.exists() && !to.exists());
        // half of it from a server that was stopped is written anew
        let _ = std::fs::remove_dir(&part);
        std::fs::write(&part, b"vi").unwrap();
        super::move_by_copy(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"video");
        assert!(!from.exists() && !part.exists());
        // a name that is taken takes nothing with it
        std::fs::create_dir_all(from.join("taken")).unwrap();
        assert!(super::move_by_copy(&to, &from).is_err());
        assert!(to.exists() && !dir.join("rec.mp4.part").exists());
    }

    #[tokio::test]
    async fn the_runtime_goes_on_while_a_recordings_files_move() {
        fn waits(s: &St, _: i64) -> Result<(), String> {
            let since = std::time::Instant::now();
            while s.setting("ran").is_none() {
                if since.elapsed().as_secs() >= 2 {
                    return Err("nothing else ran meanwhile".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(())
        }
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (1, 'chan', 0, 'done')");
        let (left, _) = tokio::join!(super::without_jobs(&s, 1, waits), async { s.set_setting("ran", "1") });
        assert_eq!(left, Ok(()));
    }

    #[tokio::test]
    async fn a_recording_being_trashed_is_left_alone() {
        let (s, root) = crate::test_library("trash-busy");
        let video = recording(&s, &root, 1, "rec", 1);
        // while its files move it counts as trashed, but isn't purged, restored or moved twice
        s.trashing.lock().unwrap().insert(1);
        crate::seed(&s, "UPDATE history SET deleted_at = 1");
        super::purge(&s, 1).unwrap();
        assert_eq!(super::restore(&s, 1).unwrap_err(), super::BUSY);
        assert!(super::trash(&s, 1).await.is_ok());
        assert!(video.exists() && one::<i64>(&s, "SELECT COUNT(*) FROM history") == 1);
        // held while it comes back out of the trash: moving it in again waits, and says so
        crate::seed(&s, "UPDATE history SET deleted_at = NULL");
        assert_eq!(super::trash(&s, 1).await.unwrap_err(), super::BUSY);
    }

    #[tokio::test]
    async fn cleans_up_by_the_channel_rules() {
        let s = crate::test_state();
        let root = crate::test_path("cleanup");
        let old = recording(&s, &root, 1, "old", 2);
        let new = recording(&s, &root, 2, "new", 1);
        crate::seed(&s, "INSERT INTO retention(login, keep_last) VALUES ('chan', 1)");
        assert_eq!(super::policy(&s.db.lock().unwrap(), "chan").unwrap(), Policy { keep_last: Some(1), ..Default::default() });

        super::clean_up(&s).await;
        assert!(!old.exists() && new.exists());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE deleted_at IS NOT NULL"), 1);
        assert_eq!(one::<String>(&s, "SELECT text FROM activity"), "Chan: cleanup moved 1 recording to the trash");
    }

    #[tokio::test]
    async fn cleanup_counts_ages_up_to_the_days_start_and_heeds_a_star_or_link_made_while_it_runs() {
        let s = crate::test_state();
        let root = crate::test_path("cleanup-day");
        let midnight = super::start_of_day(0);
        // thirty days old only since a moment after midnight: last night's list didn't have it, tonight's does
        for (id, started_at) in [(1, midnight - 30 * DAY + 1), (2, midnight - 31 * DAY), (3, midnight - 32 * DAY), (4, midnight - 33 * DAY)]
        {
            recording(&s, &root, id, &format!("rec{id}"), 0);
            crate::exec(&s, "UPDATE history SET started_at = ?2 WHERE id = ?1", params![id, started_at]);
        }
        crate::seed(
            &s,
            "INSERT INTO retention(login, keep_days) VALUES ('chan', 30);
             CREATE TRIGGER wanted AFTER UPDATE OF deleted_at ON history WHEN NEW.id = 2 BEGIN
                INSERT INTO stars VALUES ('admin', 3);
                INSERT INTO shares VALUES (1, 'a', 'a', '', NULL, 0, '', 0, NULL, 0, NULL);
                INSERT INTO share_items VALUES (1, 1, 0, 4, NULL);
             END",
        );
        super::clean_up(&s).await;
        assert_eq!(crate::all::<i64>(&s, "SELECT id FROM history WHERE deleted_at IS NOT NULL"), [2]);
        assert_eq!(super::tonight(&s.db.lock().unwrap(), "chan").unwrap(), [(1, Reason::KeepDays(30))]);
    }

    #[tokio::test]
    async fn a_failed_recording_goes_to_the_trash_without_those_named_like_it() {
        let (s, root) = crate::test_library("trash-dotted");
        // a folder of parts, whose name has a dot of its own, beside the channel's next recording
        let failed = recording(&s, &root, 1, "example.tv_news_1", 1).with_extension("");
        std::fs::create_dir_all(failed.join("p1")).unwrap();
        crate::seed(&s, &format!("UPDATE history SET status = 'failed', file = '{}'", failed.display()));
        let next = recording(&s, &root, 2, "example.tv_news_2", 0);
        super::trash(&s, 1).await.unwrap();
        assert!(!failed.exists() && root.join(".trash/1/example.tv_news_1/p1").exists());
        assert!(next.exists() && next.with_file_name("example.tv_news_2.chat.jsonl").exists());
        // the same once its folder is gone
        crate::seed(&s, "UPDATE history SET deleted_at = NULL");
        super::trash(&s, 1).await.unwrap();
        assert!(next.exists());
    }

    #[tokio::test]
    async fn what_runs_by_itself_leaves_recordings_alone_while_their_disk_is_away() {
        let ((s, root), away) = (crate::test_library("cleanup-away"), crate::test_path("cleanup-unmounted"));
        for id in 1..=3 {
            recording(&s, &root, id, &format!("rec{id}"), 10 - id);
        }
        crate::seed(&s, "INSERT INTO retention(login, keep_last) VALUES ('chan', 1)");
        super::trash(&s, 1).await.unwrap();
        crate::seed(&s, "UPDATE history SET deleted_at = 1 WHERE id = 1");

        std::fs::rename(&root, &away).unwrap();
        std::fs::create_dir_all(root.join("Chan")).unwrap(); // a recording made meanwhile, on the mount point
        super::clean_up(&s).await;
        super::empty_trash(&s);
        let trashed = || one::<Option<String>>(&s, "SELECT group_concat(id) FROM history WHERE deleted_at IS NOT NULL");
        assert_eq!((one::<i64>(&s, "SELECT COUNT(*) FROM history"), trashed().as_deref()), (3, Some("1")));

        std::fs::remove_dir_all(&root).unwrap();
        std::fs::rename(&away, &root).unwrap();
        super::clean_up(&s).await;
        super::empty_trash(&s);
        assert_eq!((one::<i64>(&s, "SELECT COUNT(*) FROM history"), trashed().as_deref()), (2, Some("2")));
        assert!(!root.join(".trash/1").exists() && root.join(".trash/2/rec2.mp4").exists());
    }

    #[tokio::test]
    async fn archives_old_recordings_with_their_files_and_clips() {
        let (s, root, archive) = archiving();
        let old = recording(&s, &root, 1, "old", 5);
        let recent = recording(&s, &root, 2, "recent", 0);
        recording(&s, &archive, 3, "archived", 5);
        // a past stream downloaded today is as new as one recorded today
        let downloaded = recording(&s, &root, 4, "downloaded", 5);
        crate::exec(&s, "UPDATE history SET downloaded_at = ?1 WHERE id = 4", [now()]);
        let clip = old.with_file_name("old_clip_0-5.mp4");
        crate::exec(&s, "INSERT INTO clips(history_id, start, end, file, created_at) VALUES (1, 0, 5, ?1, 0)", [clip.to_string_lossy()]);

        super::archive(&s);
        assert!(old.exists(), "the daily run only queues");
        assert_eq!(one::<i64>(&s, "SELECT history_id FROM jobs WHERE kind = 'archive'"), 1);
        run_archive_jobs(&s).await;
        let moved = archive.join("Chan");
        assert!(!old.exists() && moved.join("old.mp4").exists() && moved.join("old.chat.jsonl").exists() && recent.exists());
        assert!(downloaded.exists());
        assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 1"), moved.join("old.mp4").to_string_lossy());
        assert_eq!(one::<String>(&s, "SELECT file FROM clips"), moved.join("old_clip_0-5.mp4").to_string_lossy());
        assert_eq!(one::<String>(&s, "SELECT text || ' ' || history_id FROM activity"), "Chan: moved to the archive folder 1");
        assert!(s.progress.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn archiving_leaves_files_in_the_way_alone_unless_it_made_them() {
        let (s, root, archive) = archiving();
        let video = recording(&s, &root, 1, "daily", 5);
        // a recording of the same name, removed from the library with its files kept
        let kept = archive.join("Chan").join("daily.mp4");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"kept").unwrap();
        let job = |arg: Option<&str>| crate::jobs::Job { arg: arg.map(Into::into), ..crate::job("archive", 1) };
        assert!(super::archive_one(&s, &job(None)).await.is_err());
        assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
        assert!(video.exists());
        // its own copy from a run that was stopped is made again
        super::archive_one(&s, &job(Some(super::ARCHIVE_BEGUN))).await.unwrap();
        assert_eq!(std::fs::read(&kept).unwrap(), b"x");
    }

    #[tokio::test]
    async fn an_archive_move_stopped_before_the_tables_followed_is_finished() {
        let (s, root, archive) = archiving();
        let video = recording(&s, &root, 1, "rec", 5);
        let clip = video.with_file_name("rec_clip_0-5.mp4");
        crate::seed(
            &s,
            &format!(
                "UPDATE history SET bytes = 1;
                 INSERT INTO clips(history_id, start, end, file, created_at) VALUES (1, 0, 5, '{}', 0);
                 CREATE TRIGGER stopped BEFORE UPDATE ON clips BEGIN SELECT RAISE(ABORT, 'stopped'); END;",
                clip.display()
            ),
        );
        let job = |arg: Option<&str>| crate::jobs::Job { arg: arg.map(Into::into), ..crate::job("archive", 1) };
        let files = || one::<String>(&s, "SELECT h.file || ' ' || c.file FROM history h, clips c");
        assert!(super::archive_one(&s, &job(None)).await.is_err());
        // the files are there, and the recording and its clip both still point to where they were
        let moved = archive.join("Chan");
        assert!(moved.join("rec.mp4").exists() && !video.exists());
        assert_eq!(files(), format!("{} {}", video.display(), clip.display()));

        crate::seed(&s, "DROP TRIGGER stopped");
        // half a copy isn't the video: its disk is away
        crate::seed(&s, "UPDATE history SET bytes = 2");
        assert!(super::archive_one(&s, &job(Some(super::ARCHIVE_BEGUN))).await.is_err());
        crate::seed(&s, "UPDATE history SET bytes = 1");
        super::archive_one(&s, &job(Some(super::ARCHIVE_BEGUN))).await.unwrap();
        assert_eq!(files(), format!("{} {}", moved.join("rec.mp4").display(), moved.join("rec_clip_0-5.mp4").display()));
    }

    #[tokio::test]
    async fn a_restore_leaves_a_recording_that_took_the_name_alone() {
        let (s, root) = crate::test_library("restore-taken");
        let video = recording(&s, &root, 1, "rec", 1);
        super::trash(&s, 1).await.unwrap();
        std::fs::write(&video, b"another recording").unwrap();
        assert_eq!(super::restore(&s, 1).unwrap_err(), super::IN_THE_WAY);
        // nothing came back, not the files that had room either
        assert_eq!(std::fs::read(&video).unwrap(), b"another recording");
        assert!(root.join(".trash/1/rec.mp4").exists() && !video.with_file_name("rec.chat.jsonl").exists());
        assert!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history WHERE id = 1").is_some());
    }

    #[tokio::test]
    async fn a_name_another_recording_has_in_the_archive_isnt_written_over() {
        let (s, root, archive) = archiving();
        let old = recording(&s, &root, 1, "same", 5);
        let archived = recording(&s, &archive, 2, "same", 5);
        std::fs::write(&archived, b"archived earlier").unwrap();

        super::archive(&s);
        run_archive_jobs(&s).await;
        assert!(old.exists());
        assert_eq!(std::fs::read(&archived).unwrap(), b"archived earlier");
        assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 1"), old.to_string_lossy());
        let said: String = one(&s, "SELECT text FROM activity WHERE kind = 'disk'");
        assert_eq!(said, "Chan: couldn't move to the archive folder: Another recording in the archive folder has this name");
    }

    #[tokio::test]
    async fn a_recording_that_cant_go_to_the_archive_stays_and_says_why() {
        let s = crate::test_state();
        let root = crate::test_path("archive-fails");
        let old = recording(&s, &root, 1, "old", 5);
        // the disk it is on isn't mounted: made here, it would be on the one below
        let archive = root.join("nas/archive");
        s.set_setting("archive_path", &archive.to_string_lossy()).unwrap();
        s.set_setting("archive_after_days", "3").unwrap();

        super::archive(&s);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0, "each would fail, and wait for Retry once the disk is back");
        let (kind, text) =
            s.db.lock()
                .unwrap()
                .query_row("SELECT kind, text FROM activity", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap();
        assert_eq!(kind, "disk");
        assert_eq!(text, "Chan: couldn't move to the archive folder: The archive folder isn't there. Is its drive connected?");
        // it went away after they were queued, which isn't said again
        let Err(crate::jobs::JobError::Retry(away)) = super::archive_one(&s, &crate::job("archive", 1)).await else { panic!("moved") };
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 1);
        assert!(old.exists() && !root.join("nas").exists());
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), old.to_string_lossy());
        assert!(s.progress.lock().unwrap().is_empty());

        // once it is back that one goes too, but one that failed for another reason waits for Retry, rather than failing
        // every night
        std::fs::create_dir_all(&archive).unwrap();
        recording(&s, &root, 2, "older", 6);
        for (id, error) in [(1, away.as_str()), (2, "Another recording in the archive folder has this name")] {
            let failed =
                "INSERT INTO jobs(kind, history_id, state, error, created_at, updated_at) VALUES ('archive', ?1, 'failed', ?2, 0, 0)";
            crate::exec(&s, failed, params![id, error]);
        }
        super::archive(&s);
        assert_eq!(one::<String>(&s, "SELECT group_concat(history_id || state) FROM jobs"), "1queued,2failed");
    }

    #[tokio::test]
    async fn an_empty_mount_point_isnt_taken_for_the_archive_folder() {
        let (s, root, archive) = archiving();
        let old = recording(&s, &root, 1, "old", 5);
        recording(&s, &archive, 2, "archived", 9);
        // the archive folder is the mount point itself, which stays when its disk goes
        let disk = crate::test_path("archive-unmounted");
        std::fs::rename(&archive, &disk).unwrap();
        std::fs::create_dir(&archive).unwrap();

        super::archive(&s);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0);
        let Err(crate::jobs::JobError::Retry(why)) = super::archive_one(&s, &crate::job("archive", 1)).await else { panic!("moved") };
        assert_eq!(why, super::ARCHIVE_AWAY);
        assert!(old.exists() && std::fs::read_dir(&archive).unwrap().next().is_none());

        // back, and it goes on by itself
        std::fs::remove_dir(&archive).unwrap();
        std::fs::rename(&disk, &archive).unwrap();
        super::archive(&s);
        run_archive_jobs(&s).await;
        assert!(!old.exists() && archive.join("Chan/old.mp4").exists());
    }

    #[test]
    fn a_folder_is_there_with_its_recordings() {
        let s = crate::test_state();
        let [first, second, nested] = three_roots(&s, "roots-there");
        let there = || {
            let folders = super::Folders::read(&s);
            [&first, &second, &nested].map(|root| folders.there(&s, root))
        };
        assert_eq!(there(), [false; 3]);
        for root in [&second, &nested] {
            std::fs::create_dir_all(root).unwrap();
        }
        assert_eq!(there(), [true; 3], "new ones, with nothing in them yet");
        let video = recording(&s, &nested, 1, "rec", 1);
        recording(&s, &second, 2, "other", 1);
        assert_eq!(there(), [true; 3]);
        // what is in the trash, or a stream still being recorded, says nothing; nor does a nested root's for the one around it
        std::fs::remove_file(&video).unwrap();
        assert_eq!(there(), [true, true, false]);
        for nothing in ["deleted_at = 1", "deleted_at = NULL, status = 'recording'"] {
            crate::seed(&s, &format!("UPDATE history SET {nothing} WHERE id = 1"));
            assert_eq!(there(), [true; 3], "{nothing}");
        }
        // a disk that is away, and what was recorded onto the one below since
        for id in 3..60 {
            crate::saved(&s, id, "chan", 0, &nested.join(format!("{id}.mp4")));
        }
        assert!(super::Folders::read(&s).away(&s, &nested));
        recording(&s, &nested, 60, "below", 1);
        assert_eq!(there(), [true, true, false]);
        assert!(!super::Folders::read(&s).away(&s, &nested), "it was said once");
        // none goes into the archive folder by itself, so one there is its disk's: the others were deleted by hand
        s.set_setting("archive_path", &nested.to_string_lossy()).unwrap();
        s.set_setting("root_folders", &serde_json::json!([&second]).to_string()).unwrap();
        assert_eq!(there(), [true; 3]);
    }

    #[test]
    fn an_archive_age_past_any_recordings_moves_none() {
        let (s, root, _) = archiving();
        recording(&s, &root, 1, "old", 5);
        // times 86400 that is 2^64, which would come to 0 days
        for days in ["144115188075855872", "9223372036854775807"] {
            s.set_setting("archive_after_days", days).unwrap();
            super::archive(&s);
            assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0, "{days}");
        }
    }

    #[tokio::test]
    async fn a_recording_whose_video_isnt_there_isnt_pointed_to_the_archive() {
        let (s, root, archive) = archiving();
        let old = recording(&s, &root, 1, "old", 5);
        let clip = old.with_file_name("old_clip_0-5.mp4");
        crate::exec(&s, "INSERT INTO clips(history_id, start, end, file, created_at) VALUES (1, 0, 5, ?1, 0)", [clip.to_string_lossy()]);
        // its disk isn't mounted
        let away = crate::test_path("downloads-unmounted");
        std::fs::rename(&root, &away).unwrap();

        super::archive(&s);
        run_archive_jobs(&s).await;
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), old.to_string_lossy());
        assert_eq!(one::<String>(&s, "SELECT file FROM clips"), clip.to_string_lossy());
        let said: String = one(&s, "SELECT text FROM activity WHERE kind = 'disk'");
        assert_eq!(said, format!("Chan: couldn't move to the archive folder: {} isn't there", old.display()));

        // the folder is back without the video: what is left of the recording stays with it
        std::fs::rename(&away, &root).unwrap();
        std::fs::remove_file(&old).unwrap();
        run_archive_jobs(&s).await;
        assert!(old.with_file_name("old.chat.jsonl").exists() && std::fs::read_dir(&archive).unwrap().next().is_none());
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), old.to_string_lossy());
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 1);
    }

    #[test]
    fn a_file_the_disk_has_no_room_for_isnt_begun() {
        let dir = crate::test_dir("no-room");
        // the folder a file goes into may not be there yet
        let room = |bytes: u64| super::room_for(&dir.join("Chan/rec.mp4"), bytes).map_err(|e| e.to_string());
        assert_eq!(room(u64::MAX), Err(super::NO_ROOM.into()));
        assert_eq!(room(0), Ok(()));
        // a disk that can't be read says nothing
        assert!(super::room_for(Path::new("no-such-folder/rec.mp4"), u64::MAX).is_ok());
        assert!(!dir.join("Chan").exists());
    }

    #[test]
    fn copies_to_another_disk_all_or_nothing() {
        let (from, to) = (crate::test_path("copy-from"), crate::test_path("copy-to"));
        std::fs::create_dir_all(from.join("old.previews")).unwrap();
        std::fs::write(from.join("old.mp4"), [1; 1000]).unwrap();
        std::fs::write(from.join("old.previews/sheet001.jpg"), [2; 24]).unwrap();
        let files = [from.join("old.mp4"), from.join("old.previews")];
        let mut seen = Vec::new();
        super::copy_files(&super::into_folder(&files, &to), |done, total| seen.push((done, total))).unwrap();
        assert_eq!(seen.last(), Some(&(1024, 1024)));
        assert_eq!(std::fs::read(to.join("old.previews/sheet001.jpg")).unwrap(), [2; 24]);
        assert!(files.iter().all(|f| f.exists()), "the originals stay until the recording points to the copies");

        // a copy that fails takes the ones made before it along
        let blocked = crate::test_dir("copy-blocked");
        std::fs::write(blocked.join("old.previews"), b"a file in the way").unwrap();
        assert!(super::copy_files(&super::into_folder(&files, &blocked), |_, _| {}).is_err());
        assert!(!blocked.join("old.mp4").exists() && files.iter().all(|f| f.exists()));
    }

    #[tokio::test]
    async fn trash_and_clips_wait_while_a_recording_moves_to_the_archive() {
        let s = crate::test_state();
        let root = crate::test_path("archive-busy");
        let old = recording(&s, &root, 1, "old", 5);
        crate::seed(&s, "INSERT INTO jobs(kind, history_id, state, created_at, updated_at) VALUES ('archive', 1, 'running', 0, 0)");
        assert_eq!(super::trash(&s, 1).await, Err(super::MOVING.into()));
        assert_eq!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history"), None);
        assert!(s.begin_progress(1, crate::Step::Archiving));
        assert!(!s.begin_progress(1, crate::Step::Clipping));
        s.end_progress(1, crate::Step::Archiving);
        assert!(s.begin_progress(1, crate::Step::Clipping));
        assert!(old.exists());
    }

    #[tokio::test]
    async fn a_recording_stays_until_the_clip_being_cut_from_it_is_done() {
        let (s, root) = crate::test_library("clip-busy");
        let video = recording(&s, &root, 1, "rec", 1);
        assert!(s.begin_progress(1, crate::Step::Clipping));
        assert_eq!(super::trash(&s, 1).await, Err(super::CLIPPING.into()));
        assert_eq!(super::remove(&s, 1).await, Err(super::CLIPPING.into()));
        // removing the channel waits for it
        s.removing.lock().unwrap().insert("chan".into(), super::Removing { running: true, ..Default::default() });
        let removal = tokio::spawn({
            let s = s.clone();
            async move { super::remove_channel(&s, "chan").await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(video.exists() && one::<bool>(&s, "SELECT deleted_at IS NULL FROM history"));
        s.end_progress(1, crate::Step::Clipping);
        removal.await.unwrap();
        assert!(!video.exists() && s.removing.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn removing_a_recording_stops_its_jobs_and_leaves_its_files() {
        let s = crate::test_state();
        let root = crate::test_path("remove-running");
        let video = recording(&s, &root, 1, "rec", 1);
        crate::seed(
            &s,
            "INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at)
                VALUES (1, 'archive', 1, 'running', 0, 0), (2, 'transcode', 1, 'running', 0, 0)",
        );
        // a move to the archive folder isn't stopped halfway
        assert_eq!(super::remove(&s, 1).await, Err(super::MOVING.into()));
        assert_eq!(one::<Option<i64>>(&s, "SELECT deleted_at FROM history"), None);
        crate::seed(&s, "DELETE FROM jobs WHERE id = 1");
        // a transcode that ran on would replace the file, and save its result under an id that may be the next recording's
        s.job_tasks.lock().unwrap().insert(2, (1, tokio::spawn(std::future::pending::<()>())));
        super::remove(&s, 1).await.unwrap();
        assert!(s.job_tasks.lock().unwrap().is_empty());
        assert_eq!(one::<i64>(&s, "SELECT (SELECT COUNT(*) FROM history) + (SELECT COUNT(*) FROM jobs)"), 0);
        assert!(video.exists());
    }

    #[tokio::test]
    async fn neither_half_of_a_split_goes_before_its_files_are_swapped() {
        let (s, root) = crate::test_library("cut-busy");
        let videos = [recording(&s, &root, 1, "a", 5), recording(&s, &root, 2, "a (2)", 5)];
        crate::seed(
            &s,
            r#"INSERT INTO jobs(kind, history_id, state, arg, created_at, updated_at)
                VALUES ('split', 1, 'failed', '{"swap":{"second":2}}', 0, 0)"#,
        );
        for id in [1, 2] {
            assert_eq!(super::trash(&s, id).await, Err(super::BUSY.into()));
            assert_eq!(super::forget(&s, id), Err(super::BUSY.into()));
        }
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE deleted_at IS NULL"), 2);
        assert!(videos.iter().all(|v| v.exists()));
        // removing the channel waits for it
        s.removing.lock().unwrap().insert("chan".into(), super::Removing { running: true, ..Default::default() });
        let removal = tokio::spawn({
            let s = s.clone();
            async move { super::remove_channel(&s, "chan").await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM history WHERE deleted_at IS NULL"), 2);
        crate::seed(&s, "UPDATE jobs SET state = 'done'");
        removal.await.unwrap();
        assert!(videos.iter().all(|v| !v.exists()) && s.removing.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn removing_a_channel_takes_a_split_that_ends_meanwhile_along() {
        let (s, root) = crate::test_library("cut-removal");
        let mut videos = vec![recording(&s, &root, 1, "slow", 5), recording(&s, &root, 2, "a", 5)];
        // an earlier split's second was deleted, and its id given to another recording since
        crate::seed(
            &s,
            r#"INSERT INTO jobs(kind, history_id, state, arg, created_at, updated_at) VALUES ('split', 1, 'done', '{"swap":{"second":4}}', 0, 0)"#,
        );
        // the first recording has a job that takes a while to stop
        let (begun, running) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let task = tokio::task::spawn_blocking(move || {
            begun.send(()).unwrap();
            held.recv().unwrap()
        });
        running.recv().unwrap(); // one that hasn't begun would be stopped at once
        s.job_tasks.lock().unwrap().insert(9, (1, task));
        s.removing.lock().unwrap().insert("chan".into(), super::Removing { running: true, ..Default::default() });
        let removal = tokio::spawn({
            let s = s.clone();
            async move { super::remove_channel(&s, "chan").await }
        });
        crate::until(|| s.job_tasks.lock().unwrap().is_empty()).await;
        // by then the second one's split got to the tables, and the channel records again
        videos.push(recording(&s, &root, 3, "a (2)", 5));
        let new = recording(&s, &root, 4, "new", 0);
        crate::seed(
            &s,
            &format!(
                r#"INSERT INTO jobs(id, kind, history_id, state, arg, created_at, updated_at) VALUES (8, 'split', 2, 'running', '{{"swap":{{"second":3}}}}', 0, {})"#,
                now()
            ),
        );
        release.send(()).unwrap();
        crate::until(|| one::<i64>(&s, "SELECT deleted_at IS NOT NULL FROM history WHERE id = 1") == 1 && !videos[0].exists()).await;
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(videos[1].exists() && videos[2].exists());
        crate::seed(&s, "UPDATE jobs SET state = 'done' WHERE id = 8");
        removal.await.unwrap();
        assert!(videos.iter().all(|v| !v.exists()) && new.exists());
        assert!(s.removing.lock().unwrap().is_empty(), "none failed");
    }

    #[test]
    fn finds_the_folder_a_file_is_in() {
        let roots = [PathBuf::from("/rec"), PathBuf::from("/rec/hdd"), PathBuf::from("/archive")];
        assert_eq!(super::root_of(Path::new("/rec/Twitch/a.mp4"), &roots), Some(0));
        // a disk mounted inside the other one's folder
        assert_eq!(super::root_of(Path::new("/rec/hdd/Twitch/a.mp4"), &roots), Some(1));
        assert_eq!(super::root_of(Path::new("/archive2/a.mp4"), &roots), None); // not below /archive
        assert_eq!(super::root_of(Path::new("/elsewhere/a.mp4"), &roots), None);
    }

    #[test]
    fn picks_the_root_a_channels_rules_name() {
        let roots = [PathBuf::from("/rec"), PathBuf::from("/mnt/twitch"), PathBuf::from("/mnt/vexa")];
        assert_eq!(super::root_for(&roots, [None, None]), Path::new("/rec"));
        // the channel's own before its service's
        assert_eq!(super::root_for(&roots, [None, Some("/mnt/twitch")]), Path::new("/mnt/twitch"));
        assert_eq!(super::root_for(&roots, [Some("/mnt/vexa"), Some("/mnt/twitch")]), Path::new("/mnt/vexa"));
        // one taken off the list since counts as unset: the service's then, else the first root, never a folder
        // that isn't one
        assert_eq!(super::root_for(&roots, [Some("/mnt/gone"), Some("/mnt/twitch")]), Path::new("/mnt/twitch"));
        assert_eq!(super::root_for(&roots, [Some("/mnt/gone"), Some("/mnt/gone too")]), Path::new("/rec"));
    }

    #[tokio::test]
    async fn a_trashed_recording_comes_back_and_goes_whatever_the_roots_are_by_then() {
        let (s, download) = crate::test_library("trash-roots-change");
        let (kept, binned) =
            (recording(&s, &download.join("Twitch"), 1, "kept", 1), recording(&s, &download.join("Twitch"), 2, "binned", 1));
        super::trash(&s, 1).await.unwrap();
        super::trash(&s, 2).await.unwrap();
        assert!(download.join(".trash/1/kept.mp4").exists());
        // their folder becomes a root of its own: the trash they went to is the one above it
        s.set_setting("root_folders", &serde_json::json!([download.join("Twitch")]).to_string()).unwrap();
        super::restore(&s, 1).unwrap();
        assert!(kept.exists() && !download.join(".trash/1").exists());
        super::purge(&s, 2).unwrap();
        assert!(!binned.exists() && !download.join(".trash/2").exists());
        assert_eq!(one::<String>(&s, "SELECT group_concat(id) FROM history"), "1");
    }

    /// A test's folders `<name>/a` (the download path), `<name>/b` and `<name>/a/inner` (more roots, one nested).
    fn three_roots(s: &St, name: &str) -> [PathBuf; 3] {
        let base = crate::test_path(name);
        let roots = [base.join("a"), base.join("b"), base.join("a").join("inner")];
        s.set_setting("download_path", &roots[0].to_string_lossy()).unwrap();
        s.set_setting("root_folders", &serde_json::json!([roots[1], roots[2]]).to_string()).unwrap();
        roots
    }

    #[tokio::test]
    async fn trashes_into_the_root_a_recording_is_in() {
        let s = crate::test_state();
        let [first, second, nested] = three_roots(&s, "trash-roots");
        let far = recording(&s, &second.join("Twitch"), 1, "far", 1);
        recording(&s, &nested, 2, "deep", 1);
        super::trash(&s, 1).await.unwrap();
        super::trash(&s, 2).await.unwrap();
        // each in its own root's trash, a rename on that disk: the nested root's, not the one around it
        assert!(second.join(".trash/1/far.mp4").exists() && nested.join(".trash/2/deep.mp4").exists());
        assert!(!first.join(".trash").exists());
        super::restore(&s, 1).unwrap();
        assert!(far.exists());
    }

    #[tokio::test]
    async fn archives_into_the_same_folders_below_any_root() {
        let (s, _, archive) = archiving();
        let [_, second, _] = three_roots(&s, "archive-roots");
        let old = recording(&s, &second.join("Kick"), 1, "old", 5);

        super::archive(&s);
        run_archive_jobs(&s).await;
        assert!(!old.exists() && archive.join("Kick/Chan/old.mp4").exists());
    }

    #[test]
    fn two_roots_on_one_disk_show_as_one() {
        let s = crate::test_state();
        let [first, second, nested] = three_roots(&s, "one-disk");
        std::fs::create_dir_all(&second).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let places = super::places(&s);
        assert_eq!(places.len(), 1);
        assert_eq!((places[0].kind, &places[0].folders), ("download", &vec![first.clone(), second, nested]));
        assert!(places[0].free.is_some());
    }

    #[test]
    fn a_copy_counts_what_is_on_the_disk() {
        let dir = crate::test_dir("copy-steps");
        let (from, to) = (dir.join("a.mp4"), dir.join("b.mp4"));
        let total = super::SYNC_EVERY + 1;
        std::fs::File::create(&from).unwrap().set_len(total).unwrap();
        let mut told = Vec::new();
        super::copy_files(&[(from, to.clone())], |done, of| told.push((done, of))).unwrap();
        assert_eq!(told, [(total - 1, total), (total, total)]);
        assert_eq!(std::fs::metadata(&to).unwrap().len(), total);
    }

    #[tokio::test]
    async fn trashes_into_the_download_path_whatever_the_folders() {
        let s = crate::test_state();
        let root = crate::test_path("trash-flat");
        let downloads = root.join("downloads");
        s.set_setting("download_path", &downloads.to_string_lossy()).unwrap();
        // an empty folder template: the video right in the download path
        let video = recording(&s, &downloads, 1, "rec", 1);
        let flat = downloads.join("rec.mp4");
        std::fs::rename(&video, &flat).unwrap();
        crate::exec(&s, "UPDATE history SET file = ?1", [flat.to_string_lossy()]);
        super::trash(&s, 1).await.unwrap();
        assert!(downloads.join(".trash/1/rec.mp4").exists() && !root.join(".trash").exists());
        super::restore(&s, 1).unwrap();
        assert!(flat.exists());

        // something trashed where 0.1.5 put it (two folders up) still comes back, and goes for good
        let deep = recording(&s, &downloads.join("Twitch"), 2, "deep", 1);
        let old = downloads.join("Twitch/.trash/2");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::rename(&deep, old.join("deep.mp4")).unwrap();
        super::restore(&s, 2).unwrap();
        assert!(deep.exists() && !old.exists());
        std::fs::create_dir_all(&old).unwrap();
        crate::seed(&s, "UPDATE history SET deleted_at = 1 WHERE id = 2");
        super::purge(&s, 2).unwrap();
        assert!(!old.exists());
    }

    #[tokio::test]
    async fn maintains_once_a_day() {
        let (s, root) = crate::test_library("maintenance");
        recording(&s, &root, 1, "saved", 1);
        recording(&s, &root, 2, "trashed", 20);
        recording(&s, &root, 3, "binned", 20);
        super::trash(&s, 2).await.unwrap();
        super::trash(&s, 3).await.unwrap();
        crate::exec(&s, "UPDATE history SET deleted_at = ?1 WHERE id = 2", [now() - 8 * DAY]);
        s.set_setting("transcode_codec", "hevc").unwrap();

        let mut events = s.events.subscribe();
        let maintenance = tokio::spawn(super::maintenance_loop(s.clone()));
        while events.recv().await.unwrap() != "history" {}
        maintenance.abort();
        assert_eq!(s.setting("maintained_on"), Some(crate::local(now()).date().to_string()));
        assert_eq!(super::recent_samples(&s.db.lock().unwrap(), &root).unwrap().len(), 1);
        // a week in the trash is enough
        assert!(!root.join(".trash/2").exists() && root.join(".trash/3").exists());
        assert_eq!(one::<String>(&s, "SELECT group_concat(id) FROM (SELECT id FROM history ORDER BY id)"), "1,3");
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind || history_id) FROM jobs ORDER BY id"), "transcode1,verify1");
        assert_eq!(one::<Option<String>>(&s, "SELECT resolution FROM history WHERE id = 1"), None); // not a real video
    }

    #[test]
    fn transcodes_at_night_what_the_channel_or_settings_want() {
        let s = crate::test_state();
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, file) VALUES
                (1, 'off', 0, 'done', 'a.mp4'), (2, 'on', 0, 'done', 'b.mp4'), (3, 'unset', 0, 'done', 'c.mp4'),
                (4, 'av1', 0, 'done', 'd.mp4');",
        );
        {
            let db = s.db.lock().unwrap();
            crate::channels::save_rules(&db, "off", &crate::channels::Rules { transcode: Some(false), ..Default::default() }).unwrap();
            crate::channels::save_rules(&db, "on", &crate::channels::Rules { transcode: Some(true), ..Default::default() }).unwrap();
            let av1 = crate::channels::Rules { transcode_codec: Some("av1".into()), ..Default::default() };
            crate::channels::save_rules(&db, "av1", &av1).unwrap();
        }
        let queued = |s: &St| {
            super::queue_checks(s);
            let ids =
                one::<String>(s, "SELECT COALESCE(group_concat(history_id), '') FROM jobs WHERE kind = 'transcode' ORDER BY history_id");
            crate::seed(s, "DELETE FROM jobs");
            ids
        };
        assert_eq!(queued(&s), "4"); // its own codec, while Settings has none
        s.set_setting("transcode_codec", "hevc").unwrap();
        assert_eq!(queued(&s), "2,3,4");
        s.set_setting("transcode_auto", "false").unwrap();
        assert_eq!(queued(&s), "2"); // a channel can still turn it on
    }

    #[tokio::test]
    async fn a_file_whose_disk_is_away_isnt_called_damaged() {
        let s = crate::test_state();
        let root = crate::test_path("check-away");
        // those on the disk that is away were checked longest ago
        for id in 1..=12 {
            let file = root.join(format!("nas/{id}.mp4"));
            let row = "INSERT INTO history(id, login, started_at, status, file) VALUES (?1, 'chan', 0, 'done', ?2)";
            crate::exec(&s, row, params![id, file.to_string_lossy()]);
        }
        recording(&s, &root, 13, "here", 1);
        crate::seed(&s, "UPDATE history SET checked_at = 1 WHERE id = 13");
        super::queue_checks(&s);
        assert_eq!(one::<String>(&s, "SELECT group_concat(history_id) FROM jobs WHERE kind = 'verify'"), "13");

        // one that went away since it was queued
        assert!(matches!(crate::transcode::verify(&s, &crate::job("verify", 1)).await, Err(crate::jobs::JobError::Retry(_))));
        assert!(one::<bool>(&s, "SELECT damaged IS NULL AND checked_at IS NULL FROM history WHERE id = 1"));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 0);
    }

    #[test]
    fn a_failed_transcode_waits_for_retry() {
        let s = crate::test_state();
        s.set_setting("transcode_codec", "hevc").unwrap();
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, file) VALUES
                (1, 'chan', 0, 'done', 'a.mp4'), (2, 'chan', 0, 'done', 'b.mp4'), (3, 'chan', 0, 'done', 'c.mp4');
             INSERT INTO jobs(id, kind, history_id, state, created_at, updated_at) VALUES
                (1, 'transcode', 1, 'failed', 0, 0), (2, 'transcode_now', 2, 'failed', 0, 0), (3, 'previews', 3, 'failed', 0, 0);",
        );
        let transcodes = "SELECT group_concat(history_id || state) FROM (SELECT * FROM jobs WHERE kind LIKE 'transcode%' ORDER BY id)";
        super::queue_checks(&s);
        assert_eq!(one::<String>(&s, transcodes), "1failed,2failed,3queued");
        // without its failed job the next night tries again
        crate::seed(&s, "DELETE FROM jobs WHERE id = 1");
        super::queue_checks(&s);
        assert_eq!(one::<String>(&s, transcodes), "2failed,3queued,1queued");
    }

    fn rec(id: i64, age_days: i64, gb: i64, watched_days_ago: Option<i64>) -> Candidate {
        let now = 100 * DAY;
        Candidate { id, since: now - age_days * DAY, bytes: gb * 1_000_000_000, watched_at: watched_days_ago.map(|d| now - d * DAY) }
    }

    #[test]
    fn lets_go_of_what_the_rules_say() {
        use Reason::*;
        let four = || vec![rec(1, 1, 5, None), rec(2, 3, 5, Some(10)), rec(3, 10, 5, None), rec(4, 40, 5, None)];
        let two = || vec![rec(1, 1, 5, Some(10)), rec(2, 40, 5, None)];
        let none = Policy::default();
        let watched = Policy { watched_days: Some(7), ..none };
        let sizes = |gb: [i64; 3], watched| vec![rec(1, 1, gb[0], None), rec(2, 2, gb[1], watched), rec(3, 3, gb[2], None)];
        let max_30 = Policy { max_gb: Some(30.0), ..none };
        let off = Policy { keep_days: Some(0), keep_last: Some(0), max_gb: Some(0.0), watched_days: Some(0) };
        let service = Policy { keep_days: Some(30), keep_last: Some(1), ..none };
        for (why, policy, recordings, gone) in [
            ("no rules", none, four(), vec![]),
            ("older than 30 days", Policy { keep_days: Some(30), ..none }, four(), vec![(4, KeepDays(30))]),
            (
                "older than anything is",
                Policy { keep_days: Some(106_751_991_167_301), watched_days: Some(i64::MAX), ..none },
                four(),
                vec![],
            ),
            ("all but the last two", Policy { keep_last: Some(2), ..none }, four(), vec![(3, KeepLast(2)), (4, KeepLast(2))]),
            ("over 12 GB", Policy { max_gb: Some(12.0), ..none }, four(), vec![(3, MaxGb(12.0)), (4, MaxGb(12.0))]),
            ("watched a week ago", watched, four(), vec![(2, WatchedDays(7))]),
            (
                "one that was watched leaves room for an older one",
                Policy { keep_last: Some(2), ..watched },
                four(),
                vec![(2, WatchedDays(7)), (4, KeepLast(2))],
            ),
            (
                "an older, smaller one that would still fit goes too",
                max_30,
                sizes([12, 25, 10], None),
                vec![(2, MaxGb(30.0)), (3, MaxGb(30.0))],
            ),
            (
                "the newest stays even when it alone is over the limit",
                max_30,
                sizes([43, 20, 8], None),
                vec![(2, MaxGb(30.0)), (3, MaxGb(30.0))],
            ),
            (
                "one that was watched takes no room",
                Policy { max_gb: Some(30.0), ..watched },
                sizes([12, 25, 10], Some(10)),
                vec![(2, WatchedDays(7))],
            ),
            ("a limit of zero is none", off, two(), vec![]),
            ("a channel without limits has its service's", none.or(&service), two(), vec![(2, KeepDays(30))]),
            ("a channel's 0 stands against its service's limit", off.or(&service), two(), vec![]),
        ] {
            assert_eq!(expired(&policy, &recordings, 100 * DAY), gone, "{why}");
        }
    }

    #[test]
    fn cleanup_leaves_the_only_copy_and_what_anyone_starred() {
        let db = crate::db::test_db();
        db.execute_batch(
            "INSERT INTO history(id, login, started_at, status, file, source_gone_at) VALUES
                (1, 'yt:a', 10, 'done', 'a.mp4', NULL), (2, 'yt:a', 20, 'done', 'b.mp4', 30), (3, 'vexa', 10, 'done', 'c.mp4', 30),
                (4, 'vexa', 20, 'done', 'd.mp4', NULL), (5, 'kick:moss', 10, 'done', 'e.mp4', 30);
             INSERT INTO stars(viewer, history_id) VALUES ('sso:vic', 4);",
        )
        .unwrap();
        // a Twitch or Kick VOD running out is what happens to all of them: those recordings are cleaned up like any other
        for (login, ids) in [("yt:a", [1]), ("vexa", [3]), ("kick:moss", [5])] {
            assert_eq!(super::candidates(&db, login).unwrap().iter().map(|c| c.id).collect::<Vec<_>>(), ids, "{login}");
        }
    }

    #[test]
    fn cleanup_leaves_what_is_starred_or_in_a_link_that_works() {
        for (why, sql, kept) in crate::db::KEEPING {
            let db = crate::db::test_db();
            db.execute_batch("INSERT INTO history(id, login, started_at, status, file) VALUES (1, 'vexa', 10, 'done', 'a.mp4')").unwrap();
            db.execute_batch(sql).unwrap();
            assert_eq!(super::candidates(&db, "vexa").unwrap().is_empty(), kept, "{why}");
        }
    }

    #[test]
    fn counts_a_downloaded_vods_age_from_its_download() {
        let db = crate::db::test_db();
        // a stream from 40 days ago, downloaded an hour ago from its VOD, and one recorded 40 days ago
        let (old, fresh) = (now() - 40 * DAY, now() - 3600);
        db.execute(
            "INSERT INTO history(id, login, started_at, status, file, downloaded_at) VALUES (1, 'vexa', ?1, 'done', 'a.mp4', ?2), (2, 'vexa', ?1, 'done', 'b.mp4', NULL)",
            params![old, fresh],
        )
        .unwrap();
        let candidates = super::candidates(&db, "vexa").unwrap();
        // newest first, and "older than 30 days" lets only the one recorded then go
        assert_eq!(candidates.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(expired(&Policy { keep_days: Some(30), ..Default::default() }, &candidates, now()), [(2, Reason::KeepDays(30))]);
    }

    #[tokio::test]
    async fn marks_recordings_whose_vod_is_gone() {
        use crate::twitch::tests::{data, mock_app};
        use serde_json::json;
        let (s, _) = mock_app(|req| match req {
            // Twitch still has v1 and not v2; Kick has `there`, not `unknown`, and fails for the third
            r if r.contains("/helix/videos?id=") => data(json!([{ "id": "v1", "stream_id": "s1", "created_at": "2026-10-30T19:00:00Z" }])),
            r if r.contains("/api/v1/video/there") => (200, json!({ "uuid": "there", "deleted_at": null, "is_pruned": false })),
            r if r.contains("/api/v1/video/unknown") => (404, json!({ "message": "No query results" })),
            _ => (500, json!("down")),
        })
        .await;
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, vod_id) VALUES (1, 'vexa', 10, 'done', 'v1'), (2, 'vexa', 20, 'done', 'v2'),
                (3, 'kick:moss', 30, 'done', 'there'), (4, 'kick:moss', 40, 'done', 'unknown'), (5, 'kick:moss', 50, 'done', 'failing'),
                (6, 'vexa', 60, 'done', NULL);
             -- marked on an earlier day, by an answer that was wrong or before the VOD came back
             UPDATE history SET source_gone_at = 5, source_checked_at = 5 WHERE id IN (1, 3);
             UPDATE history SET source_gone_at = 7, source_checked_at = 7 WHERE id = 4;",
        );
        super::check_vods(&s).await;
        let ids = |column: &str| {
            one::<String>(&s, &format!("SELECT group_concat(id) FROM (SELECT id FROM history WHERE {column} IS NOT NULL ORDER BY id)"))
        };
        // a VOD that is there again loses its mark; one still gone keeps the day it was first missed
        assert_eq!(ids("source_gone_at"), "2,4");
        assert_eq!(one::<i64>(&s, "SELECT source_gone_at FROM history WHERE id = 4"), 7);
        // the one whose request failed says nothing, but counts as looked at: the next days start with others, so a
        // service that keeps failing doesn't use up the day's hundred
        assert_eq!(ids("source_checked_at"), "1,2,3,4,5");
        assert_eq!(one::<Option<i64>>(&s, "SELECT source_gone_at FROM history WHERE id = 5"), None);
        // no entry and no notification, unlike a video removed from YouTube
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 0);
    }

    #[test]
    fn forecasts_when_the_disk_is_full() {
        let gb = 1_000_000_000;
        assert_eq!(days_until_full(&[(0, 100 * gb), (DAY, 90 * gb)]), None); // too few samples
        let shrinking = [(0, 100 * gb), (DAY, 90 * gb), (2 * DAY, 80 * gb)];
        assert_eq!(days_until_full(&shrinking).map(f64::round), Some(8.0));
        assert_eq!(days_until_full(&[(0, 80 * gb), (DAY, 90 * gb), (2 * DAY, 90 * gb)]), None); // growing
    }

    #[test]
    fn finds_the_files_of_a_recording() {
        let stem = "Vexa_2026-10-30_21-10-14";
        for name in [stem, "Vexa_2026-10-30_21-10-14.mp4", "Vexa_2026-10-30_21-10-14.previews", "Vexa_2026-10-30_21-10-14_clip_0-35.mp4"] {
            assert!(belongs(name, stem), "{name}");
        }
        assert!(!belongs("Vexa_2026-10-30_21-10-145.mp4", stem));
        assert!(!belongs("tvshow.nfo", stem));
    }

    #[test]
    fn a_removed_recording_leaves_nothing_for_the_next_with_its_id() {
        let s = crate::test_state();
        crate::seed(&s, "INSERT INTO history(id, login, started_at, status) VALUES (1, 'chan', 0, 'failed')");
        s.skip_fetch.lock().unwrap().insert(1);
        s.stop_join.lock().unwrap().insert(1);
        s.activity("recording_failed", "chan", Some(1), "Chan: recording failed".into());
        super::forget(&s, 1).unwrap();
        assert!(s.skip_fetch.lock().unwrap().is_empty() && s.stop_join.lock().unwrap().is_empty());
        // the entry stays, without a link to a recording that isn't its own
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity WHERE history_id IS NULL"), 1);
    }
}
