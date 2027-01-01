//! The services that aren't built in (`services::extension`), for admins: what is installed and its settings.

use super::*;
use crate::services::extension::{Field, Kind, Manifest, Program, Text, store};
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct SettingOut {
    key: &'static str,
    #[serde(rename = "type")]
    kind: Kind,
    label: &'static Text,
    hint: Option<&'static Text>,
    /// What is set, a proxy's password masked; never a secret's.
    value: Option<String>,
    /// Whether anything is set.
    set: bool,
}

#[derive(Serialize)]
pub(super) struct ExtensionOut {
    id: &'static str,
    name: &'static str,
    version: String,
    /// The address of the catalog it came from; none for one put in its folder by hand.
    catalog: Option<String>,
    /// Whether its updates are installed without anyone asking.
    auto_update: bool,
    about: Option<&'static Text>,
    /// Why its checks fail, or what is only partly working.
    problem: Option<Text>,
    settings: Vec<SettingOut>,
}

/// A folder that isn't an extension that works.
#[derive(Serialize)]
pub(super) struct Broken {
    id: String,
    why: String,
}

#[derive(Serialize)]
pub(super) struct ExtensionsOut {
    installed: Vec<ExtensionOut>,
    broken: Vec<Broken>,
    /// The catalogs' addresses.
    catalogs: Vec<String>,
    /// Those of them whose key has changed, which nobody accepted yet, each with the key it has now.
    changed: BTreeMap<String, String>,
}

/// The proxy as Settings shows it: with `****` for its password, which stays write-only like the other secrets.
fn masked_proxy(proxy: &str) -> String {
    let masked = proxy.split_once("://").and_then(|(scheme, rest)| {
        let (userinfo, host) = rest.rsplit_once('@')?;
        let (user, _) = userinfo.split_once(':')?;
        Some(format!("{scheme}://{user}:****@{host}"))
    });
    masked.unwrap_or_else(|| proxy.to_string())
}

/// A proxy sent back with the masked password (`masked_proxy`), edited or not, keeps the stored password.
fn unmasked_proxy(proxy: &str, stored: Option<&str>) -> String {
    let password = stored.and_then(|p| p.split_once("://")?.1.rsplit_once('@')?.0.split_once(':').map(|(_, pw)| pw));
    match password {
        Some(pw) => proxy.replacen(":****@", &format!(":{pw}@"), 1),
        None => proxy.to_string(),
    }
}

/// It ends up in a curl argument too.
fn check_proxy(proxy: &str) -> Result<(), ApiError> {
    let scheme = proxy.split_once("://").map(|(scheme, _)| scheme);
    let known = matches!(scheme, Some("http" | "https" | "socks5" | "socks5h"));
    if !known || proxy.contains(char::is_whitespace) || reqwest::Proxy::all(proxy).is_err() {
        return Err(bad("The proxy should look like http://host:port or socks5://user:password@host:port"));
    }
    Ok(())
}

fn out(s: &St, program: &Program) -> ExtensionOut {
    let manifest = program.manifest;
    let setting = |field: &'static Field| {
        let value = s.setting(&manifest.setting(&field.key)).unwrap_or_default();
        SettingOut {
            key: &field.key,
            kind: field.kind,
            label: &field.label,
            hint: field.hint.as_ref(),
            set: !value.is_empty(),
            value: match field.kind {
                Kind::Text => Some(value),
                Kind::Proxy => Some(masked_proxy(&value)),
                Kind::Secret => None,
            },
        }
    };
    ExtensionOut {
        id: &manifest.id,
        name: &manifest.name,
        version: program.version.clone(),
        catalog: program.catalog.clone(),
        auto_update: store::updates_itself(s, program),
        about: manifest.about.as_ref(),
        problem: program.problem(),
        settings: manifest.settings.iter().map(setting).collect(),
    }
}

pub(super) async fn list_extensions(State(s): State<St>) -> Json<ExtensionsOut> {
    let broken = s.extensions.broken.lock().unwrap().iter().map(|(id, why)| Broken { id: id.clone(), why: why.clone() }).collect();
    let installed = s.extensions.all().iter().map(|program| out(&s, program)).collect();
    Json(ExtensionsOut { installed, broken, catalogs: store::catalogs(&s), changed: store::changed(&s) })
}

#[derive(Deserialize)]
pub(super) struct CatalogIn {
    address: String,
}

/// What a catalog has, on the list or not yet, asked of it now. One at a time, so that none waits for another.
pub(super) async fn available_extensions(State(s): State<St>, Json(b): Json<CatalogIn>) -> ApiResult<store::Shelf> {
    let (address, key) = store::address(&b.address).map_err(bad)?;
    Ok(Json(store::look(&s, &address, key.as_deref()).await))
}

/// Adds a catalog, once it can be read and has the key that is named with its address.
pub(super) async fn add_catalog(State(s): State<St>, Json(b): Json<CatalogIn>) -> ApiResult<ExtensionsOut> {
    let (address, key) = store::address(&b.address).map_err(bad)?;
    store::meet(&s, &address, key.as_deref()).await.map_err(bad)?;
    let mut catalogs = store::catalogs(&s);
    if !catalogs.contains(&address) {
        catalogs.push(address);
        store::save_catalogs(&s, &catalogs)?;
    }
    s.changed("services");
    Ok(list_extensions(State(s)).await)
}

#[derive(Deserialize)]
pub(super) struct KeyIn {
    address: String,
    /// The one that was shown; none for a catalog that has none any more.
    key: Option<String>,
}

/// Accepts the key of a catalog that isn't signed with the one before.
pub(super) async fn accept_key(State(s): State<St>, Json(b): Json<KeyIn>) -> ApiResult<ExtensionsOut> {
    store::accept(&s, &b.address, b.key.as_deref()).await.map_err(bad)?;
    s.changed("services");
    Ok(list_extensions(State(s)).await)
}

/// Takes a catalog off the list. What was installed from it stays, without updates.
pub(super) async fn remove_catalog(State(s): State<St>, Json(b): Json<CatalogIn>) -> ApiResult<ExtensionsOut> {
    let mut catalogs = store::catalogs(&s);
    catalogs.retain(|address| *address != b.address);
    store::save_catalogs(&s, &catalogs)?;
    s.changed("services");
    Ok(list_extensions(State(s)).await)
}

#[derive(Deserialize)]
pub(super) struct InstallIn {
    catalog: String,
    id: String,
}

/// Installs an extension's newest version, or updates to it.
pub(super) async fn install_extension(State(s): State<St>, Json(b): Json<InstallIn>) -> ApiResult<ExtensionsOut> {
    // on its own, so that a browser that leaves doesn't end it halfway
    let task = {
        let s = s.clone();
        tokio::spawn(async move { store::install(&s, &b.catalog, &b.id).await })
    };
    task.await?.map_err(bad)?;
    Ok(list_extensions(State(s)).await)
}

pub(super) async fn remove_extension(State(s): State<St>, Path(id): Path<String>) -> ApiResult<ExtensionsOut> {
    let task = {
        let s = s.clone();
        tokio::spawn(async move { store::remove(&s, &id).await })
    };
    task.await?.map_err(not_found)?;
    Ok(list_extensions(State(s)).await)
}

pub(super) async fn reload_extensions(State(s): State<St>) -> ApiResult<ExtensionsOut> {
    let task = {
        let s = s.clone();
        tokio::spawn(async move { store::reload(&s).await })
    };
    task.await?;
    Ok(list_extensions(State(s)).await)
}

#[derive(Deserialize)]
pub(super) struct ExtensionSettings {
    /// By the settings' keys; one that isn't there stays. An empty secret keeps the stored one, too.
    #[serde(default)]
    values: BTreeMap<String, String>,
    /// The secrets to remove.
    #[serde(default)]
    clear: Vec<String>,
    /// Whether to install its updates without anyone asking; unset, that stays as it is.
    auto_update: Option<bool>,
}

/// The rows an extension's changed settings make, unless one isn't one.
fn rows(s: &St, manifest: &Manifest, changed: &ExtensionSettings) -> Result<Vec<(String, String)>, ApiError> {
    let mut rows = Vec::new();
    for (key, value) in &changed.values {
        let field = manifest.settings.iter().find(|f| f.key == *key);
        let field = field.ok_or_else(|| bad(format!("{} has no setting \"{key}\"", manifest.name)))?;
        let (name, value) = (manifest.setting(key), value.trim());
        if value.len() > 2000 || value.chars().any(char::is_control) {
            return Err(bad("A setting can have up to 2000 characters and no line breaks"));
        }
        match field.kind {
            Kind::Secret if value.is_empty() => {}
            Kind::Proxy if !value.is_empty() => {
                check_proxy(value)?;
                let stored = s.setting(&name);
                rows.push((name, unmasked_proxy(value, stored.as_deref())));
            }
            Kind::Text | Kind::Secret | Kind::Proxy => rows.push((name, value.to_string())),
        }
    }
    let secrets = manifest.settings.iter().filter(|f| f.kind == Kind::Secret && changed.clear.contains(&f.key));
    rows.extend(secrets.map(|f| (manifest.setting(&f.key), String::new())));
    Ok(rows)
}

/// Saves the settings of the extensions named, by id: all of them, or none when one can't be.
pub(super) async fn put_extension_settings(
    State(s): State<St>,
    Json(changed): Json<BTreeMap<String, ExtensionSettings>>,
) -> ApiResult<ExtensionsOut> {
    let (mut all, mut programs) = (Vec::new(), Vec::new());
    for (id, settings) in &changed {
        let program = s.extensions.of(id).ok_or_else(|| not_found("No such extension"))?;
        all.extend(rows(&s, program.manifest, settings)?);
        all.extend(settings.auto_update.map(|on| store::update_itself(&s, &program, on)));
        programs.push(program);
    }
    s.set_settings(&all)?;
    for program in programs {
        program.settings_changed(&s);
    }
    s.changed("settings");
    s.wake.notify_one();
    Ok(list_extensions(State(s)).await)
}

#[cfg(test)]
mod tests {
    use crate::api::tests::*;
    use crate::services::extension::tests::{channels, demo, scripted, with_manifest};
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    fn setting<'a>(extension: &'a Value, key: &str) -> &'a Value {
        extension["settings"].as_array().unwrap().iter().find(|f| f["key"] == key).unwrap()
    }

    #[tokio::test]
    async fn an_extensions_settings_are_kept_and_its_secrets_never_told() {
        let s = crate::test_state();
        demo(&s, "http://nas:9000");
        let list = call(&s, "GET", "/extensions", None, None).await.json();
        let found = &list["installed"][0];
        assert_eq!(
            (&found["id"], &found["version"], &found["catalog"], &found["problem"]),
            (&json!("demo"), &json!("1.0.0"), &json!(null), &json!(null))
        );
        assert_eq!(setting(found, "server")["value"], "http://nas:9000");
        assert_eq!((&setting(found, "token")["value"], &setting(found, "token")["set"]), (&json!(null), &json!(false)));

        let put = async |body: Value| call(&s, "PUT", "/extensions/settings", Some(json!({ "demo": body })), None).await;
        let saved = put(json!({ "values": { "token": " abc123 " } })).await;
        assert!(!saved.body.contains("abc123"));
        assert_eq!(
            (setting(&saved.json()["installed"][0], "token")["set"].clone(), s.setting("demo_token").as_deref()),
            (json!(true), Some("abc123"))
        );
        // an empty one keeps it, and what isn't named stays
        put(json!({ "values": { "token": "", "server": "http://nas:9001" } })).await;
        assert_eq!((s.setting("demo_token").as_deref(), s.setting("demo_server").as_deref()), (Some("abc123"), Some("http://nas:9001")));
        put(json!({ "clear": ["token", "server"] })).await;
        assert_eq!((s.setting("demo_token").as_deref(), s.setting("demo_server").as_deref()), (Some(""), Some("http://nas:9001")));

        for body in [
            json!({ "values": { "server": "a\nb" } }),
            json!({ "values": { "server": "x".repeat(2001) } }),
            json!({ "values": { "other": "x" } }),
        ] {
            assert_eq!(put(body).await.status, StatusCode::BAD_REQUEST);
        }
        assert_eq!(call(&s, "PUT", "/extensions/settings", Some(json!({ "gone": {} })), None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn automatic_updates_are_a_switch_for_what_a_catalog_updates() {
        let s = crate::test_state();
        demo(&s, "http://nas:9000");
        let put = async |body: Value| {
            let saved = call(&s, "PUT", "/extensions/settings", Some(json!({ "demo": body })), None).await.json();
            saved["installed"][0]["auto_update"].clone()
        };
        // one put there by hand has nowhere to get them from
        assert_eq!(put(json!({ "auto_update": true })).await, false);
        let installed = s.config_dir.join("extensions/demo/installed.json");
        let mut from: Value = serde_json::from_slice(&std::fs::read(&installed).unwrap()).unwrap();
        from["catalog"] = json!("https://github.com/anna/extensions");
        std::fs::write(&installed, from.to_string()).unwrap();
        crate::services::extension::load(&s);
        assert_eq!(put(json!({})).await, false);
        // nor has one whose catalog isn't on the list
        assert_eq!(put(json!({ "auto_update": true })).await, false);
        crate::services::extension::store::save_catalogs(&s, &["https://github.com/anna/extensions".into()]).unwrap();
        assert_eq!(put(json!({ "auto_update": true })).await, true);
        assert_eq!(put(json!({ "values": { "server": "http://nas:9001" } })).await, true);
        assert_eq!(put(json!({ "auto_update": false })).await, false);
        // off with its catalog, it stays off when that comes back
        assert_eq!(put(json!({ "auto_update": true })).await, true);
        let catalog = json!({ "address": "https://github.com/anna/extensions" });
        assert_eq!(call(&s, "DELETE", "/extensions/catalogs", Some(catalog), None).await.status, StatusCode::OK);
        crate::services::extension::store::save_catalogs(&s, &["https://github.com/anna/extensions".into()]).unwrap();
        assert_eq!(put(json!({})).await, false);
    }

    #[tokio::test]
    async fn a_proxys_password_is_kept_but_never_shown() {
        let s = crate::test_state();
        let field = json!([{ "key": "proxy", "type": "proxy", "label": "Proxy" }]);
        with_manifest(&s, "hotel2", json!({ "settings": field }));
        let save = async |proxy: &str| {
            let body = json!({ "hotel2": { "values": { "proxy": proxy } } });
            call(&s, "PUT", "/extensions/settings", Some(body), None).await
        };
        for bad in ["proxy.example:8080", "ftp://proxy.example", "http://a b", "http://proxy.example:8080\noutput = /config/x"] {
            assert_eq!(save(bad).await.status, StatusCode::BAD_REQUEST, "{bad}");
        }
        let shown = |answer: Answer| setting(&answer.json()["installed"][0], "proxy")["value"].clone();
        assert_eq!(shown(save(" socks5://user:pw@proxy.example:1080 ").await), "socks5://user:****@proxy.example:1080");
        // saving the form unchanged keeps the password, and so does changing something else in it
        for port in [1080, 1081] {
            save(&format!("socks5://user:****@proxy.example:{port}")).await;
            assert_eq!(s.setting("hotel2_proxy"), Some(format!("socks5://user:pw@proxy.example:{port}")));
        }
        assert_eq!(shown(save("http://proxy.example:3128").await), "http://proxy.example:3128");
        assert_eq!(shown(save("").await), "");
    }

    #[tokio::test]
    async fn only_admins_see_and_change_extensions() {
        use crate::auth::{Role, allowed};
        use axum::http::Method;
        for (method, path) in [
            (Method::GET, "/extensions"),
            (Method::POST, "/extensions/available"),
            (Method::POST, "/extensions"),
            (Method::POST, "/extensions/reload"),
            (Method::PUT, "/extensions/settings"),
            (Method::DELETE, "/extensions/demo"),
            (Method::POST, "/extensions/catalogs"),
            (Method::PUT, "/extensions/catalogs"),
        ] {
            assert!(allowed(true, Some(Role::Viewer), &method, path).is_err(), "{method} {path}");
        }
    }

    #[tokio::test]
    async fn an_added_service_has_rules_folders_and_a_place_in_every_list() {
        let s = crate::test_state();
        scripted(&s, "romeo2", "");
        // a channel's key is one also where the prefix is the id
        assert!(crate::services::is_added_key("romeo2:Anna"));
        // other sites come after every service that has a name, and what isn't installed after them
        crate::seed(&s, "INSERT INTO history(login, started_at, status) VALUES ('zx:one', 0, 'done')");
        let services = call(&s, "GET", "/services", None, None).await.json();
        let ids: Vec<&str> = services.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["twitch", "youtube", "kick", "romeo2", "other", "missing"]);
        let found = services.as_array().unwrap().iter().find(|p| p["id"] == "romeo2").unwrap();
        assert_eq!(
            (&found["prefix"], &found["built_in"], &found["chat"], &found["held"]),
            (&json!("romeo2:"), &json!(false), &json!(true), &json!({}))
        );
        assert_eq!(call(&s, "PUT", "/services/romeo2/rules", Some(json!({ "min_minutes": 5 })), None).await.status, StatusCode::OK);
        assert_eq!(crate::channels::rules(&s.db.lock().unwrap(), "romeo2:anna").min_minutes, Some(5));

        let templates = json!({ "filename_template": "{login}", "folder_template_twitch": "", "folder_template_youtube": "", "folder_templates": { "romeo2": "{service}/x" } });
        let preview = call(&s, "POST", "/naming/preview", Some(templates), None).await.json();
        assert_eq!(preview["romeo2"], "romeo2/x/somebody.mp4");
        let settings = call(&s, "GET", "/settings", None, None).await.json();
        assert_eq!(settings["folder_templates"]["romeo2"], "{service}/{channel}");
    }

    #[tokio::test]
    async fn an_added_service_brings_its_mark() {
        let s = crate::test_state();
        let icon = json!({ "path": "M4 4h16v16H4z", "color": "#85c742" });
        with_manifest(&s, "india4", json!({ "icon": icon }));
        let services = call(&s, "GET", "/services", None, None).await.json();
        let of = |id: &str| services.as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()["icon"].clone();
        assert_eq!((of("india4"), of("kick")), (icon, json!(null)));
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_pasted_link_finds_the_channel_and_adds_it() {
        let (server, _) = channels(json!({ "anna": { "live": false }, "bob": 500 })).await;
        let s = crate::test_state();
        demo(&s, &server);
        for typed in ["https%3A%2F%2Fwww.demo.example%2FAnna", "demo.example%2Fanna", "demo:Anna"] {
            let found = call(&s, "GET", &format!("/search/channels?q={typed}"), None, None).await.json();
            assert_eq!((&found[0]["broadcaster_login"], &found[0]["is_live"]), (&json!("demo:anna"), &json!(false)), "{typed}");
        }
        let nobody = call(&s, "GET", "/search/channels?q=demo.example%2Fnobody", None, None).await;
        assert_eq!((nobody.status, nobody.body.as_str()), (StatusCode::NOT_FOUND, "Demo channel 'nobody' not found"));
        let add = async |channel: &str, mode: &str| {
            call(&s, "POST", "/channels", Some(json!({ "channel": channel, "quality": "720p", "mode": mode })), None).await
        };
        assert_eq!(add("https://demo.example/anna", "always").await.json(), json!({ "login": "demo:anna", "display_name": "anna" }));
        assert_eq!(add("demo:anna", "next").await.status, StatusCode::OK);
        // one that can't be checked now can still be added for every stream, as a link names it
        assert_eq!(
            (add("demo:bob", "always").await.status, add("demo:bob", "current").await.status),
            (StatusCode::OK, StatusCode::BAD_GATEWAY)
        );
        let refused = call(&s, "POST", "/sites/probe", Some(json!({ "url": "https://demo.example/anna" })), None).await;
        assert_eq!(refused.body, "This address is a Demo channel: add it as one");
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_channel_links_to_the_page_its_extension_names() {
        let s = crate::test_state();
        demo(&s, "http://nas:9000");
        let code = "#!/usr/bin/env python3\nimport json, sys\nfor line in map(json.loads, sys.stdin):\n\
                    \x20   if 'resolve' in line: print(json.dumps(dict(id=line['id'], channel=line['resolve'].split(':')[1])), flush=True)\n\
                    \x20   for asked in line.get('check', []):\n        channel = asked['channel']\n\
                    \x20       page = f'https://demo.example/c/{channel}' if channel == 'anna' else None\n\
                    \x20       print(json.dumps(dict(id=line['id'], channel=channel, state='offline', page=page)), flush=True)\n";
        std::fs::write(s.config_dir.join("extensions/demo/1.0.0/program"), code).unwrap();
        let get = async |path: &str| call(&s, "GET", path, None, None).await.json();
        assert_eq!(get("/live?channel=demo:anna").await["user"]["url"], "https://demo.example/c/anna");
        assert_eq!(get("/live?channel=demo:bob").await["user"].get("url"), None);
        for channel in ["demo:anna", "demo:bob"] {
            let add = json!({ "channel": channel, "quality": "best", "mode": "always" });
            assert_eq!(call(&s, "POST", "/channels", Some(add), None).await.status, StatusCode::OK);
        }
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status) VALUES (1, 'demo:anna', 0, 'done'), (2, 'demo:bob', 0, 'done')",
        );
        let schedules = get("/channels").await;
        assert_eq!((&schedules[0]["url"], schedules[1].get("url")), (&json!("https://demo.example/c/anna"), None));
        assert_eq!(get("/history/1").await["url"], "https://demo.example/c/anna");
        assert_eq!(get("/history/2").await.get("url"), None);
        assert_eq!(call(&s, "DELETE", "/channels/demo:anna", None, None).await.status, StatusCode::ACCEPTED);
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM channel_pages"), 0);
    }

    #[tokio::test]
    #[ignore = "runs python"]
    async fn a_typed_key_and_a_link_add_the_same_channel() {
        let (server, _) = channels(json!({ "anna": { "live": false }, "Anna": { "live": false } })).await;
        let s = crate::test_state();
        demo(&s, &server);
        for (channel, mode) in [("demo:Anna", "always"), ("https://demo.example/Anna", "next")] {
            let body = json!({ "channel": channel, "quality": "best", "mode": mode });
            assert_eq!(call(&s, "POST", "/channels", Some(body), None).await.json()["login"], "demo:anna", "{channel}");
        }
        let live = call(&s, "GET", "/live?channel=demo:Anna", None, None).await.json();
        assert_eq!(live["login"], "demo:anna");
        // a name its program refuses is nobody's
        let body = json!({ "channel": "demo:a-b", "quality": "best", "mode": "always" });
        assert_eq!(call(&s, "POST", "/channels", Some(body), None).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_new_key_needs_its_program_and_one_on_the_list_does_not() {
        let s = crate::test_state();
        // its program can't start, so it answers nothing
        with_manifest(&s, "kilo3", json!({}));
        crate::seed(&s, "INSERT INTO schedules(login, kind, quality) VALUES ('kilo3:Anna', 'always', 'best')");
        let add = async |channel: &str| {
            call(&s, "POST", "/channels", Some(json!({ "channel": channel, "quality": "720p", "mode": "always" })), None).await
        };
        let refused = add("kilo3:Bob").await;
        assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_GATEWAY, "Demo didn't answer"));
        assert_eq!(add("kilo3:Anna").await.json()["login"], "kilo3:Anna");
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(login || ' ' || quality) FROM schedules"), "kilo3:Anna 720p");
        // nobody can be asked about a service that isn't installed
        assert_eq!(crate::api::channel_key(&s, "lima3:Anna").await.ok().unwrap().0, "lima3:Anna");
    }

    #[tokio::test]
    async fn a_catalog_is_added_with_the_key_named_in_its_address_and_keeps_it() {
        let [ours, theirs] = ["A", "Q"].map(|c| format!("ed25519:{}", c.repeat(43)));
        let key = std::sync::Arc::new(std::sync::Mutex::new(json!(ours)));
        let served = key.clone();
        let catalog = axum::routing::get(move || async move { json!({ "name": "Anna's", "key": *served.lock().unwrap() }).to_string() });
        let address = format!("{}/catalog.json", crate::test_serve(axum::Router::new().route("/catalog.json", catalog)).await);
        let s = crate::test_state();
        let ask = async |method: &str, path: &str, body: Value| call(&s, method, path, Some(body), None).await;
        let look = async |address: &str| {
            let found = ask("POST", "/extensions/available", json!({ "address": address })).await.json();
            ["error", "state", "key", "remembered"].map(|field| found[field].clone())
        };
        let add = async |address: &str| ask("POST", "/extensions/catalogs", json!({ "address": address })).await;
        let wrong = "The catalog doesn't have the key that is named in its address";

        // looking remembers nothing
        assert_eq!(look(&address).await, [json!(null), json!("signed"), json!(ours), json!(null)]);
        assert_eq!(s.setting("extension_keys"), None);
        assert_eq!(look(&format!("{address}#key={theirs}")).await, [json!(wrong), json!(null), json!(null), json!(null)]);
        for (has, named, why) in
            [(json!(ours), &theirs, wrong), (json!(null), &ours, wrong), (json!(ours), &"x".into(), "The key can't be read")]
        {
            *key.lock().unwrap() = has;
            let refused = add(&format!("{address}#key={named}")).await;
            assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, why));
        }
        *key.lock().unwrap() = json!(ours);
        let added = add(&format!("{address}#key={ours}")).await.json();
        assert_eq!(added["catalogs"][1], json!(address));
        // whoever named the key has seen it; one that nobody named is told of
        let told = |s: &crate::St| crate::all::<String>(s, "SELECT text FROM activity");
        assert!(told(&s).is_empty());
        let other = crate::test_state();
        assert_eq!(call(&other, "POST", "/extensions/catalogs", Some(json!({ "address": address })), None).await.status, StatusCode::OK);
        assert_eq!(told(&other), [format!("Remembered the key of {address}: {ours}")]);

        // off the list, its key isn't forgotten: naming another one in the address doesn't replace it either
        ask("DELETE", "/extensions/catalogs", json!({ "address": address })).await;
        *key.lock().unwrap() = json!(theirs);
        let changed = [json!(null), json!("changed"), json!(theirs), json!(ours)];
        assert_eq!(look(&address).await, changed);
        assert_eq!(add(&format!("{address}#key={theirs}")).await.status, StatusCode::OK);
        assert_eq!(look(&address).await, changed);
        let accept = async |key: Value| ask("PUT", "/extensions/catalogs", json!({ "address": address, "key": key })).await;
        for (key, why) in [(json!(ours), "The catalog has another key by now: compare it again"), (json!("x"), "The key can't be read")] {
            let refused = accept(key).await;
            assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, why));
        }
        assert_eq!(accept(json!(theirs)).await.json()["catalogs"][1], json!(address));
        assert_eq!(look(&address).await, [json!(null), json!("signed"), json!(theirs), json!(null)]);
    }

    #[tokio::test]
    async fn catalogs_are_added_once_they_can_be_read() {
        let catalog = axum::routing::get(|| async { r#"{"name": "Anna's", "extensions": []}"# });
        let base = crate::test_serve(axum::Router::new().route("/catalog.json", catalog)).await;
        let s = crate::test_state();
        assert_eq!(
            call(&s, "GET", "/extensions", None, None).await.json()["catalogs"],
            json!(["https://github.com/ferrichrome/tapedeck-extensions"])
        );
        let address = format!("{base}/catalog.json");
        // asked by POST: another website could make a browser send a GET, and with it any request from here
        let found = call(&s, "POST", "/extensions/available", Some(json!({ "address": address })), None).await.json();
        assert_eq!((&found["name"], &found["error"], &found["extensions"]), (&json!("Anna's"), &json!(null), &json!([])));

        let add = async |address: &str| call(&s, "POST", "/extensions/catalogs", Some(json!({ "address": address })), None).await;
        for _ in 0..2 {
            let added = add(&address).await.json();
            assert_eq!(added["catalogs"], json!(["https://github.com/ferrichrome/tapedeck-extensions", address]));
        }
        let gone = add(&format!("{base}/gone.json")).await;
        assert_eq!((gone.status, gone.body.as_str()), (StatusCode::BAD_REQUEST, "The server answered 404 Not Found"));
        assert_eq!(add("http://example.com/catalog.json").await.status, StatusCode::BAD_REQUEST);
        // the preset can go, too
        let preset = json!({ "address": "https://github.com/ferrichrome/tapedeck-extensions" });
        let left = call(&s, "DELETE", "/extensions/catalogs", Some(preset), None).await.json();
        assert_eq!(left["catalogs"], json!([address]));
        assert_eq!(call(&s, "DELETE", "/extensions/nobody", None, None).await.status, StatusCode::NOT_FOUND);
        let refused = call(&s, "POST", "/extensions", Some(json!({ "catalog": address, "id": "demo" })), None).await;
        assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, "The catalog doesn't have it any more"));
    }
}
