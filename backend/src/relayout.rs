//! Moves saved recordings to where the current root folders and name templates put them: a preview of what would move,
//! and one `relayout` job per recording. The job notes where it moves the files (a `swap` in `jobs.arg`, so everything
//! else leaves the recording alone, `cut_pending!`) before it touches them, and finishes from there after a restart.

use crate::{
    Platform, St, Step,
    jobs::{self, Job, JobError},
    naming, now,
    storage::{self, Working},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Why a recording stays where it is for now; moved once that is over and the move runs again.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// Still recording or being saved.
    Recording,
    /// In the trash: a restore and the purge look for its `.trash/<id>` above its stored path, and a restore brings the
    /// files back under their names there, so neither may change.
    Trash,
    /// In the archive folder, which has a layout of its own.
    Archive,
    /// Another job waits or runs for it, or its files still have to follow a cut.
    Busy,
    /// Its file isn't there (a disk that isn't mounted, say).
    Missing,
    /// Its service isn't installed, whose name may be part of the folder.
    Service,
    /// The root folder it goes to isn't there: made again, it would be on the disk below the mount point.
    Root,
}

#[derive(PartialEq, Debug)]
pub enum Plan {
    /// Where the settings put it already.
    Stays,
    /// To this path (its video, or its folder of parts); `copy` when that is on another disk.
    Moves {
        to: PathBuf,
        copy: bool,
    },
    LeftOut(Why),
}

/// What the decision needs to know of a recording, from its row and the disk.
pub struct Facts<'a> {
    pub file: &'a Path,
    pub status: &'a str,
    pub trashed: bool,
    pub archived: bool,
    pub busy: bool,
    pub exists: bool,
    /// Its file is its folder of parts: joining them failed.
    pub folder: bool,
    /// The root folder it goes to is there.
    pub root: bool,
    /// Its service is installed.
    pub service: bool,
}

/// Where a recording goes. `wanted` is its folder by the templates (`Layout::path`), or a numbered one (` (2)`) where an
/// earlier recording had that name: one that is numbered already counts as in place. `free` says whether a folder name is
/// free for it.
pub fn decide(f: &Facts, wanted: &Path, same_disk: impl FnOnce() -> bool, free: impl Fn(&Path) -> bool) -> Plan {
    if let Some(why) = left_out(f) {
        return Plan::LeftOut(why);
    }
    if in_place(&base(f.file, f.folder), wanted) {
        return Plan::Stays;
    }
    let dir = (1..).map(|n| naming::numbered(wanted, n)).find(|dir| free(dir)).unwrap();
    Plan::Moves { to: video(&dir, f.file, f.folder), copy: !same_disk() }
}

fn left_out(f: &Facts) -> Option<Why> {
    if matches!(f.status, "recording" | "processing") {
        Some(Why::Recording)
    } else if f.trashed {
        Some(Why::Trash)
    } else if f.archived {
        Some(Why::Archive)
    } else if f.busy {
        Some(Why::Busy)
    } else if !f.exists {
        Some(Why::Missing)
    } else if !f.service {
        Some(Why::Service)
    } else if !f.root {
        Some(Why::Root)
    } else {
        None
    }
}

/// A recording's folder as the templates name it: its video without the extension, or its folder of parts.
fn base(file: &Path, folder: bool) -> PathBuf {
    file.with_file_name(storage::stem(file, folder))
}

fn in_place(base: &Path, wanted: &Path) -> bool {
    let (Some(name), Some(want)) = (base.file_name(), wanted.file_name()) else { return false };
    let number = name
        .to_string_lossy()
        .strip_prefix(&format!("{} (", want.to_string_lossy()))
        .and_then(|n| n.strip_suffix(')')?.parse::<u32>().ok());
    base.parent() == wanted.parent() && (name == want || number.is_some_and(|n| n >= 2))
}

/// The recording's file in the folder `dir` would name: its video with the extension it has, or the folder itself.
fn video(dir: &Path, file: &Path, folder: bool) -> PathBuf {
    match file.extension().filter(|_| !folder) {
        Some(ext) => naming::beside(dir, &ext.to_string_lossy()),
        None => dir.to_path_buf(),
    }
}

/// A recording as the move reads it.
struct Recording {
    id: i64,
    login: String,
    name: String,
    title: String,
    game: String,
    stream_id: String,
    quality: String,
    started_at: i64,
    status: String,
    file: PathBuf,
    trashed: bool,
    busy: bool,
    bytes: i64,
}

/// Recordings with a file; `?1` is a channel or NULL, `?2` one recording or NULL. The first category is the one the
/// recording began with, which its name was given.
const RECORDINGS: &str = "SELECT h.id, h.login, COALESCE(h.display_name, h.login), COALESCE(h.title, ''),
        COALESCE((SELECT game_name FROM stream_events e WHERE e.history_id = h.id ORDER BY e.at, e.id LIMIT 1), ''),
        COALESCE(h.stream_id, h.vod_id, ''), COALESCE(h.quality, ''), h.started_at, h.status, h.file, h.deleted_at IS NOT NULL,
        h.id IN (SELECT history_id FROM jobs WHERE state IN ('queued', 'running')
           UNION SELECT history_id FROM jobs WHERE state != 'done' AND arg ->> '$.swap' IS NOT NULL
           UNION SELECT arg ->> '$.swap.second' FROM jobs WHERE state != 'done' AND arg ->> '$.swap.second' IS NOT NULL),
        COALESCE(h.bytes, 0)
     FROM history h WHERE h.file IS NOT NULL AND (?1 IS NULL OR h.login = ?1) AND (?2 IS NULL OR h.id = ?2) ORDER BY h.id";

fn recordings(db: &Connection, channel: Option<&str>, id: Option<i64>) -> rusqlite::Result<Vec<Recording>> {
    db.prepare(RECORDINGS)?
        .query_map(params![channel, id], |r| {
            Ok(Recording {
                id: r.get(0)?,
                login: r.get(1)?,
                name: r.get(2)?,
                title: r.get(3)?,
                game: r.get(4)?,
                stream_id: r.get(5)?,
                quality: r.get(6)?,
                started_at: r.get(7)?,
                status: r.get(8)?,
                file: PathBuf::from(r.get::<_, String>(9)?),
                trashed: r.get(10)?,
                busy: r.get(11)?,
                bytes: r.get(12)?,
            })
        })?
        .collect()
}

/// Plans with the settings as they are: each channel's root and its service's templates are read once.
struct Planner<'a> {
    s: &'a St,
    folders: storage::Folders,
    layouts: HashMap<String, naming::Layout>,
    /// Which roots are there (`Folders::there`).
    there: HashMap<PathBuf, bool>,
}

impl<'a> Planner<'a> {
    fn new(s: &'a St) -> Self {
        Planner { s, folders: storage::Folders::read(s), layouts: HashMap::new(), there: HashMap::new() }
    }

    /// Reads the disk: not on an async thread.
    fn plan(&mut self, r: &Recording) -> Plan {
        let s = self.s;
        let layout = self
            .layouts
            .entry(r.login.clone())
            .or_insert_with(|| naming::Layout::of(s, Platform::of(&r.login), storage::root_of_channel(s, &r.login)));
        let at = crate::local(r.started_at);
        let wanted = layout.path(&naming::Fields {
            platform: Platform::of(&r.login),
            channel: &r.name,
            login: &r.login,
            title: &r.title,
            game: &r.game,
            stream_id: &r.stream_id,
            quality: &r.quality,
            at,
        });
        let facts = Facts {
            file: &r.file,
            status: &r.status,
            trashed: r.trashed,
            archived: self.folders.archived(Some(&r.file)) == Some(true),
            busy: r.busy,
            exists: r.file.try_exists().unwrap_or(false),
            folder: r.file.is_dir(),
            root: *self.there.entry(layout.root.clone()).or_insert_with(|| self.folders.there(s, &layout.root)),
            service: !matches!(Platform::of(&r.login), Platform::Missing(_)),
        };
        let same_disk = || {
            let there = wanted.ancestors().find(|dir| dir.is_dir());
            there.zip(r.file.parent()).is_some_and(|(there, here)| storage::same_disk(here, there))
        };
        decide(&facts, &wanted, same_disk, |dir| free(s, dir))
    }
}

/// Whether nothing on the disk or in the database goes by the recording name `dir`: a folder of parts, a video or anything
/// named after it, nor a recording in the trash, which would come back over it.
fn free(s: &St, dir: &Path) -> bool {
    !naming::on_disk(dir) && !naming::named(&s.db.lock().unwrap(), dir, None).unwrap_or(true)
}

/// How many recordings would go into a folder.
#[derive(Serialize)]
pub struct Folder {
    pub path: String,
    pub count: usize,
}

/// How many recordings stay where they are for now, and why.
#[derive(Serialize)]
pub struct Reason {
    pub why: Why,
    pub count: usize,
}

/// What a move to the current folders would do, before anything is touched.
#[derive(Serialize, Default)]
pub struct Preview {
    /// Recordings that would move, and their size.
    pub moving: usize,
    pub bytes: i64,
    /// Of those, the ones going to another disk: a copy, then the originals go.
    pub copying: usize,
    /// Recordings where the settings put them already.
    pub staying: usize,
    /// The folders they would go to, the most first.
    pub folders: Vec<Folder>,
    pub left_out: Vec<Reason>,
}

/// What a move of all recordings, or of `channel`'s, would do, and the recordings it would move. Reads the disk: not on an
/// async thread.
pub fn preview(s: &St, channel: Option<&str>) -> rusqlite::Result<(Preview, Vec<i64>)> {
    let rows = recordings(&s.db.lock().unwrap(), channel, None)?;
    let mut planner = Planner::new(s);
    let (mut out, mut ids) = (Preview::default(), Vec::new());
    let (mut folders, mut reasons) = (HashMap::<PathBuf, usize>::new(), HashMap::<Why, usize>::new());
    for r in &rows {
        match planner.plan(r) {
            Plan::Stays => out.staying += 1,
            Plan::LeftOut(why) => *reasons.entry(why).or_default() += 1,
            Plan::Moves { to, copy } => {
                ids.push(r.id);
                out.moving += 1;
                out.bytes += r.bytes;
                out.copying += copy as usize;
                *folders.entry(to.parent().unwrap_or(Path::new("")).to_path_buf()).or_default() += 1;
            }
        }
    }
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.folders = folders.into_iter().map(|(path, count)| Folder { path: path.to_string_lossy().into_owned(), count }).collect();
    let mut reasons: Vec<_> = reasons.into_iter().collect();
    reasons.sort_by_key(|(why, _)| *why as u8);
    out.left_out = reasons.into_iter().map(|(why, count)| Reason { why, count }).collect();
    Ok((out, ids))
}

/// Queues a move for each recording that `preview` says moves, and says how many. Reads the disk: not on an async thread.
pub fn start(s: &St, channel: Option<&str>) -> rusqlite::Result<usize> {
    let (_, ids) = preview(s, channel)?;
    let arg = serde_json::json!(Arg { run: now(), channel: channel.map(String::from), ..Default::default() }).to_string();
    // one that got another job since keeps it: the next move takes it along
    jobs::enqueue_all_with(s, "relayout", &ids, &arg)
}

/// Whether the recording's files are moving to the current folders right now.
pub fn running(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE history_id = ?1 AND kind = 'relayout' AND state = 'running')", [id], |r| r.get(0))
}

/// What a move's job keeps in `jobs.arg`.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Arg {
    /// When the move it is part of was started: the last one of a run tells Activity how it went.
    run: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<String>,
    /// Where the files go. Noted before the first one moves, and from then on the job only finishes.
    #[serde(skip_serializing_if = "Option::is_none")]
    swap: Option<Swap>,
    /// The recording points to its new place.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    moved: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct Swap {
    from: PathBuf,
    to: PathBuf,
    folder: bool,
    /// The tables point to `to`.
    #[serde(default)]
    pointed: bool,
    /// The files went to another disk as copies: once the tables point to them, what is still at `from` are the
    /// originals. After a rename it is the recording itself, should the renames not have reached the disk.
    #[serde(default)]
    copied: bool,
}

impl Swap {
    /// Whether what is at the new place, with the video no longer at its old one, is only half a copy: then the old one's
    /// disk is away. A renamed video is whole.
    async fn half(&self, s: &St, id: i64) -> rusqlite::Result<bool> {
        let bytes: i64 = s.db.lock().unwrap().query_row("SELECT COALESCE(bytes, 0) FROM history WHERE id = ?1", [id], |r| r.get(0))?;
        let there = if self.folder { s.folder_size(&self.to).await } else { self.to.metadata().map_or(0, |m| m.len()) };
        Ok(self.to.exists() && (there as i64) < bytes)
    }

    /// Whether a run that was stopped got to the files: the video goes first, and is at its new place from then on
    /// (`half`). With the video still at the old place too, what is at the new one may be another recording's, which
    /// took the name between the note and the first file: then nothing has moved.
    fn begun(&self, s: &St, id: i64) -> rusqlite::Result<bool> {
        if self.pointed || self.from.symlink_metadata().is_err() {
            return Ok(self.pointed || self.to.symlink_metadata().is_ok());
        }
        Ok(self.to.symlink_metadata().is_ok() && !naming::named(&s.db.lock().unwrap(), &self.to.with_file_name(self.stems().1), Some(id))?)
    }

    fn stems(&self) -> (String, String) {
        (storage::stem(&self.from, self.folder), storage::stem(&self.to, self.folder))
    }

    /// Each file still at the old place with its new path, the video first.
    fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        let (old, new) = self.stems();
        let (Some(from), Some(to)) = (self.from.parent(), self.to.parent()) else { return Vec::new() };
        let mut files = storage::files_of(from, &old);
        files.sort_by_key(|f| *f != self.from);
        files.into_iter().map(|f| (f.clone(), renamed(&f, &old, &new, to))).collect()
    }
}

/// `file`, named after the recording `old`, as the recording `new`'s in `to`.
fn renamed(file: &Path, old: &str, new: &str, to: &Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    to.join(format!("{new}{}", name.strip_prefix(old).unwrap_or(&name)))
}

/// Moves a recording to the current folders. One whose place changed since the move was asked for goes to the new one;
/// one that stays, or is left out by now, is left alone.
pub async fn run(s: &St, job: &Job) -> Result<(), JobError> {
    let mut arg: Arg = serde_json::from_str(job.arg.as_deref().unwrap_or("{}"))?;
    let result = relayout(s, job, &mut arg).await;
    // one that is tried again isn't over yet
    if !matches!(result, Err(JobError::Retry(_))) {
        tell(s, job, &arg);
    }
    result
}

async fn relayout(s: &St, job: &Job, arg: &mut Arg) -> Result<(), JobError> {
    let id = job.history_id;
    if !s.begin_progress(id, Step::Moving) {
        return Err(JobError::Retry("A clip is being cut from the recording".into()));
    }
    let _moving = Working(s, id, Step::Moving);
    // a disk that isn't there (yet, after a restart) looks as if the files had left it, also where its mount point has the
    // folder they were in; with nothing at the new place either, the video is gone and the move with it
    if let Some(swap) = arg.swap.as_ref().filter(|swap| !swap.pointed && swap.from.symlink_metadata().is_err())
        && (!swap.from.parent().is_some_and(Path::is_dir) || swap.half(s, id).await?)
    {
        return Err(JobError::Retry(format!("{} isn't there", swap.from.display())));
    }
    let noted = match arg.swap.clone() {
        Some(swap) if swap.begun(s, id)? => Some(swap),
        _ => None,
    };
    let swap = match noted {
        Some(swap) => swap,
        // nothing has moved yet: decided (again) with the settings as they are now
        None => {
            let st = s.clone();
            // while its root isn't there an earlier note stays: half a copy may be at that place, for the next try to replace
            arg.swap = tokio::task::spawn_blocking(move || plan_one(&st, id)).await??;
            // gone with its recording
            if !crate::jobs::note(&s.db.lock().unwrap(), job, arg)? {
                return Ok(());
            }
            let Some(swap) = arg.swap.clone() else { return Ok(()) };
            swap
        }
    };
    follow(s, job, arg, &swap).await?;
    let from = swap.from.clone();
    let st = s.clone();
    tokio::task::spawn_blocking(move || remove_empty(&st, &from)).await.map_err(|e| JobError::Retry(e.to_string()))?;
    crate::library::write_nfo(s, id).await;
    s.changed("history");
    Ok(())
}

fn plan_one(s: &St, id: i64) -> Result<Option<Swap>, JobError> {
    let Some(mut r) = recordings(&s.db.lock().unwrap(), None, Some(id))?.pop() else { return Ok(None) };
    // only with its own move: no other job runs meanwhile (`jobs::CLAIMABLE`), and one that waits finds it at its new place
    r.busy = false;
    match Planner::new(s).plan(&r) {
        Plan::Moves { to, .. } => Ok(Some(Swap { folder: r.file.is_dir(), from: r.file, to, pointed: false, copied: false })),
        // its disk may only be late, as right after a boot
        Plan::LeftOut(Why::Root) => Err(JobError::Retry(format!("{} isn't there", storage::root_of_channel(s, &r.login).display()))),
        Plan::Stays | Plan::LeftOut(_) => Ok(None),
    }
}

/// Moves the files, points the tables to them, then removes what is left of the originals. Each step may have been done
/// before, by a run that was stopped.
async fn follow(s: &St, job: &Job, arg: &mut Arg, swap: &Swap) -> Result<(), JobError> {
    let id = job.history_id;
    let pairs = swap.pairs();
    let originals_left = if swap.pointed {
        swap.copied
    } else {
        let (st, list) = (s.clone(), pairs.clone());
        let began = std::time::Instant::now();
        let copied = move |done, total| st.set_copied(id, Step::Moving, done, total, began);
        // both there: a stopped run was copying to another disk; the copies are made again, whole
        let copying = swap.from.symlink_metadata().is_ok() && swap.to.symlink_metadata().is_ok();
        let moved = tokio::task::spawn_blocking(move || {
            if copying {
                return storage::copy_files(&list, copied).map(|()| true);
            }
            // a move replaces what is in the way, and nothing of this recording is at these names yet
            if let Some((_, to)) = list.iter().find(|(_, to)| to.symlink_metadata().is_ok()) {
                return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} is there already", to.display())));
            }
            storage::move_files(&list, copied)
        })
        .await
        .map_err(|e| JobError::Retry(e.to_string()))?;
        let left = match moved {
            Ok(left) => left,
            Err(e) => return Err(undo(s, job, arg, swap, e)),
        };
        // the renames on the disk before the tables point to them
        for file in [&swap.from, &swap.to] {
            crate::cut::sync_folder(file);
        }
        point(s, job, arg, left).map_err(|e| JobError::Retry(e.to_string()))?;
        left
    };
    if originals_left {
        let originals: Vec<PathBuf> = pairs.into_iter().map(|(from, _)| from).collect();
        tokio::task::spawn_blocking(move || {
            for f in originals {
                // the recording points to the copies: one that stays takes space, nothing more
                if let Err(e) = storage::remove_tree(&f) {
                    warn!("relayout: {} was copied but stays where it was: {e}", f.display());
                }
            }
        })
        .await
        .map_err(|e| JobError::Retry(e.to_string()))?;
    }
    Ok(())
}

/// A move that failed with its video still at the old place and none at the new one is over: the moves and copies made
/// went back, and the recording stays where it was. Otherwise it is tried again until its files are where the job noted.
fn undo(s: &St, job: &Job, arg: &mut Arg, swap: &Swap, e: std::io::Error) -> JobError {
    error!("relayout of recording {}: {e}", job.history_id);
    if swap.from.symlink_metadata().is_err() || swap.to.symlink_metadata().is_ok() {
        return JobError::Retry(e.to_string());
    }
    arg.swap = None;
    match crate::jobs::note(&s.db.lock().unwrap(), job, arg) {
        Ok(_) => JobError::Fatal(e.to_string()),
        Err(db) => JobError::Retry(db.to_string()),
    }
}

/// Points the recording, its parts and its clips to the new place, and notes that with the job, in one transaction.
fn point(s: &St, job: &Job, arg: &mut Arg, copied: bool) -> rusqlite::Result<()> {
    let Some(swap) = arg.swap.as_mut() else { return Ok(()) };
    swap.pointed = true;
    swap.copied = copied;
    let swap = swap.clone();
    arg.moved = true;
    let (old, new) = swap.stems();
    let (from, to) = (swap.from.with_file_name(&old), swap.to.with_file_name(&new));
    let id = job.history_id;
    let path = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut db = s.db.lock().unwrap();
    let tx = db.transaction()?;
    tx.execute("UPDATE history SET file = ?2 WHERE id = ?1", params![id, path(swap.to.clone())])?;
    let parts: Vec<(i64, String)> = tx
        .prepare("SELECT idx, dir FROM recording_parts WHERE history_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (idx, dir) in parts {
        // the folder the video was joined from, gone once it was: its parts were in it
        if let Ok(below) = Path::new(&dir).strip_prefix(&from) {
            tx.execute("UPDATE recording_parts SET dir = ?3 WHERE history_id = ?1 AND idx = ?2", params![id, idx, path(to.join(below))])?;
        }
    }
    let clips: Vec<(i64, String)> = tx
        .prepare("SELECT id, file FROM clips WHERE history_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (clip, file) in clips {
        let file = PathBuf::from(file);
        let beside =
            file.parent() == swap.from.parent() && file.file_name().and_then(|n| n.to_str()).is_some_and(|n| storage::belongs(n, &old));
        if let (true, Some(dir)) = (beside, swap.to.parent()) {
            tx.execute("UPDATE clips SET file = ?2 WHERE id = ?1", params![clip, path(renamed(&file, &old, &new, dir))])?;
        }
    }
    tx.execute("UPDATE jobs SET arg = ?2 WHERE id = ?1", params![job.id, serde_json::json!(arg).to_string()])?;
    tx.commit()
}

/// Removes the folders the recording `file` was in that are empty now, up to the root or archive folder they are in. A
/// file outside them all leaves its folders alone: which of them Tapedeck made isn't known.
fn remove_empty(s: &St, file: &Path) {
    let storage::Folders { roots, archive } = storage::Folders::read(s);
    let all: Vec<PathBuf> = roots.into_iter().chain(archive).collect();
    let Some(root) = storage::root_of(file, &all).map(|i| &all[i]) else { return };
    for dir in file.ancestors().skip(1).take_while(|dir| *dir != root && !all.iter().any(|r| r == dir)) {
        match std::fs::remove_dir(dir) {
            Ok(()) => info!("relayout: removed the empty folder {}", dir.display()),
            // removed by a run that was stopped
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => break,
        }
    }
}

/// The last move of a run says in Activity how many recordings it moved.
fn tell(s: &St, job: &Job, arg: &Arg) {
    let counted = s.db.lock().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE kind = 'relayout' AND id != ?1 AND state IN ('queued', 'running')
                         AND arg ->> '$.run' = ?2 AND arg ->> '$.channel' IS ?3),
                (SELECT COUNT(*) FROM jobs WHERE kind = 'relayout' AND arg ->> '$.run' = ?2 AND arg ->> '$.channel' IS ?3
                         AND arg ->> '$.moved'),
                (SELECT COALESCE(display_name, login) FROM history WHERE login = ?3 ORDER BY id DESC LIMIT 1)",
        params![job.id, arg.run, arg.channel],
        |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?)),
    );
    let Ok((false, moved @ 1.., name)) = counted else { return };
    let recordings = storage::recordings(moved as usize);
    let text = match (&arg.channel, name) {
        (Some(_), Some(name)) => format!("{name}: moved {recordings} to the current folders"),
        _ => format!("Moved {recordings} to the current folders"),
    };
    s.activity("moved", arg.channel.as_deref().unwrap_or(""), None, text);
}

#[cfg(test)]
mod tests {
    use super::{Facts, Plan, Why, decide};
    use crate::{St, jobs::Job, one, seed, test_library};
    use std::path::{Path, PathBuf};

    fn facts(file: &Path) -> Facts<'_> {
        Facts { file, status: "done", trashed: false, archived: false, busy: false, exists: true, folder: false, root: true, service: true }
    }

    #[test]
    fn reads_the_library_without_going_through_all_jobs_for_each_recording() {
        let plan = crate::plan_of(&crate::db::test_db(), super::RECORDINGS);
        // the first category alone, which has an index
        assert_eq!(plan.iter().filter(|step| step.contains("CORRELATED")).count(), 1, "{plan:#?}");
        assert!(plan.iter().any(|step| step.contains("stream_events_history")), "{plan:#?}");
    }

    #[test]
    fn decides_where_a_recording_goes() {
        let root = PathBuf::from("rec");
        let wanted = root.join("Twitch").join("Chan").join("Chan_1");
        let old = root.join("Twitch").join("Twitch").join("Chan").join("Chan_1.mp4");
        let free = |_: &Path| true;
        let moves = |to: PathBuf, copy: bool| Plan::Moves { to, copy };
        assert_eq!(decide(&facts(&old), &wanted, || true, free), moves(wanted.with_file_name("Chan_1.mp4"), false));
        // in place, also numbered where an earlier recording had the name: neither goes on to the next free name
        assert_eq!(decide(&facts(&wanted.with_file_name("Chan_1.mp4")), &wanted, || panic!(), |_| false), Plan::Stays);
        assert_eq!(decide(&facts(&wanted.with_file_name("Chan_1 (3).mp4")), &wanted, || true, free), Plan::Stays);
        assert!(matches!(decide(&facts(&wanted.with_file_name("Chan_1 (x).mp4")), &wanted, || true, free), Plan::Moves { .. }));
        // a name taken by something else: the next one free, with the video's own extension
        let taken = |dir: &Path| dir.file_name().unwrap() != "Chan_1";
        assert_eq!(
            decide(&facts(&old.with_extension("ts")), &wanted, || true, taken),
            moves(wanted.with_file_name("Chan_1 (2).ts"), false)
        );
        // another disk: a copy
        assert_eq!(decide(&facts(&old), &wanted, || false, free), moves(wanted.with_file_name("Chan_1.mp4"), true));
        // a folder of parts moves as one, without an extension
        let folder = old.with_file_name("Chan_1");
        let parts = Facts { folder: true, ..facts(&folder) };
        assert_eq!(decide(&parts, &wanted, || true, free), moves(wanted.clone(), false));

        let left = |f: Facts| decide(&f, &wanted, || true, free);
        assert_eq!(left(Facts { status: "recording", ..facts(&old) }), Plan::LeftOut(Why::Recording));
        assert_eq!(left(Facts { status: "processing", ..facts(&old) }), Plan::LeftOut(Why::Recording));
        assert_eq!(left(Facts { trashed: true, exists: false, ..facts(&old) }), Plan::LeftOut(Why::Trash));
        assert_eq!(left(Facts { archived: true, ..facts(&old) }), Plan::LeftOut(Why::Archive));
        // a job waiting or running, or a cut whose files still have to follow
        assert_eq!(left(Facts { busy: true, ..facts(&old) }), Plan::LeftOut(Why::Busy));
        assert_eq!(left(Facts { exists: false, ..facts(&old) }), Plan::LeftOut(Why::Missing));
        // a failed one whose video was saved moves like any other
        assert!(matches!(left(Facts { status: "failed", ..facts(&old) }), Plan::Moves { .. }));
    }

    const STARTED: i64 = 1_790_000_000;

    fn path(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// Chan's recording `id`, saved as `file` with its chat, previews and a clip, and its part and clip in the tables.
    fn saved(s: &St, id: i64, file: &Path) {
        let dir = file.parent().unwrap();
        let stem = file.file_stem().unwrap().to_string_lossy();
        std::fs::create_dir_all(dir.join(format!("{stem}.previews"))).unwrap();
        std::fs::write(file, b"video").unwrap();
        std::fs::write(dir.join(format!("{stem}.chat.jsonl")), b"chat").unwrap();
        std::fs::write(dir.join(format!("{stem}.previews/sheet001.jpg")), b"sheet").unwrap();
        std::fs::write(dir.join(format!("{stem}_clip_0-5.mp4")), b"clip").unwrap();
        let db = s.db.lock().unwrap();
        db.execute(
            "INSERT INTO history(id, login, display_name, title, quality, stream_id, started_at, ended_at, status, file, bytes)
             VALUES (?1, 'chan', 'Chan', 'Boss rush', 'best', 's1', ?2, ?2 + 60, 'done', ?3, 5)",
            rusqlite::params![id, STARTED + id, path(file)],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recording_parts(history_id, idx, dir, started_at, ended_at) VALUES (?1, 1, ?2, ?3, ?3 + 60)",
            rusqlite::params![id, path(&dir.join(&*stem).join("p1")), STARTED + id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO clips(history_id, start, end, file, created_at) VALUES (?1, 0, 5, ?2, 0)",
            rusqlite::params![id, path(&dir.join(format!("{stem}_clip_0-5.mp4")))],
        )
        .unwrap();
    }

    /// Where the default templates put Chan's recording `id`, without an extension.
    fn wanted(root: &Path, id: i64) -> PathBuf {
        let at = crate::local(STARTED + id);
        root.join("Twitch").join("Chan").join(format!("Chan_{}", at.strftime("%Y-%m-%d_%H-%M-%S")))
    }

    fn numbered(dir: &Path, n: u32, ext: &str) -> PathBuf {
        dir.with_file_name(format!("{} ({n}).{ext}", dir.file_name().unwrap().to_string_lossy()))
    }

    /// The names of the files of the recording `stem` in `dir`.
    fn files(dir: &Path, stem: &str) -> Vec<String> {
        let mut names: Vec<String> =
            crate::storage::files_of(dir, stem).iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// Runs the queued moves, as the job worker would.
    async fn run_jobs(s: &St) {
        let queued: Vec<(i64, i64, Option<String>)> =
            s.db.lock()
                .unwrap()
                .prepare("SELECT id, history_id, arg FROM jobs WHERE kind = 'relayout' AND state = 'queued' ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        for (id, history_id, arg) in queued {
            seed(s, &format!("UPDATE jobs SET state = 'running' WHERE id = {id}"));
            let job = Job { id, kind: "relayout".into(), history_id, progress: 0, arg };
            let state = if super::run(s, &job).await.is_ok() { "done" } else { "failed" };
            seed(s, &format!("UPDATE jobs SET state = '{state}' WHERE id = {id}"));
        }
    }

    #[test]
    fn a_recording_whose_service_isnt_installed_stays() {
        let (s, root) = test_library("relayout-missing-service");
        saved(&s, 1, &root.join("Somewhere").join("old.mp4"));
        seed(&s, "UPDATE history SET login = 'zx:chan'");
        let (preview, ids) = super::preview(&s, None).unwrap();
        assert_eq!((preview.moving, ids.len(), preview.left_out.len()), (0, 0, 1));
        assert_eq!((preview.left_out[0].why, preview.left_out[0].count), (Why::Service, 1));
    }

    #[tokio::test]
    async fn moves_a_recording_with_its_files_and_tables_once() {
        let (s, root) = test_library("relayout-moves");
        let old = root.join("Twitch").join("Twitch").join("Chan");
        saved(&s, 1, &old.join("old.mp4"));
        // a folder below the root with something else in it stays
        std::fs::write(root.join("Twitch").join("keep.txt"), b"x").unwrap();

        let (preview, ids) = super::preview(&s, None).unwrap();
        assert_eq!((preview.moving, preview.bytes, preview.copying, preview.staying, ids), (1, 5, 0, 0, vec![1]));
        assert_eq!(preview.folders[0].path, path(wanted(&root, 1).parent().unwrap()));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0, "a preview changes nothing");
        assert!(old.join("old.mp4").exists());

        assert_eq!(super::start(&s, None).unwrap(), 1);
        // one that has begun isn't trashed under it
        seed(&s, "UPDATE jobs SET state = 'running'");
        assert_eq!(crate::storage::trash(&s, 1).await, Err(crate::storage::BUSY.into()));
        seed(&s, "UPDATE jobs SET state = 'queued'");
        // a job queued since waits for the move to end, and doesn't keep it from moving
        crate::jobs::enqueue(&s, "previews", 1).unwrap();
        run_jobs(&s).await;
        seed(&s, "DELETE FROM jobs WHERE kind = 'previews'");
        let new = wanted(&root, 1);
        let (dir, stem) = (new.parent().unwrap(), new.file_name().unwrap().to_string_lossy());
        let names = files(dir, &stem);
        assert_eq!(
            names,
            [format!("{stem}.chat.jsonl"), format!("{stem}.mp4"), format!("{stem}.previews"), format!("{stem}_clip_0-5.mp4")]
        );
        assert_eq!(std::fs::read(dir.join(format!("{stem}.previews/sheet001.jpg"))).unwrap(), b"sheet");
        assert_eq!(one::<String>(&s, "SELECT file FROM history"), path(&crate::naming::beside(&new, "mp4")));
        assert_eq!(one::<String>(&s, "SELECT dir FROM recording_parts"), path(&new.join("p1")));
        assert_eq!(one::<String>(&s, "SELECT file FROM clips"), path(&dir.join(format!("{stem}_clip_0-5.mp4"))));
        // the old folders it left empty go, but not one with something else in it, nor the root
        assert!(!old.exists() && !old.parent().unwrap().exists());
        assert!(root.join("Twitch").join("keep.txt").exists() && root.exists());
        assert_eq!(one::<String>(&s, "SELECT text FROM activity"), "Moved 1 recording to the current folders");
        assert!(s.progress.lock().unwrap().is_empty());

        // again: nothing to move
        let (preview, _) = super::preview(&s, None).unwrap();
        assert_eq!((preview.moving, preview.staying), (0, 1));
        assert_eq!(super::start(&s, None).unwrap(), 0);
    }

    #[tokio::test]
    async fn leaves_out_what_is_busy_trashed_or_archived_and_numbers_a_taken_name() {
        let (s, root) = test_library("relayout-left-out");
        let old = root.join("old");
        for id in 1..=5 {
            saved(&s, id, &old.join(format!("r{id}.mp4")));
        }
        // 1 is being saved, 2 has a job waiting, 3 is in the trash, 4's file is gone, 5 moves; the archive folder has 6
        seed(
            &s,
            "UPDATE history SET status = 'processing' WHERE id = 1; UPDATE history SET deleted_at = 1 WHERE id = 3;
             INSERT INTO jobs(kind, history_id, created_at, updated_at) VALUES ('previews', 2, 0, 0);",
        );
        std::fs::remove_file(old.join("r4.mp4")).unwrap();
        let archive = root.parent().unwrap().join("archive");
        s.set_setting("archive_path", &path(&archive)).unwrap();
        saved(&s, 6, &archive.join("Chan").join("r6.mp4"));
        // where 5 would go is another file's name, and a recording in the trash has the next one
        let new = wanted(&root, 5);
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(crate::naming::beside(&new, "mp4"), b"another").unwrap();
        seed(&s, &format!("UPDATE history SET file = '{}' WHERE id = 3", path(&numbered(&new, 2, "mp4"))));

        let (preview, ids) = super::preview(&s, None).unwrap();
        let left: Vec<(Why, usize)> = preview.left_out.iter().map(|r| (r.why, r.count)).collect();
        assert_eq!(left, [(Why::Recording, 1), (Why::Trash, 1), (Why::Archive, 1), (Why::Busy, 1), (Why::Missing, 1)]);
        assert_eq!(ids, [5]);
        assert_eq!(super::start(&s, None).unwrap(), 1);
        run_jobs(&s).await;
        assert!(numbered(&new, 3, "mp4").exists() && std::fs::read(crate::naming::beside(&new, "mp4")).unwrap() == b"another");
        assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 5"), path(&numbered(&new, 3, "mp4")));
        // the others are where they were, the trashed one's path too
        assert!(old.join("r1.mp4").exists() && old.join("r2.mp4").exists() && archive.join("Chan").join("r6.mp4").exists());
        assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 3"), path(&numbered(&new, 2, "mp4")));
    }

    #[tokio::test]
    async fn nothing_moves_to_a_root_that_isnt_there() {
        let (s, root) = test_library("relayout-root-away");
        let from = root.join("old").join("old.mp4");
        saved(&s, 1, &from);
        super::start(&s, None).unwrap();
        // its disk isn't mounted when the job runs: made here, the folder would be on the one below
        let away = root.with_file_name("nas").join("rec");
        s.set_setting("download_path", &path(&away)).unwrap();
        run_jobs(&s).await;
        assert!(from.exists() && !away.parent().unwrap().exists());
        assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), from);
        assert_eq!(one::<String>(&s, "SELECT state FROM jobs"), "failed", "it says so, and is tried again");
        assert_eq!(one::<Option<String>>(&s, "SELECT arg ->> '$.swap' FROM jobs"), None, "nothing is pending, so it can be removed");

        let left: Vec<Why> = super::preview(&s, None).unwrap().0.left_out.iter().map(|r| r.why).collect();
        assert_eq!(left, [Why::Root]);
        // nor is it with its mount point alone, an empty folder though the tables have a recording in it
        std::fs::create_dir_all(&away).unwrap();
        crate::saved(&s, 2, "chan", 0, &away.join("there.mp4"));
        seed(&s, "DELETE FROM jobs");
        assert_eq!(super::start(&s, None).unwrap(), 0);
        std::fs::write(away.join("there.mp4"), b"video").unwrap();
        assert_eq!(super::start(&s, None).unwrap(), 2);
        seed(&s, "DELETE FROM history WHERE id = 2");
        std::fs::remove_dir_all(away.parent().unwrap()).unwrap();

        // a move that was stopped may have left half a copy there: noted until the disk is back, the copy is made anew
        // instead of keeping the name from the recording
        seed(&s, "DELETE FROM jobs");
        let to = crate::naming::beside(&wanted(&away, 1), "mp4");
        stopped(&s, &from, &to, false);
        run_jobs(&s).await;
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&to, b"vid").unwrap();
        seed(&s, "UPDATE jobs SET state = 'queued'");
        run_jobs(&s).await;
        assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), to);
        assert_eq!(std::fs::read(&to).unwrap(), b"video");
        assert!(!from.exists());
    }

    #[tokio::test]
    async fn moves_one_channel_and_a_folder_of_parts() {
        let (s, root) = test_library("relayout-channel");
        saved(&s, 1, &root.join("old").join("one.mp4"));
        saved(&s, 2, &root.join("old").join("two.mp4"));
        seed(&s, "UPDATE history SET login = 'other' WHERE id = 2");
        // joining 1 failed: it is its folder of parts
        let parts = root.join("old").join("one");
        std::fs::create_dir_all(parts.join("p1")).unwrap();
        std::fs::write(parts.join("p1").join("index.m3u8"), b"x").unwrap();
        std::fs::remove_file(root.join("old").join("one.mp4")).unwrap();
        seed(&s, &format!("UPDATE history SET status = 'failed', file = '{}' WHERE id = 1", path(&parts)));

        assert_eq!(super::preview(&s, Some("chan")).unwrap().1, [1]);
        assert_eq!(super::start(&s, Some("chan")).unwrap(), 1);
        run_jobs(&s).await;
        let new = wanted(&root, 1);
        assert!(new.join("p1").join("index.m3u8").exists() && !parts.exists());
        assert_eq!(one::<String>(&s, "SELECT file FROM history WHERE id = 1"), path(&new));
        assert_eq!(one::<String>(&s, "SELECT dir FROM recording_parts WHERE history_id = 1"), path(&new.join("p1")));
        assert!(root.join("old").join("two.mp4").exists());
        assert_eq!(one::<String>(&s, "SELECT text FROM activity"), "Chan: moved 1 recording to the current folders");
    }

    /// The job of a move of recording 1 that stopped with its `swap` noted, as a restart finds it.
    fn stopped(s: &St, from: &Path, to: &Path, pointed: bool) {
        let arg =
            serde_json::json!({ "run": 1, "swap": { "from": from, "to": to, "folder": false, "pointed": pointed, "copied": pointed } });
        crate::exec(
            s,
            "INSERT INTO jobs(kind, history_id, state, arg, created_at, updated_at) VALUES ('relayout', 1, 'queued', ?1, 0, 0)",
            [arg.to_string()],
        );
    }

    #[tokio::test]
    async fn a_restart_finishes_a_move_wherever_it_stopped() {
        for stop in ["noted", "renaming", "copied", "pointed"] {
            let (s, root) = test_library(&format!("relayout-restart-{stop}"));
            let from = root.join("old").join("old.mp4");
            saved(&s, 1, &from);
            let to = crate::naming::beside(&wanted(&root, 1), "mp4");
            let swap = super::Swap { from: from.clone(), to: to.clone(), folder: false, pointed: false, copied: false };
            let copy = |pairs: &[(PathBuf, PathBuf)]| crate::storage::copy_files(pairs, |_, _| {}).unwrap();
            match stop {
                // nothing moved yet
                "noted" => {}
                // the video renamed, the rest still at the old place
                "renaming" => {
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    std::fs::rename(&from, &to).unwrap();
                }
                // everything copied to another disk, the row still at the old place
                "copied" => copy(&swap.pairs()),
                // the row points to the copies, the originals are still there
                _ => {
                    copy(&swap.pairs());
                    seed(&s, &format!("UPDATE history SET file = '{}'", path(&to)));
                }
            }
            stopped(&s, &from, &to, stop == "pointed");
            // meanwhile nothing else moves or deletes it
            assert_eq!(crate::storage::trash(&s, 1).await, Err(crate::storage::BUSY.into()), "{stop}");
            run_jobs(&s).await;
            // exactly one copy of each file, at the place the row names
            assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), to, "{stop}");
            assert_eq!(files(to.parent().unwrap(), &to.file_stem().unwrap().to_string_lossy()).len(), 4, "{stop}");
            assert_eq!(std::fs::read(&to).unwrap(), b"video");
            assert!(files(from.parent().unwrap(), "old").is_empty(), "{stop}");
            assert!(!from.parent().unwrap().exists(), "{stop}");
            assert_eq!(one::<String>(&s, "SELECT state FROM jobs"), "done", "{stop}");
        }
    }

    #[tokio::test]
    async fn a_restart_never_deletes_files_a_lost_rename_left_or_a_missing_disk_hides() {
        // pointed after renames that didn't reach the disk: what is at the old place is the recording itself
        let (s, root) = test_library("relayout-lost-rename");
        let from = root.join("old").join("old.mp4");
        saved(&s, 1, &from);
        let to = crate::naming::beside(&wanted(&root, 1), "mp4");
        seed(&s, &format!("UPDATE history SET file = '{}'", path(&to)));
        let arg = serde_json::json!({ "run": 1, "swap": { "from": &from, "to": &to, "folder": false, "pointed": true } });
        seed(
            &s,
            &format!(
                "INSERT INTO jobs(kind, history_id, state, arg, created_at, updated_at) VALUES ('relayout', 1, 'queued', '{arg}', 0, 0)"
            ),
        );
        run_jobs(&s).await;
        assert_eq!(files(from.parent().unwrap(), "old").len(), 4);

        // the old disk isn't there yet, whether or not its mount point has the folder: tried again later, the row left
        // alone, since what is at the new place may be half a copy
        for folder in [false, true] {
            let (s, root) = test_library(&format!("relayout-disk-away-{folder}"));
            let from = root.join("away").join("old").join("old.mp4");
            let row = "INSERT INTO history(id, login, started_at, status, bytes, file) VALUES (1, 'chan', 0, 'done', 5, ";
            seed(&s, &format!("{row}'{}')", path(&from)));
            if folder {
                std::fs::create_dir_all(from.parent().unwrap()).unwrap();
            }
            let to = crate::naming::beside(&wanted(&root, 1), "mp4");
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, b"vid").unwrap();
            stopped(&s, &from, &to, false);
            run_jobs(&s).await;
            assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), from, "{folder}");
            assert_ne!(one::<String>(&s, "SELECT state FROM jobs"), "done", "{folder}");
        }
    }

    #[tokio::test]
    async fn a_move_ends_once_its_video_is_gone_from_both_places() {
        let (s, root) = test_library("relayout-gone");
        let from = root.join("old").join("old.mp4");
        saved(&s, 1, &from);
        stopped(&s, &from, &crate::naming::beside(&wanted(&root, 1), "mp4"), false);
        std::fs::remove_file(&from).unwrap();
        run_jobs(&s).await;
        assert_eq!(one::<String>(&s, "SELECT state FROM jobs"), "done");
        assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), from);
        assert_eq!(crate::storage::remove(&s, 1).await, Ok(()), "a pending move would keep it in the Library for good");
    }

    #[tokio::test]
    async fn a_stopped_move_leaves_a_name_another_recording_took_since() {
        let (s, root) = test_library("relayout-taken");
        let from = root.join("old").join("old.mp4");
        saved(&s, 1, &from);
        // stopped before its first file moved
        let to = crate::naming::beside(&wanted(&root, 1), "mp4");
        stopped(&s, &from, &to, false);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&to, b"another").unwrap();
        seed(&s, &format!("INSERT INTO history(id, login, started_at, status, file) VALUES (2, 'chan', 0, 'done', '{}')", path(&to)));
        run_jobs(&s).await;
        assert_eq!(std::fs::read(&to).unwrap(), b"another");
        let moved = numbered(&wanted(&root, 1), 2, "mp4");
        assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history WHERE id = 1")), moved);
        assert_eq!(std::fs::read(&moved).unwrap(), b"video");
        assert!(!from.exists());
    }

    #[tokio::test]
    async fn a_move_that_fails_leaves_the_recording_where_it_was() {
        let (s, root) = test_library("relayout-fails");
        let from = root.join("old").join("old.mp4");
        saved(&s, 1, &from);
        // a file where the new folder would go
        let folder = wanted(&root, 1).parent().unwrap().to_path_buf();
        std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
        std::fs::write(&folder, b"in the way").unwrap();
        assert_eq!(super::start(&s, None).unwrap(), 1);
        run_jobs(&s).await;
        assert_eq!(one::<String>(&s, "SELECT state FROM jobs"), "failed");
        assert_eq!(one::<Option<String>>(&s, "SELECT arg ->> '$.swap' FROM jobs"), None, "nothing is pending");
        assert_eq!(PathBuf::from(one::<String>(&s, "SELECT file FROM history")), from);
        assert_eq!(files(from.parent().unwrap(), "old").len(), 4);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 0);
    }
}
