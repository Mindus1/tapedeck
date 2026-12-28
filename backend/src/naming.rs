//! Where a new recording goes: a folder template per service and one file name template, filled with the
//! stream's tags. Every value is made safe as a file name, so a title can't add folders or break a path.

use crate::Platform;
use jiff::ZonedDateTime;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

pub const DEFAULT_FOLDER: &str = "{service}/{channel}";
pub const DEFAULT_FILE: &str = "{channel}_{date}_{time}";
/// The settings rows, exported with the backup.
pub fn setting_keys() -> Vec<String> {
    let folders = Platform::all().into_iter().filter_map(|p| p.setting("folder_template"));
    std::iter::once("filename_template".to_string()).chain(folders).collect()
}
pub const TAGS: [&str; 15] = [
    "channel",
    "login",
    "service",
    "title",
    "game",
    "date",
    "time",
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "stream_id",
    "quality",
];

/// What a stream's tags are filled with.
pub struct Fields<'a> {
    pub platform: Platform,
    /// The channel's folder name (`display_name`).
    pub channel: &'a str,
    pub login: &'a str,
    pub title: &'a str,
    pub game: &'a str,
    pub stream_id: &'a str,
    pub quality: &'a str,
    pub at: ZonedDateTime,
}

/// Where a service's new recordings go: below `root`, by the templates set in Settings.
pub struct Layout {
    pub root: PathBuf,
    /// Empty: right in `root`.
    pub folder: String,
    pub file: String,
}

impl Layout {
    pub fn of(s: &crate::St, platform: Platform, root: PathBuf) -> Layout {
        Layout { root, folder: folder_template(s, platform), file: file_template(s) }
    }

    /// A new recording's folder (joined later into `<folder>.mp4`), not taken by an earlier one.
    pub fn place(&self, db: &Connection, f: &Fields) -> rusqlite::Result<PathBuf> {
        unique(db, self.path(f))
    }

    /// Where the templates put a recording's folder, taken or not.
    pub fn path(&self, f: &Fields) -> PathBuf {
        self.root.join(relative(&self.folder, &self.file, f))
    }
}

pub fn file_template(s: &crate::St) -> String {
    s.setting("filename_template").filter(|t| !t.trim().is_empty()).unwrap_or_else(|| DEFAULT_FILE.into())
}

pub fn folder_template(s: &crate::St, platform: Platform) -> String {
    platform.setting("folder_template").and_then(|key| s.setting(&key)).unwrap_or_else(|| DEFAULT_FOLDER.into())
}

/// What `folder` and `file` make of a sample stream on `platform`, as the settings page shows it.
pub fn example(platform: Platform, folder: &str, file: &str) -> String {
    let [channel, login, title, game, stream_id] = platform.example();
    let f = Fields { platform, channel, login, title, game, stream_id, quality: "best", at: crate::local(crate::now()) };
    let path = relative(folder, if file.trim().is_empty() { DEFAULT_FILE } else { file }, &f);
    format!("{}.mp4", path.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("/"))
}

fn value(tag: &str, f: &Fields) -> Option<String> {
    let at = |format: &str| f.at.strftime(format).to_string();
    Some(match tag {
        "channel" => f.channel.to_string(),
        // keys other than Twitch's have a prefix (`yt:`, `kick:` …), and `:` has no place in a file name
        "login" => f.login.split_once(':').map_or(f.login, |(_, id)| id).to_string(),
        "service" => f.platform.name().to_string(),
        "title" => f.title.to_string(),
        "game" => f.game.to_string(),
        "stream_id" => f.stream_id.to_string(),
        "quality" => f.quality.to_string(),
        "date" => at("%Y-%m-%d"),
        "time" => at("%H-%M-%S"),
        "year" => at("%Y"),
        "month" => at("%m"),
        "day" => at("%d"),
        "hour" => at("%H"),
        "minute" => at("%M"),
        "second" => at("%S"),
        _ => return None,
    })
}

/// The template with each `{tag}` filled; a value's slashes can't start a folder. Unknown tags stay as
/// written (`unknown_tags` reports them when a template is saved).
fn fill(template: &str, f: &Fields) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out += &rest[..open];
        let after = &rest[open + 1..];
        match after.find('}').and_then(|close| Some((close, value(&after[..close], f)?))) {
            Some((close, v)) => {
                out += &v.replace(['/', '\\'], "_");
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

/// A name Windows keeps for a device, whatever follows its first dot: a share it serves can't hold a `CON.mp4`.
fn device_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |port: &str| base.strip_prefix(port).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"));
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// One folder or file name that works on every file system: no reserved or control characters, no trailing
/// dots or spaces (Windows and SMB drop them), no device's name, at most 120 bytes.
fn component(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let mut end = name.len().min(120);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let name = name[..end].trim_end_matches([' ', '.']).trim_start();
    if device_name(name) { format!("{name}_") } else { name.to_string() }
}

/// A new recording's path below the download folder, without an extension: the folder template's parts
/// (split at `/`) and the file name. A file name that comes out empty (a tag without a value) falls back to
/// the default one.
pub fn relative(folder: &str, file: &str, f: &Fields) -> PathBuf {
    let mut path: PathBuf = fill(folder, f).split(['/', '\\']).map(component).filter(|c| !c.is_empty() && c != "." && c != "..").collect();
    // a dot in the name would end up as the extension (see `beside`); the recording's MP4 is named after it. And with a dot
    // or `_clip_` it could read as a file of the recording that is called what comes before that (`storage::belongs`), as
    // its own clips would with `_clip` at its end.
    let name = |template: &str| {
        let name = component(&fill(template, f)).replace('.', "_").replace("_clip_", "_clip-");
        match name.strip_suffix("_clip") {
            Some(start) => format!("{start}-clip"),
            None => name,
        }
    };
    let own = name(file);
    path.push(if own.is_empty() { name(DEFAULT_FILE) } else { own });
    path
}

/// The tags in `template` that don't exist.
pub fn unknown_tags(template: &str) -> Vec<String> {
    let mut unknown = Vec::new();
    let mut rest = template;
    while let Some((tag, after)) = rest.split_once('{').and_then(|(_, after)| after.split_once('}')) {
        if !TAGS.contains(&tag) {
            unknown.push(format!("{{{tag}}}"));
        }
        rest = after;
    }
    unknown
}

/// `path` with `.ext` added, also when its name has dots of its own (where `with_extension` would cut it).
pub fn beside(path: &Path, ext: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{ext}"));
    name.into()
}

/// `path` (a recording's folder, and later `<path>.mp4`), or with ` (2)`, ` (3)` … when a template
/// without a time made it the name of an earlier recording: one on the disk, or one in the trash, which would come
/// back over it.
pub fn unique(db: &Connection, path: PathBuf) -> rusqlite::Result<PathBuf> {
    for n in 1.. {
        let free = numbered(&path, n);
        if !on_disk(&free) && !named(db, &free, None)? {
            return Ok(free);
        }
    }
    unreachable!()
}

/// Whether anything on the disk goes by the recording name `dir` (a path without an extension): its folder of parts,
/// its video, or a file named after it (`storage::belongs`), which would count as the new recording's. A name is free
/// when this and `named` both say no. `symlink_metadata` also finds a name whose case differs, on a disk that doesn't
/// tell them apart.
pub fn on_disk(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.symlink_metadata().is_ok()
        || beside(dir, "mp4").symlink_metadata().is_ok()
        || dir.parent().is_some_and(|parent| !crate::storage::files_of(parent, &name).is_empty())
}

/// Whether a recording other than `except` goes by the name `dir`, as its folder of parts or its video.
// ponytail: a scan of `history` per name asked; an index on `file` if previews of big libraries get slow
pub fn named(db: &Connection, dir: &Path, except: Option<i64>) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE id IS NOT ?2 AND (file = ?1 OR substr(file, 1, length(?1) + 1) = ?1 || '.'))",
        params![dir.to_string_lossy(), except],
        |r| r.get(0),
    )
}

/// `path` as the `n`th recording of that name: itself for the first, ` (2)`, ` (3)` … after it.
pub fn numbered(path: &Path, n: u32) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if n == 1 { path.to_path_buf() } else { path.with_file_name(format!("{name} ({n})")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(title: &str) -> Fields<'_> {
        Fields {
            platform: Platform::YouTube,
            channel: "@LofiGirl",
            login: "yt:UCSJ4gkVC6NrvII8umztf0Ow",
            title,
            game: "Music",
            stream_id: "jfKfPfyJRdk",
            quality: "best",
            at: jiff::civil::date(2026, 11, 1).at(20, 5, 9, 0).to_zoned_datetime(jiff::tz::TimeZone::system()).unwrap(),
        }
    }

    fn path(folder: &str, file: &str, title: &str) -> String {
        relative(folder, file, &fields(title)).to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn fills_folder_and_file_templates() {
        assert_eq!(path(DEFAULT_FOLDER, DEFAULT_FILE, ""), "YouTube/@LofiGirl/@LofiGirl_2026-11-01_20-05-09");
        assert_eq!(
            path("{year}/{month}", "{day} {hour}{minute}{second} {login} [{quality}] {stream_id}", ""),
            "2026/11/01 200509 UCSJ4gkVC6NrvII8umztf0Ow [best] jfKfPfyJRdk"
        );
        assert_eq!(path("", "{game} - {title}", "lofi radio"), "Music - lofi radio");
    }

    #[test]
    fn keeps_names_safe_on_every_file_system() {
        // a title's slashes don't make folders, reserved characters go, dots can't become an extension
        assert_eq!(path("{service}", "{title}", "Q&A: AMA / v1.2?"), "YouTube/Q&A_ AMA _ v1_2_");
        assert_eq!(path("../{channel}/./", "{title}", "x"), "@LofiGirl/x");
        assert_eq!(path("a", "{title} ", "ends with dots..."), "a/ends with dots");
        // a name Windows keeps for a device, as a folder or a file, with or without something after a dot
        assert_eq!(path("{title}", "{title}", "nul"), "nul_/nul_");
        assert_eq!(path("COM1.old/LPT0", "{title}", "Con.cert"), "COM1.old_/LPT0/Con_cert_");
        assert_eq!(path("", "{title}", "Console"), "Console");
        // nor what a clip's name goes on with after its recording's: this one would go to the trash with `Foo`
        assert_eq!(path("", "{title}", "Foo_clip_night"), "Foo_clip-night");
        // as would this one's own clips, `Foo_clip_clip_0-5.mp4`
        assert_eq!(path("", "{title}", "Foo_clip"), "Foo-clip");
        assert_eq!(path("", "{title}", "Foo_clip_clip"), "Foo_clip-clip");
        let long = "ü".repeat(100);
        assert_eq!(path("", "{title}", &long).len(), 120); // 60 two-byte letters, not split in half
        // an empty name falls back to the default one; an unknown tag stays as written
        assert_eq!(path("", "{title}", ""), "@LofiGirl_2026-11-01_20-05-09");
        assert_eq!(path("", "{titel}", ""), "{titel}");
        // and has no dot either, also where the channel's own name has one
        let dotted = Fields { channel: "example.tv/news", ..fields("") };
        assert_eq!(relative("", "{title}", &dotted), Path::new("example_tv_news_2026-11-01_20-05-09"));
    }

    #[test]
    fn shows_examples_per_service() {
        assert!(example(Platform::Kick, DEFAULT_FOLDER, "{login}").ends_with("Kick/xQc/xqc.mp4"));
        assert!(example(Platform::Twitch, "", "{login}_{service}") == "vexaplays_Twitch.mp4");
        assert!(example(Platform::Other, DEFAULT_FOLDER, "{login}").ends_with("Other/Somebody/example_tv-somebody.mp4"));
        assert_eq!(Platform::Other.setting("folder_template").as_deref(), Some("folder_template_other"));
    }

    #[test]
    fn reports_unknown_tags() {
        assert!(unknown_tags(DEFAULT_FOLDER).is_empty() && unknown_tags(DEFAULT_FILE).is_empty());
        assert_eq!(unknown_tags("{channel}_{datum}/{titel}"), ["{datum}", "{titel}"]);
        assert!(unknown_tags("no tags {").is_empty());
    }

    #[test]
    fn numbers_a_name_already_taken() {
        let dir = crate::test_dir("naming");
        let rec = dir.join("@LofiGirl_v1.2");
        assert_eq!(beside(&rec, "mp4"), dir.join("@LofiGirl_v1.2.mp4"));
        let db = crate::db::test_db();
        assert_eq!(unique(&db, rec.clone()).unwrap(), rec);
        std::fs::create_dir(&rec).unwrap(); // a recording still in parts
        std::fs::write(dir.join("@LofiGirl_v1.2 (2).mp4"), "").unwrap(); // one already joined
        assert_eq!(unique(&db, rec.clone()).unwrap(), dir.join("@LofiGirl_v1.2 (3)"));
        // one in the trash: its files aren't there, but they would come back over a recording of that name
        db.execute(
            "INSERT INTO history(login, file, started_at, status, deleted_at) VALUES ('chan', ?1, 0, 'done', 1)",
            [dir.join("@LofiGirl_v1.2 (3).mp4").to_string_lossy()],
        )
        .unwrap();
        assert_eq!(unique(&db, rec.clone()).unwrap(), dir.join("@LofiGirl_v1.2 (4)"));
    }
}
