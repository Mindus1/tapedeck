//! Catalogs: files anyone can publish that list extensions, and getting an extension from one. Without an admin asking for it
//! only `check_updates` runs, once a day, and it installs nothing but what an admin has switched on.

use super::{
    API, INSTALLED, Icon, Installed, Manifest, Program, Text, folder, process::clean, program_of, put_into_service, valid_version,
};
use crate::{
    St,
    api::system::newer,
    services::{self, sites::without_secrets},
};
use aws_lc_rs::{
    digest,
    signature::{ED25519, ML_DSA_65, UnparsedPublicKey, VerificationAlgorithm},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

/// The catalog there is until an admin changes the list.
const PRESET: &str = "https://github.com/ferrichrome/tapedeck-extensions";
/// Where it was before it moved, up to Tapedeck 0.6.0. Installed extensions, backups and people still name that (`current`);
/// what the database had of it is at the new address since step 49 of `db.rs`.
const PRESET_BEFORE: &str = "https://github.com/Mindus1/tapedeck-extensions";
/// The key that one is signed with, also named in `SECURITY.md`. While the catalog has another key, or none, nothing is installed
/// from it: change it there first (`key_history`), then here.
const PRESET_KEY: &str = "ed25519:godSS-Zwfa_jYhoVvi0GUfcO7-ukeCmhu8txGAK17Rk";
/// The setting with the catalogs' addresses, as a JSON list.
pub const CATALOGS: &str = "extension_catalogs";
/// The setting with the key each catalog was signed with last, by `slot`, as a JSON object. An empty one: an admin has accepted
/// that there is none any more. It outlasts the catalog's place on the list, so that another key is noticed when it comes back.
pub const KEYS: &str = "extension_keys";
/// The setting with the changed keys that were warned of, by the catalog's address.
const WARNED: &str = "extension_keys_warned";
/// What is known of an extension's updates, in settings with its id at the end: the catalog they are installed from without
/// anyone asking, the version the last daily look found, one that was tried and didn't work, and the one being tried right now.
/// No backup has them (`owner`).
const AUTO: &str = "extension_auto_";
const FOUND: &str = "extension_found_";
const FAILED: &str = "extension_failed_";
const TRYING: &str = "extension_trying_";
/// When its newest version was first seen (`first_seen`), in a setting like those.
const SEEN: &str = "extension_seen_";
/// How long a version has to be known before it is installed without anyone asking, so that there is time to notice a bad one.
const WAIT_SECS: i64 = 3 * 86400;
/// What a signature is for comes first in what is signed, so that one can't pass as the other.
const FOR_VERSION: &str = "tapedeck-extension-v1";
const FOR_KEY: &str = "tapedeck-key-v1";
/// What a key's fingerprint begins with.
const FINGERPRINT: &str = "sha256:";
const FILE: &str = "catalog.json";
/// How big a catalog and a program may be.
const CATALOG_MAX: usize = 10 * 1024 * 1024;
const PROGRAM_MAX: usize = 100 * 1024 * 1024;

const NOT_LISTED: &str = "This catalog isn't on the list";
const KEY_CHANGED: &str = "The catalog's key changed meanwhile: look at it again";
const NEWER_TAPEDECK: &str = "It needs a newer Tapedeck";
const NOT_A_CATALOG: &str = "Enter the address of a GitHub repository or of a catalog's file, beginning with https://";

/// A catalog as its file says. What can't be read in it is left out, so that one entry can't take the others with it.
#[derive(Deserialize)]
struct Catalog {
    name: String,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    key_history: Vec<Value>,
    #[serde(default)]
    extensions: Vec<Value>,
}

/// A change of keys, signed with the one before.
#[derive(Deserialize)]
struct Step {
    key: String,
    signed_by: String,
    signature: String,
}

#[derive(Deserialize)]
struct Offer {
    id: String,
    #[serde(default)]
    description: Option<Text>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    versions: Vec<Value>,
    /// Those of them that may be installed as far as their signatures go (`verify`).
    #[serde(skip)]
    releases: Vec<Release>,
    #[serde(skip)]
    none_signed: bool,
}

/// A version in a catalog with a key. What stands beside `signed` is for a Tapedeck that knows no keys, except for the files'
/// addresses.
#[derive(Deserialize)]
struct SignedRelease {
    /// The text that was signed, a `Promise` as JSON.
    signed: String,
    signature: String,
    #[serde(default)]
    files: BTreeMap<String, Place>,
}

#[derive(Deserialize)]
struct Place {
    url: String,
}

/// What an author signs, together, so that no part of it can be used with another version's.
#[derive(Deserialize)]
struct Promise {
    id: String,
    version: String,
    #[serde(default)]
    changes: Option<Text>,
    manifest: Value,
    /// Each system's checksum.
    files: BTreeMap<String, String>,
}

#[derive(Deserialize, Clone)]
struct Release {
    version: String,
    #[serde(default)]
    changes: Option<Text>,
    /// Read once it is known to be of this `API`: another one's may look different.
    manifest: Value,
    #[serde(default)]
    files: BTreeMap<String, Download>,
}

#[derive(Deserialize, Clone)]
struct Download {
    url: String,
    sha256: String,
}

/// An extension of a catalog, as Settings shows it.
#[derive(Serialize, Debug)]
pub struct Available {
    pub id: String,
    pub name: String,
    icon: Option<Icon>,
    description: Option<Text>,
    homepage: Option<String>,
    /// The newest version this Tapedeck can run.
    pub version: Option<String>,
    changes: Option<Text>,
    /// Why it can't be installed.
    pub refused: Option<String>,
    /// The version that is installed from this catalog.
    pub installed: Option<String>,
    /// Whether `version` is newer than that.
    pub newer: bool,
}

/// What a catalog's key says about it.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Signed,
    Unsigned,
    /// The key isn't the one it had, nor signed with it, or there is none any more: nothing is installed from it.
    Changed,
}

/// What a catalog has, or why it can't be read.
#[derive(Serialize, Debug)]
pub struct Shelf {
    pub address: String,
    pub name: Option<String>,
    pub error: Option<String>,
    pub state: Option<State>,
    /// The catalog's own key, as people get to see it (`readable`).
    pub key: Option<String>,
    /// Whether signatures were checked with it and fit: a key alone proves nothing.
    pub verified: bool,
    /// The one it had, if it has changed, as people get to see it.
    pub remembered: Option<String>,
    pub extensions: Vec<Available>,
}

/// A catalog whose signatures were checked: the one way to what can be installed.
struct Checked {
    name: String,
    state: State,
    key: Option<String>,
    /// The key it had to have; none where it is seen for the first time.
    known: Option<String>,
    offers: Vec<Offer>,
}

/// The catalogs' addresses, in the order they were added.
pub fn catalogs(s: &St) -> Vec<String> {
    let saved = s.setting(CATALOGS).and_then(|json| serde_json::from_str(&json).ok());
    saved.unwrap_or_else(|| vec![PRESET.to_string()])
}

pub fn save_catalogs(s: &St, addresses: &[String]) -> rusqlite::Result<()> {
    s.set_setting(CATALOGS, &serde_json::to_string(addresses).unwrap())?;
    distrust_unlisted(s)
}

/// Switches automatic updates off for whatever is from a catalog that isn't on the list any more: should that come back,
/// someone decides again.
pub(super) fn distrust_unlisted(s: &St) -> rusqlite::Result<()> {
    let listed = serde_json::to_string(&catalogs(s)).unwrap();
    let off = "UPDATE settings SET value = '' WHERE substr(key, 1, length(?1)) = ?1 AND value NOT IN (SELECT value FROM json_each(?2))";
    s.db.lock().unwrap().execute(off, [AUTO, &listed]).map(|_| ())
}

/// The preset's address for the one it had before, and for either in other capitals, which GitHub takes for the same. Under
/// another address it would be a catalog without the built-in key. Any other address stays as it is.
pub(super) fn current(address: String) -> String {
    let preset = [PRESET, PRESET_BEFORE].iter().any(|one| one.eq_ignore_ascii_case(&address));
    if preset { PRESET.into() } else { address }
}

/// Whether a request may go there: `https`, or this computer, where an author tries out a catalog.
fn allowed(url: &Url) -> bool {
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    let known = url.scheme() == "https" || (url.scheme() == "http" && local);
    known && url.username().is_empty() && url.password().is_none() && !crate::metadata_url(url.as_str())
}

/// The owner and the repository of a GitHub address, and the branch if it names one.
fn repository(url: &Url) -> Option<(String, String, Option<String>)> {
    if !matches!(url.host_str(), Some("github.com" | "www.github.com")) {
        return None;
    }
    let path: Vec<&str> = url.path_segments()?.filter(|part| !part.is_empty()).collect();
    let (repository, branch) = match path[..] {
        [_, repository] => (repository, None),
        [_, repository, "tree", ref branch @ ..] if !branch.is_empty() => (repository, Some(branch.join("/"))),
        _ => return None,
    };
    Some((path[0].to_string(), repository.trim_end_matches(".git").to_string(), branch))
}

/// The one way to write a catalog's address, so it is known again, and the key that is named behind it as `#key=…`.
pub fn address(input: &str) -> Result<(String, Option<String>), String> {
    let (input, fragment) = input.trim().split_once('#').unwrap_or((input.trim(), ""));
    let key = fragment.split(['&', '#']).find_map(|part| part.strip_prefix("key=")).map(str::to_string);
    key.as_deref().map(names_a_key).transpose()?;
    let input = if input.contains("://") { input.to_string() } else { format!("https://{input}") };
    let url = Url::parse(&input)
        .ok()
        .filter(|url| allowed(url) && url.host_str().is_some_and(|host| host.contains(['.', ':']) || host == "localhost"));
    let url = url.ok_or(NOT_A_CATALOG)?;
    if let Some((owner, repository, branch)) = repository(&url) {
        let branch = branch.map(|branch| format!("/tree/{branch}")).unwrap_or_default();
        return Ok((current(format!("https://github.com/{owner}/{repository}{branch}")), key));
    }
    // a repository's other pages are no files
    if matches!(url.host_str(), Some("github.com" | "www.github.com")) || url.path() == "/" {
        return Err(NOT_A_CATALOG.into());
    }
    Ok((url.to_string(), key))
}

/// Where a catalog's file is: in a repository on its default branch or the one named, else at the address itself.
fn source(address: &str) -> String {
    match Url::parse(address).ok().as_ref().and_then(repository) {
        Some((owner, repository, branch)) => {
            format!("https://raw.githubusercontent.com/{owner}/{repository}/{}/{FILE}", branch.as_deref().unwrap_or("HEAD"))
        }
        None => address.to_string(),
    }
}

fn failed(e: reqwest::Error) -> String {
    match e.status() {
        Some(status) => format!("The server answered {status}"),
        None => format!("Can't load it: {}", crate::cause(e)),
    }
}

/// Asks for a file. A redirect can't lead away from https.
async fn request(url: &str, patience: Duration) -> Result<reqwest::Response, String> {
    let url = Url::parse(url).ok().filter(allowed).ok_or("The address has to begin with https://")?;
    let client = crate::no_metadata(reqwest::Client::builder())
        .https_only(url.scheme() == "https")
        .user_agent(concat!("Tapedeck/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(patience);
    let answer = client.build().map_err(failed)?.get(url).send().await;
    answer.and_then(|answer| answer.error_for_status()).map_err(failed)
}

/// The next piece of a file that may have `left` more bytes.
async fn piece(answer: &mut reqwest::Response, left: &mut usize) -> Result<Option<impl AsRef<[u8]> + use<>>, String> {
    let piece = answer.chunk().await.map_err(failed)?;
    *left = left.checked_sub(piece.as_ref().map_or(0, |piece| piece.len())).ok_or("The file is too big")?;
    Ok(piece)
}

async fn fetch(address: &str) -> Result<Catalog, String> {
    let mut answer = request(&source(address), Duration::from_secs(30)).await?;
    let (mut json, mut left) = (Vec::new(), CATALOG_MAX);
    while let Some(piece) = piece(&mut answer, &mut left).await? {
        json.extend_from_slice(piece.as_ref());
    }
    let catalog: Catalog = serde_json::from_slice(&json).map_err(|e| format!("This is no catalog: {e}"))?;
    if catalog.name.trim().is_empty() || catalog.name.chars().count() > 100 {
        return Err("This is no catalog: its name is empty or too long".into());
    }
    Ok(catalog)
}

/// What signatures are checked with, by the kind that a public key begins with, and the key's bytes. Each key can be written in
/// one way only, so they are compared as they are written.
fn read_key(key: &str) -> Result<(&'static dyn VerificationAlgorithm, Vec<u8>), String> {
    let (kind, bytes) = key.split_once(':').ok_or("The key can't be read")?;
    let (algorithm, length): (&dyn VerificationAlgorithm, _) = match kind {
        "ed25519" => (&ED25519, 32),
        "ml-dsa-65" => (&ML_DSA_65, 1952),
        _ => return Err(NEWER_TAPEDECK.into()),
    };
    Ok((algorithm, decoded(bytes, length)?))
}

/// The bytes of a key or a fingerprint, which has exactly so many.
fn decoded(text: &str, length: usize) -> Result<Vec<u8>, String> {
    B64.decode(text).ok().filter(|bytes| bytes.len() == length).ok_or_else(|| "The key can't be read".into())
}

/// What stands in for a key that is too long to read, compare or put into an address; none for one that isn't. It is only ever
/// compared with that of a whole key, and nothing is remembered by it.
fn fingerprint(key: &str) -> Option<String> {
    let (_, bytes) = read_key(key).ok().filter(|(_, bytes)| bytes.len() > digest::SHA256_OUTPUT_LEN)?;
    Some(format!("{FINGERPRINT}{}", B64.encode(digest::digest(&digest::SHA256, &bytes))))
}

/// A key as people get to see it. Two that look the same are the same, also if one is only known by its fingerprint.
fn readable(key: &str) -> String {
    fingerprint(key).unwrap_or_else(|| key.to_string())
}

/// Whether that is a key or a fingerprint.
fn names_a_key(named: &str) -> Result<(), String> {
    match named.strip_prefix(FINGERPRINT) {
        Some(sum) => decoded(sum, digest::SHA256_OUTPUT_LEN).map(drop),
        None => read_key(named).map(drop),
    }
}

/// Whether `text` was signed with the private half of `key`, for `purpose`.
fn is_signed(key: &str, purpose: &str, text: &str, signature: &str) -> bool {
    let (Ok((algorithm, key)), Ok(signature)) = (read_key(key), B64.decode(signature)) else { return false };
    UnparsedPublicKey::new(algorithm, key).verify(format!("{purpose}\n{text}").as_bytes(), &signature).is_ok()
}

/// Whether the changes of keys lead from one to the other, each signed with the key before. Every key is gone on from once, so
/// no circle holds this up, nor many entries that aren't signed.
fn leads(history: &[Step], from: &str, to: &str) -> bool {
    let (mut reached, mut next) = (HashSet::from([from]), vec![from]);
    while let Some(key) = next.pop() {
        if key == to {
            return true;
        }
        for step in history.iter().filter(|step| step.signed_by == key) {
            if !reached.contains(step.key.as_str()) && is_signed(key, FOR_KEY, &step.key, &step.signature) {
                reached.insert(&step.key);
                next.push(&step.key);
            }
        }
    }
    false
}

/// What of a catalog may be installed. `named` is the key in its address, if there is one, `remembered` the one it had last, if
/// there was one, `built_in` the one that Tapedeck brings for it. With none of them, the first key there is counts.
fn verify(catalog: Catalog, named: Option<&str>, remembered: Option<&str>, built_in: Option<&str>) -> Result<Checked, String> {
    let Catalog { name, key, key_history, extensions } = catalog;
    key.as_deref().map(read_key).transpose()?;
    let known = remembered.or(built_in).filter(|key| !key.is_empty());
    let history: Vec<Step> = key_history.into_iter().filter_map(|step| serde_json::from_value(step).ok()).collect();
    if let Some(named) = named {
        // a fingerprint outlasts a change of keys, as it may be an earlier one's
        let earlier = history.iter().map(|step| &step.signed_by).find(|key| fingerprint(key).as_deref() == Some(named));
        let fits = |key: &str| readable(key) == readable(named) || earlier.is_some_and(|earlier| leads(&history, earlier, key));
        if !key.as_deref().is_some_and(fits) {
            return Err("The catalog doesn't have the key that is named in its address".into());
        }
    }
    let state = match (key.as_deref(), known) {
        (None, None) => State::Unsigned,
        (Some(key), known) if known.is_none_or(|known| leads(&history, known, key)) => State::Signed,
        _ => State::Changed,
    };
    let offers = if state == State::Changed { Vec::new() } else { offers(extensions, key.as_deref()) };
    Ok(Checked { name, state, known: known.map(Into::into), key, offers })
}

/// A catalog with anything at all in it.
#[cfg(fuzzing)]
pub fn check_catalog(input: &Value) {
    let Ok(catalog) = serde_json::from_value::<Catalog>(input.clone()) else { return };
    let named = catalog.key.as_deref().map(readable);
    let Ok(found) = verify(catalog, named.as_deref(), None, None) else { return };
    found.offers.iter().for_each(|offer| drop(offer.newest()));
}

/// What a catalog has, one for each id, with the versions that are signed with `key` if it has one.
fn offers(extensions: Vec<Value>, key: Option<&str>) -> Vec<Offer> {
    let mut seen = HashSet::new();
    let offers = extensions.into_iter().filter_map(|offer| serde_json::from_value(offer).ok());
    let first = offers.filter(|o: &Offer| services::valid_id(&o.id) && seen.insert(o.id.clone()));
    let checked = first.map(|mut offer| {
        let versions = std::mem::take(&mut offer.versions);
        let any = !versions.is_empty();
        let read = |version| match key {
            Some(key) => promised(version, &offer.id, key),
            None => serde_json::from_value(version).ok(),
        };
        let releases: Vec<Release> = versions.into_iter().filter_map(read).collect();
        offer.none_signed = key.is_some() && any && releases.is_empty();
        offer.releases = releases.into_iter().filter(|release| valid_version(&release.version)).collect();
        offer
    });
    checked.collect()
}

/// A version of the extension `id` as its author signed it with `key`.
fn promised(version: Value, id: &str, key: &str) -> Option<Release> {
    let SignedRelease { signed, signature, mut files } = serde_json::from_value(version).ok()?;
    if !is_signed(key, FOR_VERSION, &signed, &signature) {
        return None;
    }
    let promise: Promise = serde_json::from_str(&signed).ok().filter(|promise: &Promise| promise.id == id)?;
    let place = |(system, sha256): (String, String)| files.remove(&system).map(|Place { url }| (system, Download { url, sha256 }));
    let files = promise.files.into_iter().filter_map(place).collect();
    Some(Release { version: promise.version, changes: promise.changes, manifest: promise.manifest, files })
}

/// The key Tapedeck brings for a catalog.
fn built_in(address: &str) -> Option<&'static str> {
    (address == PRESET).then_some(PRESET_KEY)
}

/// What a catalog's key is remembered under: its address, with the built-in key if it has one. So what was remembered beside
/// another built-in key, or before there was one, no longer counts once Tapedeck brings a new one.
fn slot(address: &str, built_in: Option<&str>) -> String {
    built_in.map_or_else(|| address.to_string(), |key| format!("{address}#key={key}"))
}

fn by_address(s: &St, setting: &str) -> BTreeMap<String, String> {
    s.setting(setting).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

fn set_for(s: &St, setting: &str, address: &str, value: Option<&str>) -> Result<(), String> {
    let mut all = by_address(s, setting);
    match value {
        Some(value) => all.insert(address.into(), value.into()),
        None => all.remove(address),
    };
    s.set_setting(setting, &serde_json::to_string(&all).unwrap()).map(|_| ()).map_err(|e| e.to_string())
}

fn listed(s: &St, address: &str) -> bool {
    catalogs(s).iter().any(|listed| listed == address)
}

/// Reads the catalog at `address`, which has to have the key that is `named` with it, if there is one. For one on the list, or
/// `adding` to it, its key is remembered.
async fn read(s: &St, address: &str, named: Option<&str>, adding: bool) -> Result<Checked, String> {
    let catalog = fetch(address).await?;
    let built_in = built_in(address);
    // two that read it at once would each remember what they saw
    let _alone = s.extensions.keys.lock().unwrap();
    let remembered = by_address(s, KEYS).remove(&slot(address, built_in));
    let checked = verify(catalog, named, remembered.as_deref(), built_in)?;
    if adding || listed(s, address) {
        // whoever named the key has seen it
        let seen = named.is_some() && checked.key.as_deref().map(readable) == named.map(readable);
        take_note(s, address, &checked, seen)?;
    }
    Ok(checked)
}

/// Remembers a catalog's key if it is the first or was signed with the one before, and says so under Activity unless that is to
/// stay `quiet`. One that wasn't is warned of, once.
fn take_note(s: &St, address: &str, found: &Checked, quiet: bool) -> Result<(), String> {
    let (called, key) = (without_secrets(address), found.key.as_deref().unwrap_or_default());
    let warned = by_address(s, WARNED).remove(address);
    if found.state == State::Changed {
        if !quiet && warned.as_deref() != Some(key) {
            set_for(s, WARNED, address, Some(key))?;
            s.changed("services");
            let text = if key.is_empty() {
                format!("{called} has no key any more. Nothing is installed from it until you accept that under Settings › Extensions.")
            } else {
                format!(
                    "{called} has another key, which isn't signed with the one before. Nothing is installed from it until you accept the new key under Settings › Extensions."
                )
            };
            s.activity("catalog_changed", "", None, text);
        }
        return Ok(());
    }
    if warned.is_some() {
        set_for(s, WARNED, address, None)?;
        s.changed("services");
    }
    if found.key == found.known {
        return Ok(());
    }
    set_for(s, KEYS, &slot(address, built_in(address)), Some(key))?;
    if !quiet {
        let key = readable(key);
        let text = match &found.known {
            Some(_) => format!("{called} has a new key, signed with the one before: {key}"),
            None => format!("Remembered the key of {called}: {key}"),
        };
        s.activity("catalog_key", "", None, text);
    }
    Ok(())
}

/// Reads a catalog that is about to get on the list, and remembers its key.
pub async fn meet(s: &St, address: &str, named: Option<&str>) -> Result<(), String> {
    read(s, address, named, true).await.map(|_| ())
}

/// The catalogs on the list whose changed key was warned of and isn't accepted yet, each with the key it has now, empty for none.
pub fn changed(s: &St) -> BTreeMap<String, String> {
    let warned = by_address(s, WARNED).into_iter().filter(|(address, _)| listed(s, address));
    warned.map(|(address, key)| (address, readable(&key))).collect()
}

/// Whether a catalog still counts with the key that a version of it was checked with. While that was loaded or tried out, it may
/// have turned out to have another one, or an admin may have accepted another.
fn still_counts(s: &St, address: &str, key: Option<&str>) -> bool {
    let _alone = s.extensions.keys.lock().unwrap();
    let built_in = built_in(address);
    let known = by_address(s, KEYS).remove(&slot(address, built_in)).or(built_in.map(Into::into)).filter(|key| !key.is_empty());
    known.as_deref() == key && !by_address(s, WARNED).contains_key(address)
}

/// Goes by the key a catalog has now, or by none, from here on. An admin has compared the one that was `shown`, so if it has yet
/// another one by now, that isn't it.
pub async fn accept(s: &St, address: &str, shown: Option<&str>) -> Result<(), String> {
    if !listed(s, address) {
        return Err(NOT_LISTED.into());
    }
    shown.map(names_a_key).transpose()?;
    let key = fetch(address).await?.key;
    key.as_deref().map(read_key).transpose()?;
    if key.as_deref().map(readable) != shown.map(readable) {
        return Err("The catalog has another key by now: compare it again".into());
    }
    let _alone = s.extensions.keys.lock().unwrap();
    set_for(s, KEYS, &slot(address, built_in(address)), Some(key.as_deref().unwrap_or_default()))?;
    set_for(s, WARNED, address, None)?;
    info!("extension catalog {}: accepted {}", without_secrets(address), key.map_or("that it has no key".into(), |key| readable(&key)));
    Ok(())
}

/// Adds the keys a backup has to those here. One that is remembered stays: a backup may be old, or made up.
pub(super) fn restore_keys(s: &St, saved: &BTreeMap<String, String>) -> rusqlite::Result<()> {
    let Some(theirs) = saved.get(KEYS).and_then(|json| serde_json::from_str::<BTreeMap<String, String>>(json).ok()) else { return Ok(()) };
    let _alone = s.extensions.keys.lock().unwrap();
    let valid = |(at, key): (String, String)| {
        let (address, built_in) = address(&at).ok()?;
        read_key(&key).ok().map(|_| (slot(&address, built_in.as_deref()), key))
    };
    let mut keys: BTreeMap<String, String> = theirs.into_iter().filter_map(valid).collect();
    keys.extend(by_address(s, KEYS));
    s.set_setting(KEYS, &serde_json::to_string(&keys).unwrap()).map(|_| ())
}

/// The file for this system, or the one for every system.
fn file_here(release: &Release) -> Option<&Download> {
    let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    release.files.get(&here).or_else(|| release.files.get("any"))
}

impl Offer {
    /// The newest version this Tapedeck can run, or why there is none.
    fn newest(&self) -> Result<(Release, Manifest), String> {
        if self.none_signed {
            return Err("It has no version that is signed with the catalog's key".into());
        }
        let mut releases = self.releases.clone();
        let theirs: Vec<u64> = releases.iter().filter_map(|release| release.manifest["api"].as_u64()).collect();
        releases.retain(|release| release.manifest["api"] == API);
        if releases.is_empty() {
            let newer = theirs.iter().any(|api| *api > API as u64);
            return Err(if newer { NEWER_TAPEDECK } else { "It has no version that can be installed" }.into());
        }
        releases.retain(|release| file_here(release).is_some());
        let newest = releases.into_iter().reduce(|best, next| if newer(&best.version, &next.version) { next } else { best });
        let release = newest.ok_or("Not available for this system")?;
        let manifest: Manifest =
            serde_json::from_value(release.manifest.clone()).map_err(|e| format!("Its manifest can't be read: {e}"))?;
        if manifest.id != self.id {
            return Err("Its manifest is another extension's".into());
        }
        Ok((release, manifest))
    }
}

/// Whether `manifest` can take its place among what is installed, `catalog` being where it comes from.
fn fits(s: &St, catalog: &str, manifest: &Manifest) -> Result<(), String> {
    let installed = s.extensions.all();
    if let Some(before) = installed.iter().find(|program| program.manifest.id == manifest.id) {
        if before.catalog.as_deref() != Some(catalog) {
            return Err("It is installed from somewhere else".into());
        }
        if before.manifest.prefix != manifest.prefix {
            return Err("Its prefix isn't the one its channels are kept under".into());
        }
    }
    services::leaves_channels(&s.db.lock().unwrap(), manifest)?;
    manifest.check(&installed.iter().map(|program| program.manifest).collect::<Vec<_>>())
}

/// What the catalog at `address` has, if it has the key that is `named` with it.
pub async fn look(s: &St, address: &str, named: Option<&str>) -> Shelf {
    let mut shelf = Shelf {
        address: address.into(),
        name: None,
        error: None,
        state: None,
        key: None,
        verified: false,
        remembered: None,
        extensions: Vec::new(),
    };
    let found = match read(s, address, named, false).await {
        Ok(found) => found,
        Err(error) => return Shelf { error: Some(error), ..shelf },
    };
    let show = |offer: Offer| {
        let found = offer.newest().and_then(|(release, manifest)| fits(s, address, &manifest).map(|()| (release, manifest)));
        let installed =
            s.extensions.of(&offer.id).filter(|program| program.catalog.as_deref() == Some(address)).map(|program| program.version.clone());
        let (release, manifest, refused) = match found {
            Ok((release, manifest)) => (Some(release), Some(manifest), None),
            Err(why) => (None, None, Some(why)),
        };
        // one that can't be installed is still called something
        let called =
            || offer.releases.iter().find_map(|release| release.manifest["name"].as_str().map(|name| name.chars().take(60).collect()));
        let version = release.as_ref().map(|release| release.version.clone());
        Available {
            icon: manifest.as_ref().and_then(|m| m.icon.clone()),
            name: manifest.map(|m| m.name).or_else(called).unwrap_or_else(|| offer.id.clone()),
            newer: version.as_ref().zip(installed.as_ref()).is_some_and(|(version, installed)| newer(installed, version)),
            version,
            changes: release.and_then(|release| release.changes),
            refused,
            installed,
            description: offer.description,
            homepage: offer.homepage.filter(|url| url.starts_with("https://") && url.len() <= 500),
            id: offer.id,
        }
    };
    // versions that aren't signed may be from before the key, but an extension with nothing else isn't its author's
    let fits_key = found.offers.iter().any(|offer| !offer.releases.is_empty()) && !found.offers.iter().any(|offer| offer.none_signed);
    shelf.verified = found.state == State::Signed && fits_key;
    shelf.extensions = found.offers.into_iter().map(show).collect();
    let remembered = found.known.filter(|_| found.state == State::Changed).as_deref().map(readable);
    Shelf { name: Some(found.name), state: Some(found.state), key: found.key.as_deref().map(readable), remembered, ..shelf }
}

/// Puts the newest version of the extension `id` from `catalog` into service, in place of the one that is installed. What
/// was there before goes on if anything fails.
pub async fn install(s: &St, catalog: &str, id: &str) -> Result<(), String> {
    let _alone = by_hand(s).await;
    if !listed(s, catalog) {
        return Err(NOT_LISTED.into());
    }
    let found = read(s, catalog, None, false).await?;
    if found.state == State::Changed {
        return Err("The catalog's key has changed: accept the new one first".into());
    }
    let offer = found.offers.into_iter().find(|offer| offer.id == id).ok_or("The catalog doesn't have it any more")?;
    let (release, manifest) = offer.newest()?;
    fits(s, catalog, &manifest)?;
    if let Some(program) = s.extensions.of(id) {
        // a signature doesn't run out: an old version could bring back a hole that was closed since
        if newer(&release.version, &program.version) {
            return Err(format!("The catalog only has an older version: {}", release.version));
        }
        if !newer(&program.version, &release.version) {
            return Ok(());
        }
    }
    let into = folder(&s.config_dir).join(id).join(&release.version);
    download(&release, &into).await?;
    if !still_counts(s, catalog, found.key.as_deref()) {
        let _ = tokio::fs::remove_dir_all(&into).await;
        return Err(KEY_CHANGED.into());
    }
    put(s, catalog, &into, release.version, manifest).await
}

/// The turn of a change by hand. An update that nobody asked for gives way to it (`called_off`).
async fn by_hand(s: &St) -> tokio::sync::MutexGuard<'_, ()> {
    s.extensions.by_hand.fetch_add(1, Relaxed);
    s.changed("services");
    let alone = s.extensions.changing.lock().await;
    s.extensions.by_hand.fetch_sub(1, Relaxed);
    alone
}

/// The program of a version into a folder of its own, beside what is installed.
async fn download(release: &Release, into: &Path) -> Result<(), String> {
    let file = file_here(release).ok_or("Not available for this system")?;
    // what an earlier try left
    let _ = tokio::fs::remove_dir_all(into).await;
    tokio::fs::create_dir_all(into).await.map_err(|e| e.to_string())?;
    let fetched = fetch_program(file, into).await;
    if fetched.is_err() {
        let _ = tokio::fs::remove_dir_all(into).await;
    }
    fetched
}

/// Has the version downloaded `into` its folder take the place of the one that is installed.
async fn put(s: &St, catalog: &str, into: &Path, version: String, manifest: Manifest) -> Result<(), String> {
    let id = manifest.id.clone();
    let dir = folder(&s.config_dir).join(&id);
    let installed = Installed { version: version.clone(), catalog: Some(catalog.to_string()), manifest };
    let part = dir.join(format!("{INSTALLED}.part"));
    let write = async {
        let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
        out.write_all(&serde_json::to_vec_pretty(&installed).unwrap()).await.map_err(|e| e.to_string())?;
        to_disk(out).await.map_err(|e| e.to_string())?;
        services::keep_link(&s.db.lock().unwrap(), &installed.manifest).map_err(|e| e.to_string())?;
        // the last that can fail: a version that is named there is in service
        tokio::fs::rename(&part, dir.join(INSTALLED)).await.map_err(|e| e.to_string())
    };
    if let Err(why) = write.await {
        let _ = tokio::fs::remove_dir_all(into).await;
        return Err(why);
    }
    put_into_service(s, &dir, installed);
    s.extensions.broken.lock().unwrap().remove(&id);
    info!("extension {id}: {version} installed from {catalog}");
    if captures(s, &id).is_empty() {
        clear(&dir, &version);
    }
    s.changed("services");
    s.wake.notify_one();
    Ok(())
}

/// Where a program's updates come from: the catalog it was installed from, while that is on the list.
fn updates_from(s: &St, program: &Program) -> Option<String> {
    program.catalog.clone().filter(|address| catalogs(s).contains(address))
}

/// Whether the daily look may install its updates. That trust is in one catalog, so another one's extension doesn't have it.
pub fn updates_itself(s: &St, program: &Program) -> bool {
    program.catalog.is_some() && s.setting(&format!("{AUTO}{}", program.manifest.id)) == program.catalog
}

/// The setting that switches `updates_itself`. Without a catalog on the list there is nothing to switch on.
pub fn update_itself(s: &St, program: &Program, on: bool) -> (String, String) {
    (format!("{AUTO}{}", program.manifest.id), updates_from(s, program).filter(|_| on).unwrap_or_default())
}

/// Whether the daily look may put a version of `program` into service now.
fn trusted(s: &St, program: &Program) -> bool {
    updates_itself(s, program) && updates_from(s, program).is_some()
}

/// Ends as soon as an update that nobody asked for has to: it isn't allowed any more, or someone wants to change something.
async fn called_off(s: &St, program: &Program) {
    let mut events = s.events.subscribe();
    while trusted(s, program) && s.extensions.by_hand.load(Relaxed) == 0 {
        // whatever changes that is told here; some that were missed count as one
        let _ = events.recv().await;
    }
}

/// The version of an update that the last daily look found and nobody has installed yet.
pub fn waiting(s: &St, program: &Program) -> Option<String> {
    updates_from(s, program)?;
    s.setting(&format!("{FOUND}{}", program.manifest.id)).filter(|version| newer(&program.version, version))
}

/// The daily look for updates, in the catalogs that something is installed from.
pub async fn check_updates(s: &St) {
    check(s, WAIT_SECS).await;
}

async fn check(s: &St, wait: i64) {
    let installed = s.extensions.all();
    let addresses: BTreeSet<String> = installed.iter().filter_map(|program| updates_from(s, program)).collect();
    for address in addresses {
        let Checked { offers, key, .. } = match read(s, &address, None, false).await {
            Ok(found) => found,
            Err(why) => {
                warn!("looking for updates of extensions in {}: {why}", without_secrets(&address));
                continue;
            }
        };
        for id in installed.iter().filter(|program| program.catalog.as_ref() == Some(&address)).map(|program| &program.manifest.id) {
            let offer = offers.iter().find(|offer| offer.id == *id);
            // called off, it is looked at again as things are then, after what someone changed by hand
            while !update(s, &address, id, offer, key.as_deref(), wait).await {}
        }
    }
}

/// Since when the newest version is known here. By this computer's clock, as a date in the catalog could be made up, and of the
/// very same program and manifest, as they could be exchanged under the version's number.
fn first_seen(s: &St, id: &str, release: &Release) -> i64 {
    let sum = file_here(release).map(|file| file.sha256.to_ascii_lowercase());
    let what = format!("{} {} {}", release.version, sum.unwrap_or_default(), release.manifest);
    let what = hex(digest::digest(&digest::SHA256, what.as_bytes()));
    let setting = format!("{SEEN}{id}");
    let before = s.setting(&setting).and_then(|seen| seen.strip_prefix(&what)?.trim().parse().ok());
    before.unwrap_or_else(|| {
        let now = crate::now();
        let _ = s.set_setting(&setting, &format!("{what} {now}"));
        now
    })
}

/// Tells once of a version that is newer than the installed one, or installs it where that is switched on and it is known for
/// `wait` seconds. One that doesn't work never takes the installed one's place, and one that asks for something new waits for
/// someone to look at it. `false` if it was called off.
async fn update(s: &St, address: &str, id: &str, offer: Option<&Offer>, key: Option<&str>, wait: i64) -> bool {
    let _alone = s.extensions.changing.lock().await;
    // as it is by now: it may have been updated or removed by hand, or its catalog taken off the list
    let Some(program) = s.extensions.of(id).filter(|program| updates_from(s, program).as_deref() == Some(address)) else { return true };
    let found = format!("{FOUND}{id}");
    let offer = offer.filter(|_| still_counts(s, address, key));
    let newest = offer.and_then(|offer| offer.newest().ok()).filter(|(release, _)| newer(&program.version, &release.version));
    let Some((release, manifest)) = newest else {
        let _ = s.set_setting(&found, "");
        return true;
    };
    let (name, before, version) = (&program.manifest.name, &program.version, &release.version);
    let failed = s.setting(&format!("{FAILED}{id}"));
    let has = |field: &super::Field| program.manifest.settings.iter().any(|old| old.key == field.key && old.kind == field.kind);
    let as_before = fits(s, address, &manifest).is_ok() && manifest.settings.iter().all(has);
    let waited = first_seen(s, id, &release) + wait <= crate::now();
    if trusted(s, &program) && as_before && waited && failed.as_ref() != Some(version) {
        match install_itself(s, address, key, &program, &release, manifest).await {
            Ok(()) => {
                s.activity("tools", "", None, format!("Updated {name} from {before} to {version}"));
                return true;
            }
            Err(Stopped::CalledOff) => return false,
            Err(Stopped::Broken(why)) => {
                give_up(s, &program, version, &why);
                return true;
            }
            Err(Stopped::NotNow(why)) => warn!("extension {id}: {version} isn't installed: {why}"),
        }
    }
    if s.setting(&found).as_ref() != Some(version) {
        let _ = s.set_setting(&found, version);
        s.changed("services");
        let new = release.changes.as_ref().map(news).filter(|new| !new.is_empty());
        let new = new.map(|new| format!(". New: {new}")).unwrap_or_default();
        s.activity("extension_update", "", None, format!("{name} has an update to {version}{new}"));
    }
    true
}

/// Why a version wasn't installed by the daily look.
pub(super) enum Stopped {
    CalledOff,
    /// It doesn't work.
    Broken(String),
    /// Something that another day may be otherwise.
    NotNow(String),
}

/// Downloads a version, tries it out and has it take the place of `program`, for as long as that is allowed.
async fn install_itself(
    s: &St,
    address: &str,
    key: Option<&str>,
    program: &Program,
    release: &Release,
    manifest: Manifest,
) -> Result<(), Stopped> {
    let (id, version) = (&program.manifest.id, &release.version);
    let dir = folder(&s.config_dir).join(id);
    let into = dir.join(version);
    let trying = format!("{TRYING}{id}");
    let counts = || if still_counts(s, address, key) { Ok(()) } else { Err(Stopped::NotNow(KEY_CHANGED.into())) };
    let checked = async {
        tokio::select! {
            () = called_off(s, program) => return Err(Stopped::CalledOff),
            fetched = download(release, &into) => fetched.map_err(Stopped::NotNow)?,
        }
        counts()?;
        // noted first: a version that takes Tapedeck down with it is known by that at the next start (`went_down`)
        s.set_setting(&trying, version).map_err(|e| Stopped::NotNow(e.to_string()))?;
        let installed = Installed { version: version.clone(), catalog: None, manifest: manifest.clone() };
        let works = program_of(s, &dir, installed).works(s, called_off(s, program)).await;
        let _ = s.set_setting(&trying, "");
        works?;
        counts()?;
        if trusted(s, program) { Ok(()) } else { Err(Stopped::CalledOff) }
    };
    if let Err(why) = checked.await {
        let _ = tokio::fs::remove_dir_all(&into).await;
        return Err(why);
    }
    put(s, address, &into, version.clone(), manifest).await.map_err(Stopped::NotNow)
}

/// Says that a version doesn't work, which isn't tried again.
fn give_up(s: &St, program: &Program, version: &str, why: &str) {
    let (id, name, before) = (&program.manifest.id, &program.manifest.name, &program.version);
    let rows = [(FOUND, version), (FAILED, version), (TRYING, "")].map(|(key, value)| (format!("{key}{id}"), value.to_string()));
    let _ = s.set_settings(&rows);
    s.changed("services");
    s.activity("extension_failed", "", None, format!("{name} stays at {before}, as the update to {version} doesn't work: {why}"));
}

/// At a start: whether Tapedeck went down while it tried a version out. That may have been the reason, and would be again.
pub(super) fn went_down(s: &St, program: &Program) {
    let version = s.setting(&format!("{TRYING}{}", program.manifest.id));
    if let Some(version) = version.filter(|version| newer(&program.version, version)) {
        give_up(s, program, &version, "Tapedeck stopped while it was being tried");
    }
}

/// What an author says is new, for one line: in English, and no longer than fits there.
fn news(changes: &Text) -> String {
    let whole = changes.english().split_whitespace().collect::<Vec<_>>().join(" ");
    let start = clean(&whole, 300);
    if start.len() < whole.len() { format!("{start}…") } else { start }
}

/// Only the flush tells of an error in the last write, which goes on in the background: a full disk, say.
async fn to_disk(mut file: tokio::fs::File) -> std::io::Result<()> {
    file.flush().await?;
    file.sync_all().await
}

fn hex(digest: digest::Digest) -> String {
    digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The program into the version's folder, unless it isn't what the catalog says it is.
async fn fetch_program(file: &Download, into: &Path) -> Result<(), String> {
    let part = into.join("program.part");
    let mut answer = request(&file.url, Duration::from_secs(600)).await?;
    let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
    let (mut sum, mut left) = (digest::Context::new(&digest::SHA256), PROGRAM_MAX);
    while let Some(piece) = piece(&mut answer, &mut left).await? {
        sum.update(piece.as_ref());
        out.write_all(piece.as_ref()).await.map_err(|e| e.to_string())?;
    }
    to_disk(out).await.map_err(|e| e.to_string())?;
    let sum = hex(sum.finish());
    if !sum.eq_ignore_ascii_case(&file.sha256) {
        return Err("The download isn't what the catalog says: its checksum is another one".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).await.map_err(|e| e.to_string())?;
    }
    // Windows runs a program by its name's end
    let compiled = cfg!(windows) && std::fs::read(&part).is_ok_and(|bytes| bytes.starts_with(b"MZ"));
    tokio::fs::rename(&part, into.join(if compiled { "program.exe" } else { "program" })).await.map_err(|e| e.to_string())
}

/// The channels of the extension `id` that are being captured.
fn captures(s: &St, id: &str) -> Vec<String> {
    let mine = |login: &str| services::Platform::of(login).settings_id() == Some(id);
    s.recordings.lock().unwrap().values().map(|r| r.login.clone()).filter(|login| mine(login)).collect()
}

/// Deletes the folders of other versions than `keep`. One that something still runs from is left for the next start.
pub(super) fn clear(dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let old = |path: &PathBuf| path.is_dir() && path.file_name().is_some_and(|name| name != keep && name != "data");
    for path in entries.flatten().map(|entry| entry.path()).filter(old) {
        if let Err(e) = std::fs::remove_dir_all(&path) {
            debug!("{}: {e}", path.display());
        }
    }
}

/// Ends what still runs of an extension that isn't in service any more, its recordings with it.
async fn end_all(s: &St, program: &Program) {
    let running = captures(s, &program.manifest.id);
    services::link(&program.manifest.prefix, &program.manifest.id);
    super::no_need_to_tell(s, &program.manifest.prefix);
    for login in &running {
        s.kill(login);
    }
    program.stop();
    let ending = || {
        let open = "SELECT EXISTS(SELECT 1 FROM recording_parts p JOIN history h ON h.id = p.history_id
                     WHERE p.ended_at IS NULL AND substr(h.login, 1, length(?1)) = ?1)";
        s.db.lock().unwrap().query_row(open, [&program.manifest.key_prefix], |r| r.get(0)).unwrap_or(false)
    };
    // its files are in use until then
    for _ in 0..300 {
        if running.is_empty() || !ending() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Reads the extensions' folder again, as a start of Tapedeck does, for what someone changed in it by hand: every program
/// starts anew, and what is gone is out of service. One that can't be used any more goes on as it was. Running captures stay
/// with the program they began with.
pub async fn reload(s: &St) {
    let _alone = by_hand(s).await;
    s.extensions.broken.lock().unwrap().clear();
    let there = |program: &Arc<Program>| folder(&s.config_dir).join(&program.manifest.id).join(INSTALLED).is_file();
    // first, as a new one may have its prefix
    for program in s.extensions.all().into_iter().filter(|program| !there(program)) {
        s.extensions.running.lock().unwrap().remove(&program.manifest.id);
        end_all(s, &program).await;
        info!("extension {}: its folder is gone", program.manifest.name);
    }
    super::start_all(s);
    s.changed("services");
    s.changed("schedules");
    s.wake.notify_one();
}

/// Takes an extension out of service. Its running recordings are saved with what they have; its channels, their recordings and
/// all settings stay, for when it is installed again.
pub async fn remove(s: &St, id: &str) -> Result<(), String> {
    // before anything else, so that nothing new gets in; and whoever installs it again decides again
    let _ = s.db.lock().unwrap().execute("UPDATE settings SET value = '' WHERE key = ?1", [format!("{AUTO}{id}")]);
    let _alone = by_hand(s).await;
    let dir = folder(&s.config_dir).join(id);
    let known = s.extensions.broken.lock().unwrap().remove(id).is_some();
    let program = s.extensions.running.lock().unwrap().remove(id);
    if program.is_none() && !known {
        return Err("No such extension".into());
    }
    if let Some(program) = &program {
        end_all(s, program).await;
    }
    // without it nothing is loaded at the next start, whatever else is left
    let _ = tokio::fs::remove_file(dir.join(INSTALLED)).await;
    // Windows lets go of an ended program's file a moment later, and a twin's chat may take its time to end
    for wait in [0, 200, 1000, 6000] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        if tokio::fs::remove_dir_all(&dir).await.is_ok() || !dir.exists() {
            break;
        }
    }
    info!("extension {id}: removed");
    s.changed("services");
    s.changed("schedules");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{one, seed, services::Platform, until};
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
    use serde_json::json;
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    fn sum(program: &[u8]) -> String {
        hex(digest::digest(&digest::SHA256, program))
    }

    async fn look(s: &St, address: &str) -> Shelf {
        super::look(s, address, None).await
    }

    /// The daily look as it is once every version is known for long enough.
    async fn check_updates(s: &St) {
        check(s, 0).await;
    }

    /// An author's key pair.
    enum Author {
        Ed25519(Ed25519KeyPair),
        MlDsa(PqdsaKeyPair),
    }

    impl Author {
        fn new() -> Author {
            Author::Ed25519(Ed25519KeyPair::generate().unwrap())
        }

        fn ml_dsa() -> Author {
            Author::MlDsa(PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap())
        }

        fn key(&self) -> String {
            match self {
                Author::Ed25519(pair) => format!("ed25519:{}", B64.encode(pair.public_key())),
                Author::MlDsa(pair) => format!("ml-dsa-65:{}", B64.encode(pair.public_key())),
            }
        }

        /// The one of the bytes in its key.
        fn fingerprint(&self) -> String {
            let key = self.key();
            let bytes = B64.decode(key.split_once(':').unwrap().1).unwrap();
            format!("sha256:{}", B64.encode(digest::digest(&digest::SHA256, &bytes)))
        }

        fn signature(&self, bytes: &[u8]) -> Vec<u8> {
            match self {
                Author::Ed25519(pair) => pair.sign(bytes).as_ref().into(),
                Author::MlDsa(pair) => {
                    let mut signature = vec![0; 3309];
                    assert_eq!(pair.sign(bytes, &mut signature), Ok(3309));
                    signature
                }
            }
        }

        fn sign(&self, purpose: &str, text: &str) -> String {
            B64.encode(self.signature(format!("{purpose}\n{text}").as_bytes()))
        }

        /// `release` as a version of `id`, with this author's signature.
        fn signs(&self, id: &str, mut release: Value) -> Value {
            let files = release["files"].as_object().unwrap().iter();
            let files: BTreeMap<&String, &Value> = files.map(|(system, file)| (system, &file["sha256"])).collect();
            let promise = json!({ "id": id, "version": release["version"], "changes": release["changes"], "manifest": release["manifest"], "files": files });
            release["signature"] = self.sign(FOR_VERSION, &promise.to_string()).into();
            release["signed"] = promise.to_string().into();
            release
        }

        /// The change from this author's key to the one of `next`.
        fn hands_over(&self, next: &Author) -> Value {
            json!({ "key": next.key(), "signed_by": self.key(), "signature": self.sign(FOR_KEY, &next.key()) })
        }
    }

    fn verified(catalog: Value, remembered: Option<&str>, built_in: Option<&str>) -> Result<Checked, String> {
        verify(serde_json::from_value(catalog).unwrap(), None, remembered, built_in)
    }

    /// Where the server never answers.
    const HANGS: &str = "/hangs";

    /// A web server with these files, which a test can change.
    #[derive(Clone)]
    struct Server {
        base: String,
        files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        /// The paths it was asked for.
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        async fn start() -> Server {
            let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Default::default();
            let asked: Arc<Mutex<Vec<String>>> = Default::default();
            let (served, noted) = (files.clone(), asked.clone());
            let answer = move |uri: axum::http::Uri| {
                noted.lock().unwrap().push(uri.path().to_string());
                let file = served.lock().unwrap().get(uri.path()).cloned();
                async move {
                    if uri.path() == HANGS {
                        std::future::pending::<()>().await;
                    }
                    file.ok_or(axum::http::StatusCode::NOT_FOUND)
                }
            };
            Server { base: crate::test_serve(axum::Router::new().fallback(answer)).await, files, asked }
        }

        /// What it was asked for since the last time.
        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }

        fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
            self.files.lock().unwrap().insert(path.into(), bytes.into());
        }

        /// A release of `id` whose program is `program`, as a catalog lists it.
        fn release(&self, id: &str, version: &str, program: &str) -> Value {
            let path = format!("/{id}-{version}");
            self.put(&path, program);
            let manifest = json!({ "api": 1, "id": id, "prefix": id, "name": id.to_uppercase(), "qualities": ["best"] });
            let file = json!({ "url": format!("{}{path}", self.base), "sha256": sum(program.as_bytes()) });
            json!({ "version": version, "manifest": manifest, "files": { "any": file } })
        }

        /// Puts a catalog there and on `s`'s list; its address.
        fn list(&self, s: &St, extensions: Value) -> String {
            self.put("/catalog.json", json!({ "name": "Tests", "extensions": extensions }).to_string());
            let address = format!("{}/catalog.json", self.base);
            save_catalogs(s, std::slice::from_ref(&address)).unwrap();
            address
        }
    }

    #[test]
    fn a_catalog_is_known_by_one_address() {
        let anna = Author::ml_dsa();
        for (input, address, file) in [
            (
                "https://github.com/anna/extensions",
                "https://github.com/anna/extensions",
                "https://raw.githubusercontent.com/anna/extensions/HEAD/catalog.json",
            ),
            (
                " github.com/anna/extensions.git/ ",
                "https://github.com/anna/extensions",
                "https://raw.githubusercontent.com/anna/extensions/HEAD/catalog.json",
            ),
            (
                "https://www.github.com/anna/x/tree/dev/new?tab=1#a",
                "https://github.com/anna/x/tree/dev/new",
                "https://raw.githubusercontent.com/anna/x/dev/new/catalog.json",
            ),
            ("https://example.com/my/catalog.json", "https://example.com/my/catalog.json", "https://example.com/my/catalog.json"),
            ("http://127.0.0.1:9000/catalog.json", "http://127.0.0.1:9000/catalog.json", "http://127.0.0.1:9000/catalog.json"),
        ] {
            assert_eq!(super::address(input), Ok((address.into(), None)), "{input}");
            assert_eq!((super::address(address), source(address).as_str()), (Ok((address.into(), None)), file));
            // the key is no part of it
            let input = input.split('#').next().unwrap().trim();
            for (fragment, key) in ["", "a&", "readme#"].into_iter().zip([Author::new().key(), anna.key(), anna.fingerprint()]) {
                assert_eq!(super::address(&format!(" {input}#{fragment}key={key} ")), Ok((address.into(), Some(key))), "{input}");
            }
        }
        let fingerprint = anna.fingerprint();
        for key in [
            "",
            "ed25519:abc",
            "ml-dsa-65:abc",
            "sha256:",
            &format!("{fingerprint}="),
            &fingerprint[..fingerprint.len() - 1],
            &format!("sha256:{}", sum(b"in hex")),
        ] {
            assert_eq!(super::address(&format!("https://github.com/anna/x#key={key}")).unwrap_err(), "The key can't be read", "{key}");
        }
        assert_eq!(super::address("https://github.com/anna/x#key=ed448:abc").unwrap_err(), NEWER_TAPEDECK);
        for input in [
            "",
            "extensions",
            "http://example.com/catalog.json",
            "ftp://example.com/x",
            "file:///etc/passwd",
            "https://example.com",
            "https://github.com",
            "https://github.com/anna",
            "https://github.com/anna/x/blob/main/catalog.json",
            "https://anna:pw@example.com/x",
            "https://169.254.169.254/latest",
        ] {
            assert_eq!(super::address(input).unwrap_err(), NOT_A_CATALOG, "{input}");
        }
    }

    /// Has the database of `s` go through the step that moves the preset.
    fn updated(s: &St) {
        let db = s.db.lock().unwrap();
        db.pragma_update(None, "user_version", 48).unwrap();
        crate::db::migrate(&db).unwrap();
    }

    const ANNA: &str = "https://github.com/anna/extensions";

    #[test]
    fn the_preset_is_known_by_its_address_from_before() {
        for input in
            [PRESET_BEFORE, "github.com/mindus1/Tapedeck-Extensions.git/", "https://www.github.com/Ferrichrome/tapedeck-extensions", PRESET]
        {
            assert_eq!(super::address(input), Ok((PRESET.into(), None)), "{input}");
            assert_eq!(super::address(&format!("{input}#key={PRESET_KEY}")), Ok((PRESET.into(), Some(PRESET_KEY.into()))), "{input}");
        }
        for other in ["https://github.com/Mindus1/tapedeck-extensions-2", "https://github.com/anna/tapedeck-extensions", ANNA] {
            assert_eq!(super::address(other), Ok((other.into(), None)));
        }
    }

    #[test]
    fn the_list_has_the_moved_preset_once() {
        for (before, now) in [
            (None, vec![PRESET]),
            (Some(vec![PRESET_BEFORE]), vec![PRESET]),
            (Some(vec![ANNA, PRESET_BEFORE]), vec![ANNA, PRESET]),
            (Some(vec![PRESET_BEFORE, ANNA, PRESET]), vec![PRESET, ANNA]),
            (Some(vec![PRESET, ANNA, PRESET_BEFORE]), vec![PRESET, ANNA]),
            // taken off the list, it stays off
            (Some(vec![ANNA]), vec![ANNA]),
            (Some(vec![]), vec![]),
        ] {
            let s = crate::test_state();
            if let Some(before) = &before {
                s.set_setting(CATALOGS, &json!(before).to_string()).unwrap();
            }
            updated(&s);
            assert_eq!(catalogs(&s), now, "{before:?}");
            // and no backup brings the old one back
            let saved = BTreeMap::from([(CATALOGS.to_string(), json!(before.unwrap_or_default()).to_string())]);
            s.set_settings(&super::super::restored(&s, &saved)).unwrap();
            assert!(!catalogs(&s).iter().any(|address| address == PRESET_BEFORE));
            assert!(catalogs(&s).iter().filter(|address| *address == PRESET).count() <= 1);
        }
    }

    #[test]
    fn the_moved_preset_keeps_its_key_and_what_was_warned_of() {
        let [accepted, other, third] = std::array::from_fn(|_| Author::new());
        let read = |s: &St, key: &str| {
            let remembered = by_address(s, KEYS).remove(&slot(PRESET, built_in(PRESET)));
            verified(json!({ "name": "x", "key": key }), remembered.as_deref(), built_in(PRESET)).unwrap()
        };
        // untouched: nothing but the built-in key counts
        let s = crate::test_state();
        updated(&s);
        assert_eq!((read(&s, PRESET_KEY).state, read(&s, &other.key()).state), (State::Signed, State::Changed));
        assert!(still_counts(&s, PRESET, Some(PRESET_KEY)) && !still_counts(&s, PRESET, Some(&other.key())));

        // an admin accepted another key. What was remembered without the built-in one beside it, at either address, still doesn't
        // count, nor what a backup brought for the new address
        let s = crate::test_state();
        let keys = json!({
            slot(PRESET_BEFORE, Some(PRESET_KEY)): accepted.key(), slot(PRESET, Some(PRESET_KEY)): other.key(),
            PRESET_BEFORE: other.key(), PRESET: other.key(), ANNA: third.key(),
        });
        s.set_setting(KEYS, &keys.to_string()).unwrap();
        updated(&s);
        assert_eq!((read(&s, &accepted.key()).state, read(&s, &other.key()).state), (State::Signed, State::Changed));
        assert_eq!(read(&s, PRESET_KEY).state, State::Changed);
        assert!(!s.setting(KEYS).unwrap().contains("Mindus1"));
        assert_eq!(by_address(&s, KEYS).get(ANNA), Some(&third.key()));

        // a key that was warned of is still one to accept, without another word; yet another one is warned of
        let s = crate::test_state();
        s.set_setting(WARNED, &json!({ PRESET_BEFORE: other.key() }).to_string()).unwrap();
        updated(&s);
        assert_eq!(changed(&s), BTreeMap::from([(PRESET.to_string(), other.key())]));
        assert!(!still_counts(&s, PRESET, Some(PRESET_KEY)));
        take_note(&s, PRESET, &read(&s, &other.key()), false).unwrap();
        assert_eq!(told(&s), [""; 0]);
        take_note(&s, PRESET, &read(&s, &third.key()), false).unwrap();
        assert_eq!(told(&s).len(), 1);

        // a backup's key is for the preset, too, unless one is remembered here
        let saved = BTreeMap::from([(KEYS.to_string(), json!({ slot(PRESET_BEFORE, Some(PRESET_KEY)): accepted.key() }).to_string())]);
        let s = crate::test_state();
        restore_keys(&s, &saved).unwrap();
        assert_eq!(read(&s, &accepted.key()).state, State::Signed);
        set_for(&s, KEYS, &slot(PRESET, Some(PRESET_KEY)), Some(&third.key())).unwrap();
        restore_keys(&s, &saved).unwrap();
        assert_eq!((read(&s, &accepted.key()).state, read(&s, &third.key()).state), (State::Changed, State::Signed));
    }

    #[tokio::test]
    async fn an_extension_from_the_preset_goes_on_getting_its_updates() {
        let s = crate::test_state();
        let manifest = |id: &str| json!({ "api": 1, "id": id, "prefix": id, "name": id.to_uppercase(), "qualities": ["best"] });
        for (id, catalog) in [("moved1", PRESET_BEFORE), ("moved2", PRESET_BEFORE), ("moved3", ANNA)] {
            let dir = folder(&s.config_dir).join(id);
            std::fs::create_dir_all(dir.join("1.0.0")).unwrap();
            std::fs::write(dir.join("1.0.0/program"), "x").unwrap();
            std::fs::write(dir.join(INSTALLED), json!({ "version": "1.0.0", "catalog": catalog, "manifest": manifest(id) }).to_string())
                .unwrap();
        }
        s.set_settings(&[("extension_auto_moved1", PRESET_BEFORE.to_string()), ("extension_auto_moved2", String::new())]).unwrap();
        s.set_setting("extension_found_moved1", "1.1.0").unwrap();
        updated(&s);
        super::super::load(&s);
        let [moved, by_hand, annas] = ["moved1", "moved2", "moved3"].map(|id| s.extensions.of(id).unwrap());
        for program in [&moved, &by_hand] {
            assert_eq!(updates_from(&s, program).as_deref(), Some(PRESET));
            fits(&s, PRESET, program.manifest).unwrap();
        }
        assert_eq!((trusted(&s, &moved), trusted(&s, &by_hand)), (true, false));
        assert_eq!(waiting(&s, &moved).as_deref(), Some("1.1.0"));
        assert_eq!((annas.catalog.as_deref(), updates_from(&s, &annas)), (Some(ANNA), None));
        // the trust goes with the catalog's place on the list, as ever
        save_catalogs(&s, &[ANNA.into()]).unwrap();
        assert!(!updates_itself(&s, &moved));
    }

    #[test]
    fn offers_the_newest_version_that_runs_here() {
        let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let release = |version: &str, api: u32, system: &str| {
            json!({ "version": version, "manifest": { "api": api, "id": "demo", "prefix": "demo", "name": "Demo", "qualities": ["best"], "later": [1] },
                    "files": { system: { "url": "https://x.test/p", "sha256": "" } } })
        };
        let newest = |versions: Value| {
            let found = verified(json!({ "name": "x", "extensions": [{ "id": "demo", "versions": versions }] }), None, None).unwrap();
            found.offers[0].newest().map(|(release, _)| release.version)
        };
        assert_eq!(
            newest(json!([release("1.9.0", 1, "any"), release("1.10.0", 1, &here), release("2.0.0", 2, "any")])).as_deref(),
            Ok("1.10.0")
        );
        // nor does a version that no other could follow, or one that isn't for this system
        assert_eq!(newest(json!([release("1.1.0-rc1", 1, "any"), release("1.0.0", 1, "any")])).as_deref(), Ok("1.0.0"));
        assert_eq!(newest(json!([release("1.1.0", 1, "plan9-mips"), release("1.0.0", 1, "any")])).as_deref(), Ok("1.0.0"));
        // one that can't be read takes no other with it
        assert_eq!(newest(json!([{ "version": 3 }, release("../4", 1, "any"), release("1.0.0", 1, "any")])).as_deref(), Ok("1.0.0"));
        for (versions, why) in [
            (json!([release("2.0.0", 2, "any")]), "It needs a newer Tapedeck"),
            (json!([]), "It has no version that can be installed"),
            (json!([release("1.0.0", 1, "plan9-mips")]), "Not available for this system"),
        ] {
            assert_eq!(newest(versions).unwrap_err(), why);
        }
    }

    #[test]
    fn only_what_its_author_signed_is_in_a_signed_catalog() {
        offers_only_what_anna_signed(Author::new(), Author::new());
    }

    #[test]
    fn a_catalog_signed_with_ml_dsa_has_only_what_its_author_signed() {
        offers_only_what_anna_signed(Author::ml_dsa(), Author::ml_dsa());
    }

    #[test]
    fn a_signature_of_another_kind_than_the_key_doesnt_count() {
        offers_only_what_anna_signed(Author::ml_dsa(), Author::new());
        offers_only_what_anna_signed(Author::new(), Author::ml_dsa());
    }

    /// Of a catalog with anna's key, with eve as someone else.
    fn offers_only_what_anna_signed(anna: Author, eve: Author) {
        let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let plain = |version: &str| {
            json!({ "version": version, "changes": "New", "manifest": { "api": 1, "id": "demo", "prefix": "demo", "name": "Demo", "qualities": ["best"] },
                    "files": { "any": { "url": "https://x.test/p", "sha256": "aa" } } })
        };
        let newest = |version: &Value| {
            let catalog = json!({ "name": "x", "key": anna.key(), "extensions": [{ "id": "demo", "versions": [version] }] });
            let found = verified(catalog, None, None).unwrap();
            let (release, manifest) = found.offers[0].newest()?;
            let files: Vec<_> = release.files.into_iter().map(|(system, file)| (system, file.url, file.sha256)).collect();
            Ok::<_, String>((release.version, release.changes, manifest.name, files))
        };
        let good = anna.signs("demo", plain("1.1.0"));
        let expected = |url: &str| {
            Ok(("1.1.0".to_string(), Some(Text::Any("New".into())), "Demo".to_string(), vec![("any".to_string(), url.into(), "aa".into())]))
        };
        assert_eq!(newest(&good), expected("https://x.test/p"));

        // of what stands beside the signed text, only the addresses count
        let mut beside = good.clone();
        beside["version"] = json!("9.0.0");
        beside["changes"] = json!("Newer");
        beside["manifest"]["name"] = json!("Another");
        beside["files"] =
            json!({ "any": { "url": "https://y.test/p", "sha256": "bb" }, here: { "url": "https://y.test/q", "sha256": "bb" } });
        assert_eq!(newest(&beside), expected("https://y.test/p"));
        beside["files"] = json!({});
        assert_eq!(newest(&beside).unwrap_err(), "Not available for this system");

        let with = |field: &str, value: String| {
            let mut version = good.clone();
            version[field] = value.into();
            version
        };
        let text = good["signed"].as_str().unwrap();
        let signature = good["signature"].as_str().unwrap();
        let signed = |text: &str| json!({ "signed": text, "signature": anna.sign(FOR_VERSION, text), "files": good["files"] });
        let bytes = B64.decode(signature).unwrap();
        for (what, version) in [
            ("not at all", plain("1.1.0")),
            ("another version", with("signed", text.replace("1.1.0", "1.2.0"))),
            ("another checksum", with("signed", text.replace("\"aa\"", "\"bb\""))),
            ("another manifest", with("signed", text.replace("best", "worst"))),
            ("by someone else", eve.signs("demo", plain("1.1.0"))),
            ("for another extension", anna.signs("echo", plain("1.1.0"))),
            ("as a key", with("signature", anna.sign(FOR_KEY, text))),
            ("without its purpose", with("signature", B64.encode(anna.signature(text.as_bytes())))),
            ("a byte short", with("signature", B64.encode(&bytes[1..]))),
            ("a byte longer", with("signature", B64.encode([&bytes[..], &[0]].concat()))),
            ("padded", with("signature", format!("{signature}=="))),
            ("empty", with("signature", String::new())),
            ("no JSON", signed("demo 1.1.0")),
            ("no checksums", signed(r#"{"id":"demo","version":"1.1.0","manifest":{}}"#)),
            ("no text", json!({ "signed": { "id": "demo" }, "signature": signature })),
        ] {
            assert_eq!(newest(&version).unwrap_err(), "It has no version that is signed with the catalog's key", "{what}");
        }
        // signed or not, a version is part of a path
        assert_eq!(newest(&anna.signs("demo", plain("../4"))).unwrap_err(), "It has no version that can be installed");
    }

    #[test]
    fn a_catalogs_key_counts_as_long_as_each_change_is_signed_with_the_one_before() {
        follows_only_signed_changes(std::array::from_fn(|_| Author::new()));
    }

    #[test]
    fn a_catalog_goes_over_to_ml_dsa_and_on_to_another_key_of_that_kind() {
        follows_only_signed_changes([Author::new(), Author::ml_dsa(), Author::ml_dsa(), Author::ml_dsa()]);
    }

    fn follows_only_signed_changes([a, b, c, d]: [Author; 4]) {
        let state = |remembered: Option<&Author>, history: &[Value], key: Option<&Author>| {
            let catalog = json!({ "name": "x", "key": key.map(Author::key), "key_history": history, "extensions": [{ "id": "demo" }] });
            let found = verified(catalog, remembered.map(Author::key).as_deref(), None).unwrap();
            assert_eq!(found.offers.is_empty(), found.state == State::Changed);
            found.state
        };
        let all = [json!("rubbish"), c.hands_over(&d), b.hands_over(&c), json!({ "key": 1 }), a.hands_over(&b)];
        let forged = |step: Value, signature: String| json!({ "key": step["key"], "signed_by": step["signed_by"], "signature": signature });
        for (what, remembered, history, key, expected) in [
            ("no key", None, &[][..], None, State::Unsigned),
            ("the first", None, &[], Some(&a), State::Signed),
            ("the same", Some(&a), &[], Some(&a), State::Signed),
            ("a signed change", Some(&a), &[a.hands_over(&b)], Some(&b), State::Signed),
            ("several", Some(&a), &all, Some(&d), State::Signed),
            ("the last of several", Some(&c), &all, Some(&d), State::Signed),
            ("not signed", Some(&a), &[], Some(&b), State::Changed),
            ("removed", Some(&a), &all, None, State::Changed),
            ("back to an old one", Some(&d), &all, Some(&a), State::Changed),
            ("a step is missing", Some(&a), &[a.hands_over(&b), c.hands_over(&d)], Some(&d), State::Changed),
            ("ends before the key", Some(&a), &[a.hands_over(&b)], Some(&c), State::Changed),
            ("a circle", Some(&a), &[a.hands_over(&b), b.hands_over(&a), a.hands_over(&a)], Some(&c), State::Changed),
            ("by the new one", Some(&a), &[forged(a.hands_over(&b), b.sign(FOR_KEY, &b.key()))], Some(&b), State::Changed),
            ("as a version", Some(&a), &[forged(a.hands_over(&b), a.sign(FOR_VERSION, &b.key()))], Some(&b), State::Changed),
        ] {
            assert_eq!(state(remembered, history, key), expected, "{what}");
        }
        // one entry that isn't signed doesn't hide the one that is, and thousands hold nothing up
        let mut long = vec![forged(a.hands_over(&b), b.sign(FOR_KEY, &b.key())); 3000];
        assert_eq!(state(Some(&a), &long, Some(&b)), State::Changed);
        long.push(a.hands_over(&b));
        assert_eq!(state(Some(&a), &long, Some(&b)), State::Signed);
    }

    #[test]
    fn after_a_change_only_the_new_key_signs() {
        let [old, new] = [Author::new(), Author::ml_dsa()];
        let release = |author: &Author, version: &str| {
            let manifest = json!({ "api": 1, "id": "demo", "prefix": "demo", "name": "Demo", "qualities": ["best"] });
            let files = json!({ "any": { "url": "https://x.test/p", "sha256": "aa" } });
            author.signs("demo", json!({ "version": version, "manifest": manifest, "files": files }))
        };
        let newest = |versions: &[Value]| {
            let catalog = json!({ "name": "x", "key": new.key(), "key_history": [old.hands_over(&new)], "extensions": [{ "id": "demo", "versions": versions }] });
            let found = verified(catalog, Some(&old.key()), None).unwrap();
            assert_eq!(found.state, State::Signed);
            found.offers[0].newest().map(|(release, _)| release.version)
        };
        assert_eq!(newest(&[release(&old, "1.1.0"), release(&new, "1.0.0")]).as_deref(), Ok("1.0.0"));
        assert_eq!(newest(&[release(&old, "1.1.0")]).unwrap_err(), "It has no version that is signed with the catalog's key");
    }

    #[test]
    fn a_key_is_written_in_one_way() {
        let read = |key: &str| verified(json!({ "name": "x", "key": key }), None, None).map(|found| found.state);
        for (kind, length, other) in [("ed25519", 43, 2603), ("ml-dsa-65", 2603, 43)] {
            let zeros = "A".repeat(length);
            assert_eq!(read(&format!("{kind}:{zeros}")), Ok(State::Signed));
            // the last one has bits that no byte takes
            for key in [
                "".into(),
                format!("{kind}:"),
                zeros.clone(),
                format!("{kind}:{zeros}="),
                format!("{kind}: {zeros}"),
                format!("{kind}:{zeros}A"),
                format!("{kind}:+{}", &zeros[1..]),
                format!("{kind}:{}B", &zeros[1..]),
                format!("{kind}:{}", "A".repeat(other)),
            ] {
                assert_eq!(read(&key).unwrap_err(), "The key can't be read", "{key}");
            }
        }
        // a fingerprint is none
        for key in ["ED25519:x", "ml-dsa:x", "ML-DSA-65:x", "ml-dsa-87:x", &format!("sha256:{}", "A".repeat(43))] {
            assert_eq!(read(key).unwrap_err(), "It needs a newer Tapedeck");
        }
    }

    #[test]
    fn the_built_in_key_counts_until_a_later_one_is_remembered() {
        let [a, b] = std::array::from_fn(|_| Author::new());
        let state = |remembered: Option<&str>, history: &[Value], key: Option<&Author>| {
            verified(json!({ "name": "x", "key": key.map(Author::key), "key_history": history }), remembered, Some(&a.key())).unwrap().state
        };
        assert_eq!(state(None, &[], Some(&a)), State::Signed);
        assert_eq!(state(None, &[], Some(&b)), State::Changed);
        assert_eq!(state(None, &[], None), State::Changed);
        assert_eq!(state(None, &[a.hands_over(&b)], Some(&b)), State::Signed);
        let later = b.key();
        assert_eq!(state(Some(&later), &[], Some(&b)), State::Signed);
        assert_eq!(state(Some(&later), &[a.hands_over(&b)], Some(&a)), State::Changed);
        // an admin has accepted that there is none any more
        assert_eq!(state(Some(""), &[], None), State::Unsigned);
        // the key that Tapedeck brings can be read, and is for its own catalog alone
        assert_eq!(built_in(PRESET).map(read_key).map(|key| key.is_ok()), Some(true));
        assert_eq!(built_in("https://github.com/anna/x"), None);
        // what was remembered counts beside the built-in key it was remembered with
        assert_eq!(slot(PRESET, None), PRESET);
        assert_ne!(slot(PRESET, Some(&a.key())), slot(PRESET, Some(&b.key())));
        assert_eq!(super::address(&slot(PRESET, Some(&a.key()))), Ok((PRESET.into(), Some(a.key()))));
    }

    #[tokio::test]
    async fn a_catalog_is_verified_only_by_signatures_that_fit_its_key() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let (anna, eve) = (Author::new(), Author::new());
        let by = |author: &Author, id: &str| author.signs(id, server.release(id, "1.0.0", "x"));
        let plain = server.release("alfa7", "0.9.0", "x");
        let of = |id: &str, versions: &[Value]| json!({ "id": id, "versions": versions });
        for (what, key, extensions, expected) in [
            ("signed", Some(&anna), json!([of("alfa7", &[by(&anna, "alfa7")])]), true),
            ("with an old version from before", Some(&anna), json!([of("alfa7", &[plain.clone(), by(&anna, "alfa7")])]), true),
            ("beside one without versions", Some(&anna), json!([of("alfa7", &[by(&anna, "alfa7")]), of("bravo7", &[])]), true),
            ("by someone else", Some(&anna), json!([of("alfa7", &[by(&eve, "alfa7")])]), false),
            (
                "one of two by someone else",
                Some(&anna),
                json!([of("alfa7", &[by(&anna, "alfa7")]), of("bravo7", &[by(&eve, "bravo7")])]),
                false,
            ),
            ("only a key", Some(&anna), json!([]), false),
            ("no key", None, json!([of("alfa7", std::slice::from_ref(&plain))]), false),
        ] {
            let address = format!("{}/{}.json", server.base, what.replace(' ', "-"));
            let catalog = json!({ "name": "Tests", "key": key.map(Author::key), "extensions": extensions });
            server.put(&format!("/{}.json", what.replace(' ', "-")), catalog.to_string());
            let shelf = look(&s, &address).await;
            assert_eq!((shelf.error, shelf.verified), (None, expected), "{what}");
        }
    }

    #[tokio::test]
    async fn a_catalog_whose_key_changed_installs_nothing_until_that_is_accepted() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let [first, second, third] = std::array::from_fn(|_| Author::new());
        let publish = |author: &Author, history: Value, version: &str| {
            let release = author.signs("bravo6", server.release("bravo6", version, "x"));
            let catalog = json!({ "name": "Tests", "key": author.key(), "key_history": history, "extensions": [{ "id": "bravo6", "versions": [release] }] });
            server.put("/catalog.json", catalog.to_string());
        };
        // on the list before it had a key: the first one is remembered, and told of once
        let address = server.list(&s, json!([]));
        look(&s, &address).await;
        publish(&first, json!([]), "1.0.0");
        for _ in 0..2 {
            assert_eq!(look(&s, &address).await.state, Some(State::Signed));
        }
        assert_eq!(told(&s), [format!("catalog_key: Remembered the key of {address}: {}", first.key())]);
        install(&s, &address, "bravo6").await.unwrap();
        switch(&s, "bravo6", true);
        let running = s.extensions.of("bravo6").unwrap();

        publish(&second, json!([]), "1.1.0");
        server.asked();
        for _ in 0..2 {
            check_updates(&s).await;
        }
        let shelf = look(&s, &address).await;
        assert_eq!(
            (shelf.state, shelf.key, shelf.remembered, shelf.extensions.len()),
            (Some(State::Changed), Some(second.key()), Some(first.key()), 0)
        );
        assert_eq!(install(&s, &address, "bravo6").await.unwrap_err(), "The catalog's key has changed: accept the new one first");
        // nothing was downloaded, what is installed goes on, and it was told once
        assert_eq!(server.asked(), ["/catalog.json"; 4]);
        assert!(Arc::ptr_eq(&running, &s.extensions.of("bravo6").unwrap()) && updates_itself(&s, &running));
        let warning = format!(
            "catalog_changed: {address} has another key, which isn't signed with the one before. Nothing is installed from it until you accept the new key under Settings › Extensions."
        );
        assert_eq!(told(&s)[1..], [warning.as_str()]);
        assert_eq!((crate::notify::group("catalog_changed"), crate::notify::group("catalog_key")), (Some("problems"), None));

        // not the one that was looked at any more
        publish(&third, json!([]), "1.1.0");
        let accept = async |key: Option<&Author>| super::accept(&s, &address, key.map(Author::key).as_deref()).await;
        for shown in [Some(&second), None] {
            assert_eq!(accept(shown).await.unwrap_err(), "The catalog has another key by now: compare it again");
        }
        assert_eq!(super::accept(&s, "https://example.com/x", None).await.unwrap_err(), NOT_LISTED);
        assert_eq!(look(&s, &address).await.state, Some(State::Changed));
        accept(Some(&third)).await.unwrap();
        install(&s, &address, "bravo6").await.unwrap();
        assert_eq!((version(&s, "bravo6").as_str(), told(&s).len()), ("1.1.0", 3));

        // a change that is signed is taken over, over several steps, too
        publish(&first, json!([second.hands_over(&first), third.hands_over(&second)]), "1.2.0");
        install(&s, &address, "bravo6").await.unwrap();
        assert_eq!(told(&s)[3..], [format!("catalog_key: {address} has a new key, signed with the one before: {}", first.key())]);
        // from then on only that one counts
        publish(&third, json!([]), "1.3.0");
        assert_eq!(look(&s, &address).await.state, Some(State::Changed));
        assert_eq!(told(&s)[4..], [warning.as_str()]);

        let unsigned = json!([{ "id": "bravo6", "versions": [server.release("bravo6", "1.3.0", "x")] }]);
        server.list(&s, unsigned);
        let shelf = look(&s, &address).await;
        assert_eq!((shelf.state, shelf.key, shelf.remembered), (Some(State::Changed), None, Some(first.key())));
        assert!(told(&s)[5].starts_with(&format!("catalog_changed: {address} has no key any more. ")), "{:?}", told(&s));
        accept(None).await.unwrap();
        install(&s, &address, "bravo6").await.unwrap();
        assert_eq!((look(&s, &address).await.state, version(&s, "bravo6").as_str()), (Some(State::Unsigned), "1.3.0"));
        // should it get one again, that is its first
        publish(&second, json!([]), "1.4.0");
        assert_eq!(look(&s, &address).await.state, Some(State::Signed));
        assert_eq!(told(&s)[6..], [format!("catalog_key: Remembered the key of {address}: {}", second.key())]);
    }

    #[tokio::test]
    async fn a_fingerprint_in_an_address_fits_the_catalogs_key_and_those_that_led_to_it() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let [a, b, c] = std::array::from_fn(|_| Author::ml_dsa());
        let short = Author::new();
        let forged = json!({ "key": c.key(), "signed_by": a.key(), "signature": c.sign(FOR_KEY, &c.key()) });
        let of_its_text = format!("sha256:{}", B64.encode(digest::digest(&digest::SHA256, c.key().as_bytes())));
        for (what, named, history, key, expected) in [
            ("right", c.fingerprint(), vec![], Some(&c), true),
            ("wrong", a.fingerprint(), vec![], Some(&c), false),
            ("of an earlier key", a.fingerprint(), vec![b.hands_over(&c), a.hands_over(&b)], Some(&c), true),
            ("of an earlier key, with a step missing", a.fingerprint(), vec![a.hands_over(&b)], Some(&c), false),
            ("of an earlier key that didn't sign", a.fingerprint(), vec![forged], Some(&c), false),
            ("of a later key", b.fingerprint(), vec![a.hands_over(&b)], Some(&a), false),
            ("of the key as it is written", of_its_text, vec![], Some(&c), false),
            ("of no key", c.fingerprint(), vec![], None, false),
            ("of a key that is short itself", short.fingerprint(), vec![], Some(&short), false),
            ("the whole key", c.key(), vec![], Some(&c), true),
            ("an earlier key", short.key(), vec![short.hands_over(&c)], Some(&c), false),
        ] {
            let catalog = json!({ "name": "Tests", "key": key.map(Author::key), "key_history": history });
            server.put("/catalog.json", catalog.to_string());
            let error = super::look(&s, &format!("{}/catalog.json", server.base), Some(&named)).await.error;
            assert_eq!(error, (!expected).then(|| "The catalog doesn't have the key that is named in its address".into()), "{what}");
        }
    }

    #[tokio::test]
    async fn a_long_key_is_remembered_whole_and_shown_by_its_fingerprint() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let [first, second, third] = [Author::new(), Author::ml_dsa(), Author::ml_dsa()];
        let publish = |author: &Author, history: Value, version: &str| {
            let release = author.signs("foxtrot8", server.release("foxtrot8", version, "x"));
            let catalog = json!({ "name": "Tests", "key": author.key(), "key_history": history, "extensions": [{ "id": "foxtrot8", "versions": [release] }] });
            server.put("/catalog.json", catalog.to_string());
        };
        let address = server.list(&s, json!([]));
        let remembered = |s: &St| by_address(s, KEYS).remove(&address);
        publish(&first, json!([]), "1.0.0");
        look(&s, &address).await;
        publish(&second, json!([first.hands_over(&second)]), "1.0.0");
        let shelf = look(&s, &address).await;
        assert_eq!((shelf.state, shelf.key, shelf.verified), (Some(State::Signed), Some(second.fingerprint()), true));
        assert_eq!(told(&s)[1..], [format!("catalog_key: {address} has a new key, signed with the one before: {}", second.fingerprint())]);
        assert_eq!(remembered(&s), Some(second.key()));
        install(&s, &address, "foxtrot8").await.unwrap();

        publish(&third, json!([]), "1.1.0");
        let shelf = look(&s, &address).await;
        assert_eq!(
            (shelf.state, shelf.key, shelf.remembered),
            (Some(State::Changed), Some(third.fingerprint()), Some(second.fingerprint()))
        );
        assert_eq!(changed(&s), BTreeMap::from([(address.clone(), third.fingerprint())]));
        for shown in [Some(second.fingerprint()), None] {
            let refused = accept(&s, &address, shown.as_deref()).await.unwrap_err();
            assert_eq!(refused, "The catalog has another key by now: compare it again");
        }
        assert_eq!(remembered(&s), Some(second.key()));
        accept(&s, &address, Some(&third.fingerprint())).await.unwrap();
        assert_eq!(remembered(&s), Some(third.key()));
        install(&s, &address, "foxtrot8").await.unwrap();
        assert_eq!(version(&s, "foxtrot8"), "1.1.0");

        // a catalog can't have a fingerprint for its key, whoever accepts that
        server.put("/catalog.json", json!({ "name": "Tests", "key": second.fingerprint() }).to_string());
        assert_eq!(accept(&s, &address, Some(&second.fingerprint())).await.unwrap_err(), NEWER_TAPEDECK);
        assert_eq!(remembered(&s), Some(third.key()));

        // whoever names an earlier one hasn't seen the key that it led to
        publish(&third, json!([second.hands_over(&third)]), "1.1.0");
        for (named, told_of) in
            [(&second, vec![format!("catalog_key: Remembered the key of {address}: {}", third.fingerprint())]), (&third, vec![])]
        {
            let other = crate::test_state();
            meet(&other, &address, Some(&named.fingerprint())).await.unwrap();
            assert_eq!((remembered(&other), told(&other)), (Some(third.key()), told_of));
        }
    }

    #[tokio::test]
    async fn a_key_that_changes_while_a_version_is_loaded_stops_it() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let [first, second] = std::array::from_fn(|_| Author::new());
        let release = first.signs("echo8", server.release("echo8", "1.0.0", "x"));
        let publish = |author: &Author| {
            let extensions = json!([{ "id": "echo8", "versions": [release] }]);
            server.put("/catalog.json", json!({ "name": "Tests", "key": author.key(), "extensions": extensions }).to_string());
        };
        let address = server.list(&s, json!([]));
        publish(&first);
        look(&s, &address).await;
        let key = Some(first.key());
        assert!(still_counts(&s, &address, key.as_deref()) && !still_counts(&s, &address, None));

        // the program is loaded from a server that has the catalog looked at in between
        let program = {
            let (s, server, address, second) = (s.clone(), server.clone(), address.clone(), second.key());
            axum::routing::get(move || async move {
                server.put("/catalog.json", json!({ "name": "Tests", "key": second }).to_string());
                assert_eq!(look(&s, &address).await.state, Some(State::Changed));
                "x"
            })
        };
        let elsewhere = crate::test_serve(axum::Router::new().route("/program", program)).await;
        let mut slow = release.clone();
        slow["files"]["any"]["url"] = json!(format!("{elsewhere}/program"));
        let extensions = json!([{ "id": "echo8", "versions": [slow] }]);
        server.put("/catalog.json", json!({ "name": "Tests", "key": first.key(), "extensions": extensions }).to_string());
        assert_eq!(install(&s, &address, "echo8").await.unwrap_err(), KEY_CHANGED);
        assert!(s.extensions.of("echo8").is_none() && !folder(&s.config_dir).join("echo8/1.0.0").exists());
        assert_eq!(changed(&s), BTreeMap::from([(address.clone(), second.key())]));

        // what was checked with the old key doesn't count once another is accepted either
        super::accept(&s, &address, Some(&second.key())).await.unwrap();
        assert!(changed(&s).is_empty() && !still_counts(&s, &address, key.as_deref()));
        assert!(still_counts(&s, &address, Some(&second.key())));
    }

    #[tokio::test]
    async fn a_key_that_cant_be_remembered_isnt_trusted() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let address = server.list(&s, json!([]));
        server.put("/catalog.json", json!({ "name": "Tests", "key": Author::new().key() }).to_string());
        s.db.lock().unwrap().pragma_update(None, "query_only", true).unwrap();
        let shelf = look(&s, &address).await;
        assert!(shelf.error.is_some() && shelf.state.is_none(), "{shelf:?}");
    }

    #[tokio::test]
    async fn an_older_version_never_replaces_a_newer_one() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let anna = Author::new();
        let publish = |version: &str| {
            let release = anna.signs("charlie6", server.release("charlie6", version, version));
            server.put(
                "/catalog.json",
                json!({ "name": "Tests", "key": anna.key(), "extensions": [{ "id": "charlie6", "versions": [release] }] }).to_string(),
            );
        };
        let address = server.list(&s, json!([]));
        publish("1.10.0");
        install(&s, &address, "charlie6").await.unwrap();
        publish("1.9.0");
        assert_eq!(install(&s, &address, "charlie6").await.unwrap_err(), "The catalog only has an older version: 1.9.0");
        // the same one, written in another way
        publish("1.10");
        install(&s, &address, "charlie6").await.unwrap();
        assert_eq!(version(&s, "charlie6"), "1.10.0");
    }

    #[tokio::test]
    async fn an_automatic_update_waits_until_the_version_is_known_for_some_days() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let first = server.release("delta6", "1.0.0", "x");
        let address = server.list(&s, json!([{ "id": "delta6", "versions": [first] }]));
        install(&s, &address, "delta6").await.unwrap();
        switch(&s, "delta6", true);
        let publish = |program: &str| {
            server.list(&s, json!([{ "id": "delta6", "versions": [first, server.release("delta6", "1.1.0", program)] }]));
            server.asked();
        };
        // the daily look, `days` after the last one
        let after = async |days: i64| {
            if let Some((what, at)) = s.setting("extension_seen_delta6").as_deref().and_then(|seen| seen.split_once(' ')) {
                s.set_setting("extension_seen_delta6", &format!("{what} {}", at.parse::<i64>().unwrap() - days * 86400)).unwrap();
            }
            super::check_updates(&s).await;
            server.asked()
        };
        publish("can't start");
        assert_eq!(after(0).await, ["/catalog.json"]);
        assert_eq!(told(&s), ["extension_update: DELTA6 has an update to 1.1.0"]);
        assert_eq!(after(2).await, ["/catalog.json"]);
        // another program under the same number is another version
        publish("can't start either");
        assert_eq!((after(2).await.len(), after(2).await.len()), (1, 1));
        // the version is tried, and as it doesn't work, that shows
        assert_eq!(after(1).await, ["/catalog.json", "/delta6-1.1.0"]);
        assert!(told(&s)[1].starts_with("extension_failed: DELTA6 stays at 1.0.0"), "{:?}", told(&s));

        // nobody has to wait who asks for it
        server.list(&s, json!([{ "id": "delta6", "versions": [first, server.release("delta6", "1.2.0", "x")] }]));
        install(&s, &address, "delta6").await.unwrap();
        assert_eq!(version(&s, "delta6"), "1.2.0");
    }

    #[test]
    fn a_backup_adds_keys_and_replaces_none() {
        let s = crate::test_state();
        let [ours, theirs] = std::array::from_fn(|_| Author::ml_dsa().key());
        set_for(&s, KEYS, "https://github.com/anna/x", Some(&ours)).unwrap();
        // a fingerprint is no key to check anything with
        let saved = json!({
            "https://github.com/emil/x": Author::ml_dsa().fingerprint(),
            "https://github.com/anna/x": theirs, "github.com/bea/x/": theirs, "https://github.com/carl/x": "", "https://github.com/dora/x": "ed25519:abc",
            "http://example.com/x": theirs,
        });
        restore_keys(&s, &BTreeMap::from([(KEYS.to_string(), saved.to_string())])).unwrap();
        let expected = [("https://github.com/anna/x", ours.as_str()), ("https://github.com/bea/x", &theirs)];
        assert_eq!(by_address(&s, KEYS), expected.map(|(address, key)| (address.into(), key.into())).into());
        for damaged in ["[]", "nonsense"] {
            restore_keys(&s, &BTreeMap::from([(KEYS.to_string(), damaged.to_string())])).unwrap();
        }
        assert_eq!(by_address(&s, KEYS).len(), 2);
    }

    #[tokio::test]
    async fn a_catalog_that_cant_be_read_says_why() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let at = |path: &str| format!("{}{path}", server.base);
        server.put("/page", "<html>");
        server.put("/nameless", r#"{"name": " ", "extensions": []}"#);
        server.put("/mixed", json!({ "name": "Mixed", "extensions": [1, { "id": "Not An Id" }, { "id": "echo1", "versions": [server.release("echo1", "1.0.0", "x")] },
            { "id": "echo1", "versions": [server.release("echo1", "2.0.0", "y")] }] }).to_string());
        for (path, why) in [
            ("/gone", "The server answered 404 Not Found"),
            ("/page", "This is no catalog: expected value at line 1 column 1"),
            ("/nameless", "This is no catalog: its name is empty or too long"),
        ] {
            assert_eq!(look(&s, &at(path)).await.error.as_deref(), Some(why), "{path}");
        }
        // of two with the same id the first counts, as for the installation
        let mixed = look(&s, &at("/mixed")).await;
        assert_eq!((mixed.name.as_deref(), mixed.extensions.len()), (Some("Mixed"), 1));
        assert_eq!((mixed.extensions[0].name.as_str(), mixed.extensions[0].version.as_deref()), ("ECHO1", Some("1.0.0")));
    }

    #[tokio::test]
    async fn a_catalog_can_have_10_mb_and_no_more() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let mut catalog = json!({ "name": "Big", "extensions": [] }).to_string();
        catalog += &" ".repeat(10 * 1024 * 1024 - catalog.len());
        for (rest, name, why) in [("", Some("Big"), None), (" ", None, Some("The file is too big"))] {
            server.put("/catalog.json", catalog.clone() + rest);
            let shelf = look(&s, &format!("{}/catalog.json", server.base)).await;
            assert_eq!((shelf.name.as_deref(), shelf.error.as_deref()), (name, why));
        }
    }

    /// An author's folder as docs/extensions.md has it, whose program is on the server, too; it and the program. The extension has
    /// an `id` of its own, as the other tests' demo is in the same table.
    fn authors_folder(id: &str, server: &Server) -> (PathBuf, Vec<u8>) {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/examples");
        let dir = crate::test_path(&format!("published-{id}"));
        std::fs::create_dir_all(dir.join("dist")).unwrap();
        let read = |file: &str| std::fs::read_to_string(examples.join(file)).unwrap().replace("demo", id);
        std::fs::write(dir.join("catalog.json"), read("catalog/catalog.json")).unwrap();
        let example: Value = serde_json::from_str(&read("demo/installed.json")).unwrap();
        std::fs::write(dir.join("manifest.json"), example["manifest"].to_string()).unwrap();
        let program = std::fs::read(examples.join("demo/1.0.0/program")).unwrap();
        std::fs::write(dir.join("dist/any"), &program).unwrap();
        server.put("/files/any", program.clone());
        (dir, program)
    }

    /// Runs the documented script there, with a yes to what it asks; whether it did it.
    fn publishes(dir: &Path, version: &str, args: &[&str]) -> bool {
        runs(dir, version, args).inspect_err(|why| println!("{why}")).is_ok()
    }

    /// The same; what it said, or why it didn't do it.
    fn runs(dir: &Path, version: &str, args: &[&str]) -> Result<String, String> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/examples/catalog/publish.py").canonicalize().unwrap();
        let mut python = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" });
        python.arg(script).args(args).current_dir(dir).env("CHANGES", format!("New in {version}\r\n")).env("KEY_PASSWORD", "of a test");
        let piped = std::process::Stdio::piped;
        let mut running = python.stdin(piped()).stdout(piped()).stderr(piped()).spawn().unwrap();
        // one that asks nothing may have ended by now
        let _ = std::io::Write::write_all(&mut running.stdin.take().unwrap(), b"y\n");
        let done = running.wait_with_output().unwrap();
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        if done.status.success() { Ok(text(&done.stdout)) } else { Err(text(&done.stderr)) }
    }

    #[tokio::test]
    #[ignore = "runs python and openssl"]
    async fn accepts_what_the_documented_script_signs() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let (dir, _) = authors_folder("papyrus", &server);
        let files = format!("{}/files", server.base);
        let address = server.list(&s, json!([]));
        let publish = || server.put("/catalog.json", std::fs::read(dir.join("catalog.json")).unwrap());
        for key in ["first.pem", "second.pem"] {
            assert!(publishes(&dir, "", &["new-key", key]));
            assert!(std::fs::read_to_string(dir.join(key)).unwrap().contains("ENCRYPTED"));
        }
        assert!(!publishes(&dir, "", &["new-key", "first.pem"]), "it was there");
        assert!(publishes(&dir, "1.0.0", &["1.0.0", &files, "dist", "first.pem"]));
        publish();
        install(&s, &address, "papyrus").await.unwrap();
        let shelf = look(&s, &address).await;
        assert_eq!((shelf.state, shelf.remembered, version(&s, "papyrus").as_str()), (Some(State::Signed), None, "1.0.0"));

        // from here on it takes a signature, of this key
        assert!(
            !publishes(&dir, "1.1.0", &["1.1.0", &files, "dist"]) && !publishes(&dir, "1.1.0", &["1.1.0", &files, "dist", "second.pem"])
        );
        assert!(publishes(&dir, "", &["change-key", "first.pem", "second.pem"]));
        publish();
        let shelf = look(&s, &address).await;
        assert_eq!((shelf.state, shelf.extensions[0].version.as_deref()), (Some(State::Signed), Some("1.0.0")));
        assert_eq!(told(&s)[1..], [format!("catalog_key: {address} has a new key, signed with the one before: {}", shelf.key.unwrap())]);
        assert!(publishes(&dir, "1.1.0", &["1.1.0", &files, "dist", "second.pem"]));
        publish();
        install(&s, &address, "papyrus").await.unwrap();
        assert_eq!(version(&s, "papyrus"), "1.1.0");
    }

    #[tokio::test]
    #[ignore = "runs python and openssl"]
    async fn accepts_what_the_documented_script_signs_with_ml_dsa() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let (dir, _) = authors_folder("parchment", &server);
        let files = format!("{}/files", server.base);
        let address = server.list(&s, json!([]));
        let publish = |catalog: &[u8]| server.put("/catalog.json", catalog);
        let written = || std::fs::read(dir.join("catalog.json")).unwrap();
        assert!(publishes(&dir, "", &["new-key", "old.pem"]) && publishes(&dir, "1.0.0", &["1.0.0", &files, "dist", "old.pem"]));
        publish(&written());
        install(&s, &address, "parchment").await.unwrap();

        let said = match runs(&dir, "", &["new-key", "new.pem", "ml-dsa-65"]) {
            Ok(said) => said,
            Err(why) => {
                // as on GitHub's runner. The rest is covered by the fixture that was made with a newer one
                let minor =
                    why.trim().rsplit_once("that needs OpenSSL 3.5 or newer, and this is 3.").map(|(_, minor)| minor.parse::<u32>());
                assert!(matches!(minor, Some(Ok(0..5))), "{why}");
                println!("SKIPPED: publish.py with ML-DSA, as this computer's OpenSSL is too old for it");
                return;
            }
        };
        assert!(std::fs::read_to_string(dir.join("new.pem")).unwrap().contains("ENCRYPTED"));
        assert!(publishes(&dir, "", &["change-key", "old.pem", "new.pem"]));
        assert!(publishes(&dir, "1.1.0", &["1.1.0", &files, "dist", "new.pem"]));
        publish(&written());
        install(&s, &address, "parchment").await.unwrap();
        assert_eq!(version(&s, "parchment"), "1.1.0");
        // both come to the same fingerprint, and an address can name it
        let key = look(&s, &address).await.key.unwrap();
        assert!(key.starts_with("sha256:") && said.trim().ends_with(&key), "{key}: {said}");
        assert_eq!(told(&s)[1..], [format!("catalog_key: {address} has a new key, signed with the one before: {key}")]);

        // a signature is another one each time, and still known as this key's
        assert_eq!(runs(&dir, "", &["sign", "new.pem"]).unwrap_err().trim(), "Every version is signed");
        // what it hasn't signed gets no signature of the next key either
        let mut catalog: Value = serde_json::from_slice(&written()).unwrap();
        let versions = catalog["extensions"][0]["versions"].as_array_mut().unwrap();
        let mut forged = versions[0].clone();
        forged["signed"] = forged["signed"].as_str().unwrap().replace("1.1.0", "1.2.0").into();
        let mut padded = versions[0].clone();
        padded["signature"] = format!("{}==", padded["signature"].as_str().unwrap()).into();
        let theirs = [forged["signature"].clone(), padded["signature"].clone()];
        versions.extend([forged, padded]);
        std::fs::write(dir.join("catalog.json"), catalog.to_string()).unwrap();
        assert!(
            publishes(&dir, "", &["new-key", "newest.pem", "ml-dsa-65"]) && publishes(&dir, "", &["change-key", "new.pem", "newest.pem"])
        );
        let catalog: Value = serde_json::from_slice(&written()).unwrap();
        let signature = |version: usize| &catalog["extensions"][0]["versions"][version]["signature"];
        assert_eq!([signature(2), signature(3)], [&theirs[0], &theirs[1]]);
        publish(catalog.to_string().as_bytes());
        // over both changes at once
        let first = catalog["key_history"][0]["signed_by"].as_str();
        let found = verify(serde_json::from_value(catalog.clone()).unwrap(), Some(&key), first, None).unwrap();
        assert_eq!((found.state, found.offers[0].releases.len()), (State::Signed, 2));
    }

    /// The fixture is a catalog that publish.py signed with an Ed25519 key and then went over to an ML-DSA one, with OpenSSL 3.5.
    /// Its "fingerprint" is what new-key said.
    #[test]
    fn a_catalog_that_went_over_to_ml_dsa_with_openssl_is_signed() {
        let json = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extension/catalog.json")).unwrap();
        let catalog: Value = serde_json::from_slice(&json).unwrap();
        let (fingerprint, old) = (catalog["fingerprint"].as_str(), catalog["key_history"][0]["signed_by"].as_str());
        let read = |catalog: &Value| verify(serde_json::from_value(catalog.clone()).unwrap(), fingerprint, old, None);
        let found = read(&catalog).unwrap();
        assert_eq!((found.state, found.offers[0].releases[0].version.as_str()), (State::Signed, "1.0.0"));
        assert_eq!(found.key.as_deref().map(readable).as_deref(), fingerprint);

        let mut changed = catalog.clone();
        let signed = changed["extensions"][0]["versions"][0]["signed"].as_str().unwrap().replace("1.0.0", "1.0.1");
        changed["extensions"][0]["versions"][0]["signed"] = signed.into();
        assert!(read(&changed).unwrap().offers[0].releases.is_empty());
    }

    /// As the catalog that Tapedeck comes with is made: by hand, with programs under any name, also other people's.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs python and openssl"]
    async fn the_documented_script_signs_what_a_catalog_lists_already() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let (dir, _) = authors_folder("vellum", &server);
        let listed = |releases: &[&Value]| {
            let catalog = json!({ "name": "Listed", "extensions": [{ "id": "vellum", "versions": releases }] });
            std::fs::write(dir.join("catalog.json"), catalog.to_string()).unwrap();
        };
        let (mut second, first) = (server.release("vellum", "1.1.0", "# two\n"), server.release("vellum", "1.0.0", "# one\n"));
        second["changes"] = json!("Größer → besser");
        assert!(publishes(&dir, "", &["new-key", "key.pem"]));
        // not a program that isn't what its entry says
        let mut wrong = second.clone();
        wrong["files"]["any"]["sha256"] = first["files"]["any"]["sha256"].clone();
        listed(&[&wrong, &first]);
        assert!(!publishes(&dir, "", &["sign", "key.pem"]));

        // one that says it is signed has to be
        let mut claimed = first.clone();
        claimed.as_object_mut().unwrap().extend([("signed".into(), json!("{}")), ("signature".into(), json!("AAAA"))]);
        listed(&[&second, &claimed]);
        assert!(publishes(&dir, "", &["sign", "key.pem"]));
        assert!(!publishes(&dir, "", &["sign", "key.pem"]), "all are signed by now");
        let catalog: Value = serde_json::from_slice(&std::fs::read(dir.join("catalog.json")).unwrap()).unwrap();
        let found = verify(serde_json::from_value(catalog.clone()).unwrap(), None, None, catalog["key"].as_str()).unwrap();
        assert_eq!((found.state, found.offers[0].releases.len()), (State::Signed, 2));
        let address = server.list(&s, json!([]));
        server.put("/catalog.json", catalog.to_string());
        assert_eq!(serde_json::to_value(&look(&s, &address).await.extensions[0].changes).unwrap(), json!("Größer → besser"));
        install(&s, &address, "vellum").await.unwrap();
        assert_eq!(version(&s, "vellum"), "1.1.0");
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn installs_what_the_documented_script_publishes() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let (dir, program) = authors_folder("paper", &server);
        for version in ["1.0.0", "1.1.0", "1.1.0"] {
            assert!(publishes(&dir, version, &[version, &format!("{}/files", server.base), "dist"]));
        }
        let published: Value = serde_json::from_slice(&std::fs::read(dir.join("catalog.json")).unwrap()).unwrap();
        let address = server.list(&s, published["extensions"].clone());
        let shelf = look(&s, &address).await;
        let shown = serde_json::to_value(&shelf.extensions[0]).unwrap();
        assert_eq!((&shown["version"], &shown["changes"], &shown["refused"]), (&json!("1.1.0"), &json!("New in 1.1.0"), &json!(null)));
        assert_eq!(published["extensions"][0]["versions"].as_array().unwrap().len(), 2);
        install(&s, &address, "paper").await.unwrap();
        assert_eq!(std::fs::read(folder(&s.config_dir).join("paper/1.1.0/program")).unwrap(), program);
    }

    #[tokio::test]
    async fn installs_updates_and_removes_without_losing_a_setting() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let mut first = server.release("golf", "1.0.0", "#!/bin/sh\n# one\n");
        first["manifest"]["icon"] = json!({ "path": "M4 4h16v16H4z" });
        let address = server.list(&s, json!([{ "id": "golf", "versions": [first] }]));
        let dir = folder(&s.config_dir).join("golf");
        install(&s, &address, "golf").await.unwrap();
        assert!(matches!(Platform::of("golf:anna"), Platform::Extension(_)));
        assert_eq!(std::fs::read(dir.join("1.0.0/program")).unwrap(), b"#!/bin/sh\n# one\n");
        let shelf = look(&s, &address).await;
        assert_eq!((shelf.extensions[0].installed.as_deref(), shelf.extensions[0].newer), (Some("1.0.0"), false));
        assert_eq!(shelf.extensions[0].icon.as_ref().unwrap().path, "M4 4h16v16H4z");
        assert_eq!(Platform::of("golf:anna").icon().unwrap().path, "M4 4h16v16H4z");
        s.set_setting("rules_golf", r#"{"min_minutes": 7}"#).unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('golf:anna', 'current', 'best')");

        // an update that breaks leaves everything as it was
        let second = server.release("golf", "1.1.0", "#!/bin/sh\n# two\n");
        server.put("/golf-1.1.0", "something else");
        server.list(&s, json!([{ "id": "golf", "versions": [first, second] }]));
        assert!(look(&s, &address).await.extensions[0].newer);
        assert_eq!(
            install(&s, &address, "golf").await.unwrap_err(),
            "The download isn't what the catalog says: its checksum is another one"
        );
        // one that breaks off, too
        let half = crate::testing::breaks_off().await;
        let mut third = second.clone();
        third["files"]["any"]["url"] = half.into();
        server.list(&s, json!([{ "id": "golf", "versions": [first, third] }]));
        assert!(install(&s, &address, "golf").await.unwrap_err().starts_with("Can't load it"));
        server.list(&s, json!([{ "id": "golf", "versions": [first, second] }]));
        server.files.lock().unwrap().remove("/golf-1.1.0");
        assert_eq!(install(&s, &address, "golf").await.unwrap_err(), "The server answered 404 Not Found");
        assert_eq!((s.extensions.of("golf").unwrap().version.as_str(), dir.join("1.1.0").exists()), ("1.0.0", false));
        server.put("/golf-1.1.0", "#!/bin/sh\n# two\n");
        install(&s, &address, "golf").await.unwrap();
        assert_eq!((s.extensions.of("golf").unwrap().version.as_str(), dir.join("1.0.0").exists()), ("1.1.0", false));

        remove(&s, "golf").await.unwrap();
        assert!(!dir.exists() && s.extensions.all().is_empty());
        assert_eq!(Platform::of("golf:anna"), Platform::Missing(Some("golf")));
        crate::recorder::tick(&s, None).await.unwrap();
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM schedules"), 1);
        assert_eq!(crate::channels::rules(&s.db.lock().unwrap(), "golf:anna").min_minutes, Some(7));
        assert_eq!(remove(&s, "golf").await.unwrap_err(), "No such extension");
        // whoever removed it isn't told that it is missing
        super::super::tell_missing(&s);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM activity"), 0);
        install(&s, &address, "golf").await.unwrap();
        assert!(matches!(Platform::of("golf:anna"), Platform::Extension(_)));
    }

    #[tokio::test]
    async fn refuses_what_would_take_anothers_place() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let offer = |id: &str, change: Value| {
            let mut release = server.release(id, "1.0.0", "x");
            release["manifest"].as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            json!({ "id": id, "versions": [release] })
        };
        let elsewhere = json!({ "id": "hotel", "versions": [{ "version": "1.0.0", "manifest": offer("hotel", json!({}))["versions"][0]["manifest"],
            "files": { "any": { "url": "http://example.com/program", "sha256": "" } } }] });
        let address = server.list(
            &s,
            json!([
                offer("twitch", json!({ "prefix": "tw" })),
                offer("lima", json!({ "prefix": "yt" })),
                offer("mike", json!({ "id": "nina" })),
                elsewhere,
            ]),
        );
        for (id, why) in [
            ("twitch", "\"twitch\" can't be an extension's id"),
            ("lima", "\"yt\" can't be an extension's prefix"),
            ("mike", "Its manifest is another extension's"),
            ("hotel", "The address has to begin with https://"),
            ("oscar", "The catalog doesn't have it any more"),
        ] {
            assert_eq!(install(&s, &address, id).await.unwrap_err(), why, "{id}");
        }
        assert_eq!(install(&s, "https://example.com/catalog.json", "hotel").await.unwrap_err(), "This catalog isn't on the list");

        // updates come from where it was installed from, and keep the channels' prefix
        server.list(&s, json!([offer("papa", json!({}))]));
        install(&s, &address, "papa").await.unwrap();
        server.put("/other.json", json!({ "name": "Other", "extensions": [offer("papa", json!({}))] }).to_string());
        let other = format!("{}/other.json", server.base);
        save_catalogs(&s, &[address.clone(), other.clone()]).unwrap();
        assert_eq!(look(&s, &other).await.extensions[0].refused.as_deref(), Some("It is installed from somewhere else"));
        assert_eq!(install(&s, &other, "papa").await.unwrap_err(), "It is installed from somewhere else");
        server.put("/catalog.json", json!({ "name": "Tests", "extensions": [offer("papa", json!({ "prefix": "pa" }))] }).to_string());
        assert_eq!(look(&s, &address).await.extensions[0].refused.as_deref(), Some("Its prefix isn't the one its channels are kept under"));

        // that holds as well while it isn't installed, as long as there are channels
        remove(&s, "papa").await.unwrap();
        server.list(&s, json!([offer("papa", json!({ "prefix": "pa" })), offer("sierra", json!({ "prefix": "papa" }))]));
        let refused = async || look(&s, &address).await.extensions.into_iter().map(|e| e.refused).collect::<Vec<_>>();
        assert_eq!(refused().await, [None, None]);
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('papa:anna', 'always', 'best')");
        let why =
            ["Its prefix isn't the one its channels are kept under", "Its prefix is another service's, whose channels are here: papa"];
        assert_eq!(refused().await, why.map(|why| Some(why.to_string())));
        assert_eq!(install(&s, &address, "sierra").await.unwrap_err(), why[1]);
    }

    /// What Activity says, oldest first.
    fn told(s: &St) -> Vec<String> {
        crate::all(s, "SELECT kind || ': ' || text FROM activity ORDER BY id")
    }

    fn switch(s: &St, id: &str, on: bool) {
        let (key, value) = update_itself(s, &s.extensions.of(id).unwrap(), on);
        s.set_setting(&key, &value).unwrap();
    }

    fn version(s: &St, id: &str) -> String {
        s.extensions.of(id).unwrap().version.clone()
    }

    #[tokio::test]
    async fn an_update_is_told_of_once_by_the_catalogs_in_use() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let first = |id: &str| server.release(id, "1.0.0", "x");
        let address =
            server.list(&s, json!([{ "id": "uma1", "versions": [first("uma1")] }, { "id": "uma2", "versions": [first("uma2")] }]));
        server.put("/unused.json", json!({ "name": "Unused", "extensions": [] }).to_string());
        save_catalogs(&s, &[address.clone(), format!("{}/unused.json", server.base)]).unwrap();
        // nothing is installed, or only by hand
        super::super::tests::with_manifest(&s, "uma3", json!({}));
        check_updates(&s).await;
        assert_eq!(server.asked(), [""; 0]);

        for id in ["uma1", "uma2"] {
            install(&s, &address, id).await.unwrap();
        }
        server.asked();
        let waits = |id: &str| waiting(&s, &s.extensions.of(id).unwrap());
        check_updates(&s).await;
        assert_eq!((server.asked(), told(&s).len(), waits("uma1")), (vec!["/catalog.json".to_string()], 0, None));

        let offer = |id: &str, version: &str, changes: Value| {
            let mut release = server.release(id, version, "y");
            release["changes"] = changes;
            json!({ "id": id, "versions": [first(id), release] })
        };
        let long = format!("<b>Faster</b>\r\n\r\n{}", "é".repeat(400));
        let changes = json!({ "de": "Schneller", "en": long });
        server.list(&s, json!([offer("uma1", "1.1.0", changes), offer("uma2", "2.0", json!(" "))]));
        let mut events = s.events.subscribe();
        // with the daily maintenance, and no sooner again
        let maintenance = tokio::spawn(crate::storage::maintenance_loop(s.clone()));
        while events.recv().await.unwrap() != "services" {}
        until(|| told(&s).len() == 2).await;
        maintenance.abort();
        check_updates(&s).await;
        let short = format!("extension_update: UMA1 has an update to 1.1.0. New: <b>Faster</b> {}…", "é".repeat(143));
        assert_eq!(told(&s), [short.as_str(), "extension_update: UMA2 has an update to 2.0"]);
        assert_eq!(
            (waits("uma1").as_deref(), waits("uma2").as_deref(), version(&s, "uma1").as_str()),
            (Some("1.1.0"), Some("2.0"), "1.0.0")
        );
        assert_eq!(crate::notify::group("extension_update"), Some("problems"));

        // a catalog that is down changes nothing; one that is off the list isn't asked and has no updates
        server.put("/catalog.json", "<html>");
        check_updates(&s).await;
        assert_eq!((told(&s).len(), waits("uma1").as_deref()), (2, Some("1.1.0")));
        save_catalogs(&s, &[]).unwrap();
        server.asked();
        check_updates(&s).await;
        assert_eq!((server.asked().len(), waits("uma1")), (0, None));

        server.list(&s, json!([offer("uma1", "1.2.0", json!(null)), offer("uma2", "2.0", json!(null))]));
        check_updates(&s).await;
        assert_eq!(told(&s)[2..], ["extension_update: UMA1 has an update to 1.2.0"]);
        // installed by hand, or not there any more, it waits no longer
        install(&s, &address, "uma1").await.unwrap();
        assert_eq!(waits("uma1"), None);
        server.list(&s, json!([]));
        check_updates(&s).await;
        assert_eq!((waits("uma2"), told(&s).len()), (None, 3));
    }

    /// The daily look, running beside the test.
    fn looking(s: &St) -> tokio::task::JoinHandle<()> {
        let s = s.clone();
        tokio::spawn(async move { check_updates(&s).await })
    }

    /// What nothing may hold up.
    async fn soon<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), what).await.expect("held up")
    }

    /// What a request of an admin's does, which nothing may hold up.
    async fn by_hand(s: &St, method: &str, path: &str, body: Value) {
        let answer = soon(crate::api::tests::call(s, method, path, Some(body), None)).await;
        assert!(answer.status.is_success(), "{method} {path}: {}", answer.body);
    }

    #[tokio::test]
    async fn an_update_ends_at_once_when_it_is_taken_back_and_waits_for_nobody() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let first = server.release("alfa5", "1.0.0", "x");
        let mut slow = server.release("alfa5", "1.1.0", "y");
        slow["files"]["any"]["url"] = json!(format!("{}{HANGS}", server.base));
        let other = json!({ "id": "bravo5", "versions": [server.release("bravo5", "1.0.0", "x")] });
        let into = folder(&s.config_dir).join("alfa5/1.1.0");
        let ready = async || {
            let address = server.list(&s, json!([{ "id": "alfa5", "versions": [first] }]));
            install(&s, &address, "alfa5").await.unwrap();
            by_hand(&s, "PUT", "/extensions/settings", json!({ "alfa5": { "auto_update": true } })).await;
            server.list(&s, json!([{ "id": "alfa5", "versions": [first, slow] }, other]));
            server.asked();
        };
        let under_way = || until(|| server.asked.lock().unwrap().contains(&HANGS.to_string()));
        let address = format!("{}/catalog.json", server.base);
        for (method, path, body) in [
            ("PUT", "/extensions/settings", json!({ "alfa5": { "auto_update": false } })),
            ("DELETE", "/extensions/catalogs", json!({ "address": address })),
            ("DELETE", "/extensions/alfa5", json!({})),
        ] {
            ready().await;
            let look = looking(&s);
            under_way().await;
            by_hand(&s, method, path, body).await;
            soon(look).await.unwrap();
            let left = s.extensions.of("alfa5").map(|program| program.version.clone());
            assert_eq!((left, into.exists()), ((path != "/extensions/alfa5").then(|| "1.0.0".into()), false), "{method} {path}");
        }

        // it gives way to a change by hand, and goes on after it
        ready().await;
        let look = looking(&s);
        under_way().await;
        server.asked();
        by_hand(&s, "POST", "/extensions", json!({ "catalog": address, "id": "bravo5" })).await;
        assert_eq!(version(&s, "bravo5"), "1.0.0");
        under_way().await;
        by_hand(&s, "PUT", "/extensions/settings", json!({ "alfa5": { "auto_update": false } })).await;
        soon(look).await.unwrap();
        assert!(told(&s).iter().all(|text| text == "extension_update: ALFA5 has an update to 1.1.0"), "{:?}", told(&s));
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_trial_is_ended_when_it_is_taken_back_and_told_of_when_it_took_tapedeck_down() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let address = server.list(&s, json!([{ "id": "carol5", "versions": [server.release("carol5", "1.0.0", "x")] }]));
        install(&s, &address, "carol5").await.unwrap();
        seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('carol5:anna', 'always', 'best')");
        // its check goes on until there is a file called go
        let program = "#!/usr/bin/env python3\nimport json, os, sys, time\nfor line in map(json.loads, sys.stdin):\n    if 'check' in line:\n\
                       \x20       while True:\n\
                       \x20           open('beat', 'a').write('.')\n\
                       \x20           print(json.dumps(dict(id=line['id'], channel='anna', state='unknown')), flush=True)\n\
                       \x20           if os.path.exists('go'): break\n            time.sleep(0.05)\n\
                       \x20       print(json.dumps(dict(id=line['id'], done=True)), flush=True)\n";
        let publish =
            |version: &str| server.list(&s, json!([{ "id": "carol5", "versions": [server.release("carol5", version, program)] }]));
        let dir = folder(&s.config_dir).join("carol5");
        let (beat, go) = (dir.join("data/beat"), dir.join("data/go"));
        let beats = || std::fs::metadata(&beat).map_or(0, |file| file.len());
        let ready = || {
            switch(&s, "carol5", true);
            let _ = std::fs::remove_file(&beat);
        };
        let under_way = || until(|| beats() > 0);
        let marks = || ["trying", "failed"].map(|what| s.setting(&format!("extension_{what}_carol5")).unwrap_or_default());

        publish("1.1.0");
        ready();
        let look = looking(&s);
        under_way().await;
        assert_eq!(marks(), ["1.1.0", ""]);
        by_hand(&s, "PUT", "/extensions/settings", json!({ "carol5": { "auto_update": false } })).await;
        soon(look).await.unwrap();
        let last = beats();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!((beats(), version(&s, "carol5").as_str(), marks()), (last, "1.0.0", ["", ""].map(String::from)));
        assert_eq!(told(&s), ["extension_update: CAROL5 has an update to 1.1.0"]);

        // whether it is still allowed is asked once more at the end, whoever changed that
        ready();
        let look = looking(&s);
        under_way().await;
        switch(&s, "carol5", false);
        std::fs::write(&go, "").unwrap();
        soon(look).await.unwrap();
        assert_eq!((version(&s, "carol5").as_str(), told(&s).len()), ("1.0.0", 1));

        // a start finds the trial that Tapedeck went down in, says so once and has no other
        std::fs::remove_file(&go).unwrap();
        ready();
        let look = looking(&s);
        under_way().await;
        look.abort();
        for _ in 0..2 {
            super::super::load(&s);
        }
        let why = "extension_failed: CAROL5 stays at 1.0.0, as the update to 1.1.0 doesn't work: Tapedeck stopped while it was being tried";
        assert_eq!((told(&s)[1..].to_vec(), marks()), (vec![why.to_string()], ["", "1.1.0"].map(String::from)));
        std::fs::write(&go, "").unwrap();
        server.asked();
        check_updates(&s).await;
        assert_eq!((server.asked(), told(&s).len()), (vec!["/catalog.json".to_string()], 2));

        // one that works but can't be installed just now can be tomorrow
        publish("1.2.0");
        let part = dir.join(format!("{INSTALLED}.part"));
        std::fs::create_dir(&part).unwrap();
        check_updates(&s).await;
        assert_eq!((version(&s, "carol5").as_str(), marks()), ("1.0.0", ["", "1.1.0"].map(String::from)));
        std::fs::remove_dir(&part).unwrap();
        check_updates(&s).await;
        assert_eq!(told(&s)[2..], ["extension_update: CAROL5 has an update to 1.2.0", "tools: Updated CAROL5 from 1.0.0 to 1.2.0"]);
    }

    #[tokio::test]
    async fn what_is_installed_is_what_is_in_service_also_when_nothing_can_be_stored() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let first = server.release("delta5", "1.0.0", "x");
        let address = server.list(&s, json!([{ "id": "delta5", "versions": [first] }]));
        let installed = folder(&s.config_dir).join("delta5").join(INSTALLED);
        let read_only = |on: bool| s.db.lock().unwrap().pragma_update(None, "query_only", on).unwrap();
        read_only(true);
        install(&s, &address, "delta5").await.unwrap_err();
        assert!(s.extensions.of("delta5").is_none() && !installed.exists());
        read_only(false);
        install(&s, &address, "delta5").await.unwrap();

        // whose its channels are is stored by now, so an update and a start need nothing more
        server.list(&s, json!([{ "id": "delta5", "versions": [first, server.release("delta5", "1.1.0", "y")] }]));
        read_only(true);
        install(&s, &address, "delta5").await.unwrap();
        super::super::load(&s);
        let named: Installed = serde_json::from_slice(&std::fs::read(&installed).unwrap()).unwrap();
        assert_eq!((named.version.as_str(), version(&s, "delta5").as_str()), ("1.1.0", "1.1.0"));
        assert!(s.extensions.broken.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_update_that_doesnt_work_is_dropped_and_not_tried_again() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let first = server.release("victor1", "1.0.0", "x");
        let address = server.list(&s, json!([{ "id": "victor1", "versions": [first] }]));
        install(&s, &address, "victor1").await.unwrap();
        switch(&s, "victor1", true);
        let before = s.extensions.of("victor1").unwrap();
        let dir = folder(&s.config_dir).join("victor1");

        // what can't be fetched now may be tomorrow
        let second = server.release("victor1", "1.1.0", "it can't start");
        server.put("/victor1-1.1.0", "something else");
        server.list(&s, json!([{ "id": "victor1", "versions": [first, second] }]));
        for _ in 0..2 {
            check_updates(&s).await;
        }
        assert_eq!(told(&s), ["extension_update: VICTOR1 has an update to 1.1.0"]);

        server.put("/victor1-1.1.0", "it can't start");
        server.asked();
        for _ in 0..2 {
            check_updates(&s).await;
        }
        assert_eq!(server.asked(), ["/catalog.json", "/victor1-1.1.0", "/catalog.json"]);
        assert_eq!(told(&s).len(), 2);
        let why = "extension_failed: VICTOR1 stays at 1.0.0, as the update to 1.1.0 doesn't work: The extension's program ";
        assert!(told(&s)[1].starts_with(why), "{:?}", told(&s));
        assert_eq!(crate::notify::group("extension_failed"), Some("problems"));
        // the one before was in service all along, and the next one gets its chance
        assert!(Arc::ptr_eq(&before, &s.extensions.of("victor1").unwrap()));
        assert_eq!((dir.join("1.0.0/program").exists(), waiting(&s, &before).as_deref()), (true, Some("1.1.0")));
        let third = server.release("victor1", "1.2.0", "nor can this one");
        server.list(&s, json!([{ "id": "victor1", "versions": [first, second, third] }]));
        check_updates(&s).await;
        assert!(told(&s)[2].contains("the update to 1.2.0 doesn't work"), "{:?}", told(&s));
        // whoever wants one that didn't work can still have it
        install(&s, &address, "victor1").await.unwrap();
        assert_eq!(version(&s, "victor1"), "1.2.0");
    }

    #[tokio::test]
    async fn an_update_someone_should_look_at_is_only_told_of() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let offer = |version: &str, change: Value| {
            let mut release = server.release("whisky1", version, "x");
            release["manifest"].as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            json!([{ "id": "whisky1", "versions": [release] }])
        };
        let field = |kind: &str| json!({ "settings": [{ "key": "token", "type": kind, "label": "Token" }] });
        let address = server.list(&s, offer("1.5.0", field("secret")));
        install(&s, &address, "whisky1").await.unwrap();
        switch(&s, "whisky1", true);
        for (version, change) in [
            (
                "1.6.0",
                json!({ "settings": [{ "key": "token", "type": "secret", "label": "x" }, { "key": "user", "type": "text", "label": "x" }] }),
            ),
            // what was a secret would show
            ("1.7.0", field("text")),
            ("1.8.0", json!({ "prefix": "whisky2" })),
        ] {
            server.list(&s, offer(version, change));
            server.asked();
            check_updates(&s).await;
            assert_eq!(server.asked(), ["/catalog.json"], "{version}");
            assert_eq!(told(&s).last().unwrap(), &format!("extension_update: WHISKY1 has an update to {version}"));
        }
        // neither an older version nor one for another Tapedeck is an update
        for (version, change) in [("1.4.0", json!({})), ("1.5", json!({})), ("2.0.0", json!({ "api": 2 }))] {
            server.list(&s, offer(version, change));
            check_updates(&s).await;
        }
        assert_eq!((told(&s).len(), version(&s, "whisky1").as_str()), (3, "1.5.0"));
    }

    #[tokio::test]
    async fn only_an_admin_switches_automatic_updates_on() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let list = |s: &St| server.list(s, json!([{ "id": "xray1", "versions": [server.release("xray1", "1.0.0", "x")] }]));
        let address = list(&s);
        install(&s, &address, "xray1").await.unwrap();
        let on = |s: &St| updates_itself(s, &s.extensions.of("xray1").unwrap());
        assert!(!on(&s));
        switch(&s, "xray1", true);
        // a restart and an update change nothing about it
        super::super::load(&s);
        assert!(on(&s));

        // a backup neither has it nor brings it to another Tapedeck
        let saved: BTreeMap<String, String> = super::super::exported(&s).unwrap().into_iter().collect();
        assert!(saved.contains_key(CATALOGS) && !saved.keys().any(|key| key.contains("xray1")), "{saved:?}");
        let theirs = saved.into_iter().chain([(format!("{AUTO}xray1"), address.clone())]).collect();
        let other = crate::test_state();
        list(&other);
        install(&other, &address, "xray1").await.unwrap();
        let restore = |saved: &BTreeMap<String, String>| {
            other.set_settings(&super::super::restored(&other, saved)).unwrap();
            super::super::use_restored(&other, saved).unwrap();
        };
        restore(&theirs);
        assert!(!on(&other) && other.setting(CATALOGS).is_some());

        // nor does it come back with its catalog, by a backup or by hand
        let without = BTreeMap::from([(CATALOGS.to_string(), "[]".to_string())]);
        switch(&other, "xray1", true);
        restore(&theirs);
        assert!(on(&other));
        restore(&without);
        restore(&theirs);
        assert!(!on(&other));
        switch(&other, "xray1", true);
        save_catalogs(&other, &[]).unwrap();
        switch(&other, "xray1", true);
        save_catalogs(&other, std::slice::from_ref(&address)).unwrap();
        assert!(!on(&other));

        // it is for the catalog it came from, and for as long as it is installed
        let elsewhere = Installed {
            version: "1.0.0".into(),
            catalog: Some("https://example.com/x".into()),
            manifest: s.extensions.of("xray1").unwrap().manifest.clone(),
        };
        let installed = folder(&s.config_dir).join("xray1").join(INSTALLED);
        let before = std::fs::read(&installed).unwrap();
        std::fs::write(&installed, serde_json::to_vec(&elsewhere).unwrap()).unwrap();
        super::super::load(&s);
        assert!(!on(&s));
        std::fs::write(&installed, before).unwrap();
        super::super::load(&s);
        assert!(on(&s));
        remove(&s, "xray1").await.unwrap();
        install(&s, &address, "xray1").await.unwrap();
        assert!(!on(&s));
    }

    #[tokio::test]
    async fn a_restart_in_the_middle_of_an_update_starts_the_version_before() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let address = server.list(&s, json!([{ "id": "yankee1", "versions": [server.release("yankee1", "1.0.0", "x")] }]));
        install(&s, &address, "yankee1").await.unwrap();
        let next: Release = serde_json::from_value(server.release("yankee1", "1.1.0", "y")).unwrap();
        let into = folder(&s.config_dir).join("yankee1/1.1.0");
        download(&next, &into).await.unwrap();
        assert!(into.join("program").exists());
        super::super::load(&s);
        assert_eq!((version(&s, "yankee1").as_str(), into.exists()), ("1.0.0", false));
    }

    /// A program that answers every check, for each channel with `state`.
    fn answering(state: &str) -> String {
        format!(
            "#!/usr/bin/env python3\nimport json, sys\nfor line in map(json.loads, sys.stdin):\n    if 'check' in line:\n\
             \x20       for asked in line['check']: print(json.dumps(dict(id=line['id'], channel=asked['channel'], state='{state}')), flush=True)\n\
             \x20       print(json.dumps(dict(id=line['id'], done=True)), flush=True)\n"
        )
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn updates_what_is_switched_on_once_its_new_version_answers() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let list = |version: &str, program: &str| {
            let release = |id: &str| json!({ "id": id, "versions": [server.release(id, version, program)] });
            server.list(&s, json!([release("zulu1"), release("zulu2"), release("zulu3")]))
        };
        let address = list("1.0.0", "x");
        for id in ["zulu1", "zulu2", "zulu3"] {
            install(&s, &address, id).await.unwrap();
        }
        switch(&s, "zulu1", true);
        switch(&s, "zulu3", true);
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('zulu1:anna', 'always', 'best'), ('zulu1:anna', 'next', 'best'), ('zulu2:bob', 'always', 'best')",
        );
        list("1.1.0", &answering("offline"));
        for _ in 0..2 {
            check_updates(&s).await;
        }
        assert_eq!(
            told(&s),
            [
                "tools: Updated ZULU1 from 1.0.0 to 1.1.0",
                "extension_update: ZULU2 has an update to 1.1.0",
                // without a channel, too
                "tools: Updated ZULU3 from 1.0.0 to 1.1.0"
            ]
        );
        assert_eq!(["zulu1", "zulu2", "zulu3"].map(|id| version(&s, id)), ["1.1.0", "1.0.0", "1.1.0"]);
        assert_eq!((updates_itself(&s, &s.extensions.of("zulu1").unwrap()), waiting(&s, &s.extensions.of("zulu1").unwrap())), (true, None));
        assert!(!folder(&s.config_dir).join("zulu1/1.0.0").exists());

        // one whose answers can't be used stays out; without channels there is nothing wrong with it
        list("1.2.0", &answering("on air"));
        check_updates(&s).await;
        assert_eq!(["zulu1", "zulu3"].map(|id| version(&s, id)), ["1.1.0", "1.2.0"]);
        assert_eq!(
            told(&s)[3],
            "extension_failed: ZULU1 stays at 1.1.0, as the update to 1.2.0 doesn't work: anna: \"state\" has to be live, offline, held, missing or unknown"
        );
        // so does one that leaves a channel out, where one that can't be asked just now is an answer
        list("1.2.1", &answering("offline").replace("line['check']:", "line['check'][1:]:"));
        check_updates(&s).await;
        let why = "extension_failed: ZULU1 stays at 1.1.0, as the update to 1.2.1 doesn't work: It gave no answer about anna";
        assert!(told(&s).contains(&why.to_string()), "{:?}", told(&s));
        list("1.2.2", &answering("unknown"));
        check_updates(&s).await;
        assert_eq!(version(&s, "zulu1"), "1.2.2");
        // nor does one that says nothing
        list("1.3.0", "#!/usr/bin/env python3\nimport sys\nfor line in sys.stdin: pass\n");
        check_updates(&s).await;
        assert!(
            told(&s).iter().any(|text| text.starts_with("extension_failed: ZULU1") && text.ends_with("no answer for 2 s")),
            "{:?}",
            told(&s)
        );
    }

    #[test]
    fn tells_once_of_channels_whose_service_is_missing() {
        let s = crate::test_state();
        seed(
            &s,
            "INSERT INTO schedules(login, kind, quality) VALUES ('zx:a', 'always', 'best'), ('zx:a', 'next', 'best'), ('zx:b', 'always', 'best'), ('vexa', 'always', 'best')",
        );
        for _ in 0..2 {
            super::super::tell_missing(&s);
        }
        let text = "SELECT group_concat(kind || ': ' || text) FROM activity";
        assert_eq!(one::<String>(&s, text), "service_missing: 2 channels aren't recorded any more: their service isn't installed");
        assert_eq!(crate::notify::group("service_missing"), Some("problems"));
    }

    /// An extension `id` in a catalog that records its channel anna right now, and what makes another version of its
    /// program: `state` is what that says of every channel. Each sends video until it is told to end.
    async fn recording(id: &str) -> (St, Server, String, impl Fn(&str) -> String) {
        let (s, server) = (crate::test_library(id).0, Server::start().await);
        let source = crate::test_path(&format!("{id}-source"));
        crate::test_video(4, &source, &["-f", "mpegts", "source.ts"]);
        let program = move |state: &str| {
            format!(
                "#!/usr/bin/env python3\nimport json, sys\n\
                 def say(**answer): print(json.dumps(answer), flush=True)\n\
                 if sys.argv[1] == 'serve':\n    for line in map(json.loads, sys.stdin):\n        for asked in line.get('check', []):\n\
                 \x20           say(id=line['id'], channel=asked['channel'], {state})\n\
                 \x20       if 'check' in line: say(id=line['id'], done=True)\n\
else:\n    import subprocess\n    sys.stdin.readline()\n\
                 \x20   run = ['ffmpeg', '-loglevel', 'error', '-re', '-stream_loop', '-1', '-i', {source:?}, '-c', 'copy', '-f', 'mpegts', 'pipe:1']\n\
                 \x20   video = subprocess.Popen(run, stdin=subprocess.DEVNULL)\n    sys.stdin.read()\n    video.terminate()\n",
                source = source.join("source.ts").to_string_lossy()
            )
        };
        let first = server.release(id, "1.0.0", &program(LIVE));
        let address = server.list(&s, json!([{ "id": id, "versions": [first] }]));
        install(&s, &address, id).await.unwrap();
        seed(&s, &format!("INSERT INTO schedules(login, kind, quality) VALUES ('{id}:anna', 'always', 'best')"));
        crate::recorder::tick(&s, None).await.unwrap();
        let video = || {
            let dir = s.db.lock().unwrap().query_row("SELECT dir FROM recording_parts", [], |r| r.get::<_, String>(0));
            dir.is_ok_and(|dir| crate::capture::has_video(Path::new(&dir)))
        };
        until(video).await;
        (s, server, address, program)
    }

    const LIVE: &str = "state='live', stream=dict(id='1')";

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn a_pause_after_an_update_is_told_by_the_new_version() {
        let (s, server, address, program) = recording("tango2").await;
        server.list(
            &s,
            json!([{ "id": "tango2", "versions": [server.release("tango2", "2.0.0", &program("state='held', reason='break'"))] }]),
        );
        install(&s, &address, "tango2").await.unwrap();
        crate::recorder::tick(&s, None).await.unwrap();
        until(|| one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NULL") == 0).await;
        assert_eq!(one::<Option<String>>(&s, "SELECT held FROM recording_parts").as_deref(), Some("break"));
        assert_eq!(one::<String>(&s, "SELECT status FROM history"), "recording");
    }

    #[tokio::test]
    #[ignore = "runs python and ffmpeg"]
    async fn an_update_leaves_a_recording_alone_and_a_removal_saves_it() {
        let (s, server, _, program) = recording("quebec2").await;
        server.list(&s, json!([{ "id": "quebec2", "versions": [server.release("quebec2", "2.0.0", &program(LIVE))] }]));
        switch(&s, "quebec2", true);
        check_updates(&s).await;
        assert_eq!(version(&s, "quebec2"), "2.0.0");
        assert!(folder(&s.config_dir).join("quebec2/1.0.0").exists());
        crate::recorder::tick(&s, None).await.unwrap();
        // the new version answers, and the capture of the old one goes on
        until(|| s.extensions.of("quebec2").unwrap().live("quebec2:anna").is_some()).await;
        assert_eq!(s.recordings.lock().unwrap().len(), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NULL"), 1);

        remove(&s, "quebec2").await.unwrap();
        until(|| one::<String>(&s, "SELECT status FROM history") == "done").await;
        assert!(!folder(&s.config_dir).join("quebec2").exists());
    }
}
