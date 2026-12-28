//! Catalogs: files anyone can publish that list extensions, and getting an extension from one. Nothing here runs unless an
//! admin asks for it.

use super::{API, INSTALLED, Icon, Installed, Manifest, Text, folder, start, valid_version};
use crate::{St, api::system::newer, services};
use aws_lc_rs::digest;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

/// The catalog there is until an admin changes the list.
const PRESET: &str = "https://github.com/Mindus1/tapedeck-extensions";
/// The setting with the catalogs' addresses, as a JSON list.
pub const CATALOGS: &str = "extension_catalogs";
const FILE: &str = "catalog.json";
/// How big a catalog and a program may be.
const CATALOG_MAX: usize = 1024 * 1024;
const PROGRAM_MAX: usize = 100 * 1024 * 1024;

const NOT_A_CATALOG: &str = "Enter the address of a GitHub repository or of a catalog's file, beginning with https://";

/// A catalog as its file says. What can't be read in it is left out, so that one entry can't take the others with it.
#[derive(Deserialize)]
struct Catalog {
    name: String,
    #[serde(default)]
    extensions: Vec<Value>,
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
}

#[derive(Deserialize)]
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

/// What a catalog has, or why it can't be read.
#[derive(Serialize, Debug)]
pub struct Shelf {
    pub address: String,
    pub name: Option<String>,
    pub error: Option<String>,
    pub extensions: Vec<Available>,
}

/// The catalogs' addresses, in the order they were added.
pub fn catalogs(s: &St) -> Vec<String> {
    let saved = s.setting(CATALOGS).and_then(|json| serde_json::from_str(&json).ok());
    saved.unwrap_or_else(|| vec![PRESET.to_string()])
}

pub fn save_catalogs(s: &St, addresses: &[String]) -> rusqlite::Result<()> {
    s.set_setting(CATALOGS, &serde_json::to_string(addresses).unwrap()).map(|_| ())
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

/// The one way to write a catalog's address, so it is known again.
pub fn address(input: &str) -> Result<String, String> {
    let input = input.trim();
    let input = if input.contains("://") { input.to_string() } else { format!("https://{input}") };
    let url = Url::parse(&input)
        .ok()
        .filter(|url| allowed(url) && url.host_str().is_some_and(|host| host.contains(['.', ':']) || host == "localhost"));
    let mut url = url.ok_or(NOT_A_CATALOG)?;
    url.set_fragment(None);
    if let Some((owner, repository, branch)) = repository(&url) {
        let branch = branch.map(|branch| format!("/tree/{branch}")).unwrap_or_default();
        return Ok(format!("https://github.com/{owner}/{repository}{branch}"));
    }
    // a repository's other pages are no files
    if matches!(url.host_str(), Some("github.com" | "www.github.com")) || url.path() == "/" {
        return Err(NOT_A_CATALOG.into());
    }
    Ok(url.to_string())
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

impl Catalog {
    /// What it has, one for each id.
    fn offers(self) -> Vec<Offer> {
        let mut seen = HashSet::new();
        self.extensions
            .into_iter()
            .filter_map(|offer| serde_json::from_value(offer).ok())
            .filter(|o: &Offer| services::valid_id(&o.id) && seen.insert(o.id.clone()))
            .collect()
    }
}

/// The file for this system, or the one for every system.
fn file_here(release: &Release) -> Option<&Download> {
    let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    release.files.get(&here).or_else(|| release.files.get("any"))
}

impl Offer {
    fn releases(&self) -> Vec<Release> {
        let readable = self.versions.iter().filter_map(|version| serde_json::from_value(version.clone()).ok());
        readable.filter(|release: &Release| valid_version(&release.version)).collect()
    }

    /// The newest version this Tapedeck can run, or why there is none.
    fn newest(&self) -> Result<(Release, Manifest), String> {
        let mut releases = self.releases();
        let theirs: Vec<u64> = releases.iter().filter_map(|release| release.manifest["api"].as_u64()).collect();
        releases.retain(|release| release.manifest["api"] == API);
        if releases.is_empty() {
            let newer = theirs.iter().any(|api| *api > API as u64);
            return Err(if newer { "It needs a newer Tapedeck" } else { "It has no version that can be installed" }.into());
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

/// What the catalog at `address` has.
pub async fn look(s: &St, address: &str) -> Shelf {
    let catalog = match fetch(address).await {
        Ok(catalog) => catalog,
        Err(error) => return Shelf { address: address.into(), name: None, error: Some(error), extensions: Vec::new() },
    };
    let name = Some(catalog.name.clone());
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
            || offer.releases().iter().find_map(|release| release.manifest["name"].as_str().map(|name| name.chars().take(60).collect()));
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
    Shelf { address: address.into(), name, error: None, extensions: catalog.offers().into_iter().map(show).collect() }
}

/// Puts the newest version of the extension `id` from `catalog` into service, in place of the one that is installed. What
/// was there before goes on if anything fails.
pub async fn install(s: &St, catalog: &str, id: &str) -> Result<(), String> {
    let _alone = s.extensions.changing.lock().await;
    if !catalogs(s).iter().any(|address| address == catalog) {
        return Err("This catalog isn't on the list".into());
    }
    let offer = fetch(catalog).await?.offers().into_iter().find(|offer| offer.id == id).ok_or("The catalog doesn't have it any more")?;
    let (release, manifest) = offer.newest()?;
    fits(s, catalog, &manifest)?;
    let before = s.extensions.of(id).map(|program| program.version.clone());
    if before.as_ref() == Some(&release.version) {
        return Ok(());
    }
    let dir = folder(&s.config_dir).join(id);
    let into = dir.join(&release.version);
    // what an earlier try left
    let _ = tokio::fs::remove_dir_all(&into).await;
    tokio::fs::create_dir_all(&into).await.map_err(|e| e.to_string())?;
    let put = async {
        fetch_program(file_here(&release).ok_or("Not available for this system")?, &into).await?;
        let installed = Installed { version: release.version.clone(), catalog: Some(catalog.to_string()), manifest };
        let part = dir.join(format!("{INSTALLED}.part"));
        let write = async {
            let mut out = tokio::fs::File::create(&part).await?;
            out.write_all(&serde_json::to_vec_pretty(&installed).unwrap()).await?;
            to_disk(out).await?;
            tokio::fs::rename(&part, dir.join(INSTALLED)).await
        };
        write.await.map_err(|e| e.to_string())
    };
    if let Err(why) = put.await {
        let _ = tokio::fs::remove_dir_all(&into).await;
        return Err(why);
    }
    start(s, &dir)?;
    s.extensions.broken.lock().unwrap().remove(id);
    info!("extension {id}: {} installed from {catalog}", release.version);
    if captures(s, id).is_empty() {
        clear(&dir, &release.version);
    }
    s.changed("services");
    s.wake.notify_one();
    Ok(())
}

/// Only the flush tells of an error in the last write, which goes on in the background: a full disk, say.
async fn to_disk(mut file: tokio::fs::File) -> std::io::Result<()> {
    file.flush().await?;
    file.sync_all().await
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
    let sum: String = sum.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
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

/// Takes an extension out of service. Its running recordings are saved with what they have; its channels, their recordings and
/// all settings stay, for when it is installed again.
pub async fn remove(s: &St, id: &str) -> Result<(), String> {
    let _alone = s.extensions.changing.lock().await;
    let dir = folder(&s.config_dir).join(id);
    let known = s.extensions.broken.lock().unwrap().remove(id).is_some();
    let program = s.extensions.running.lock().unwrap().remove(id);
    if program.is_none() && !known {
        return Err("No such extension".into());
    }
    let running = captures(s, id);
    if let Some(program) = &program {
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
    // without it nothing is loaded at the next start, whatever else is left
    let _ = tokio::fs::remove_file(dir.join(INSTALLED)).await;
    // Windows lets go of an ended program's file a moment later
    for wait in [0, 200, 1000] {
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
    use serde_json::json;
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    fn sum(program: &[u8]) -> String {
        digest::digest(&digest::SHA256, program).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A web server with these files, which a test can change.
    #[derive(Clone)]
    struct Server {
        base: String,
        files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    }

    impl Server {
        async fn start() -> Server {
            let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Default::default();
            let served = files.clone();
            let answer = move |uri: axum::http::Uri| {
                let file = served.lock().unwrap().get(uri.path()).cloned();
                async move { file.ok_or(axum::http::StatusCode::NOT_FOUND) }
            };
            Server { base: crate::test_serve(axum::Router::new().fallback(answer)).await, files }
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
            assert_eq!(super::address(input).as_deref(), Ok(address), "{input}");
            assert_eq!((super::address(address).as_deref(), source(address).as_str()), (Ok(address), file));
        }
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

    #[test]
    fn offers_the_newest_version_that_runs_here() {
        let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let release = |version: &str, api: u32, system: &str| {
            json!({ "version": version, "manifest": { "api": api, "id": "demo", "prefix": "demo", "name": "Demo", "qualities": ["best"], "later": [1] },
                    "files": { system: { "url": "https://x.test/p", "sha256": "" } } })
        };
        let newest = |versions: Value| {
            let offer: Offer = serde_json::from_value(json!({ "id": "demo", "versions": versions })).unwrap();
            offer.newest().map(|(release, _)| release.version)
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

    #[tokio::test]
    async fn a_catalog_that_cant_be_read_says_why() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let at = |path: &str| format!("{}{path}", server.base);
        server.put("/page", "<html>");
        server.put("/nameless", r#"{"name": " ", "extensions": []}"#);
        server.put("/huge", vec![b' '; CATALOG_MAX + 1]);
        server.put("/mixed", json!({ "name": "Mixed", "extensions": [1, { "id": "Not An Id" }, { "id": "echo1", "versions": [server.release("echo1", "1.0.0", "x")] },
            { "id": "echo1", "versions": [server.release("echo1", "2.0.0", "y")] }] }).to_string());
        for (path, why) in [
            ("/gone", "The server answered 404 Not Found"),
            ("/page", "This is no catalog: expected value at line 1 column 1"),
            ("/nameless", "This is no catalog: its name is empty or too long"),
            ("/huge", "The file is too big"),
        ] {
            assert_eq!(look(&s, &at(path)).await.error.as_deref(), Some(why), "{path}");
        }
        // of two with the same id the first counts, as for the installation
        let mixed = look(&s, &at("/mixed")).await;
        assert_eq!((mixed.name.as_deref(), mixed.extensions.len()), (Some("Mixed"), 1));
        assert_eq!((mixed.extensions[0].name.as_str(), mixed.extensions[0].version.as_deref()), ("ECHO1", Some("1.0.0")));
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn installs_what_the_documented_script_publishes() {
        let (s, server) = (crate::test_state(), Server::start().await);
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/examples");
        let dir = crate::test_path("published");
        std::fs::create_dir_all(dir.join("dist")).unwrap();
        // under an id of its own, as the other tests' demo is in the same table
        let read = |file: &str| std::fs::read_to_string(examples.join(file)).unwrap().replace("demo", "paper");
        std::fs::write(dir.join("catalog.json"), read("catalog/catalog.json")).unwrap();
        let example: Value = serde_json::from_str(&read("demo/installed.json")).unwrap();
        std::fs::write(dir.join("manifest.json"), example["manifest"].to_string()).unwrap();
        let program = std::fs::read(examples.join("demo/1.0.0/program")).unwrap();
        std::fs::write(dir.join("dist/any"), &program).unwrap();
        server.put("/files/any", program.clone());
        for version in ["1.0.0", "1.1.0", "1.1.0"] {
            let script = examples.join("catalog/publish.py").canonicalize().unwrap();
            let mut python = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" });
            python.arg(script).args([version, &format!("{}/files", server.base), "dist"]).current_dir(&dir);
            assert!(python.env("CHANGES", format!("New in {version}\r\n")).status().unwrap().success());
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
        let (s, server, address, program) = recording("quebec2").await;
        server.list(&s, json!([{ "id": "quebec2", "versions": [server.release("quebec2", "2.0.0", &program(LIVE))] }]));
        install(&s, &address, "quebec2").await.unwrap();
        crate::recorder::tick(&s, None).await.unwrap();
        // the new version answers, and the capture of the old one goes on
        until(|| s.extensions.of("quebec2").unwrap().capture("quebec2:anna").is_some()).await;
        assert_eq!(s.recordings.lock().unwrap().len(), 1);
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM recording_parts WHERE ended_at IS NULL"), 1);

        remove(&s, "quebec2").await.unwrap();
        until(|| one::<String>(&s, "SELECT status FROM history") == "done").await;
        assert!(!folder(&s.config_dir).join("quebec2").exists());
    }
}
