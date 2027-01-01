//! Services that aren't built in: a program and a manifest in `CONFIG_DIR/extensions/<id>/`, written by anyone in any
//! language (docs/extensions.md). `process` talks to the program that knows which channels are live, `capture` runs the one
//! that sends a stream's video, `chat` the one that sends what is written beside it. All run with Tapedeck's rights, so what
//! they send is checked like any other input.

mod capture;
mod chat;
mod process;
pub mod store;

use capture::Running;
pub use capture::{asks_to_renew, end, overdue, spawn, told_to_end};
pub use chat::chat_loop;
#[cfg(fuzzing)]
pub use chat::parse_message;
pub use process::{Program, hide, status};

use crate::St;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The version of what Tapedeck and an extension say to each other.
pub const API: u32 = 1;
/// What describes an installed extension, in its folder.
const INSTALLED: &str = "installed.json";

/// A text for people: one for every language, or one for each.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Text {
    Any(String),
    ByLanguage(BTreeMap<String, String>),
}

impl Text {
    /// With each of its texts changed by `change`.
    fn map(self, change: impl Fn(&str) -> String) -> Text {
        match self {
            Text::Any(text) => Text::Any(change(&text)),
            Text::ByLanguage(texts) => Text::ByLanguage(texts.into_iter().map(|(language, text)| (language, change(&text))).collect()),
        }
    }

    fn all(&self) -> Vec<&str> {
        match self {
            Text::Any(text) => vec![text],
            Text::ByLanguage(texts) => texts.values().map(String::as_str).collect(),
        }
    }

    /// For what the server itself writes: the English one, else any.
    fn english(&self) -> &str {
        match self {
            Text::Any(text) => text,
            Text::ByLanguage(texts) => texts.get("en").or(texts.values().next()).map_or("", String::as_str),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    /// Never sent to the browser, only whether there is one.
    Secret,
    /// An address whose password is masked.
    Proxy,
}

/// A setting of the extension's own.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Field {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub label: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Text>,
}

/// A service's mark, drawn as the built-in ones are: one shape in one color.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Icon {
    /// The `d` of an SVG path, on a grid of 24 by 24.
    pub path: String,
    /// `#rrggbb`
    #[serde(default)]
    pub color: Option<String>,
}

impl Icon {
    fn valid(&self) -> bool {
        let drawn = |c: char| c.is_ascii_digit() || "MLHVCSQTAZmlhvcsqtaze+-., ".contains(c);
        let hex = |color: &str| color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit());
        self.path.starts_with(['M', 'm'])
            && self.path.len() <= 8000
            && self.path.chars().all(drawn)
            && self.color.as_deref().is_none_or(hex)
    }
}

/// What an extension says about its service.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Manifest {
    pub api: u32,
    /// The service's name in the API and in its settings' keys.
    pub id: String,
    /// What its channels' keys start with, before the colon.
    pub prefix: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<Icon>,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// A channel's page, with `{channel}`.
    #[serde(default)]
    pub channel_url: Option<String>,
    pub qualities: Vec<String>,
    #[serde(default)]
    pub categories: bool,
    /// Whether its program reads the chat (`program chat`).
    #[serde(default)]
    pub chat: bool,
    /// The title a stream has while its service doesn't tell one, with `{channel}`.
    #[serde(default)]
    pub placeholder_title: Option<String>,
    #[serde(default)]
    pub about: Option<Text>,
    #[serde(default)]
    pub settings: Vec<Field>,
    /// What to call the reasons a stream is on but can't be recorded.
    #[serde(default)]
    pub held: BTreeMap<String, Text>,
    /// `prefix` with its colon.
    #[serde(skip)]
    pub key_prefix: String,
}

impl PartialEq for Manifest {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// The settings of Tapedeck's own start with these (`<word>_`), so no service can go by one of them: its settings would be
/// theirs.
const OWN_SETTINGS: [&str; 34] = [
    "admin",
    "ai",
    "archive",
    "backup",
    "budget",
    "chat",
    "client",
    "download",
    "eventsub",
    "extension",
    "filename",
    "folder",
    "log",
    "maintained",
    "max",
    "missing",
    "nfo",
    "notify",
    "oauth",
    "oidc",
    "poll",
    "previews",
    "push",
    "retention",
    "root",
    "rules",
    "service",
    "sites",
    "transcode",
    "transcribe",
    "twitch",
    "viewer",
    "whisper",
    "youtube",
];

/// Words an extension's id would be mixed up with: the sections of Settings, where a service has one by its id, too (web:
/// `OwnSection`), and what the API has below `/extensions/`.
const PLACES: [&str; 12] = [
    "overview",
    "recording",
    "extensions",
    "library",
    "notifications",
    "access",
    "appearance",
    "system",
    "settings",
    "available",
    "catalogs",
    "reload",
];

fn valid_host(host: &str) -> bool {
    host.contains('.') && host.len() <= 253 && host.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-".contains(c))
}

pub fn plain(text: &str, longest: usize) -> bool {
    !text.trim().is_empty() && text.len() <= longest && !text.chars().any(char::is_control)
}

impl Manifest {
    /// Whether it can be installed beside `others`, the manifests of the other installed extensions; why not, else.
    pub fn check(&self, others: &[&Manifest]) -> Result<(), String> {
        let built_in = super::Platform::BUILT_IN;
        if self.api != API {
            return Err(format!("It needs a {} Tapedeck", if self.api > API { "newer" } else { "older" }));
        }
        let taken = OWN_SETTINGS.iter().chain(&PLACES).any(|word| *word == self.id);
        if !super::valid_id(&self.id) || taken || built_in.iter().any(|p| p.id() == self.id) {
            return Err(format!("\"{}\" can't be an extension's id", self.id));
        }
        if !super::valid_prefix(&self.prefix) || built_in.iter().any(|p| p.prefix().strip_suffix(':') == Some(&self.prefix)) {
            return Err(format!("\"{}\" can't be an extension's prefix", self.prefix));
        }
        if !plain(&self.name, 60) {
            return Err("Its name is empty or too long".into());
        }
        if self.icon.as_ref().is_some_and(|icon| !icon.valid()) {
            return Err("icon has to be an SVG path of up to 8000 characters, and its color like #1a2b3c".into());
        }
        if let Some(host) = self.hosts.iter().find(|h| !valid_host(h) || built_in.iter().any(|p| p.hosts().iter().any(|own| on(h, own)))) {
            return Err(format!("\"{host}\" can't be an extension's domain"));
        }
        for other in others.iter().filter(|other| other.id != self.id) {
            let taken = |what: &str| Err(format!("{} has the same {what}", other.name));
            if other.prefix == self.prefix {
                return taken("prefix");
            }
            if self.hosts.iter().any(|h| other.hosts.iter().any(|theirs| on(h, theirs) || on(theirs, h))) {
                return taken("domain");
            }
        }
        if self.channel_url.as_ref().is_some_and(|url| !url.starts_with("https://") || !url.contains("{channel}") || !plain(url, 500)) {
            return Err("channel_url has to be an https:// address with {channel}".into());
        }
        if self.qualities.first().is_none_or(|q| q != "best") || !self.qualities.iter().all(|q| plain(q, 20)) {
            return Err("qualities has to begin with \"best\"".into());
        }
        let valid_key = |key: &str| {
            key.starts_with(|c: char| c.is_ascii_lowercase())
                && key.len() <= 32
                && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        let keys: std::collections::HashSet<&str> = self.settings.iter().map(|f| f.key.as_str()).collect();
        if keys.len() < self.settings.len() || !keys.iter().all(|key| valid_key(key)) {
            return Err("Each of its settings needs a key of its own, in small letters".into());
        }
        let texts =
            self.settings.iter().flat_map(|f| std::iter::once(&f.label).chain(&f.hint)).chain(self.held.values()).chain(&self.about);
        if texts.flat_map(Text::all).any(|text| text.len() > 4000) {
            return Err("One of its texts is too long".into());
        }
        Ok(())
    }

    /// The setting its field `key` is kept in.
    pub fn setting(&self, key: &str) -> String {
        format!("{}_{key}", self.id)
    }

    /// A channel's key.
    pub fn key(&self, channel: &str) -> String {
        format!("{}:{channel}", self.prefix)
    }

    /// Whether an address belongs to it.
    pub fn owns(&self, address: &str) -> bool {
        let address = address.trim();
        let with_scheme = if address.contains("://") { address.to_string() } else { format!("https://{address}") };
        let host = reqwest::Url::parse(&with_scheme).ok().and_then(|url| url.host_str().map(|h| h.trim_end_matches('.').to_string()));
        host.is_some_and(|host| self.hosts.iter().any(|domain| on(&host, domain)))
    }
}

/// Whether `host` is `domain` or one of its subdomains.
fn on(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
}

/// Whether a channel can be called this, after its prefix.
pub fn valid_channel(channel: &str) -> bool {
    (1..=64).contains(&channel.len()) && channel.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// What is installed, as its folder says.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Installed {
    pub version: String,
    /// The address of the catalog it came from, which its updates come from too; none for one put there by hand.
    #[serde(default)]
    pub catalog: Option<String>,
    pub manifest: Manifest,
}

pub fn folder(config_dir: &Path) -> PathBuf {
    config_dir.join("extensions")
}

/// An extension's program: `<version>/program`, or `program.exe` where that is what runs.
fn program(dir: &Path, version: &str) -> PathBuf {
    let plain = dir.join(version).join("program");
    let exe = plain.with_extension("exe");
    if cfg!(windows) && exe.is_file() { exe } else { plain }
}

/// Numbers with dots: another version can only be newer than one of those (`newer`), and it is part of a path.
pub fn valid_version(version: &str) -> bool {
    let number = |part: &str| part.chars().all(|c| c.is_ascii_digit()) && part.parse::<u64>().is_ok();
    version.len() <= 40 && version.split('.').all(number)
}

fn read(dir: &Path, others: &[&Manifest]) -> Result<Installed, String> {
    let json = std::fs::read_to_string(dir.join(INSTALLED)).map_err(|e| format!("{INSTALLED}: {e}"))?;
    let mut installed: Installed = serde_json::from_str(&json).map_err(|e| format!("{INSTALLED}: {e}"))?;
    installed.catalog = installed.catalog.map(store::current);
    installed.manifest.check(others)?;
    if dir.file_name().is_none_or(|name| name != installed.manifest.id.as_str()) {
        return Err(format!("Its folder has to be called \"{}\"", installed.manifest.id));
    }
    if !valid_version(&installed.version) || !program(dir, &installed.version).is_file() {
        return Err(format!("There is no program in \"{}\"", installed.version));
    }
    Ok(installed)
}

/// The installed extensions, by id.
#[derive(Default)]
pub struct Extensions {
    running: Mutex<BTreeMap<String, Arc<Program>>>,
    /// Folders that couldn't be loaded, and why.
    pub broken: Mutex<BTreeMap<String, String>>,
    /// The running captures' lines to their programs, by channel key. They outlast an update.
    captures: Mutex<std::collections::HashMap<String, Running>>,
    /// Held while one is installed, updated or removed.
    changing: tokio::sync::Mutex<()>,
    /// How many changes by hand wait for that.
    by_hand: std::sync::atomic::AtomicUsize,
    /// Held while a catalog's key is compared with the remembered one, and that is replaced.
    keys: Mutex<()>,
}

impl Extensions {
    pub fn all(&self) -> Vec<Arc<Program>> {
        self.running.lock().unwrap().values().cloned().collect()
    }

    pub fn of(&self, id: &str) -> Option<Arc<Program>> {
        self.running.lock().unwrap().get(id).cloned()
    }

    /// The one a channel's key belongs to.
    pub fn of_key(&self, key: &str) -> Option<Arc<Program>> {
        match super::Platform::of(key) {
            super::Platform::Extension(manifest) => self.of(&manifest.id),
            _ => None,
        }
    }
}

/// Loads what is in the extensions' folder at startup.
pub fn load(s: &St) {
    for (dir, program) in start_all(s).iter().filter(|(_, program)| program.catalog.is_some()) {
        store::clear(dir, &program.version);
        store::went_down(s, program);
    }
}

/// Takes every extension in the extensions' folder into service. One that can't be is told of in Settings; its channels are
/// kept, as those of any service that isn't installed.
fn start_all(s: &St) -> Vec<(PathBuf, Arc<Program>)> {
    let Ok(folders) = std::fs::read_dir(folder(&s.config_dir)) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = folders.flatten().map(|entry| entry.path()).filter(|path| path.join(INSTALLED).is_file()).collect();
    dirs.sort();
    let mut started = Vec::new();
    for dir in dirs {
        match start(s, &dir) {
            Ok(program) => started.push((dir, program)),
            Err(why) => {
                let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
                warn!("extension {name}: {why}");
                s.extensions.broken.lock().unwrap().insert(name, why);
            }
        }
    }
    started
}

/// Takes the extension in `dir` into service, as its folder says.
fn start(s: &St, dir: &Path) -> Result<Arc<Program>, String> {
    let others = s.extensions.all();
    let others: Vec<&Manifest> = others.iter().map(|program| program.manifest).collect();
    let installed = read(dir, &others)?;
    super::keep_link(&s.db.lock().unwrap(), &installed.manifest).map_err(|e| e.to_string())?;
    Ok(put_into_service(s, dir, installed))
}

/// From here on the channels of the extension in `dir` are polled with this version of it.
fn put_into_service(s: &St, dir: &Path, installed: Installed) -> Arc<Program> {
    let program = Arc::new(program_of(s, dir, installed));
    super::register(program.manifest);
    if let Some(before) = s.extensions.running.lock().unwrap().insert(program.manifest.id.clone(), program.clone()) {
        before.stop();
        // changed by hand: the channels under the old one have no service any more
        if before.manifest.prefix != program.manifest.prefix {
            super::link(&before.manifest.prefix, &before.manifest.id);
        }
    }
    info!("extension {} {} is ready", program.manifest.name, program.version);
    program
}

/// The program of a version in the extension's folder `dir`, which runs once it is asked something.
fn program_of(s: &St, dir: &Path, installed: Installed) -> Program {
    // it runs in a folder of its own, where a relative path would lead elsewhere
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let Installed { version, catalog, mut manifest } = installed;
    manifest.key_prefix = format!("{}:", manifest.prefix);
    let path = program(&dir, &version);
    Program::new(s, Box::leak(Box::new(manifest)), version, catalog, path, dir.join("data"))
}

/// The setting with the prefixes whose channels were said to be without their service, as a JSON list.
const TOLD: &str = "extension_told";

fn told(s: &St) -> BTreeSet<String> {
    s.setting(TOLD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

/// Tells once, at a start, of scheduled channels whose service isn't installed: after an update of Tapedeck nothing else would
/// say why they aren't recorded any more. Whoever removes an extension knows.
pub fn tell_missing(s: &St) {
    let schedules = crate::db::schedules(&s.db.lock().unwrap(), None).unwrap_or_default();
    let channels: BTreeSet<String> = schedules.into_iter().map(|sch| sch.login).collect();
    let missing: Vec<(&str, &String)> = channels
        .iter()
        .filter(|login| matches!(super::Platform::of(login), super::Platform::Missing(_)))
        .filter_map(|login| Some((login.split_once(':')?.0, login)))
        .collect();
    let told = told(s);
    let text = match missing.iter().filter(|(prefix, _)| !told.contains(*prefix)).count() {
        0 => None,
        1 => Some("1 channel isn't recorded any more: its service isn't installed".to_string()),
        n => Some(format!("{n} channels aren't recorded any more: their service isn't installed")),
    };
    let now: BTreeSet<&str> = missing.iter().map(|(prefix, _)| *prefix).collect();
    if !told.iter().map(String::as_str).eq(now.iter().copied()) {
        let _ = s.set_setting(TOLD, &serde_json::to_string(&now).unwrap());
    }
    if let Some(text) = text {
        s.activity("service_missing", "", None, text);
    }
}

fn no_need_to_tell(s: &St, prefix: &str) {
    let mut told = told(s);
    told.insert(prefix.to_string());
    let _ = s.set_setting(TOLD, &serde_json::to_string(&told).unwrap());
}

/// Every setting of the services that aren't built in, installed or not, for a backup: which channels are whose, their
/// defaults and their own settings, and the catalogs with their keys.
pub fn exported(s: &St) -> rusqlite::Result<Vec<(String, String)>> {
    let db = s.db.lock().unwrap();
    let ids = super::added_ids(&db)?;
    let mut rows = db
        .prepare("SELECT key, value FROM settings")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let shared = [super::LINKS_SETTING, store::CATALOGS, store::KEYS];
    rows.retain(|(key, _)| shared.contains(&key.as_str()) || owner(key).is_some_and(|id| ids.contains(id)));
    Ok(rows)
}

/// The id of the service that isn't built in a setting would belong to: `rules_<id>` and the like, or `<id>_<key>`.
fn owner(key: &str) -> Option<&str> {
    let default = super::DEFAULTS.iter().find_map(|what| key.strip_prefix(what)?.strip_prefix('_'));
    let id = default.or_else(|| key.split_once('_').map(|(id, _)| id))?;
    let free = !OWN_SETTINGS.contains(&id) && !super::Platform::BUILT_IN.iter().any(|p| p.id() == id);
    (super::valid_id(id) && free).then_some(id)
}

/// What a backup has of services that aren't built in, as rows to restore: only what is theirs, so that no other setting of
/// Tapedeck's own can be written this way. Nothing is installed. Once they are stored, `use_restored`.
pub fn restored(s: &St, saved: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let links: BTreeMap<String, String> =
        saved.get(super::LINKS_SETTING).and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
    let kept = super::merge_links(&s.db.lock().unwrap(), &links);
    rows.extend(kept.map(|json| (super::LINKS_SETTING.to_string(), json)));
    let catalogs: Option<Vec<String>> = saved.get(store::CATALOGS).and_then(|json| serde_json::from_str(json).ok());
    if let Some(catalogs) = catalogs {
        let mut addresses: Vec<String> = Vec::new();
        for address in catalogs.iter().filter_map(|address| Some(store::address(address).ok()?.0)) {
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        rows.push((store::CATALOGS.to_string(), serde_json::to_string(&addresses).unwrap()));
    }
    let plain = |value: &str| value.len() <= 8 * 1024 && !value.contains(char::is_control);
    let theirs = saved.iter().filter(|(key, value)| owner(key).is_some() && plain(value));
    rows.extend(theirs.map(|(key, value)| (key.clone(), value.clone())));
    rows
}

/// Has what `restored` gave count, now that it is stored, and adds the catalogs' keys, which may have changed meanwhile.
pub fn use_restored(s: &St, saved: &BTreeMap<String, String>) -> rusqlite::Result<()> {
    super::use_links(&s.db.lock().unwrap())?;
    store::restore_keys(s, saved)?;
    store::distrust_unlisted(s)?;
    settings_changed(s);
    Ok(())
}

/// Has every program use the settings as they are now.
pub fn settings_changed(s: &St) {
    s.extensions.all().iter().for_each(|program| program.settings_changed(s));
}

/// The installed extensions as services.
pub fn platforms(s: &St) -> impl Iterator<Item = super::Platform> {
    s.extensions.all().into_iter().map(|program| super::Platform::Extension(program.manifest))
}

/// Its settings as its program gets them: every field, empty where nothing is set.
pub fn settings(s: &St, manifest: &Manifest) -> serde_json::Map<String, serde_json::Value> {
    manifest.settings.iter().map(|f| (f.key.clone(), s.setting(&manifest.setting(&f.key)).unwrap_or_default().into())).collect()
}

/// The channels found on but not recordable by the last check, and why.
pub fn held(s: &St) -> std::collections::HashMap<String, String> {
    s.extensions.all().iter().flat_map(|program| program.all_held()).collect()
}

/// The extension a text typed for a channel belongs to: by its address, or by its keys' prefix.
pub fn of_input(s: &St, input: &str) -> Option<Arc<Program>> {
    let input = input.trim();
    s.extensions.all().into_iter().find(|program| input.starts_with(&program.manifest.key_prefix) || program.manifest.owns(input))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::Platform;
    use serde_json::{Value, json};

    /// The example in docs/, which these tests run.
    fn example() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/examples/demo")
    }

    fn manifest(change: Value) -> Manifest {
        let mut installed: Value = serde_json::from_slice(&std::fs::read(example().join(INSTALLED)).unwrap()).unwrap();
        let manifest = installed["manifest"].as_object_mut().unwrap();
        manifest.extend(change.as_object().unwrap().clone());
        serde_json::from_value(installed["manifest"].take()).unwrap()
    }

    fn install(s: &St, id: &str, installed: &Value, program: &[u8]) -> Arc<Program> {
        let dir = folder(&s.config_dir).join(id);
        let version = dir.join("1.0.0");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(dir.join(INSTALLED), installed.to_string()).unwrap();
        let path = version.join("program");
        std::fs::write(&path, program).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        start(s, &dir).unwrap();
        s.extensions.of(id).unwrap()
    }

    /// Puts the example into service, with its channels on `server`.
    pub(crate) fn demo(s: &St, server: &str) -> Arc<Program> {
        s.set_setting("demo_server", server).unwrap();
        let installed = serde_json::from_slice(&std::fs::read(example().join(INSTALLED)).unwrap()).unwrap();
        install(s, "demo", &installed, &std::fs::read(example().join("1.0.0/program")).unwrap())
    }

    /// The example's manifest as that of `id`, its prefix too, with `change`.
    fn named(id: &str, change: Value) -> Value {
        let installed: Value = serde_json::from_slice(&std::fs::read(example().join(INSTALLED)).unwrap()).unwrap();
        let mut manifest = installed["manifest"].clone();
        manifest
            .as_object_mut()
            .unwrap()
            .extend([("id", json!(id)), ("prefix", json!(id)), ("hosts", json!([]))].map(|(k, v)| (k.into(), v)));
        manifest.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        manifest
    }

    /// An extension like the example but for `change`, whose program does nothing.
    pub(crate) fn with_manifest(s: &St, id: &str, change: Value) -> Arc<Program> {
        install(s, id, &json!({ "version": "1.0.0", "manifest": named(id, change) }), b"")
    }

    /// Has the channels with the prefix `id` be those of a service like the example but for `change`, for tests without a server.
    pub(crate) fn registered(id: &str, change: Value) {
        let mut manifest: Manifest = serde_json::from_value(named(id, change)).unwrap();
        manifest.key_prefix = format!("{id}:");
        crate::services::register(Box::leak(Box::new(manifest)));
    }

    /// An extension of the test's own, `id` its prefix too. Its program is `code`, in which `say` sends an answer and `lines` are the
    /// requests; `sys.argv[1]` tells how it runs.
    pub(crate) fn scripted(s: &St, id: &str, code: &str) -> Arc<Program> {
        let installed = json!({ "version": "1.0.0", "manifest": {
            "api": 1, "id": id, "prefix": id, "name": id, "qualities": ["best"], "chat": true,
        }});
        let head = "#!/usr/bin/env python3\nimport json, os, sys, time\n\
                    def say(**answer): print(json.dumps(answer), flush=True)\n\
                    lines = map(json.loads, iter(sys.stdin.readline, ''))\n";
        install(s, id, &installed, format!("{head}{code}").as_bytes())
    }

    /// A server for the example's channels: what each one's file says, by its name, and what is in its chat, by `<name>.chat`.
    pub(crate) async fn channels(files: Value) -> (String, Arc<Mutex<Value>>) {
        use axum::{extract::Path, http::StatusCode, response::IntoResponse, routing::get};
        let files = Arc::new(Mutex::new(files));
        let served = files.clone();
        let file = get(move |Path(name): Path<String>, headers: axum::http::HeaderMap| async move {
            let mut files = served.lock().unwrap();
            files["token"] = headers.get("authorization").and_then(|v| v.to_str().ok()).into();
            match &files[name.trim_end_matches(".json")] {
                Value::Null => StatusCode::NOT_FOUND.into_response(),
                Value::Number(status) => StatusCode::from_u16(status.as_u64().unwrap() as u16).unwrap().into_response(),
                Value::String(chat) => chat.clone().into_response(),
                file => axum::Json(file.clone()).into_response(),
            }
        });
        (crate::test_serve(axum::Router::new().route("/{name}", file)).await, files)
    }

    #[test]
    fn the_example_can_be_installed() {
        assert_eq!(manifest(json!({})).check(&[]), Ok(()));
        // beside itself, as an update is
        assert_eq!(manifest(json!({})).check(&[&manifest(json!({}))]), Ok(()));
    }

    #[tokio::test]
    async fn a_reload_takes_what_was_changed_by_hand() {
        let s = crate::test_state();
        let put = |id: &str, change: Value| {
            let dir = folder(&s.config_dir).join(id);
            std::fs::create_dir_all(dir.join("1.0.0")).unwrap();
            std::fs::write(dir.join("1.0.0/program"), "").unwrap();
            std::fs::write(dir.join(INSTALLED), json!({ "version": "1.0.0", "manifest": named(id, change) }).to_string()).unwrap();
        };
        let reload = async || {
            let answer = crate::api::tests::call(&s, "POST", "/extensions/reload", None, None).await;
            assert!(answer.status.is_success(), "{}", answer.body);
            let now: Value = serde_json::from_str(&answer.body).unwrap();
            let names = |list: &str, name: &str| -> Vec<String> {
                now[list].as_array().unwrap().iter().map(|e| e[name].as_str().unwrap().to_string()).collect()
            };
            (names("installed", "name"), names("broken", "id"))
        };
        with_manifest(&s, "lima3", json!({ "name": "Lima" }));
        with_manifest(&s, "mike3", json!({ "name": "Mike" }));

        put("lima3", json!({ "name": "Lima 2", "prefix": "lima4" }));
        std::fs::remove_dir_all(folder(&s.config_dir).join("mike3")).unwrap();
        put("november3", json!({ "name": "November" }));
        assert_eq!(reload().await, (vec!["Lima 2".into(), "November".into()], vec![]));
        assert!(matches!(Platform::of("lima4:a"), Platform::Extension(manifest) if manifest.name == "Lima 2"));
        assert_eq!(Platform::of("lima3:a"), Platform::Missing(Some("lima3")));
        assert_eq!(Platform::of("mike3:a"), Platform::Missing(Some("mike3")));

        // a slip costs no recording: it goes on as it was until the slip is gone
        put("lima3", json!({ "qualities": [] }));
        put("november3", json!({ "name": "November 2" }));
        assert_eq!(reload().await, (vec!["Lima 2".into(), "November 2".into()], vec!["lima3".into()]));
        assert!(matches!(Platform::of("lima4:a"), Platform::Extension(_)));
        put("lima3", json!({ "name": "Lima 3" }));
        assert_eq!(reload().await, (vec!["Lima 3".into(), "November 2".into()], vec![]));
    }

    #[test]
    fn refuses_a_manifest_that_would_get_in_the_way() {
        let refused = |change: Value, why: &str| assert_eq!(manifest(change.clone()).check(&[]).unwrap_err(), why, "{change}");
        refused(json!({ "api": 2 }), "It needs a newer Tapedeck");
        for id in
            ["twitch", "other", "missing", "ai", "oidc", "library", "system", "available", "catalogs", "a", "Demo", "de-mo", "../x", ""]
        {
            refused(json!({ "id": id }), &format!("\"{id}\" can't be an extension's id"));
        }
        for prefix in ["yt", "kick", "web", "1a", "a:b", "a%", ""] {
            refused(json!({ "prefix": prefix }), &format!("\"{prefix}\" can't be an extension's prefix"));
        }
        for host in ["twitch.tv", "clips.twitch.tv", "youtu.be", "localhost", "https://demo.example"] {
            refused(json!({ "hosts": [host] }), &format!("\"{host}\" can't be an extension's domain"));
        }
        refused(json!({ "name": " " }), "Its name is empty or too long");
        for icon in [
            json!({ "path": "" }),
            json!({ "path": "<svg onload=x>" }),
            json!({ "path": "M0 0\"/><script>" }),
            json!({ "path": format!("M{}", "0 ".repeat(4000)) }),
            json!({ "path": "M0 0h24", "color": "red" }),
            json!({ "path": "M0 0h24", "color": "#1234é" }),
        ] {
            refused(json!({ "icon": icon }), "icon has to be an SVG path of up to 8000 characters, and its color like #1a2b3c");
        }
        for url in ["http://demo.example/{channel}", "https://demo.example/", "javascript:{channel}"] {
            refused(json!({ "channel_url": url }), "channel_url has to be an https:// address with {channel}");
        }
        refused(json!({ "qualities": [] }), "qualities has to begin with \"best\"");
        let field = |key: &str| json!({ "key": key, "type": "text", "label": "x" });
        for settings in [json!([field("a"), field("a")]), json!([field("a b")]), json!([field("")])] {
            refused(json!({ "settings": settings }), "Each of its settings needs a key of its own, in small letters");
        }

        let other = manifest(json!({ "id": "other2", "name": "Theirs" }));
        let beside = |change: Value| manifest(change).check(&[&other]).unwrap_err();
        assert_eq!(beside(json!({ "hosts": [] })), "Theirs has the same prefix");
        assert_eq!(beside(json!({ "prefix": "dm", "hosts": ["www.demo.example"] })), "Theirs has the same domain");
    }

    /// An id that a setting of Tapedeck's own starts with would share it. Every name a setting is read or written by is in the code.
    #[test]
    fn no_setting_of_tapedecks_own_can_be_an_extensions() {
        fn files(dir: &Path, found: &mut Vec<PathBuf>) {
            for path in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() { files(&path, found) } else { found.push(path) }
            }
        }
        let mut sources = Vec::new();
        files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut sources);
        let mut words = std::collections::BTreeSet::new();
        for source in sources {
            let text = std::fs::read_to_string(source).unwrap();
            let code = text.split("\n#[cfg(test)]").next().unwrap();
            for call in ["setting(\"", "SETTING: &str = \"", "key = '"] {
                let names = code.split(call).skip(1).filter_map(|rest| rest.split(['"', '\'']).next());
                words.extend(names.filter_map(|name| Some(name.split_once('_')?.0.to_string())));
            }
        }
        for keys in [crate::ai::SETTING_KEYS, crate::storage::SETTING_KEYS, crate::notify::SETTING_KEYS, &crate::auth::OIDC_KEYS] {
            words.extend(keys.iter().filter_map(|name| Some(name.split_once('_')?.0.to_string())));
        }
        assert!(words.contains("poll") && words.contains("transcode"), "{words:?}");
        let free = |word: &&String| !OWN_SETTINGS.contains(&word.as_str()) && !Platform::BUILT_IN.iter().any(|p| p.id() == **word);
        let forgotten: Vec<&String> = words.iter().filter(free).collect();
        assert!(forgotten.is_empty(), "missing in OWN_SETTINGS: {forgotten:?}");
    }

    #[test]
    fn knows_its_own_addresses() {
        let demo = manifest(json!({}));
        for address in ["https://demo.example/anna", "demo.example/anna", " https://www.demo.example./anna?x=1"] {
            assert!(demo.owns(address), "{address}");
        }
        for address in ["https://notdemo.example/anna", "https://demo.example.com/", "anna", "https://x.test/?u=https://demo.example/a", ""]
        {
            assert!(!demo.owns(address), "{address}");
        }
    }

    #[tokio::test]
    async fn a_folder_that_is_no_extension_is_told_of_and_left_out() {
        let s = crate::test_state();
        let put = |name: &str, installed: &str| {
            let dir = folder(&s.config_dir).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(INSTALLED), installed).unwrap();
        };
        let mut installed: Value = serde_json::from_slice(&std::fs::read(example().join(INSTALLED)).unwrap()).unwrap();
        put("broken", "{");
        installed["manifest"]["id"] = json!("moved");
        put("elsewhere", &installed.to_string());
        put("moved", &installed.to_string());
        installed["manifest"]["id"] = json!("climbing");
        installed["version"] = json!("../../x");
        put("climbing", &installed.to_string());
        load(&s);
        assert!(s.extensions.all().is_empty());
        let broken = s.extensions.broken.lock().unwrap().clone();
        assert_eq!(broken.keys().collect::<Vec<_>>(), ["broken", "climbing", "elsewhere", "moved"]);
        assert_eq!(broken["elsewhere"], "Its folder has to be called \"moved\"");
        assert_eq!(broken["moved"], "There is no program in \"1.0.0\"");
    }

    #[tokio::test]
    async fn an_installed_extension_is_a_service_like_the_others() {
        let s = crate::test_state();
        let program = scripted(&s, "sierra", "");
        let service = Platform::of("sierra:anna");
        assert_eq!(service, Platform::Extension(program.manifest));
        assert_eq!((service.id(), service.name(), service.prefix(), service.qualities()), ("sierra", "sierra", "sierra:", vec!["best"]));
        assert_eq!((Platform::by_id("sierra"), service.setting("rules").as_deref()), (Some(service), Some("rules_sierra")));
        assert!(Platform::installed().contains(&service));
        assert_eq!(s.setting("service_ids").as_deref(), Some(r#"{"sierra":"sierra"}"#));
        // removed, its channels are kept as those of a service that isn't installed
        crate::services::link("sierra", "sierra");
        assert_eq!(Platform::of("sierra:anna"), Platform::Missing(Some("sierra")));
    }
}
