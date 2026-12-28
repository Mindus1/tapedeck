//! The services Tapedeck records from, each a module of its own. `Platform` says what a service is and what it can do,
//! the functions below do what differs from one to the next. The rest of the backend asks here instead of listing the
//! services itself, so a new one answers the questions in this file.

pub mod extension;
pub mod kick;
pub mod sites;
pub mod twitch;
pub mod youtube;

use crate::St;
use extension::Manifest;
use rusqlite::{Connection, OptionalExtension};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::RwLock,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    Twitch,
    YouTube,
    Kick,
    Other,
    /// One that was added (`extension`).
    Extension(&'static Manifest),
    /// A service that isn't installed. Its channels and recordings are kept, nothing of them is polled or recorded. With the
    /// id its settings are kept under, where that is known (`link`): its default rules and cleanup rules go on applying.
    Missing(Option<&'static str>),
}

/// A prefix of channels whose service isn't built in.
struct Link {
    prefix: &'static str,
    id: &'static str,
    /// While the service is installed.
    manifest: Option<&'static Manifest>,
}

/// One table for the process, so that `Platform::of` needs nothing but the key.
static LINKS: RwLock<Vec<Link>> = RwLock::new(Vec::new());

// ponytail: the names are leaked, a few bytes for each service ever linked while the server runs
fn note_link(prefix: &str, id: &str, manifest: Option<&'static Manifest>) {
    let mut links = LINKS.write().unwrap();
    match links.iter_mut().find(|link| link.prefix == prefix) {
        Some(link) => {
            if link.id != id {
                link.id = id.to_string().leak();
            }
            link.manifest = manifest;
        }
        None => links.push(Link { prefix: prefix.to_string().leak(), id: id.to_string().leak(), manifest }),
    }
}

/// From here on the channels with this `prefix` are known to be the service `id`'s, which isn't installed (any more).
pub fn link(prefix: &str, id: &str) {
    note_link(prefix, id, None);
}

/// From here on the channels with its prefix are this extension's.
pub fn register(manifest: &'static Manifest) {
    note_link(&manifest.prefix, &manifest.id, Some(manifest));
}

/// The setting with the links, as JSON (`{"<prefix>": "<id>"}`).
const LINKS_SETTING: &str = "service_ids";

/// The settings every service has (`Platform::setting`).
const DEFAULTS: [&str; 3] = ["rules", "retention", "folder_template"];

fn stored_links(db: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let stored: Option<String> = db.query_row("SELECT value FROM settings WHERE key = ?1", [LINKS_SETTING], |r| r.get(0)).optional()?;
    Ok(stored.and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default())
}

fn store_links(db: &Connection, links: &BTreeMap<String, String>) -> rusqlite::Result<()> {
    let json = serde_json::to_string(links).unwrap();
    db.execute("INSERT OR REPLACE INTO settings(key, value) VALUES (?1, ?2)", [LINKS_SETTING, &json]).map(|_| ())
}

/// Keeps whose the channels with `manifest`'s prefix are, for when it isn't installed any more.
pub fn keep_link(db: &Connection, manifest: &Manifest) -> rusqlite::Result<()> {
    let mut links = stored_links(db)?;
    // a full disk keeps nothing from starting that was there before
    if links.insert(manifest.prefix.clone(), manifest.id.clone()).as_ref() == Some(&manifest.id) {
        return Ok(());
    }
    store_links(db, &links)
}

/// The ids of the services that aren't built in, installed or not: those that are linked, and those there are defaults of.
fn added_ids(db: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    let keys = db.prepare("SELECT key FROM settings")?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let default = |key: &String| DEFAULTS.iter().find_map(|what| key.strip_prefix(what)?.strip_prefix('_').map(String::from));
    let ids = keys.iter().filter_map(default).chain(stored_links(db)?.into_values());
    Ok(ids.filter(|id| valid_id(id) && !Platform::BUILT_IN.iter().any(|p| p.id() == id)).collect())
}

/// The stored links with those of a backup, as JSON, if it has any, but for those of an installed service, which are known
/// better here.
fn merge_links(db: &Connection, saved: &BTreeMap<String, String>) -> Option<String> {
    let mut links = stored_links(db).ok()?;
    for (prefix, id) in saved.iter().filter(|(prefix, id)| valid_prefix(prefix) && valid_id(id) && Platform::built_in(prefix).is_none()) {
        if !matches!(Platform::of(&format!("{prefix}:")), Platform::Extension(_)) {
            links.insert(prefix.clone(), id.clone());
        }
    }
    (!saved.is_empty()).then(|| serde_json::to_string(&links).unwrap())
}

/// Has the stored links count, but for those of an installed service.
fn use_links(db: &Connection) -> rusqlite::Result<()> {
    for (prefix, id) in stored_links(db)? {
        if !matches!(Platform::of(&format!("{prefix}:")), Platform::Extension(_)) {
            link(&prefix, &id);
        }
    }
    Ok(())
}

/// Whether the channels that are here stay their service's once `manifest` is installed; why not, else. Which service a
/// prefix belongs to is known also while it isn't installed.
fn leaves_channels(db: &Connection, manifest: &Manifest) -> Result<(), String> {
    let used = |prefix: &str| {
        let any =
            "SELECT EXISTS(SELECT 1 FROM (SELECT login FROM schedules UNION ALL SELECT login FROM history) WHERE instr(login, ?1) = 1)";
        db.query_row(any, [format!("{prefix}:")], |r| r.get::<_, bool>(0)).map_err(|e| e.to_string())
    };
    for (prefix, id) in stored_links(db).map_err(|e| e.to_string())? {
        if (id == manifest.id) == (prefix == manifest.prefix) || !used(&prefix)? {
            continue;
        }
        return Err(match id == manifest.id {
            true => "Its prefix isn't the one its channels are kept under".into(),
            false => format!("Its prefix is another service's, whose channels are here: {id}"),
        });
    }
    Ok(())
}

/// Reads the links at startup. Settings and channels of a service that no version with links has seen say themselves
/// that they belong together, if there is only one such service (`infer`).
pub fn load_links(db: &Connection) -> rusqlite::Result<()> {
    let mut links = stored_links(db)?;
    links.retain(|prefix, id| valid_prefix(prefix) && valid_id(id));
    let mut ids = added_ids(db)?;
    ids.retain(|id| !links.values().any(|linked| linked == id));
    let texts = |sql: &str| db.prepare(sql)?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<BTreeSet<_>>>();
    let mut prefixes = texts(
        "SELECT substr(login, 1, instr(login, ':') - 1) FROM
             (SELECT login FROM schedules UNION SELECT login FROM history UNION SELECT login FROM channel_rules UNION SELECT login FROM retention)
         WHERE instr(login, ':') > 0",
    )?;
    prefixes.retain(|p| valid_prefix(p) && Platform::built_in(p).is_none() && !links.contains_key(p));
    if let Some((prefix, id)) = infer(&ids, &prefixes) {
        links.insert(prefix, id);
        store_links(db, &links)?;
    }
    for (prefix, id) in &links {
        link(prefix, id);
    }
    Ok(())
}

/// The prefix and the id that belong together: the only one of each. With more, nothing tells which are whose.
pub fn infer(ids: &BTreeSet<String>, prefixes: &BTreeSet<String>) -> Option<(String, String)> {
    let only = |names: &BTreeSet<String>| if names.len() == 1 { names.first().cloned() } else { None };
    Some((only(prefixes)?, only(ids)?))
}

fn valid_name(name: &str, longest: usize) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.len() <= longest
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Whether a service can go by this id: it becomes part of settings' names and paths.
pub fn valid_id(id: &str) -> bool {
    id.len() >= 2 && valid_name(id, 32)
}

/// Whether channel keys can start with this and a colon.
pub fn valid_prefix(prefix: &str) -> bool {
    valid_name(prefix, 16)
}

/// Whether `key` reads as the key of a channel of a service that isn't built in, whether it is installed or not. `twitch:name` is
/// no such key but a typo.
pub fn is_added_key(key: &str) -> bool {
    key.split_once(':').is_some_and(|(prefix, channel)| {
        valid_prefix(prefix)
            && !Platform::BUILT_IN.iter().any(|p| p.id() == prefix)
            && (1..=64).contains(&channel.len())
            && channel.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            && matches!(Platform::of(key), Platform::Extension(_) | Platform::Missing(_))
    })
}

impl Link {
    fn platform(&self) -> Platform {
        self.manifest.map_or(Platform::Missing(Some(self.id)), Platform::Extension)
    }
}

impl Platform {
    pub const BUILT_IN: [Platform; 4] = [Platform::Twitch, Platform::YouTube, Platform::Kick, Platform::Other];

    /// All there are settings for: the built-in ones, and those that are installed or once were.
    pub fn all() -> Vec<Platform> {
        Platform::BUILT_IN.into_iter().chain(LINKS.read().unwrap().iter().map(Link::platform)).collect()
    }

    /// The built-in ones and the extensions.
    pub fn installed() -> Vec<Platform> {
        Platform::all().into_iter().filter(|p| !matches!(p, Platform::Missing(_))).collect()
    }

    /// Twitch channels are keyed by their login, all others by `<prefix>:<channel>`: YouTube's by `yt:<channel id>`, Kick's
    /// by `kick:<slug>`, other sites by `web:<slug>`.
    pub fn of(key: &str) -> Platform {
        let Some((prefix, _)) = key.split_once(':') else { return Platform::Twitch };
        let linked = || LINKS.read().unwrap().iter().find(|link| link.prefix == prefix).map(Link::platform);
        Platform::built_in(prefix).or_else(linked).unwrap_or(Platform::Missing(None))
    }

    fn built_in(prefix: &str) -> Option<Platform> {
        Platform::BUILT_IN.into_iter().find(|p| p.prefix().strip_suffix(':') == Some(prefix))
    }

    /// What this platform's channel keys start with; Twitch's are the bare login. One that isn't installed has any other.
    pub fn prefix(self) -> &'static str {
        match self {
            Platform::Twitch => "",
            Platform::YouTube => youtube::PREFIX,
            Platform::Kick => kick::PREFIX,
            Platform::Other => sites::PREFIX,
            Platform::Extension(manifest) => &manifest.key_prefix,
            Platform::Missing(_) => "",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Platform::Twitch => "Twitch",
            Platform::YouTube => "YouTube",
            Platform::Kick => "Kick",
            Platform::Other => "Other",
            Platform::Extension(manifest) => &manifest.name,
            Platform::Missing(_) => "Not installed",
        }
    }

    /// Its own domains; with their subdomains, an address there is one of its channels, never another site's.
    pub fn hosts(self) -> Vec<&'static str> {
        match self {
            Platform::Twitch => vec!["twitch.tv"],
            Platform::YouTube => vec!["youtube.com", "youtu.be"],
            Platform::Kick => vec!["kick.com"],
            Platform::Extension(manifest) => manifest.hosts.iter().map(String::as_str).collect(),
            Platform::Other | Platform::Missing(_) => Vec::new(),
        }
    }

    /// A channel's page, with `{channel}` for its key without the prefix. Another site's is the address it was added with.
    pub fn channel_page(self) -> Option<&'static str> {
        match self {
            Platform::Twitch => Some("https://www.twitch.tv/{channel}"),
            Platform::YouTube => Some("https://www.youtube.com/channel/{channel}"),
            Platform::Kick => Some("https://kick.com/{channel}"),
            Platform::Extension(manifest) => manifest.channel_url.as_deref(),
            Platform::Other | Platform::Missing(_) => None,
        }
    }

    /// What the API calls it.
    pub fn id(self) -> &'static str {
        match self {
            Platform::Twitch => "twitch",
            Platform::YouTube => "youtube",
            Platform::Kick => "kick",
            Platform::Other => "other",
            Platform::Extension(manifest) => &manifest.id,
            Platform::Missing(_) => "missing",
        }
    }

    pub fn by_id(id: &str) -> Option<Platform> {
        Platform::installed().into_iter().chain([Platform::Missing(None)]).find(|p| p.id().eq_ignore_ascii_case(id))
    }

    /// What its settings and the notification targets call it, also while it isn't installed.
    pub fn settings_id(self) -> Option<&'static str> {
        match self {
            Platform::Missing(id) => id,
            installed => Some(installed.id()),
        }
    }

    /// The name of the setting that keeps its `what`: the default rules (`rules_twitch`), the cleanup rules
    /// (`retention_…`) or the folder template (`folder_template_…`).
    pub fn setting(self, what: &str) -> Option<String> {
        self.settings_id().map(|id| format!("{what}_{id}"))
    }

    /// The channel, its key, and its stream's title, category and id in the sample that shows what the templates make.
    pub fn example(self) -> [&'static str; 5] {
        match self {
            Platform::Twitch => ["VexaPlays", "vexaplays", "Boss rush, no hits", "Elden Ring", "315998211"],
            Platform::YouTube => ["@LofiGirl", "yt:UCSJ4gkVC6NrvII8umztf0Ow", "lofi hip hop radio", "Music", "jfKfPfyJRdk"],
            Platform::Kick => ["xQc", "kick:xqc", "GTA RP, then react", "Grand Theft Auto V", "135685949"],
            Platform::Other => ["Somebody", "web:example.tv-somebody", "Late night stream", "", "1793548800"],
            Platform::Extension(_) | Platform::Missing(_) => ["Somebody", "somebody", "Late night stream", "", "1793548800"],
        }
    }

    /// Resolutions without framerate; `recorder::stream_selector` picks the best framerate available.
    pub fn qualities(self) -> Vec<&'static str> {
        match self {
            Platform::Twitch => vec!["best", "1440p", "1080p", "720p", "480p", "360p", "160p", "worst", "audio_only"],
            // its live HLS: H.264 up to 1080p, no audio-only stream
            Platform::YouTube => vec!["best", "1080p", "720p", "480p", "360p", "240p", "144p", "worst"],
            // at 60 fps from 720p up
            Platform::Kick => vec!["best", "1080p", "720p", "480p", "360p", "160p", "worst"],
            // what a site offers isn't known before it streams: common heights, and its best where it has none of them
            Platform::Other => vec!["best", "1080p", "720p", "480p", "worst"],
            Platform::Extension(manifest) => manifest.qualities.iter().map(String::as_str).collect(),
            Platform::Missing(_) => vec!["best"],
        }
    }

    /// Whether its chat is saved, and so whether its channels can be simulcast twins.
    pub fn has_chat(self) -> bool {
        match self {
            Platform::Twitch | Platform::YouTube | Platform::Kick => true,
            Platform::Extension(manifest) => manifest.chat,
            Platform::Other | Platform::Missing(_) => false,
        }
    }

    /// What a saved chat line from this platform is marked with (`ChatLine::src`): what its keys start with, without the
    /// colon. Twitch's lines are not marked.
    pub fn chat_src(self) -> Option<&'static str> {
        match self {
            Platform::YouTube => Some("yt"),
            Platform::Kick => Some("kick"),
            Platform::Extension(manifest) => Some(&manifest.prefix),
            Platform::Twitch | Platform::Other | Platform::Missing(_) => None,
        }
    }

    /// Whether it keeps past streams that can be listed, downloaded and used to fill gaps.
    pub fn has_vods(self) -> bool {
        match self {
            Platform::Twitch | Platform::YouTube | Platform::Kick => true,
            Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// Whether its streams have a category, which a channel's rules can go by.
    pub fn has_categories(self) -> bool {
        match self {
            // one that isn't installed may have them: its channels' rules keep theirs
            Platform::Twitch | Platform::YouTube | Platform::Kick | Platform::Other | Platform::Missing(_) => true,
            Platform::Extension(manifest) => manifest.categories,
        }
    }

    /// Whether its channels can be searched by name; elsewhere a handle or a link finds the one channel.
    pub fn searches(self) -> bool {
        match self {
            Platform::Twitch | Platform::Kick => true,
            Platform::YouTube | Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// Whether its channels announce streams that a schedule can follow.
    pub fn announces(self) -> bool {
        match self {
            Platform::Twitch | Platform::YouTube => true,
            Platform::Kick | Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// Whether a recording is one video of the channel, which may have several live. Elsewhere a capture follows whatever the
    /// channel streams, and a recording goes on with a new stream that comes within the resume wait.
    pub fn one_video(self) -> bool {
        match self {
            Platform::YouTube => true,
            Platform::Twitch | Platform::Kick | Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// Whether a recording starts at the stream's start, unless the rules say otherwise.
    pub fn from_start(self) -> bool {
        self == Platform::YouTube
    }

    /// Whether the start of a stream noticed `late` seconds after it can still be fetched: not from before YouTube's rewind
    /// window (a 24/7 stream); Twitch's and Kick's VODs have no such limit.
    pub fn can_fetch_start(self, late: i64) -> bool {
        match self {
            Platform::Twitch | Platform::Kick => true,
            Platform::YouTube => late < youtube::REWIND_SECS,
            Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// Whether a stream's start time is its start: an added service's may only be when the stream was first seen, another
    /// site's always is. `api`'s `stream_start!` says the same in SQL.
    pub fn knows_start(self) -> bool {
        match self {
            Platform::Twitch | Platform::YouTube | Platform::Kick => true,
            Platform::Other | Platform::Extension(_) | Platform::Missing(_) => false,
        }
    }

    /// The mark an added service brings; the web has those of the built-in ones.
    pub fn icon(self) -> Option<&'static extension::Icon> {
        match self {
            Platform::Extension(manifest) => manifest.icon.as_ref(),
            _ => None,
        }
    }

    /// What to call the reasons its streams are on but can't be recorded.
    pub fn held_texts(self) -> Option<&'static BTreeMap<String, extension::Text>> {
        match self {
            Platform::Extension(manifest) => Some(&manifest.held),
            _ => None,
        }
    }

    /// The title a stream of `login` has while its service doesn't tell one: replaced once it does, and no title of its own.
    pub fn placeholder_title(self, login: &str) -> Option<String> {
        match self {
            Platform::Extension(manifest) => manifest.placeholder_title.as_ref().map(|title| title.replace("{channel}", channel_of(login))),
            Platform::Twitch | Platform::YouTube | Platform::Kick | Platform::Other | Platform::Missing(_) => None,
        }
    }
}

/// What a channel's key says after its prefix.
pub fn channel_of(key: &str) -> &str {
    key.split_once(':').map_or(key, |(_, channel)| channel)
}

/// The name a channel's files and lists go by. Twitch's display name if it only differs from the login in capitalization;
/// localized display names (e.g. CJK) fall back to the login so file paths stay predictable.
pub fn display_name(login: &str, name: &str) -> String {
    match Platform::of(login) {
        Platform::Twitch => if name.eq_ignore_ascii_case(login) { name } else { login }.to_string(),
        // folders are named after it: a handle only when it is safe as a file name everywhere
        Platform::YouTube => {
            let safe = |h: &&str| !h.is_empty() && !h.ends_with('.') && h.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            format!("@{}", name.strip_prefix('@').filter(safe).unwrap_or(youtube::channel_id(login)))
        }
        Platform::Kick => if name.eq_ignore_ascii_case(kick::slug(login)) { name } else { kick::slug(login) }.to_string(),
        // the name it was added with; `naming` makes it safe as a folder name
        Platform::Other => if name.trim().is_empty() { sites::slug_of(login) } else { name }.to_string(),
        Platform::Extension(_) | Platform::Missing(_) => if name.trim().is_empty() { channel_of(login) } else { name }.to_string(),
    }
}

/// The channel's page: its own address (another site's, or the page its extension named last), else its service's pattern.
/// None for a site that was removed.
pub fn channel_url(db: &Connection, login: &str) -> String {
    let own = "SELECT url FROM sites WHERE login = ?1 UNION ALL SELECT url FROM channel_pages WHERE login = ?1";
    let own = db.query_row(own, [login], |r| r.get::<_, String>(0)).map(|url| sites::without_secrets(&url));
    let pattern = || Platform::of(login).channel_page().map(|page| page.replace("{channel}", channel_of(login)));
    own.ok().or_else(pattern).unwrap_or_default()
}

/// Why a channel's profile and stream aren't known.
pub enum LookupError {
    NotFound(String),
    /// Its service didn't answer, or refused.
    Upstream(String),
    NotInstalled,
}

impl From<String> for LookupError {
    fn from(message: String) -> Self {
        LookupError::Upstream(message)
    }
}

pub fn no_site(login: &str) -> LookupError {
    LookupError::NotFound(format!("Site '{}' not found", sites::slug_of(login)))
}

/// The channel's profile and its live stream (if any).
pub async fn lookup(s: &St, login: &str) -> Result<(twitch::User, Option<twitch::StreamInfo>), LookupError> {
    let none = |what: &str, name: &str| LookupError::NotFound(format!("{what} '{name}' not found"));
    match Platform::of(login) {
        Platform::Kick => kick::lookup(s, login).await?.ok_or_else(|| none("Kick channel", kick::slug(login))),
        Platform::YouTube => {
            let (channel, stream) = youtube::lookup(s, login).await?;
            let user = twitch::User {
                display_name: channel.handle.unwrap_or(channel.title),
                profile_image_url: channel.avatar.unwrap_or_default(),
                id: channel.id,
                login: login.to_string(),
                url: None,
            };
            Ok((user, stream))
        }
        Platform::Twitch => {
            // both Helix requests run concurrently
            let logins = [login.to_string()];
            let (user, mut live) = tokio::try_join!(twitch::user(s, login), twitch::live_streams(s, &logins))?;
            Ok((user.ok_or_else(|| none("Twitch channel", login))?, live.remove(login)))
        }
        Platform::Other => sites::lookup(s, login).await?.ok_or_else(|| no_site(login)),
        Platform::Extension(manifest) => {
            let program = s.extensions.of(&manifest.id).ok_or(LookupError::NotInstalled)?;
            program.look_up(s, login).await?.ok_or_else(|| none(&format!("{} channel", manifest.name), channel_of(login)))
        }
        Platform::Missing(_) => Err(LookupError::NotInstalled),
    }
}

/// What a channel's key alone tells about it, for a service that won't answer (blocked, a browser check, a tool that fails).
/// Twitch's and YouTube's don't say whether there is such a channel.
pub fn known(s: &St, login: &str) -> Option<twitch::User> {
    match Platform::of(login) {
        Platform::Kick => Some(kick::user(login)),
        Platform::Other => Some(sites::user(s, login)),
        Platform::Extension(_) => Some(twitch::User {
            id: String::new(),
            login: login.to_string(),
            display_name: channel_of(login).to_string(),
            profile_image_url: String::new(),
            url: None,
        }),
        Platform::Twitch | Platform::YouTube | Platform::Missing(_) => None,
    }
}

/// What records a channel's stream.
#[derive(Debug, PartialEq)]
pub enum Capture {
    /// What streamlink opens, and its options that take seconds off a live capture, so watching it live is closer to the
    /// stream.
    Streamlink {
        target: String,
        options: &'static [&'static str],
    },
    YtDlp {
        address: String,
    },
    /// The extension's own program (`extension::spawn`).
    Extension(&'static Manifest),
}

/// How `login`'s stream is recorded; `None` for a site that was removed and a service that isn't installed.
pub fn capture(s: &St, login: &str, stream_id: &str) -> Option<Capture> {
    let streamlink = |target: String, options: &'static [&'static str]| Some(Capture::Streamlink { target, options });
    match Platform::of(login) {
        // it follows whatever the channel streams; low latency: prefetched segments, a live edge of 2, bytes passed on as
        // they arrive
        Platform::Twitch => streamlink(format!("twitch.tv/{login}"), &["--twitch-low-latency"]),
        Platform::YouTube => streamlink(format!("https://www.youtube.com/watch?v={stream_id}"), &[]),
        // where the check that found it live says the stream is: one request to Kick fewer than streamlink's
        // plugin, which wants a browser when Kick's Cloudflare asks for one
        Platform::Kick => {
            let playback = s.kick.playback.lock().unwrap().get(login).cloned().unwrap_or_default();
            streamlink(format!("hls://{playback}"), &["--hls-live-edge", "2", "--hls-segment-stream-data"])
        }
        Platform::Other => match sites::capture(s, login)? {
            (sites::Tool::Streamlink, address) => streamlink(address, &[]),
            (sites::Tool::YtDlp, address) => Some(Capture::YtDlp { address }),
        },
        Platform::Extension(manifest) => Some(Capture::Extension(manifest)),
        Platform::Missing(_) => None,
    }
}

/// The channels that are on but can't be recorded as of the last check, and why.
pub fn held(s: &St) -> std::collections::HashMap<String, String> {
    extension::held(s)
}

#[cfg(test)]
mod tests {
    use super::{Platform::*, *};
    use crate::seed;

    #[test]
    fn every_service_answers_for_itself() {
        #[rustfmt::skip]
        let expected = [
            // id, prefix, name, chat, VODs, categories, search, announced, one video, from the start, knows its start
            (Twitch, "twitch", "", "Twitch", [true, true, true, true, true, false, false, true]),
            (YouTube, "youtube", "yt:", "YouTube", [true, true, true, false, true, true, true, true]),
            (Kick, "kick", "kick:", "Kick", [true, true, true, true, false, false, false, true]),
            (Other, "other", "web:", "Other", [false, false, true, false, false, false, false, false]),
        ];
        assert_eq!(expected.map(|(p, ..)| p), Platform::BUILT_IN);
        for (p, id, prefix, name, can) in expected {
            assert_eq!((p.id(), p.prefix(), p.name()), (id, prefix, name));
            let answers = [
                p.has_chat(),
                p.has_vods(),
                p.has_categories(),
                p.searches(),
                p.announces(),
                p.one_video(),
                p.from_start(),
                p.knows_start(),
            ];
            assert_eq!(answers, can, "{name}");
            assert_eq!(Platform::by_id(&id.to_uppercase()), Some(p));
            assert_eq!(Platform::of(&format!("{prefix}somebody")), p);
        }
        assert_eq!(Platform::by_id("myspace"), None);
    }

    #[test]
    fn settings_keep_their_names() {
        assert_eq!(Kick.setting("rules").as_deref(), Some("rules_kick"));
        assert_eq!(Other.setting("folder_template").as_deref(), Some("folder_template_other"));
        assert_eq!(YouTube.setting("retention").as_deref(), Some("retention_youtube"));
    }

    #[test]
    fn an_unknown_prefix_is_no_twitch_channel() {
        assert_eq!(Platform::of("zz:somebody"), Missing(None));
        assert_eq!(Missing(None).setting("rules"), None);
        link("zy", "zulu");
        assert_eq!(Platform::of("zy:somebody"), Missing(Some("zulu")));
        assert_eq!(Platform::of("zy:somebody").setting("rules").as_deref(), Some("rules_zulu"));
        assert_eq!((Platform::of("zy:somebody").id(), Platform::by_id("missing")), ("missing", Some(Missing(None))));
        assert_eq!((display_name("zy:somebody", "Some Body"), display_name("zy:somebody", " ")), ("Some Body".into(), "somebody".into()));
        assert_eq!(Platform::of("webby"), Twitch);
    }

    #[test]
    fn links_a_leftover_service_to_its_settings() {
        let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        assert_eq!(infer(&set(&["alpha"]), &set(&["al"])), Some(("al".into(), "alpha".into())));
        for (ids, prefixes) in [(&[][..], &["al"][..]), (&["alpha"], &[]), (&["alpha", "beta"], &["al"]), (&["alpha"], &["al", "be"])] {
            assert_eq!(infer(&set(ids), &set(prefixes)), None, "{ids:?} {prefixes:?}");
        }
    }

    #[test]
    fn reads_the_link_from_an_older_database() {
        let s = crate::test_state();
        seed(
            &s,
            r#"INSERT INTO settings(key, value) VALUES ('rules_quebec', '{"min_minutes": 7}'), ('folder_template_quebec', 'q'), ('rules_kick', '{}');
               INSERT INTO schedules(login, kind, quality) VALUES ('kick:two', 'always', 'best'), ('vexa', 'always', 'best');
               INSERT INTO history(login, started_at, status) VALUES ('qu:one', 0, 'done');"#,
        );
        let db = s.db.lock().unwrap();
        load_links(&db).unwrap();
        assert_eq!(Platform::of("qu:one"), Missing(Some("quebec")));
        assert_eq!(crate::channels::rules(&db, "qu:one").min_minutes, Some(7));
        let stored: String = db.query_row("SELECT value FROM settings WHERE key = 'service_ids'", [], |r| r.get(0)).unwrap();
        assert_eq!(stored, r#"{"qu":"quebec"}"#);
        drop(db);

        // settings of a service nobody used say nothing
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO settings(key, value) VALUES ('folder_template_romeo', 'r'); INSERT INTO history(login, started_at, status) VALUES ('vexa', 0, 'done')",
        );
        load_links(&s.db.lock().unwrap()).unwrap();
        assert_eq!(s.setting("service_ids"), None);
    }

    #[test]
    fn channel_pages() {
        let db = crate::db::test_db();
        db.execute(
            "INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:a', 'https://example.tv/A', 'streamlink', 'yt-dlp', 'A')",
            [],
        )
        .unwrap();
        for (login, url) in [
            ("vexa", "https://www.twitch.tv/vexa"),
            ("yt:UCSJ4gkVC6NrvII8umztf0Ow", "https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow"),
            ("kick:xqc", "https://kick.com/xqc"),
            ("web:a", "https://example.tv/A"),
            ("web:gone", ""),
            ("zz:somebody", ""),
        ] {
            assert_eq!(channel_url(&db, login), url);
        }
    }
}
