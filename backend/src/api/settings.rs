use super::*;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct SettingsOut {
    client_id: String,
    client_secret_set: bool,
    oauth_token_set: bool,
    poll_interval_secs: u64,
    /// How many streams record at once at most; none without a limit.
    max_recordings: Option<usize>,
    /// How fast VOD downloads may go, in megabytes a second; none without a limit.
    download_rate_mb: Option<f64>,
    /// What the UI offers in its quality picker, for Twitch and for YouTube channels.
    qualities: Vec<&'static str>,
    youtube_qualities: Vec<&'static str>,
    kick_qualities: Vec<&'static str>,
    other_qualities: Vec<&'static str>,
    /// Write `.nfo` files for Jellyfin, Plex and Kodi next to each recording.
    nfo_export: bool,
    /// The Twitch account connected with the device-code login.
    twitch_account: Option<String>,
    youtube_cookies: Option<Cookies>,
    /// Why the last poll of Twitch, YouTube or Kick failed.
    twitch_error: Option<String>,
    youtube_error: Option<String>,
    kick_error: Option<String>,
    /// Whether a Kick account's token is set, for importing its follows.
    kick_token_set: bool,
    /// Left out for viewers, who need the services' state but not the server's paths and setup.
    #[serde(flatten)]
    admin: Option<AdminSettingsOut>,
}

#[derive(Serialize)]
pub(super) struct AdminSettingsOut {
    download_path: String,
    /// The root folders besides the download path, each with how many recordings are in it.
    root_folders: Vec<RootFolder>,
    /// Where new recordings go below the download path: the file name template, each service's folder
    /// template, and the tags they take (naming.rs).
    filename_template: String,
    folder_template_twitch: String,
    folder_template_youtube: String,
    folder_template_kick: String,
    folder_template_other: String,
    /// The added services', by id.
    folder_templates: BTreeMap<&'static str, String>,
    naming_tags: [&'static str; 15],
    /// What the server's log keeps: `error`, `warn`, `info` or `debug` (with every command run).
    log_level: &'static str,
}

#[derive(Serialize)]
pub(super) struct Cookies {
    /// When the sign-in runs out; none for session cookies.
    expires: Option<i64>,
}

#[derive(Serialize)]
struct RootFolder {
    path: String,
    recordings: usize,
}

/// The roots added to the download path, with the recordings whose files are in each (a nested root's are its own).
fn root_folders(s: &St) -> Vec<RootFolder> {
    let roots = storage::roots(s);
    if roots.len() == 1 {
        return Vec::new();
    }
    let files: Vec<String> =
        s.db.lock()
            .unwrap()
            .prepare("SELECT file FROM history WHERE file IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default();
    let mut counts = vec![0; roots.len()];
    for file in files {
        if let Some(root) = storage::root_of(std::path::Path::new(&file), &roots) {
            counts[root] += 1;
        }
    }
    roots.iter().zip(counts).skip(1).map(|(root, recordings)| RootFolder { path: root.display().to_string(), recordings }).collect()
}

pub(super) async fn get_settings(State(s): State<St>, headers: axum::http::HeaderMap) -> Json<SettingsOut> {
    settings_out(&s, auth::role_of(&s, &headers) == auth::Role::Admin)
}

fn settings_out(s: &St, admin: bool) -> Json<SettingsOut> {
    let oauth_token_set = has_oauth_token(s);
    let (twitch_error, youtube_error) = {
        let errors = s.poll_errors.lock().unwrap();
        (errors.twitch.clone(), errors.youtube.clone())
    };
    Json(SettingsOut {
        client_id: s.setting("client_id").unwrap_or_default(),
        client_secret_set: s.setting("client_secret").is_some_and(|v| !v.is_empty()),
        oauth_token_set,
        poll_interval_secs: recorder::poll_interval(s),
        max_recordings: recorder::max_recordings(s),
        download_rate_mb: recorder::download_rate_mb(s),
        qualities: Platform::Twitch.qualities().into_iter().filter(|q| oauth_token_set || !needs_oauth(q)).collect(),
        youtube_qualities: Platform::YouTube.qualities(),
        kick_qualities: Platform::Kick.qualities(),
        other_qualities: Platform::Other.qualities(),
        nfo_export: s.setting("nfo_export").as_deref() == Some("true"),
        twitch_account: twitch::account(s),
        youtube_cookies: youtube::cookies_file(s)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| youtube::cookies_expire(&text).ok())
            .map(|expires| Cookies { expires }),
        twitch_error,
        youtube_error,
        kick_error: s.kick.error.lock().unwrap().clone(),
        kick_token_set: s.setting("kick_token").is_some_and(|t| !t.is_empty()),
        admin: admin.then(|| AdminSettingsOut {
            download_path: s.setting("download_path").unwrap_or_default(),
            root_folders: root_folders(s),
            filename_template: naming::file_template(s),
            folder_template_twitch: naming::folder_template(s, Platform::Twitch),
            folder_template_youtube: naming::folder_template(s, Platform::YouTube),
            folder_template_kick: naming::folder_template(s, Platform::Kick),
            folder_template_other: naming::folder_template(s, Platform::Other),
            folder_templates: services::extension::platforms(s).map(|p| (p.id(), naming::folder_template(s, p))).collect(),
            naming_tags: naming::TAGS,
            log_level: s.setting("log_level").as_deref().and_then(crate::logs::Level::parse).unwrap_or(crate::logs::Level::Info).name(),
        }),
    })
}

#[derive(Deserialize)]
pub(super) struct Templates {
    filename_template: String,
    folder_template_twitch: String,
    folder_template_youtube: String,
    #[serde(default)]
    folder_template_kick: String,
    #[serde(default)]
    folder_template_other: String,
    /// The added services', by id.
    #[serde(default)]
    folder_templates: BTreeMap<String, String>,
}

/// Example paths for templates being edited, by the services' ids; the naming rules exist only in the backend.
pub(super) async fn naming_preview(State(s): State<St>, Json(t): Json<Templates>) -> ApiResult<BTreeMap<&'static str, String>> {
    let folders = [
        (Platform::Twitch, &t.folder_template_twitch),
        (Platform::YouTube, &t.folder_template_youtube),
        (Platform::Kick, &t.folder_template_kick),
        (Platform::Other, &t.folder_template_other),
    ];
    let folders: Vec<(Platform, &String)> =
        folders.into_iter().chain(services::extension::platforms(&s).filter_map(|p| Some((p, t.folder_templates.get(p.id())?)))).collect();
    let all: Vec<&str> =
        std::iter::once(&t.filename_template).chain(folders.iter().map(|(_, folder)| *folder)).map(String::as_str).collect();
    check_templates(&all)?;
    Ok(Json(folders.iter().map(|(p, folder)| (p.id(), naming::example(*p, folder, &t.filename_template))).collect()))
}

fn check_templates(templates: &[&str]) -> Result<(), ApiError> {
    let unknown: Vec<String> = templates.iter().flat_map(|t| naming::unknown_tags(t)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let tags: Vec<String> = naming::TAGS.iter().map(|t| format!("{{{t}}}")).collect();
    Err(bad(format!("Unknown tags: {}. These exist: {}", unknown.join(", "), tags.join(" "))))
}

pub(super) async fn put_cookies(State(s): State<St>, Json(text): Json<String>) -> ApiResult<Cookies> {
    let expires = youtube::cookies_expire(&text).map_err(bad)?;
    youtube::save_cookies(&s, &text)?;
    s.changed("settings");
    Ok(Json(Cookies { expires }))
}

pub(super) async fn delete_cookies(State(s): State<St>) -> Result<StatusCode, ApiError> {
    youtube::remove_cookies(&s)?;
    s.changed("settings");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct SettingsIn {
    client_id: String,
    client_secret: String,
    /// Empty keeps the stored token; `clear_oauth_token` removes it.
    oauth_token: String,
    #[serde(default)]
    clear_oauth_token: bool,
    /// Any number, so that one below 0 gets the range's message rather than serde's; a fraction is rounded.
    poll_interval_secs: f64,
    /// Absent: unchanged (install.sh doesn't send it); null: no limit. Any number, so that a fraction or one below 0 gets
    /// the range's message rather than serde's.
    #[serde(default, deserialize_with = "present")]
    max_recordings: Option<Option<f64>>,
    /// As `max_recordings`.
    #[serde(default, deserialize_with = "present")]
    download_rate_mb: Option<Option<f64>>,
    download_path: String,
    /// More root folders, for services and channels to record into; absent: unchanged, as `nfo_export`.
    #[serde(default)]
    root_folders: Option<Vec<String>>,
    /// Absent: unchanged (install.sh and backups don't send it).
    #[serde(default)]
    nfo_export: Option<bool>,
    /// Absent: unchanged, as `nfo_export`. An empty file name template means the default one, an empty
    /// folder template no folders.
    #[serde(default)]
    filename_template: Option<String>,
    #[serde(default)]
    folder_template_twitch: Option<String>,
    #[serde(default)]
    folder_template_youtube: Option<String>,
    #[serde(default)]
    folder_template_kick: Option<String>,
    #[serde(default)]
    folder_template_other: Option<String>,
    /// The added services', by id; one that isn't there stays.
    #[serde(default)]
    folder_templates: BTreeMap<String, String>,
    /// A Kick account's session token, for importing its follows; empty keeps the stored one,
    /// `clear_kick_token` removes it.
    #[serde(default)]
    kick_token: String,
    #[serde(default)]
    clear_kick_token: bool,
    /// Absent: unchanged.
    #[serde(default)]
    log_level: Option<String>,
}

/// A field that is there, null or not: serde's default makes an absent one `None`, so null stays apart from it.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub(super) async fn put_settings(State(s): State<St>, Json(b): Json<SettingsIn>) -> ApiResult<SettingsOut> {
    let checked = check_settings(&s, b)?;
    write_settings(&s, checked).await?;
    Ok(settings_out(&s, true))
}

/// Settings that passed their checks, as the rows to write.
struct Checked {
    rows: Vec<(&'static str, String)>,
    /// The added services' folder templates.
    templates: Vec<(String, String)>,
    log_level: Option<crate::logs::Level>,
}

/// Also creates the download path and the other roots, and writes to those.
fn check_settings(s: &St, b: SettingsIn) -> Result<Checked, ApiError> {
    if !(10.0..=86400.0).contains(&b.poll_interval_secs) {
        return Err(bad("Poll interval must be between 10 seconds and 24 hours"));
    }
    if b.max_recordings.flatten().is_some_and(|n| n.fract() != 0.0 || !(1.0..=100.0).contains(&n)) {
        return Err(bad("Record at least 1 stream at once, or leave the limit empty"));
    }
    // slower, a VOD download can get no video for 5 minutes and is given up (`finalize::fetch_stream`)
    if b.download_rate_mb.flatten().is_some_and(|mb| !(0.1..=1000.0).contains(&mb)) {
        return Err(bad("The download limit is between 0.1 and 1000 MB/s, or empty"));
    }
    let path = b.download_path.trim();
    if path.is_empty() {
        return Err(bad("Download path is required"));
    }
    std::fs::create_dir_all(path).map_err(|e| bad(format!("Cannot create download path: {e}")))?;
    // the other roots: created like the download path, and written to once, since a recording that can't be written
    // is noticed late. The download path isn't probed: an install may keep it read-only with writable folders below.
    let roots = b.root_folders.map(|roots| {
        let mut kept: Vec<String> = Vec::new();
        for root in roots.iter().map(|r| r.trim()).filter(|r| !r.is_empty() && *r != path) {
            if !kept.iter().any(|k| k == root) {
                kept.push(root.to_string());
            }
        }
        kept
    });
    for root in roots.iter().flatten() {
        let probe = std::path::Path::new(root).join(".tapedeck-write-test");
        std::fs::create_dir_all(root)
            .and_then(|_| std::fs::write(&probe, ""))
            .and_then(|_| std::fs::remove_file(&probe))
            .map_err(|e| bad(format!("Cannot use the root folder {root}: {e}")))?;
    }
    let token = b.oauth_token.trim();
    // it ends up as a line of streamlink's config (recorder::twitch_config), so only what a Twitch token looks like
    let token_ok = (20..=64).contains(&token.len()) && token.chars().all(|c| c.is_ascii_alphanumeric());
    if !token.is_empty() && !token_ok {
        return Err(bad("OAuth token should be the ~30 letters/digits from the auth-token cookie"));
    }
    let templates = [
        ("filename_template", &b.filename_template),
        ("folder_template_twitch", &b.folder_template_twitch),
        ("folder_template_youtube", &b.folder_template_youtube),
        ("folder_template_kick", &b.folder_template_kick),
        ("folder_template_other", &b.folder_template_other),
    ];
    check_templates(
        &templates.iter().filter_map(|(_, t)| t.as_deref()).chain(b.folder_templates.values().map(String::as_str)).collect::<Vec<_>>(),
    )?;
    let mut added_templates = Vec::new();
    for (id, template) in &b.folder_templates {
        // one that was removed meanwhile has nowhere to keep it
        let service = services::extension::platforms(s).find(|p| p.id() == id);
        added_templates.extend(service.and_then(|p| p.setting("folder_template")).map(|key| (key, template.trim().to_string())));
    }
    let log_level = match b.log_level.as_deref() {
        Some(name) => Some(crate::logs::Level::parse(name).ok_or_else(|| bad("The log level is error, warn, info or debug"))?),
        None => None,
    };
    // the cookie's value, which browsers show with its `|` escaped; it goes into a request header
    let kick_token = b.kick_token.trim().replace("%7C", "|").replace("%7c", "|");
    if !kick_token.chars().all(|c| c.is_ascii_graphic()) || kick_token.len() > 2000 {
        return Err(bad("The Kick token is the value of the session_token cookie, without spaces"));
    }

    let mut rows = vec![
        ("client_id", b.client_id.trim().to_string()),
        ("poll_interval_secs", b.poll_interval_secs.round().to_string()),
        ("download_path", path.to_string()),
    ];
    let secret = b.client_secret.trim();
    for (key, value, changed) in [
        ("client_secret", secret, !secret.is_empty()),
        ("oauth_token", token, b.clear_oauth_token || !token.is_empty()),
        ("kick_token", &kick_token, b.clear_kick_token || !kick_token.is_empty()),
    ] {
        rows.extend(changed.then(|| (key, value.to_string())));
    }
    rows.extend(b.max_recordings.map(|limit| ("max_recordings", limit.map(|n| (n as usize).to_string()).unwrap_or_default())));
    rows.extend(b.download_rate_mb.map(|rate| ("download_rate_mb", rate.map(|mb| mb.to_string()).unwrap_or_default())));
    rows.extend(roots.map(|roots| ("root_folders", serde_json::to_string(&roots).unwrap_or_default())));
    rows.extend(b.nfo_export.map(|nfo| ("nfo_export", nfo.to_string())));
    rows.extend(log_level.map(|level| ("log_level", level.name().to_string())));
    rows.extend(templates.into_iter().filter_map(|(key, template)| Some((key, template.as_deref()?.trim().to_string()))));
    Ok(Checked { rows, templates: added_templates, log_level })
}

async fn write_settings(s: &St, Checked { rows, templates, log_level }: Checked) -> Result<(), ApiError> {
    s.set_settings(&rows)?;
    s.set_settings(&templates)?;
    if let Some(level) = log_level {
        crate::logs::set_level(level);
    }
    *s.token.lock().await = None;
    s.wake.notify_one();
    s.changed("settings");
    if !has_oauth_token(s) {
        recorder::remove_twitch_config(s)?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct ExportRequest {
    password: Option<String>,
}

/// All settings including the secrets, and the channels, encrypted if a password is given.
pub(super) async fn export_settings(State(s): State<St>, Json(b): Json<ExportRequest>) -> ApiResult<backup::File> {
    let channels = exported_channels(&s.db.lock().unwrap())?;
    let settings = backup::Settings {
        client_id: s.setting("client_id").unwrap_or_default(),
        client_secret: s.setting("client_secret").unwrap_or_default(),
        oauth_token: s.setting("oauth_token").unwrap_or_default(),
        poll_interval_secs: recorder::poll_interval(&s),
        download_path: s.setting("download_path").unwrap_or_default(),
        ai: exported_keys().filter_map(|k| Some((k.clone(), s.setting(&k)?))).chain(services::extension::exported(&s)?).collect(),
        channels,
    };
    // deriving the key from the password takes its time (`backup::ITERATIONS`): not on the runtime's threads
    let file = tokio::task::spawn_blocking(move || backup::export(settings, b.password.as_deref())).await?.map_err(bad)?;
    s.set_setting("backup_exported_at", &crate::now().to_string())?;
    Ok(Json(file))
}

/// The settings rows backups carry besides the Twitch and recording ones.
fn exported_keys() -> impl Iterator<Item = String> {
    ai::SETTING_KEYS
        .iter()
        .chain(storage::SETTING_KEYS)
        .chain(notify::SETTING_KEYS)
        .chain(&auth::OIDC_KEYS)
        .chain(&["nfo_export", "kick_token", "max_recordings", "download_rate_mb"])
        .map(|key| key.to_string())
        .chain(naming::setting_keys())
        .chain(channels::service_keys())
}

#[derive(Deserialize)]
pub(super) struct ImportRequest {
    file: backup::File,
    password: Option<String>,
}

/// Restored rules without transcode arguments that no longer pass the check, as Settings' own.
pub(super) fn restorable(key: &str, mut r: channels::Rules) -> channels::Rules {
    if let Err(e) = crate::transcode::check_args(r.transcode_args.as_deref().unwrap_or_default()) {
        warn!("Restoring settings: the transcode arguments of {key} are left out: {e}");
        r.transcode_args = None;
    }
    r
}

/// A backup's single sign-on settings: what Settings would save, except that the provider isn't asked, since a restore may
/// come before it can be reached. Off here too if it was turned off there, where the admin password remains to log in with.
fn restorable_oidc(s: &St, saved: &std::collections::BTreeMap<String, String>) -> Result<Vec<(&'static str, String)>, ApiError> {
    let get = |key: &str| saved.get(key).map_or("", |value| value.trim());
    if !get("oidc_issuer").is_empty()
        && let Some(why) = auth::oidc_refused(s, get("oidc_issuer"), get("oidc_client_id"), get("oidc_admin_group"))
    {
        return Err(bad(why));
    }
    Ok(auth::OIDC_KEYS.iter().filter_map(|key| Some((*key, saved.get(*key)?.trim().to_string()))).collect())
}

/// The settings after a restore, and what became of the file's channels.
#[derive(Serialize)]
pub(super) struct Imported {
    #[serde(flatten)]
    settings: SettingsOut,
    channels: Restored,
}

/// Restores an exported file with the same checks as saving the forms, all before anything is written;
/// rows missing from the file keep their value. Its OAuth token replaces the stored one, an empty one
/// removes it. Its channels are only added to those here.
pub(super) async fn import_settings(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<ImportRequest>,
) -> ApiResult<Imported> {
    let settings = tokio::task::spawn_blocking(move || backup::import(b.file, b.password.as_deref())).await?.map_err(bad)?;
    // the file's key took its time, and the session that asked may have ended meanwhile
    auth::still_allowed(&s, &s.db.lock().unwrap(), &headers, auth::Role::Admin)?;
    let get = |k: &str| settings.ai.get(k).cloned().or_else(|| s.setting(k)).unwrap_or_default();
    let or = |v: String, default: &str| if v.is_empty() { default.to_string() } else { v };
    let ai = AiSettingsIn {
        engine: or(get("ai_engine"), "off"),
        whisper_model: or(get("whisper_model"), "base"),
        base_url: or(get("ai_base_url"), ai::OPENROUTER),
        clear_api_key: get("ai_api_key").is_empty(),
        api_key: get("ai_api_key"),
        transcribe_model: get("ai_transcribe_model"),
        chat_model: get("ai_chat_model"),
        budget_usd: get("ai_budget_usd").parse().ok(),
        auto: get("ai_auto") == "true",
    };
    let mut storage = storage_settings(|k| settings.ai.get(k).cloned().or_else(|| s.setting(k)));
    // an older version took any: the encoder's own then, rather than no restore at all
    if let Err(e) = crate::transcode::check_args(&storage.transcode_args) {
        warn!("Restoring settings: the transcode arguments are left out: {e}");
        storage.transcode_args.clear();
    }
    let mut targets: Vec<notify::Target> =
        serde_json::from_str(&or(get("notify_targets"), "[]")).map_err(|e| bad(format!("Notifications: {e}")))?;
    // one an older version saved though no message could reach it: left out, rather than no restore at all
    targets.retain(|t| {
        let checked = check_targets(std::slice::from_ref(t));
        if let Err(e) = &checked {
            warn!("Restoring settings: a {} target for notifications is left out: {}", t.kind, e.1);
        }
        checked.is_ok()
    });
    check_ai(&ai)?;
    check_storage(&storage)?;
    let oidc = restorable_oidc(&s, &settings.ai)?;
    let mut defaults = services::extension::restored(&s, &settings.ai);
    let known: Vec<String> = channels::service_keys().into_iter().chain(defaults.iter().map(|(key, _)| key.clone())).collect();
    for key in known.into_iter().filter(|key| key.starts_with("rules_") || key.starts_with("retention_")) {
        let Some(json) = settings.ai.get(&key) else { continue };
        let checked = if key.starts_with("rules") {
            serde_json::from_str(json).map_err(|e| bad(e.to_string())).map(|r| restorable(&key, r)).and_then(|r| {
                check_rules(&r, false)?;
                Ok(serde_json::to_string(&r).unwrap())
            })
        } else {
            serde_json::from_str(json).map_err(|e| bad(e.to_string())).and_then(|p| check_policy(&p, false)).map(|_| json.clone())
        };
        let checked = checked.map_err(|e| bad(format!("{key}: {}", e.1)))?;
        defaults.retain(|(name, _)| *name != key);
        defaults.push((key, checked));
    }
    let nfo_export = settings.ai.get("nfo_export").map(|v| v == "true");
    let checked = check_settings(
        &s,
        SettingsIn {
            clear_oauth_token: settings.oauth_token.is_empty(),
            client_id: settings.client_id,
            client_secret: settings.client_secret,
            oauth_token: settings.oauth_token,
            poll_interval_secs: settings.poll_interval_secs as f64,
            max_recordings: settings.ai.get("max_recordings").map(|n| n.parse().ok()),
            download_rate_mb: settings.ai.get("download_rate_mb").map(|mb| mb.parse().ok()),
            download_path: settings.download_path,
            root_folders: settings.ai.get("root_folders").and_then(|json| serde_json::from_str(json).ok()),
            nfo_export,
            filename_template: settings.ai.get("filename_template").cloned(),
            folder_template_twitch: settings.ai.get("folder_template_twitch").cloned(),
            folder_template_youtube: settings.ai.get("folder_template_youtube").cloned(),
            folder_template_kick: settings.ai.get("folder_template_kick").cloned(),
            folder_template_other: settings.ai.get("folder_template_other").cloned(),
            folder_templates: services::extension::platforms(&s)
                .filter_map(|p| Some((p.id().to_string(), settings.ai.get(&p.setting("folder_template")?)?.clone())))
                .collect(),
            kick_token: settings.ai.get("kick_token").cloned().unwrap_or_default(),
            clear_kick_token: false,
            log_level: None,
        },
    )?;
    let (channels, left_out) = restorable_channels(settings.channels).await;
    // so did looking at the folders, one of which may be on a share that doesn't answer: asked again right before what is
    // written, which goes in without a pause
    auth::still_allowed(&s, &s.db.lock().unwrap(), &headers, auth::Role::Admin)?;
    write_ai(&s, &ai)?;
    write_storage(&s, &storage)?;
    write_targets(&s, &targets)?;
    s.set_settings(&defaults)?;
    services::extension::use_restored(&s, &settings.ai)?;
    s.changed("services");
    if !oidc.is_empty() {
        auth::save_oidc(&s, &headers, &oidc, &auth::Shares::ENDED)?;
    }
    write_settings(&s, checked).await?;
    let channels = add_restored(&s, channels, left_out)?;
    Ok(Json(Imported { settings: settings_out(&s, true).0, channels }))
}

pub(super) async fn get_notify(State(s): State<St>) -> Json<Vec<notify::Target>> {
    Json(notify::targets(s.setting("notify_targets")))
}

pub(super) async fn put_notify(State(s): State<St>, Json(targets): Json<Vec<notify::Target>>) -> ApiResult<Vec<notify::Target>> {
    check_targets(&targets)?;
    write_targets(&s, &targets)?;
    Ok(Json(targets))
}

fn check_targets(targets: &[notify::Target]) -> Result<(), ApiError> {
    for t in targets {
        notify::payload(t, "test", "", "").map_err(bad)?;
    }
    Ok(())
}

fn write_targets(s: &St, targets: &[notify::Target]) -> Result<(), ApiError> {
    s.set_setting("notify_targets", &serde_json::to_string(targets).map_err(|e| bad(e.to_string()))?)?;
    s.changed("settings");
    Ok(())
}

/// Sends a test message to one target, so its settings can be checked before saving.
pub(super) async fn test_notify(State(s): State<St>, Json(t): Json<notify::Target>) -> Result<StatusCode, ApiError> {
    notify::send(&s.http, &t, "test", "", "Test from Tapedeck: notifications work.").await.map_err(|e| {
        warn!("Notification test: {e}");
        bad(e.shown)
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// What a browser subscribes with (its `applicationServerKey`).
pub(super) async fn push_key(State(s): State<St>) -> ApiResult<Value> {
    Ok(Json(json!({ "key": push::public_key(&push::key(&s)?) })))
}

#[derive(Deserialize)]
pub(super) struct PushKeys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
pub(super) struct Subscription {
    endpoint: String,
    keys: PushKeys,
    events: Vec<String>,
}

const MAX_DEVICES: i64 = 100;

pub(super) async fn put_subscription(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Subscription>,
) -> Result<StatusCode, ApiError> {
    push::check(&b.endpoint, &b.keys.p256dh, &b.keys.auth).map_err(bad)?;
    if let Some(unknown) = b.events.iter().find(|e| !push::EVENTS.contains(&e.as_str())) {
        return Err(bad(format!("Unknown event {unknown}")));
    }
    let (viewer, role) = (auth::viewer(&s, &headers), auth::role_of(&s, &headers));
    let wanted = |e: &&str| b.events.iter().any(|w| w == e) && (role == auth::Role::Admin || *e != "problems");
    let events: Vec<&str> = push::EVENTS.into_iter().filter(wanted).collect();
    // a browser names its page's origin itself; a proxy may not say that it speaks https
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).map_or_else(|| auth::origin(&headers), String::from);
    let db = s.db.lock().unwrap();
    auth::still_allowed(&s, &db, &headers, role)?;
    let others = "SELECT COUNT(*) FROM push_subscriptions WHERE viewer = ?1 AND endpoint != ?2";
    if db.query_row(others, [&viewer, &b.endpoint], |r| r.get::<_, i64>(0))? >= MAX_DEVICES {
        return Err(bad("Too many devices get notifications already"));
    }
    // a browser keeps its subscription through another login; whoever only knows its address doesn't have its keys
    let saved = db.execute(
        "INSERT INTO push_subscriptions(endpoint, p256dh, auth, viewer, role, events, origin) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(endpoint) DO UPDATE SET p256dh = excluded.p256dh, auth = excluded.auth, viewer = excluded.viewer, role = excluded.role,
            events = excluded.events, origin = excluded.origin
         WHERE viewer = excluded.viewer OR (p256dh = excluded.p256dh AND auth = excluded.auth)",
        params![b.endpoint, b.keys.p256dh, b.keys.auth, viewer, role.name(), json!(events).to_string(), origin],
    )?;
    if saved == 0 { Err(bad(push::BAD_KEYS)) } else { Ok(StatusCode::NO_CONTENT) }
}

#[derive(Deserialize)]
pub(super) struct PushEndpoint {
    endpoint: String,
}

pub(super) async fn delete_subscription(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<PushEndpoint>,
) -> Result<StatusCode, ApiError> {
    let viewer = auth::viewer(&s, &headers);
    s.db.lock().unwrap().execute("DELETE FROM push_subscriptions WHERE endpoint = ?1 AND viewer = ?2", [b.endpoint, viewer])?;
    Ok(StatusCode::NO_CONTENT)
}

const NOT_SUBSCRIBED: &str = "This device gets no notifications";

/// Which events a device gets. A POST, so that its address, which is a secret, is in no URL.
pub(super) async fn push_state(State(s): State<St>, headers: axum::http::HeaderMap, Json(b): Json<PushEndpoint>) -> ApiResult<Value> {
    let viewer = auth::viewer(&s, &headers);
    let sql = "SELECT events FROM push_subscriptions WHERE endpoint = ?1 AND viewer = ?2";
    let events: Option<String> = s.db.lock().unwrap().query_row(sql, [b.endpoint, viewer], |r| r.get(0)).optional()?;
    let events: Value = serde_json::from_str(&events.ok_or_else(|| not_found(NOT_SUBSCRIBED))?).unwrap_or_default();
    Ok(Json(json!({ "events": events })))
}

pub(super) async fn test_push(
    State(s): State<St>,
    headers: axum::http::HeaderMap,
    Json(b): Json<PushEndpoint>,
) -> Result<StatusCode, ApiError> {
    let viewer = auth::viewer(&s, &headers);
    let device = push::device_of(&s, &b.endpoint, &viewer)?.ok_or_else(|| not_found(NOT_SUBSCRIBED))?;
    let message = json!({ "kind": "test", "name": "", "title": "", "history_id": null });
    push::send(&s, &device, &push::key(&s)?, &message).await.map_err(|e| {
        // no warning: a viewer could repeat the test until the log's older lines, such as logins, are rotated away
        debug!("Push test: {e}");
        upstream("The push service refused the message".into())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct AiSettingsOut {
    /// "off", "local" (whisper.cpp on this server) or "cloud" (an OpenAI-compatible API).
    engine: String,
    whisper_model: String,
    whisper_models: &'static [&'static str],
    /// Whether whisper-cli is installed, which transcripts on this server need.
    whisper_available: bool,
    base_url: String,
    api_key_set: bool,
    transcribe_model: String,
    /// For summaries; empty: none.
    chat_model: String,
    budget_usd: Option<f64>,
    /// Transcribe every new recording.
    auto: bool,
    spent_this_month: f64,
}

pub(super) async fn get_ai_settings(State(s): State<St>) -> ApiResult<AiSettingsOut> {
    let get = |k: &str| s.setting(k).unwrap_or_default();
    let spent = jobs::spent_this_month(&s.db.lock().unwrap())?;
    Ok(Json(AiSettingsOut {
        engine: Some(get("ai_engine")).filter(|e| !e.is_empty()).unwrap_or_else(|| "off".into()),
        whisper_model: Some(get("whisper_model")).filter(|m| !m.is_empty()).unwrap_or_else(|| "base".into()),
        whisper_models: transcribe::WHISPER_MODELS,
        whisper_available: transcribe::whisper_installed(),
        base_url: Some(get("ai_base_url")).filter(|b| !b.is_empty()).unwrap_or_else(|| ai::OPENROUTER.into()),
        api_key_set: !get("ai_api_key").is_empty(),
        transcribe_model: Some(get("ai_transcribe_model")).filter(|m| !m.is_empty()).unwrap_or_else(|| "openai/whisper-large-v3".into()),
        chat_model: get("ai_chat_model"),
        budget_usd: get("ai_budget_usd").parse().ok(),
        auto: get("ai_auto") == "true",
        spent_this_month: spent,
    }))
}

#[derive(Deserialize)]
pub(super) struct AiSettingsIn {
    engine: String,
    whisper_model: String,
    base_url: String,
    /// Empty keeps the stored key; `clear_api_key` removes it.
    api_key: String,
    #[serde(default)]
    clear_api_key: bool,
    transcribe_model: String,
    chat_model: String,
    budget_usd: Option<f64>,
    auto: bool,
}

pub(super) async fn put_ai_settings(State(s): State<St>, Json(b): Json<AiSettingsIn>) -> ApiResult<AiSettingsOut> {
    check_ai(&b)?;
    write_ai(&s, &b)?;
    get_ai_settings(State(s)).await
}

fn check_ai(b: &AiSettingsIn) -> Result<(), ApiError> {
    if !["off", "local", "cloud"].contains(&b.engine.as_str()) {
        return Err(bad("Unknown transcription engine"));
    }
    if !transcribe::WHISPER_MODELS.contains(&b.whisper_model.as_str()) {
        return Err(bad("Unknown whisper model"));
    }
    let base = b.base_url.trim();
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Err(bad("The API address must start with https:// (or http:// for a server in your network)"));
    }
    if crate::metadata_url(base) {
        return Err(bad(crate::METADATA_REFUSED));
    }
    if b.budget_usd.is_some_and(|v| !(0.0..=100_000.0).contains(&v)) {
        return Err(bad("The budget must be 0 or more"));
    }
    Ok(())
}

fn write_ai(s: &St, b: &AiSettingsIn) -> Result<(), ApiError> {
    let mut rows = vec![
        ("ai_engine", b.engine.clone()),
        ("whisper_model", b.whisper_model.clone()),
        ("ai_base_url", b.base_url.trim().to_string()),
        ("ai_transcribe_model", b.transcribe_model.trim().to_string()),
        ("ai_chat_model", b.chat_model.trim().to_string()),
        ("ai_auto", b.auto.to_string()),
        ("ai_budget_usd", b.budget_usd.map(|v| v.to_string()).unwrap_or_default()),
    ];
    let key = b.api_key.trim();
    rows.extend((b.clear_api_key || !key.is_empty()).then(|| ("ai_api_key", key.to_string())));
    s.set_settings(&rows)?;
    s.changed("settings");
    s.jobs_wake.notify_waiters(); // a raised budget or a new engine may let waiting jobs run
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct ModelsQuery {
    #[serde(default)]
    transcription: bool,
}

/// The models the configured service offers, for the pickers in Settings.
pub(super) async fn ai_models(State(s): State<St>, Query(q): Query<ModelsQuery>) -> ApiResult<Vec<String>> {
    Ok(Json(ai::models(&s, q.transcription).await.map_err(upstream)?))
}

#[derive(Serialize, Deserialize)]
pub(super) struct StorageSettings {
    /// "" (off), "av1" or "hevc".
    transcode_codec: String,
    /// One of the codec's encoders; "": the first that works.
    #[serde(default)]
    transcode_encoder: String,
    /// The picked encoder's quality arguments; "": its own.
    #[serde(default)]
    transcode_args: String,
    /// "night" (in `transcode_hours`) or "after" (right after a recording is saved and checked).
    #[serde(default)]
    transcode_when: String,
    /// Local hours transcodes start in, `from` included, `to` not; may wrap midnight.
    #[serde(default = "night")]
    transcode_hours: (u32, u32),
    /// Also re-encodes videos already in `transcode_codec`, e.g. a stream's own HEVC.
    #[serde(default)]
    transcode_same: bool,
    /// Transcodes every recording without being asked; channel and service rules can say otherwise.
    #[serde(default = "yes")]
    transcode_auto: bool,
    archive_path: String,
    /// 0: never.
    archive_after_days: i64,
    /// Where preview sheets go; "": next to each video.
    #[serde(default)]
    previews_path: String,
    /// Larger thumbnails and preview frames, for a TV (`library::previews_hq`).
    #[serde(default)]
    previews_hq: bool,
    /// Keeps the saved chats in an index, to search what was written.
    #[serde(default = "yes")]
    chat_search: bool,
}

fn yes() -> bool {
    true
}

fn night() -> (u32, u32) {
    transcode::NIGHT
}

#[derive(Serialize)]
pub(super) struct StorageSettingsOut {
    #[serde(flatten)]
    settings: StorageSettings,
    /// The encoders this server's ffmpeg has for each codec, in the order they're tried.
    encoders: std::collections::BTreeMap<&'static str, Vec<&'static str>>,
    /// Each encoder's own quality arguments.
    encoder_args: std::collections::BTreeMap<&'static str, &'static str>,
    /// How far the chat index is; `None` when it couldn't be read.
    chat_index: Option<crate::chat_index::Status>,
    sound_gaps: SoundGaps,
}

/// The saved recordings with a gap in their sound at every segment (`history.sound_gaps`): how many, their size, and
/// how many of them wait for or get their sound repaired.
#[derive(Serialize)]
pub(super) struct SoundGaps {
    recordings: i64,
    bytes: i64,
    queued: i64,
}

fn sound_gaps(db: &rusqlite::Connection) -> rusqlite::Result<SoundGaps> {
    db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(bytes), 0), COALESCE(SUM(EXISTS(SELECT 1 FROM jobs j WHERE j.history_id = h.id
            AND j.kind = 'fix_sound' AND j.state IN ('queued', 'running'))), 0)
         FROM history h WHERE sound_gaps > 0 AND status = 'done' AND deleted_at IS NULL",
        [],
        |r| Ok(SoundGaps { recordings: r.get(0)?, bytes: r.get(1)?, queued: r.get(2)? }),
    )
}

/// Queues a sound repair for every saved recording with gaps in its sound that has none waiting, one at a time in the
/// files queue.
pub(super) async fn fix_sound(State(s): State<St>) -> ApiResult<Value> {
    let ids: Vec<i64> = {
        let db = s.db.lock().unwrap();
        let mut query = db.prepare(
            "SELECT id FROM history h WHERE sound_gaps > 0 AND status = 'done' AND deleted_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM jobs j WHERE j.history_id = h.id AND j.kind = 'fix_sound' AND j.state IN ('queued', 'running'))
             ORDER BY id",
        )?;
        query.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    crate::jobs::enqueue_all(&s, "fix_sound", &ids)?;
    Ok(Json(json!({ "queued": ids.len() })))
}

/// The storage settings as `value` has them (an import reads its file first), with their defaults.
fn storage_settings(value: impl Fn(&str) -> Option<String>) -> StorageSettings {
    let get = |k: &str| value(k).unwrap_or_default();
    StorageSettings {
        transcode_codec: get("transcode_codec"),
        transcode_encoder: get("transcode_encoder"),
        transcode_args: get("transcode_args"),
        transcode_when: value("transcode_when").filter(|w| !w.is_empty()).unwrap_or_else(|| "night".into()),
        transcode_hours: serde_json::from_str(&get("transcode_hours")).unwrap_or(transcode::NIGHT),
        transcode_same: get("transcode_same") == "true",
        transcode_auto: get("transcode_auto") != "false",
        archive_path: get("archive_path"),
        archive_after_days: get("archive_after_days").parse().unwrap_or(0),
        previews_path: get("previews_path"),
        previews_hq: get("previews_hq") == "true",
        chat_search: get("chat_search") != "false",
    }
}

pub(super) async fn get_storage_settings(State(s): State<St>) -> ApiResult<StorageSettingsOut> {
    let listing = transcode::encoder_listing().await.unwrap_or_default();
    let encoders: std::collections::BTreeMap<_, _> = ["av1", "hevc"].into_iter().map(|c| (c, transcode::encoders(&listing, c))).collect();
    let sound_gaps = sound_gaps(&s.db.lock().unwrap())?;
    Ok(Json(StorageSettingsOut {
        settings: storage_settings(|k| s.setting(k)),
        encoder_args: encoders.values().flatten().map(|e| (*e, transcode::quality_args(e))).collect(),
        encoders,
        chat_index: crate::chat_index::status(&s).ok(),
        sound_gaps,
    }))
}

pub(super) async fn put_storage_settings(
    State(s): State<St>,
    Json(b): Json<StorageSettings>,
) -> Result<Json<StorageSettingsOut>, ApiError> {
    check_storage(&b)?;
    write_storage(&s, &b)?;
    get_storage_settings(State(s)).await
}

/// Also creates the archive and previews folders.
fn check_storage(b: &StorageSettings) -> Result<(), ApiError> {
    if !["", "av1", "hevc"].contains(&b.transcode_codec.as_str()) {
        return Err(bad("Transcode to av1, hevc or nothing"));
    }
    if !["", "night", "after"].contains(&b.transcode_when.as_str()) {
        return Err(bad("Transcode at night or right after recording"));
    }
    if !channels::valid_hours(b.transcode_hours) {
        return Err(bad("Transcode hours run from 0 to 24 and need a window"));
    }
    crate::transcode::check_args(&b.transcode_args).map_err(bad)?;
    let previews = b.previews_path.trim();
    if !previews.is_empty() {
        std::fs::create_dir_all(previews).map_err(|e| bad(format!("Cannot create the previews folder: {e}")))?;
    }
    let archive = b.archive_path.trim();
    if !archive.is_empty() {
        if b.archive_after_days < 1 {
            return Err(bad("Move recordings to the archive after at least one day"));
        }
        std::fs::create_dir_all(archive).map_err(|e| bad(format!("Cannot create the archive folder: {e}")))?;
    }
    Ok(())
}

fn write_storage(s: &St, b: &StorageSettings) -> Result<(), ApiError> {
    let moved = s.setting("previews_path").unwrap_or_default() != b.previews_path.trim();
    let (large, searched) = (library::previews_hq(s), crate::chat_index::enabled(s));
    s.set_settings(&[
        ("previews_path", b.previews_path.trim().to_string()),
        ("previews_hq", b.previews_hq.to_string()),
        ("transcode_encoder", b.transcode_encoder.clone()),
        ("transcode_args", b.transcode_args.trim().to_string()),
        ("transcode_when", if b.transcode_when.is_empty() { "night".into() } else { b.transcode_when.clone() }),
        ("transcode_hours", serde_json::to_string(&b.transcode_hours).map_err(|e| bad(e.to_string()))?),
        ("transcode_same", b.transcode_same.to_string()),
        ("transcode_auto", b.transcode_auto.to_string()),
        ("transcode_codec", b.transcode_codec.clone()),
        ("archive_path", b.archive_path.trim().to_string()),
        ("archive_after_days", b.archive_after_days.max(0).to_string()),
        ("chat_search", b.chat_search.to_string()),
    ])?;
    if moved {
        // previews are made again where they now go, each the next time its recording is opened
        let db = s.db.lock().unwrap();
        db.execute("UPDATE history SET previews = 0", [])?;
        // a new folder gets a fresh try, also where making previews failed before
        db.execute("DELETE FROM jobs WHERE kind = 'previews' AND state = 'failed'", [])?;
    }
    if large != b.previews_hq {
        // every recording's previews in the size that is set now: off the request, as a big library has thousands
        let s = s.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = library::remake_previews(&s) {
                warn!("previews: not all are made again in their new size: {e}");
            }
        });
    }
    if searched != b.chat_search {
        // off: the index goes, and with it the space it took; on: the saved chats are read in
        let s = s.clone();
        let on = b.chat_search;
        tokio::task::spawn_blocking(move || if on { crate::chat_index::sweep(&s) } else { crate::chat_index::clear(&s) });
    }
    s.changed("settings");
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct RelayoutQuery {
    channel: Option<String>,
}

/// What moving the recordings (all, or one channel's) to the current folders would do; nothing is touched.
pub(super) async fn relayout_preview(State(s): State<St>, Query(q): Query<RelayoutQuery>) -> ApiResult<relayout::Preview> {
    let preview = tokio::task::spawn_blocking(move || relayout::preview(&s, q.channel.as_deref())).await??;
    Ok(Json(preview.0))
}

/// Queues the moves the preview shows, one job per recording, with the settings as they are when each job runs.
pub(super) async fn relayout_start(State(s): State<St>, Query(q): Query<RelayoutQuery>) -> ApiResult<Value> {
    let queued = tokio::task::spawn_blocking(move || relayout::start(&s, q.channel.as_deref())).await??;
    Ok(Json(json!({ "queued": queued })))
}

#[cfg(test)]
mod tests {
    use crate::api::tests::*;
    use crate::{one, saved, seed, test_dir, test_path};
    use axum::{
        Json, Router,
        extract::Query,
        http::{StatusCode, header},
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::{collections::HashMap, path::PathBuf};

    #[tokio::test]
    async fn a_backup_brings_single_sign_on_along() {
        let s = crate::test_state();
        assert_eq!(save_settings(&s, json!({})).await.status, StatusCode::OK);
        for (key, value) in [("oidc_issuer", "https://id.example"), ("oidc_client_id", "tapedeck"), ("oidc_admin_group", "admins")] {
            s.set_setting(key, value).unwrap();
        }
        let file = call(&s, "POST", "/settings/export", Some(json!({})), None).await.json();
        // its users would be admins of an install whose own admin has no password yet
        let fresh = crate::test_state();
        let refused = call(&fresh, "POST", "/settings/import", Some(json!({ "file": file })), None).await;
        assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_REQUEST, "Set an admin password first"));
        assert_eq!(fresh.setting("oidc_issuer"), None);
        let admin = call(&fresh, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
        seed(&fresh, "INSERT INTO sessions(token_hash, role, user, expires_at) VALUES ('old', 'admin', 'sso:u-1', 9e9);");
        assert_eq!(call(&fresh, "POST", "/settings/import", Some(json!({ "file": file })), Some(&admin)).await.status, StatusCode::OK);
        // whom another provider let in before is signed out
        assert_eq!(one::<i64>(&fresh, "SELECT COUNT(*) FROM sessions WHERE user IS NOT NULL"), 0);
        let restored = |key: &str| fresh.setting(key).unwrap_or_default();
        assert_eq!((restored("oidc_issuer").as_str(), restored("oidc_admin_group").as_str()), ("https://id.example", "admins"));
    }

    #[tokio::test]
    async fn a_backup_says_whether_single_sign_on_is_off() {
        let with = async |rows: &[(&str, &str)]| {
            let s = crate::test_state();
            assert_eq!(save_settings(&s, json!({})).await.status, StatusCode::OK);
            for (key, value) in rows {
                s.set_setting(key, value).unwrap();
            }
            s
        };
        let on = [("oidc_issuer", "https://id.example"), ("oidc_client_id", "tapedeck"), ("oidc_admin_group", "admins")];
        // turned off there, and one from an install that never had it, which says nothing about it
        for (rows, issuer, sessions) in
            [(&[("oidc_issuer", ""), ("oidc_client_id", "tapedeck")][..], "", 0), (&[], "https://id.example", 1)]
        {
            let file = call(&with(rows).await, "POST", "/settings/export", Some(json!({})), None).await.json();
            let s = with(&on).await;
            let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
            seed(&s, "INSERT INTO sessions(token_hash, role, user, expires_at) VALUES ('sso', 'admin', 'sso:u-1', 9e9);");
            assert_eq!(call(&s, "POST", "/settings/import", Some(json!({ "file": file })), Some(&admin)).await.status, StatusCode::OK);
            assert_eq!(s.setting("oidc_issuer").as_deref(), Some(issuer));
            assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM sessions WHERE user IS NOT NULL"), sessions);
        }
    }

    // looking at the folders of a share that doesn't answer takes its time
    #[tokio::test]
    async fn a_restore_whose_session_ends_while_it_is_checked_changes_nothing() {
        let s = crate::test_state();
        assert_eq!(save_settings(&s, json!({})).await.status, StatusCode::OK);
        s.set_setting("ai_base_url", "https://old.example").unwrap();
        let file = call(&s, "POST", "/settings/export", Some(json!({})), None).await.json();
        let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
        s.set_setting("ai_base_url", "https://ai.example").unwrap();
        // a device's session notes each use: twice by the guard, then by the restore itself, after which it ends
        seed(
            &s,
            "UPDATE sessions SET device = 'TV', last_used = 0;
             CREATE TABLE uses(n);
             CREATE TRIGGER ends AFTER UPDATE ON sessions BEGIN
               INSERT INTO uses VALUES (1);
               UPDATE sessions SET last_used = 0;
               DELETE FROM sessions WHERE (SELECT COUNT(*) FROM uses) = 3; END",
        );
        let restored = call(&s, "POST", "/settings/import", Some(json!({ "file": file })), Some(&admin)).await;
        assert_eq!((restored.status, one::<i64>(&s, "SELECT COUNT(*) FROM uses")), (StatusCode::UNAUTHORIZED, 3));
        assert_eq!(s.setting("ai_base_url").as_deref(), Some("https://ai.example"));
    }

    #[test]
    fn a_backup_whose_key_took_longer_than_the_session_changes_nothing() {
        // keys are made one after another here, so the restore's waits for one that is made until the session has ended
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        runtime.block_on(async {
            let s = crate::test_state();
            assert_eq!(save_settings(&s, json!({})).await.status, StatusCode::OK);
            s.set_setting("ai_base_url", "https://old.example").unwrap();
            let file = call(&s, "POST", "/settings/export", Some(json!({ "password": "secret" })), None).await.json();
            let admin = call(&s, "PUT", "/security/passwords", Some(json!({ "admin": "correct horse" })), None).await.cookie.unwrap();
            s.set_setting("ai_base_url", "https://ai.example").unwrap();
            let (ended, until_ended) = std::sync::mpsc::channel();
            tokio::task::spawn_blocking(move || until_ended.recv());
            let restore = call(&s, "POST", "/settings/import", Some(json!({ "file": file, "password": "secret" })), Some(&admin));
            let end = async {
                seed(&s, "DELETE FROM sessions");
                ended.send(()).unwrap();
            };
            let (restored, _) = tokio::join!(restore, end);
            assert_eq!((restored.status, s.setting("ai_base_url").as_deref()), (StatusCode::UNAUTHORIZED, Some("https://ai.example")));
        });
    }

    #[tokio::test]
    async fn saves_and_validates_settings() {
        let s = crate::test_state();
        let save = async |interval: f64| save_settings(&s, json!({ "poll_interval_secs": interval })).await;
        for refused in [5.0, 9.6, -1.0, 90_000.0] {
            let rejected = save(refused).await;
            assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
            assert_eq!(rejected.body, "Poll interval must be between 10 seconds and 24 hours");
        }
        // 4.1 minutes, as the browser multiplies them
        assert_eq!(save(245.99999999999997).await.json()["poll_interval_secs"], 246);
        assert_eq!(save(120.0).await.status, StatusCode::OK);
        let saved = call(&s, "GET", "/settings", None, None).await.json();
        assert_eq!((&saved["poll_interval_secs"], &saved["download_path"]), (&json!(120), &json!(crate::test_path("downloads"))));
    }

    #[tokio::test]
    async fn a_form_is_saved_whole_or_not_at_all() {
        let s = crate::test_state();
        let before = crate::one::<String>(&s, "SELECT group_concat(key || '=' || value) FROM settings");
        // the disk fills up while the settings are written
        let full = "CREATE TRIGGER full BEFORE INSERT ON settings WHEN NEW.key IN ('download_path', 'archive_path', 'ai_auto')
                    BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END";
        seed(&s, full);
        let downloads = crate::test_path("saved-whole").display().to_string();
        let settings =
            json!({ "client_id": "new", "client_secret": "new", "oauth_token": "", "poll_interval_secs": 120, "download_path": downloads });
        let storage = json!({ "transcode_codec": "hevc", "archive_path": "", "archive_after_days": 0 });
        let ai = json!({ "engine": "local", "whisper_model": "base", "base_url": "https://ai.example", "api_key": "", "transcribe_model": "",
            "chat_model": "", "budget_usd": null, "auto": true });
        for (path, form) in [("/settings", settings), ("/storage/settings", storage), ("/ai/settings", ai)] {
            assert_eq!(call(&s, "PUT", path, Some(form), None).await.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
            assert_eq!(crate::one::<String>(&s, "SELECT group_concat(key || '=' || value) FROM settings"), before, "{path}");
        }
    }

    #[tokio::test]
    async fn saves_and_validates_the_limits() {
        let s = crate::test_state();
        let limits = || (crate::recorder::max_recordings(&s), crate::recorder::download_rate(&s));
        assert_eq!(limits(), (None, None));
        for (key, refused, why, accepted) in [
            ("max_recordings", [0.0, 101.0, 1.5, -3.0], "Record at least 1 stream at once, or leave the limit empty", vec![3.0]),
            ("download_rate_mb", [0.0, 0.09, -1.0, 1001.0], "The download limit is between 0.1 and 1000 MB/s, or empty", vec![0.1, 1.5]),
        ] {
            assert_eq!(call(&s, "GET", "/settings", None, None).await.json()[key], Value::Null);
            for limit in refused {
                assert_eq!(save_settings(&s, json!({ key: limit })).await.body, why, "{limit}");
            }
            for limit in accepted {
                assert_eq!(save_settings(&s, json!({ key: limit })).await.json()[key].as_f64(), Some(limit));
                // a form without it (install.sh) leaves it as it is
                assert_eq!(save_settings(&s, json!({})).await.json()[key].as_f64(), Some(limit));
            }
        }
        assert_eq!(limits(), (Some(3), Some(1_500_000)));
        // null takes them off
        let off = save_settings(&s, json!({ "max_recordings": null, "download_rate_mb": null })).await.json();
        assert_eq!((&off["max_recordings"], &off["download_rate_mb"], limits()), (&Value::Null, &Value::Null, (None, None)));
    }

    // the receiver's keys in RFC 8291's example
    const P256DH: &str = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";

    fn device(endpoint: &str, events: Value) -> Value {
        json!({ "endpoint": endpoint, "keys": { "p256dh": P256DH, "auth": AUTH }, "events": events })
    }

    #[tokio::test]
    async fn checks_a_subscription() {
        let s = crate::test_state();
        let refused = async |body: Value| {
            let answer = call(&s, "PUT", "/push/subscription", Some(body), None).await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST);
            answer.body
        };
        for endpoint in ["http://web.push.apple.com/a", "https://push.example.net/a", "https://169.254.169.254/latest", "https://nas.lan/a"]
        {
            assert_eq!(refused(device(endpoint, json!(["live"]))).await, "This browser's push service isn't supported", "{endpoint}");
        }
        for (p256dh, auth) in [(&P256DH[..86], AUTH), (P256DH, &AUTH[..20]), ("not base64!", AUTH), (P256DH, "")] {
            let body = json!({ "endpoint": "https://web.push.apple.com/a", "keys": { "p256dh": p256dh, "auth": auth }, "events": [] });
            assert_eq!(refused(body).await, "The push subscription's keys are not valid");
        }
        assert_eq!(refused(device("https://web.push.apple.com/a", json!(["live", "all"]))).await, "Unknown event all");
        assert_eq!(crate::one::<i64>(&s, "SELECT COUNT(*) FROM push_subscriptions"), 0);
        // one viewer's devices can't grow without end
        crate::seed(
            &s,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
             INSERT INTO push_subscriptions SELECT 'https://web.push.apple.com/' || i, '', '', 'admin', 'admin', '[]', '' FROM n",
        );
        assert_eq!(refused(device("https://web.push.apple.com/a", json!([]))).await, "Too many devices get notifications already");
        let known = call(&s, "PUT", "/push/subscription", Some(device("https://web.push.apple.com/7", json!([]))), None).await;
        assert_eq!(known.status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn keeps_a_subscription_to_its_viewer() {
        let (s, admin, viewer) = protected().await;
        let endpoint = "https://web.push.apple.com/a";
        let at = json!({ "endpoint": endpoint });
        let put = async |body: Value, cookie: &str| call(&s, "PUT", "/push/subscription", Some(body), Some(cookie)).await.status;
        let state = async |cookie: &str| call(&s, "POST", "/push/state", Some(at.clone()), Some(cookie)).await;
        assert_eq!(put(device(endpoint, json!(["problems", "live", "live"])), &admin).await, StatusCode::NO_CONTENT);
        assert_eq!(state(&admin).await.json(), json!({ "events": ["live", "problems"] }));
        // someone else's is like none
        assert_eq!(state(&viewer).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "POST", "/push/test", Some(at.clone()), Some(&viewer)).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "DELETE", "/push/subscription", Some(at.clone()), Some(&viewer)).await.status, StatusCode::NO_CONTENT);
        let mut guessed = device(endpoint, json!(["saved"]));
        guessed["keys"]["auth"] = json!("AAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(put(guessed, &viewer).await, StatusCode::BAD_REQUEST);
        assert_eq!(state(&admin).await.json(), json!({ "events": ["live", "problems"] }));
        // the same browser after another login: it has the keys, and a viewer still gets no problems
        assert_eq!(put(device(endpoint, json!(["saved", "problems"])), &viewer).await, StatusCode::NO_CONTENT);
        assert_eq!(state(&viewer).await.json(), json!({ "events": ["saved"] }));
        assert_eq!(crate::one::<String>(&s, "SELECT viewer || ' ' || role FROM push_subscriptions"), "viewer viewer");
        assert_eq!(state(&admin).await.status, StatusCode::NOT_FOUND);
        assert_eq!(call(&s, "DELETE", "/push/subscription", Some(at.clone()), Some(&viewer)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(state(&viewer).await.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn tests_a_push() {
        let s = crate::test_state();
        let app = axum::Router::new()
            .route("/ok", axum::routing::post(|| async { StatusCode::CREATED }))
            .route("/full", axum::routing::post(|| async { (StatusCode::TOO_MANY_REQUESTS, "internal details") }));
        let base = crate::test_serve(app).await;
        let test = async |path: &str| {
            let sql = "INSERT INTO push_subscriptions VALUES (?1, ?2, ?3, 'admin', 'admin', '[]', 'https://td.example')";
            crate::exec(&s, sql, [&format!("{base}{path}"), P256DH, AUTH]);
            call(&s, "POST", "/push/test", Some(json!({ "endpoint": format!("{base}{path}") })), None).await
        };
        assert_eq!(test("/ok").await.status, StatusCode::NO_CONTENT);
        let refused = test("/full").await;
        assert_eq!((refused.status, refused.body.as_str()), (StatusCode::BAD_GATEWAY, "The push service refused the message"));
    }

    #[tokio::test]
    async fn signing_out_everywhere_ends_push() {
        let (s, admin, viewer) = protected().await;
        let body = device("https://web.push.apple.com/a", json!(["live"]));
        let count = || one::<i64>(&s, "SELECT COUNT(*) FROM push_subscriptions");
        assert_eq!(call(&s, "PUT", "/push/subscription", Some(body), Some(&viewer)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(count(), 1);
        assert_eq!(call(&s, "DELETE", "/security/sessions", None, Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(count(), 0);
    }

    #[tokio::test]
    async fn logging_out_ends_this_browsers_push() {
        let (s, admin, viewer) = protected().await;
        let (mine, other) = ("https://web.push.apple.com/a", "https://web.push.apple.com/b");
        for (endpoint, cookie) in [(mine, &viewer), (other, &admin)] {
            let body = device(endpoint, json!(["live"]));
            assert_eq!(call(&s, "PUT", "/push/subscription", Some(body), Some(cookie)).await.status, StatusCode::NO_CONTENT);
        }
        let out = async |endpoint: &str, cookie: Option<&str>| {
            let answer = call(&s, "POST", "/auth/logout", Some(json!({ "endpoint": endpoint })), cookie).await;
            (answer.status, crate::all::<String>(&s, "SELECT endpoint FROM push_subscriptions ORDER BY endpoint"))
        };
        // it is open without a login: knowing an address ends nobody's
        assert_eq!(out(mine, None).await, (StatusCode::NO_CONTENT, vec![mine.into(), other.into()]));
        // the browser stays logged out where the server can't write, and says that something is left
        seed(&s, "CREATE TRIGGER full BEFORE DELETE ON push_subscriptions BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END");
        let failed = call(&s, "POST", "/auth/logout", Some(json!({ "endpoint": mine })), Some(&viewer)).await;
        assert_eq!((failed.status, failed.cookie.as_deref()), (StatusCode::INTERNAL_SERVER_ERROR, Some("session=")));
        seed(&s, "DROP TRIGGER full");
        let again = call(&s, "POST", "/auth/login", Some(json!({ "password": "viewer password" })), None).await.cookie.unwrap();
        assert_eq!(out(mine, Some(&again)).await, (StatusCode::NO_CONTENT, vec![other.into()]));
        assert_eq!(call(&s, "GET", "/settings", None, Some(&again)).await.status, StatusCode::UNAUTHORIZED);
        // without a subscription there is no body
        assert_eq!(call(&s, "POST", "/auth/logout", None, Some(&admin)).await.status, StatusCode::NO_CONTENT);
        assert_eq!(call(&s, "GET", "/settings", None, Some(&admin)).await.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_device_subscribed_while_a_password_changes_gets_nothing() {
        for (password, setting) in [("admin", "admin_password"), ("viewer", "viewer_password")] {
            let (s, admin, _) = protected().await;
            // as a request would that comes while the new password is hashed
            seed(
                &s,
                &format!(
                    "CREATE TRIGGER meanwhile AFTER UPDATE ON settings WHEN NEW.key = '{setting}' BEGIN
                       INSERT INTO push_subscriptions VALUES ('https://web.push.apple.com/a', '', '', 'viewer', 'viewer', '[]', ''); END"
                ),
            );
            let changed = call(&s, "PUT", "/security/passwords", Some(json!({ password: "another password" })), Some(&admin)).await;
            assert_eq!(
                (changed.status, one::<i64>(&s, "SELECT COUNT(*) FROM push_subscriptions")),
                (StatusCode::NO_CONTENT, 0),
                "{password}"
            );
        }
    }

    #[tokio::test]
    async fn keeps_where_a_browser_reaches_the_server() {
        let s = crate::test_state();
        let origin = async |headers: &[(&str, &str)]| {
            let mut req = axum::http::Request::builder().method("PUT").uri("/api/push/subscription");
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            let subscribed = send(&s, req, Some(device("https://web.push.apple.com/a", json!([])))).await;
            assert_eq!(subscribed.status, StatusCode::NO_CONTENT);
            one::<String>(&s, "SELECT origin FROM push_subscriptions")
        };
        // the page's origin, also behind a proxy that doesn't say it speaks https
        let browser = [("host", "td.lan"), ("origin", "https://td.lan"), ("sec-fetch-site", "same-origin")];
        assert_eq!(origin(&browser).await, "https://td.lan");
        let proxied = [("host", "td.lan"), ("x-forwarded-proto", "https"), ("x-forwarded-host", "td.example")];
        assert_eq!(origin(&proxied).await, "https://td.example");
        assert_eq!(origin(&[("host", "td.lan:8080")]).await, "http://td.lan:8080");
    }

    #[tokio::test]
    async fn the_push_key_stays_on_the_server() {
        let s = crate::test_state();
        let shown = call(&s, "GET", "/push/key", None, None).await.json();
        assert_eq!(shown, call(&s, "GET", "/push/key", None, None).await.json()); // made once
        let key = s.setting("push_key").unwrap();
        assert_eq!(shown, json!({ "key": crate::push::public_key(&key) }));
        let file = call(&s, "POST", "/settings/export", Some(json!({})), None).await.body;
        let settings = call(&s, "GET", "/settings", None, None).await.body;
        for text in [file, settings] {
            assert!(!text.contains("push_key") && !text.contains(&key), "{text}");
        }
    }

    #[tokio::test]
    async fn saves_and_validates_root_folders() {
        let s = crate::test_state();
        let (main, twitch, kick) = (test_path("downloads"), test_path("twitch"), test_path("kick"));
        // created like the download path; empty rows, the download path again and repeats are left out
        let answer = save_settings(&s, json!({ "root_folders": [twitch, " ", main, twitch, kick] })).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let roots = |answer: Answer| -> Vec<PathBuf> {
            answer.json()["root_folders"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().into()).collect()
        };
        assert_eq!(roots(answer), [twitch.clone(), kick.clone()]);
        assert!(twitch.is_dir() && kick.is_dir());
        // each says how many recordings it holds, so taking one off the list can warn
        for (id, file) in [(1, twitch.join("a.mp4")), (2, twitch.join("a.mp4")), (3, main.join("b.mp4"))] {
            saved(&s, id, "a", 0, &file);
        }
        let counted = &call(&s, "GET", "/settings", None, None).await.json()["root_folders"];
        assert_eq!((&counted[0]["recordings"], &counted[1]["recordings"]), (&json!(2), &json!(0)));
        // a form that doesn't know about them (an older client, install.sh) leaves them as they are
        assert_eq!(roots(save_settings(&s, json!({})).await), [twitch.clone(), kick.clone()]);
        // one that can't be made or written to is refused, and nothing is saved
        let blocked = main.join("file");
        std::fs::write(&blocked, "").unwrap();
        let refused = save_settings(&s, json!({ "root_folders": [blocked.join("below")] })).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert!(refused.body.starts_with("Cannot use the root folder"), "{}", refused.body);
        assert_eq!(roots(call(&s, "GET", "/settings", None, None).await), [twitch, kick]);
        assert!(roots(save_settings(&s, json!({ "root_folders": [] })).await).is_empty());
    }

    #[tokio::test]
    async fn keeps_a_log_level_and_shows_the_log() {
        let s = crate::test_state();
        let save = async |level: &str| save_settings(&s, json!({ "log_level": level })).await;
        assert_eq!(call(&s, "GET", "/settings", None, None).await.json()["log_level"], json!("info"));
        assert_eq!(save("verbose").await.body, "The log level is error, warn, info or debug");
        // the level is the whole process's: another one would change what other tests log
        assert_eq!(save("info").await.json()["log_level"], json!("info"));
        assert_eq!(one::<String>(&s, "SELECT value FROM settings WHERE key = 'log_level'"), "info");

        let before = crate::logs::since(0).1;
        warn!("for the log test");
        let log = call(&s, "GET", &format!("/logs?after={before}"), None, None).await.json();
        let ours = log["lines"].as_array().unwrap().iter().find(|l| l["text"] == "for the log test").unwrap();
        assert_eq!(ours["level"], json!("warn"));
        assert!(log["newest"].as_u64().unwrap() >= ours["seq"].as_u64().unwrap());
        let download = call(&s, "GET", "/logs/download", None, None).await;
        assert_eq!(download.header(header::CONTENT_DISPOSITION), "attachment; filename=\"tapedeck.log\"");
    }

    #[tokio::test]
    async fn names_recordings_by_templates() {
        let s = crate::test_state();
        let defaults = call(&s, "GET", "/settings", None, None).await.json();
        assert_eq!(
            (&defaults["filename_template"], &defaults["folder_template_twitch"], &defaults["naming_tags"][0]),
            (&json!("{channel}_{date}_{time}"), &json!("{service}/{channel}"), &json!("channel"))
        );
        let save = async |file: &str| save_settings(&s, json!({ "filename_template": file, "folder_template_youtube": "" })).await;
        assert!(save("{date} {titel}").await.body.starts_with("Unknown tags: {titel}. These exist: {channel}"));
        let saved = save(" {date} {title} ").await.json();
        assert_eq!(
            (&saved["filename_template"], &saved["folder_template_twitch"], &saved["folder_template_youtube"]),
            (&json!("{date} {title}"), &json!("{service}/{channel}"), &json!(""))
        );
        // a form without them (install.sh) leaves them as they are
        assert_eq!(save_settings(&s, json!({})).await.json()["filename_template"], json!("{date} {title}"));

        let preview = async |file: &str| {
            let templates =
                json!({ "filename_template": file, "folder_template_twitch": "{service}/{year}", "folder_template_youtube": "" });
            call(&s, "POST", "/naming/preview", Some(templates), None).await
        };
        let named = preview("{channel} {title}").await.json();
        let year = crate::local(crate::now()).strftime("%Y").to_string();
        assert_eq!(named["twitch"], json!(format!("Twitch/{year}/VexaPlays Boss rush, no hits.mp4")));
        assert_eq!(named["youtube"], json!("@LofiGirl lofi hip hop radio.mp4"));
        assert!(preview("").await.json()["youtube"].as_str().unwrap().starts_with("@LofiGirl_"));
        assert_eq!(preview("{nope}").await.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn keeps_youtube_cookies_write_only() {
        let s = crate::test_state();
        let file = |name: &str, expires: i64| {
            format!("# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t{expires}\t{name}\tnot-a-real-session\n")
        };
        assert_eq!(call(&s, "PUT", "/youtube/cookies", Some(json!(file("PREF", 1900000000))), None).await.status, StatusCode::BAD_REQUEST);
        // the second file replaces the first
        for expires in [1800000000, 1900000000] {
            assert_eq!(call(&s, "PUT", "/youtube/cookies", Some(json!(file("SAPISID", expires))), None).await.status, StatusCode::OK);
        }
        let settings = call(&s, "GET", "/settings", None, None).await;
        assert_eq!(settings.json()["youtube_cookies"]["expires"].as_i64(), Some(1900000000));
        assert!(!settings.body.contains("not-a-real-session"));
        // the second time there is nothing left to remove
        for _ in 0..2 {
            assert_eq!(call(&s, "DELETE", "/youtube/cookies", None, None).await.status, StatusCode::NO_CONTENT);
            assert!(call(&s, "GET", "/settings", None, None).await.json()["youtube_cookies"].is_null());
        }
    }

    #[tokio::test]
    async fn exports_and_imports_all_settings() {
        let s = crate::test_state();
        assert_eq!(save_settings(&s, json!({ "download_path": " " })).await.body, "Download path is required");
        let mut form = json!({ "client_id": " cid ", "client_secret": "secret", "oauth_token": "not a token", "nfo_export": true,
            "max_recordings": 3, "download_rate_mb": 1.5 });
        assert!(save_settings(&s, form.clone()).await.body.starts_with("OAuth token"));
        form["oauth_token"] = json!("a".repeat(30));
        let saved = save_settings(&s, form.clone()).await.json();
        assert_eq!(
            (&saved["client_id"], &saved["client_secret_set"], &saved["oauth_token_set"]),
            (&json!("cid"), &json!(true), &json!(true))
        );
        assert_eq!((&saved["nfo_export"], &saved["qualities"][1]), (&json!(true), &json!("1440p")));
        // the copy a recording made for streamlink goes with the token
        let conf = s.config_dir.join("streamlink-twitch.conf");
        std::fs::write(&conf, "twitch-api-header=Authorization=OAuth aaa\n").unwrap();
        for (clear, there) in [(false, true), (true, false), (true, false)] {
            assert_eq!(save_settings(&s, json!({ "clear_oauth_token": clear })).await.status, StatusCode::OK);
            assert_eq!(conf.exists(), there);
        }
        save_settings(&s, form).await;
        s.set_setting("archive_after_days", "30").unwrap();
        s.set_setting("folder_template_twitch", "{channel}").unwrap();
        s.set_setting("chat_search", "false").unwrap();
        let more = crate::test_path("export-more-roots").display().to_string();
        s.set_setting("root_folders", &json!([more]).to_string()).unwrap();
        let kick =
            json!({ "transcode_codec": "av1", "transcode_encoder": "libsvtav1", "transcode_args": "-crf 30", "transcode_same": true });
        assert_eq!(call(&s, "PUT", "/services/kick/rules", Some(kick), None).await.status, StatusCode::OK);

        let file = call(&s, "POST", "/settings/export", Some(json!({})), None).await.json();
        assert_eq!(
            (&file["settings"]["oauth_token"], &file["settings"]["ai"]["archive_after_days"]),
            (&json!("a".repeat(30)), &json!("30"))
        );
        assert!(s.setting("backup_exported_at").is_some());

        let fresh = crate::test_state();
        let restored = call(&fresh, "POST", "/settings/import", Some(json!({ "file": file })), None).await;
        assert_eq!(restored.status, StatusCode::OK);
        assert_eq!((&restored.json()["client_id"], &restored.json()["oauth_token_set"]), (&json!("cid"), &json!(true)));
        assert_eq!((&restored.json()["max_recordings"], &restored.json()["download_rate_mb"]), (&json!(3), &json!(1.5)));
        assert_eq!(fresh.setting("archive_after_days").as_deref(), Some("30"));
        assert_eq!(restored.json()["root_folders"][0]["path"], json!(more));
        assert_eq!(fresh.setting("folder_template_twitch").as_deref(), Some("{channel}"));
        assert_eq!(fresh.setting("chat_search").as_deref(), Some("false"));
        let restored_kick = async || {
            let r = call(&fresh, "GET", "/services/kick/rules", None, None).await.json();
            ["transcode_codec", "transcode_encoder", "transcode_args", "transcode_same"].map(|k| r[k].clone())
        };
        assert_eq!(restored_kick().await, [json!("av1"), json!("libsvtav1"), json!("-crf 30"), json!(true)]);
        // arguments and targets an older version took are left out, the rest is restored
        let mut older = file.clone();
        older["settings"]["ai"]["notify_targets"] = json!(
            r#"[{"kind":"telegram","url":"1:a","events":["live"]},{"kind":"discord","url":"https://discord.com/api/webhooks/1/x","events":["live"]}]"#
        );
        older["settings"]["ai"]["transcode_args"] = json!("-crf 20 -y -f mp4 /config/x");
        older["settings"]["ai"]["archive_after_days"] = json!("31");
        older["settings"]["ai"]["rules_kick"] = json!(r#"{"transcode_codec":"hevc","transcode_args":"-crf 20 -y"}"#);
        assert_eq!(call(&fresh, "POST", "/settings/import", Some(json!({ "file": older })), None).await.status, StatusCode::OK);
        assert_eq!((fresh.setting("transcode_args").as_deref(), fresh.setting("archive_after_days").as_deref()), (Some(""), Some("31")));
        assert_eq!(restored_kick().await, [json!("hevc"), json!(null), json!(null), json!(null)]);
        let targets = call(&fresh, "GET", "/notify/targets", None, None).await.json();
        assert_eq!((targets.as_array().unwrap().len(), &targets[0]["kind"]), (1, &json!("discord")));
        let mut broken = file.clone();
        broken["settings"]["ai"]["notify_targets"] = json!("nope");
        let refused = call(&fresh, "POST", "/settings/import", Some(json!({ "file": broken })), None).await;
        assert!(refused.body.starts_with("Notifications"));
        broken["format"] = json!("other");
        assert_eq!(
            call(&fresh, "POST", "/settings/import", Some(json!({ "file": broken })), None).await.body,
            "Not a Tapedeck settings file"
        );
    }

    #[tokio::test]
    async fn keeps_a_kick_accounts_token() {
        let s = crate::test_state();
        let save = async |token: &str| save_settings(&s, json!({ "kick_token": token })).await;
        assert_eq!(save("has space").await.status, StatusCode::BAD_REQUEST);
        let saved = save("tok%7Cen").await.json();
        assert_eq!((&saved["kick_token_set"], s.setting("kick_token").as_deref()), (&json!(true), Some("tok|en")));
        assert_eq!(save("").await.json()["kick_token_set"], json!(true)); // empty keeps it
    }

    #[tokio::test]
    async fn saves_and_tests_notification_targets() {
        let hook = Router::new()
            .route("/ok", post(|| async { StatusCode::OK }))
            .route("/down", post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "down") }));
        let hook = crate::test_serve(hook).await;
        let s = crate::test_state();
        let target = |kind: &str, path: &str| json!({ "kind": kind, "url": format!("{hook}{path}"), "events": ["saved"] });
        let unknown = call(&s, "PUT", "/notify/targets", Some(json!([target("pager", "/ok")])), None).await;
        assert_eq!(unknown.body, "Unknown notification kind pager");
        assert_eq!(call(&s, "PUT", "/notify/targets", Some(json!([target("webhook", "/ok")])), None).await.status, StatusCode::OK);
        assert_eq!(call(&s, "GET", "/notify/targets", None, None).await.json()[0]["url"], format!("{hook}/ok"));
        assert_eq!(call(&s, "POST", "/notify/test", Some(target("webhook", "/ok")), None).await.status, StatusCode::NO_CONTENT);
        let down = call(&s, "POST", "/notify/test", Some(target("webhook", "/down")), None).await;
        // the status, not what the server answered with
        assert_eq!((down.status, down.body.as_str()), (StatusCode::BAD_REQUEST, "webhook answered 500 Internal Server Error"));
        let metadata = json!({ "kind": "webhook", "url": "http://169.254.169.254/latest/meta-data/", "events": ["saved"] });
        assert_eq!(call(&s, "POST", "/notify/test", Some(metadata.clone()), None).await.body, crate::METADATA_REFUSED);
        assert_eq!(call(&s, "PUT", "/notify/targets", Some(json!([metadata])), None).await.body, crate::METADATA_REFUSED);
    }

    #[tokio::test]
    async fn saves_ai_settings_and_lists_models() {
        let models = Router::new().route(
            "/models",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let ids = if q.contains_key("output_modalities") {
                    json!([{ "id": "openai/whisper" }])
                } else {
                    json!([{ "id": "b/chat" }, { "id": "a/chat" }])
                };
                Json(json!({ "data": ids }))
            }),
        );
        let base = crate::test_serve(models).await;
        let s = crate::test_state();
        let defaults = call(&s, "GET", "/ai/settings", None, None).await.json();
        assert_eq!(
            (&defaults["engine"], &defaults["whisper_model"], &defaults["api_key_set"]),
            (&json!("off"), &json!("base"), &json!(false))
        );
        let form = |engine: &str, model: &str, url: &str, budget: f64| {
            json!({ "engine": engine, "whisper_model": model, "base_url": url, "api_key": "key", "transcribe_model": "", "chat_model": " b/chat ",
                "budget_usd": budget, "auto": true })
        };
        let put = async |body: Value| call(&s, "PUT", "/ai/settings", Some(body), None).await;
        assert_eq!(put(form("magic", "base", &base, 5.0)).await.body, "Unknown transcription engine");
        assert_eq!(put(form("cloud", "huge", &base, 5.0)).await.body, "Unknown whisper model");
        assert!(put(form("cloud", "base", "ftp://x", 5.0)).await.body.starts_with("The API address"));
        assert_eq!(put(form("cloud", "base", &base, -1.0)).await.body, "The budget must be 0 or more");
        let saved = put(form("cloud", "small", &base, 5.0)).await.json();
        assert_eq!((&saved["api_key_set"], &saved["chat_model"], &saved["budget_usd"]), (&json!(true), &json!("b/chat"), &json!(5.0)));
        assert_eq!(call(&s, "GET", "/ai/models", None, None).await.json(), json!(["a/chat", "b/chat"]));
        assert_eq!(call(&s, "GET", "/ai/models?transcription=true", None, None).await.json(), json!(["openai/whisper"]));
    }

    /// Saves the storage settings, which the UI always sends whole, with these `fields` in them.
    async fn save_storage(s: &crate::St, fields: Value) -> Answer {
        let mut form = json!({ "transcode_codec": "hevc", "archive_path": test_path("archive"), "archive_after_days": 30 });
        form.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        call(s, "PUT", "/storage/settings", Some(form), None).await
    }

    #[tokio::test]
    async fn reports_storage_and_saves_its_settings() {
        let s = crate::test_state();
        s.set_setting("download_path", &std::env::temp_dir().display().to_string()).unwrap();
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, bytes) VALUES (1, 'vexa', 0, 'done', 100), (2, 'vexa', 0, 'done', 50);
             UPDATE history SET deleted_at = 1 WHERE id = 2;",
        );
        let usage = call(&s, "GET", "/storage", None, None).await.json()["disks"][0].clone();
        assert_eq!((&usage["recordings"], &usage["trash"]), (&json!(100), &json!(50)));
        assert!(usage["free"].is_u64());
        assert!(call(&s, "GET", "/storage/settings", None, None).await.json()["encoders"]["av1"].is_array());
        for (field, refused) in [
            (json!({ "transcode_codec": "vp9" }), "Transcode to av1, hevc or nothing"),
            (json!({ "archive_after_days": 0 }), "Move recordings to the archive after at least one day"),
            (json!({ "transcode_hours": [22, 22] }), "Transcode hours run from 0 to 24 and need a window"),
        ] {
            assert_eq!(save_storage(&s, field).await.body, refused);
        }
        let saved = save_storage(&s, json!({})).await.json();
        assert_eq!((&saved["transcode_codec"], &saved["archive_after_days"]), (&json!("hevc"), &json!(30)));
        assert_eq!((&saved["transcode_when"], &saved["transcode_hours"]), (&json!("night"), &json!([1, 7])));
        let saved = save_storage(&s, json!({ "transcode_hours": [22, 6], "transcode_when": "after" })).await.json();
        assert_eq!((&saved["transcode_when"], &saved["transcode_hours"]), (&json!("after"), &json!([22, 6])));
        assert!(test_path("archive").is_dir());
    }

    #[tokio::test]
    async fn previews_in_another_folder_or_size_are_made_again() {
        let s = crate::test_state();
        let (video, thumbnail) = (test_path("sized.mp4"), test_path("sized.jpg"));
        saved(&s, 1, "vexa", 0, &video);
        // a new folder: every recording makes its sheets again there
        seed(&s, "UPDATE history SET previews = 3");
        let previews = test_path("previews-folder");
        let saved = save_storage(&s, json!({ "previews_path": previews })).await.json();
        assert_eq!((&saved["previews_path"], &saved["previews_hq"]), (&json!(previews), &json!(false)));
        assert!(previews.is_dir());
        assert_eq!(one::<i64>(&s, "SELECT MAX(previews) FROM history"), 0);

        // another size: the thumbnails go and get a new address, and the sheets of saved MP4s are queued
        std::fs::write(&thumbnail, "small").unwrap();
        let large = json!({ "previews_hq": true });
        assert_eq!(save_storage(&s, large.clone()).await.json()["previews_hq"], json!(true));
        crate::until(|| one::<i64>(&s, "SELECT COUNT(*) FROM jobs WHERE kind = 'previews'") == 1).await;
        assert!(!thumbnail.exists());
        assert!(one::<i64>(&s, "SELECT thumbnail_at FROM history") > 0);
        assert_eq!(one::<i64>(&s, "SELECT history_id FROM jobs WHERE kind = 'previews'"), 1);
        // saved as it is, nothing is made again
        std::fs::write(&thumbnail, "large").unwrap();
        seed(&s, "UPDATE history SET thumbnail_at = 1");
        save_storage(&s, large).await;
        assert!(thumbnail.exists());
    }

    #[tokio::test]
    async fn chat_search_turned_off_empties_its_index_and_on_again_reads_the_chats_in() {
        let s = crate::test_state();
        let settings = call(&s, "GET", "/storage/settings", None, None).await.json();
        assert_eq!((&settings["chat_search"], &settings["chat_index"]["messages"]), (&json!(true), &json!(0)));
        s.chat_db.lock().unwrap().execute_batch("INSERT INTO messages(id, t, user, text) VALUES (1, 0, 'moss', 'hello')").unwrap();
        assert_eq!(save_storage(&s, json!({ "chat_search": false })).await.json()["chat_search"], json!(false));
        let indexed = || s.chat_db.lock().unwrap().query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0)).unwrap();
        crate::until(|| indexed() == 0).await;
        // it is on unless it is turned off
        let video = test_path("storage-settings-chat.mp4");
        crate::chat::tests::write_chat(&video, &[(1000, "moss", "hello")]);
        saved(&s, 77, "vexa", 0, &video);
        assert_eq!(save_storage(&s, json!({})).await.json()["chat_search"], json!(true));
        crate::until(|| indexed() == 1).await;
    }

    #[tokio::test]
    async fn previews_and_starts_a_move_to_the_current_folders() {
        let (s, admin, viewer) = protected().await;
        let root = test_dir("relayout-api");
        s.set_setting("download_path", &root.to_string_lossy()).unwrap();
        for (id, login) in [(1, "vexa"), (2, "moss")] {
            let file = root.join("old").join(format!("{login}.mp4"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"video").unwrap();
            saved(&s, id, login, 0, &file);
        }
        seed(&s, "UPDATE history SET bytes = 5");
        let preview = call(&s, "GET", "/storage/relayout", None, Some(&admin)).await.json();
        assert_eq!((&preview["moving"], &preview["bytes"], &preview["staying"]), (&json!(2), &json!(10), &json!(0)));
        assert_eq!(preview["left_out"], json!([]));
        let channel = call(&s, "GET", "/storage/relayout?channel=vexa", None, Some(&admin)).await.json();
        assert_eq!(channel["moving"], json!(1));
        assert_eq!(one::<i64>(&s, "SELECT COUNT(*) FROM jobs"), 0, "the preview changes nothing");
        assert!(root.join("old").join("vexa.mp4").exists());

        // the server's folders and moving recordings are the admin's
        assert_eq!(call(&s, "GET", "/storage/relayout", None, Some(&viewer)).await.status, StatusCode::FORBIDDEN);
        assert_eq!(call(&s, "POST", "/storage/relayout", None, Some(&viewer)).await.status, StatusCode::FORBIDDEN);
        assert_eq!(call(&s, "GET", "/storage", None, Some(&viewer)).await.status, StatusCode::OK);

        assert_eq!(call(&s, "POST", "/storage/relayout?channel=vexa", None, Some(&admin)).await.json(), json!({ "queued": 1 }));
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind || history_id) FROM jobs"), "relayout1");
        // a recording with a move waiting is left out of the next preview, and not queued twice
        let preview = call(&s, "GET", "/storage/relayout", None, Some(&admin)).await.json();
        assert_eq!((&preview["moving"], &preview["left_out"]), (&json!(1), &json!([{ "why": "busy", "count": 1 }])));
        assert_eq!(call(&s, "POST", "/storage/relayout", None, Some(&admin)).await.json(), json!({ "queued": 1 }));
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind || history_id) FROM jobs"), "relayout1,relayout2");
    }

    #[tokio::test]
    async fn queues_the_sound_repair_of_recordings_with_gaps() {
        let (s, admin, viewer) = protected().await;
        seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, file, bytes, sound_gaps, deleted_at) VALUES
                (1, 'vexa', 0, 'done', '/r/1.mp4', 5, 1, NULL), (2, 'vexa', 0, 'done', '/r/2.mp4', 7, 1, NULL),
                (3, 'vexa', 0, 'done', '/r/3.mp4', 9, 0, NULL), (4, 'vexa', 0, 'done', '/r/4.mp4', 9, 1, 100)",
        );
        async fn gaps(s: &crate::St, admin: &str) -> serde_json::Value {
            call(s, "GET", "/storage/settings", None, Some(admin)).await.json()["sound_gaps"].clone()
        }
        assert_eq!(gaps(&s, &admin).await, json!({ "recordings": 2, "bytes": 12, "queued": 0 }));
        assert_eq!(call(&s, "POST", "/storage/sound", None, Some(&viewer)).await.status, StatusCode::FORBIDDEN);

        assert_eq!(call(&s, "POST", "/storage/sound", None, Some(&admin)).await.json(), json!({ "queued": 2 }));
        assert_eq!(one::<String>(&s, "SELECT group_concat(kind || history_id) FROM jobs"), "fix_sound1,fix_sound2");
        assert_eq!(gaps(&s, &admin).await, json!({ "recordings": 2, "bytes": 12, "queued": 2 }));
        // the waiting ones aren't queued twice
        assert_eq!(call(&s, "POST", "/storage/sound", None, Some(&admin)).await.json(), json!({ "queued": 0 }));
    }

    async fn exported(s: &crate::St) -> Value {
        s.set_setting("download_path", &crate::test_dir("moved").to_string_lossy()).unwrap();
        call(s, "POST", "/settings/export", Some(json!({})), None).await.json()
    }

    /// What the answer says about the channels of `file`: added, here already, left out.
    async fn import(s: &crate::St, file: &Value) -> [u64; 3] {
        let restored = call(s, "POST", "/settings/import", Some(json!({ "file": file })), None).await;
        assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
        ["added", "here", "left_out"].map(|k| restored.json()["channels"][k].as_u64().unwrap())
    }

    /// What a backup of `s` holds when it is restored into another Tapedeck.
    async fn moved(s: &crate::St) -> crate::St {
        let to = crate::test_state();
        import(&to, &exported(s).await).await;
        to
    }

    const LOFI: &str = "yt:UCSJ4gkVC6NrvII8umztf0Ow";

    /// A Tapedeck with a channel of each kind.
    fn with_channels() -> crate::St {
        let s = crate::test_state();
        seed(
            &s,
            &format!(
                r#"INSERT INTO schedules(login, kind, quality, display_name, last_stream_id, skip_stream_id, plan) VALUES
                    ('vexa', 'always', '1440p', 'Vexa', NULL, 's1', NULL),
                    ('vexa', 'current', 'best', 'Vexa', 's1', NULL, NULL),
                    ('vexa', 'planned', '720p', 'Vexa', 's0', NULL, '{{"dates":["2027-01-02"],"weekly":null,"monthly":null,"announced":true}}'),
                    ('{LOFI}', 'next', 'best', '@LofiGirl', NULL, 'v1', NULL),
                    ('gone', 'next', 'best', 'gone', 's2', NULL, NULL),
                    ('ta:anna', 'always', 'high', 'Anna', NULL, NULL, NULL),
                    ('web:example.tv-live', 'always', 'best', 'Example "TV"', NULL, NULL, NULL);
                INSERT INTO sites(login, url, tool, judge, name) VALUES
                    ('web:example.tv-live', 'https://example.tv/live?token=S3cret', 'streamlink', 'yt-dlp', 'Example "TV"');
                INSERT INTO channel_pages(login, url) VALUES ('ta:anna', 'https://ta.example/anna');
                INSERT INTO channel_pictures(login, url) VALUES ('vexa', 'https://img/v.png');
                INSERT INTO avatars(login, updated_at) VALUES ('vexa', 1);
                INSERT INTO retention(login, keep_last, max_gb) VALUES ('vexa', 3, 1.5), ('mossbeard', 5, NULL);"#
            ),
        );
        let rules = |json: Value| serde_json::from_value(json).unwrap();
        crate::set_rules(&s, "vexa", &rules(json!({ "exclude": ["rerun"], "hours": [18, 2], "twins": ["kick:vexa"] })));
        crate::set_rules(&s, "kick:vexa", &rules(json!({ "twins": ["vexa"] })));
        s
    }

    /// All that is kept about the channels.
    fn channels(s: &crate::St) -> Vec<String> {
        let listed =
            |table: &str, columns: &str| crate::all(s, &format!("SELECT json_array('{table}', {columns}) FROM {table} ORDER BY 1"));
        [
            listed("schedules", "login, kind, quality, display_name, last_stream_id, skip_stream_id, plan"),
            listed("channel_rules", "login, rules"),
            listed("retention", "login, keep_days, keep_last, max_gb, watched_days"),
            listed("sites", "login, url, tool, judge, name"),
            listed("channel_pages", "login, url"),
            listed("channel_pictures", "login, url"),
        ]
        .concat()
    }

    /// Twins list each other, and one of them has the schedules, if any.
    fn twins_fit(s: &crate::St) {
        let db = s.db.lock().unwrap();
        for login in crate::rows::<String>(&db, "SELECT login FROM channel_rules") {
            let mut group = crate::channels::own_rules(&db, &login).twins;
            group.push(login);
            group.sort();
            for member in &group {
                let mut theirs = crate::channels::own_rules(&db, member).twins;
                theirs.push(member.clone());
                theirs.sort();
                assert_eq!(theirs, group);
            }
            let scheduled = group.iter().filter(|m| !crate::db::schedules(&db, Some(m)).unwrap().is_empty()).count();
            assert!(group.len() == 1 || scheduled <= 1, "{group:?}");
        }
    }

    #[tokio::test]
    async fn a_backup_brings_the_channels_along() {
        let s = with_channels();
        let file = exported(&s).await;
        let to = crate::test_state();
        // vexa, its twin, Lofi Girl, Anna, the site and mossbeard, who has cleanup rules alone; not the one whose stream was on
        assert_eq!(import(&to, &file).await, [6, 0, 0]);
        // what is about a stream that is on stays behind: "this stream", a pause, a claim; "next stream" still skips it
        seed(
            &s,
            "DELETE FROM schedules WHERE kind = 'current' OR login = 'gone';
             UPDATE schedules SET last_stream_id = NULL; UPDATE schedules SET skip_stream_id = NULL WHERE kind != 'next'",
        );
        assert_eq!(channels(&to), channels(&s));
        twins_fit(&to);
        assert_eq!(one::<i64>(&to, "SELECT COUNT(*) FROM avatars"), 0);
        // the poll goes at once, by a wake of the channels' own: the settings' may have been used up before they were in
        for woken in [true, false, true] {
            assert_eq!(tokio::time::timeout(std::time::Duration::ZERO, to.wake.notified()).await.is_ok(), woken);
            if !woken {
                assert!(super::add_restored(&to, Vec::new(), 0).is_ok());
            }
        }

        // a second time, nothing is new
        assert_eq!(import(&to, &file).await, [0, 6, 0]);
        assert_eq!(channels(&to), channels(&s));
    }

    #[tokio::test]
    async fn an_encrypted_backup_keeps_the_channels_to_itself() {
        let s = with_channels();
        s.set_setting("download_path", &crate::test_dir("moved").to_string_lossy()).unwrap();
        let file = call(&s, "POST", "/settings/export", Some(json!({ "password": "secret" })), None).await;
        let (whole, words) = (file.json(), ["example.tv", "S3cret", "schedules"]);
        let data =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, whole["encrypted"]["data"].as_str().unwrap()).unwrap();
        assert!(whole["settings"].is_null() && !words.iter().any(|word| String::from_utf8_lossy(&data).contains(word)));
        let to = crate::test_state();
        let restore = async |password: &str| {
            call(&to, "POST", "/settings/import", Some(json!({ "file": file.json(), "password": password })), None).await
        };
        assert_eq!((restore("wrong").await.status, channels(&to).len()), (StatusCode::BAD_REQUEST, 0));
        assert_eq!(restore("secret").await.json()["channels"], json!({ "added": 6, "here": 0, "left_out": 0 }));
        assert_eq!(one::<String>(&to, "SELECT url FROM sites"), "https://example.tv/live?token=S3cret");
    }

    #[tokio::test]
    async fn a_backup_changes_no_channel_that_is_here() {
        let always = json!({ "always": { "quality": "best" } });
        let twin = |key: &str, schedules: Value, twins: Value, more: Value| {
            let mut rules = json!({ "twins": twins });
            rules.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "key": key, "name": "", "schedules": schedules, "rules": rules })
        };
        let long = json!({ "min_minutes": 9 });
        let to = crate::test_state();
        let mut file = exported(&to).await;
        // here: vexa alone, bob's group recorded on Kick, and the site under its address
        seed(
            &to,
            "INSERT INTO schedules(login, kind, quality, display_name) VALUES
                ('vexa', 'current', '720p', 'Vexa'), ('kick:bob', 'always', '480p', 'bob'), ('web:example.tv', 'always', 'worst', 'Mine');
             INSERT INTO sites(login, url, tool, judge, name) VALUES ('web:example.tv', 'https://example.tv', 'streamlink', 'streamlink', 'Mine');",
        );
        for (login, other) in [("bob", "kick:bob"), ("kick:bob", "bob")] {
            crate::set_rules(&to, login, &crate::channels::Rules { twins: vec![other.into()], ..Default::default() });
        }
        let before = channels(&to);
        file["settings"]["channels"] = json!([
            // twins of channels that are here, from both sides: kick:vexa is nothing but vexa's twin
            twin("vexa", always.clone(), json!(["kick:vexa"]), long.clone()),
            twin("kick:vexa", json!({}), json!(["vexa"]), json!({})),
            twin("bob", always.clone(), json!([LOFI, "kick:bob"]), long.clone()),
            twin(LOFI, always.clone(), json!(["bob", "kick:bob"]), long.clone()),
            { "key": "web:example.tv-2", "name": "Theirs", "schedules": always.clone(),
              "site": { "url": "https://example.tv/", "tool": "yt-dlp", "judge": "yt-dlp" } },
            // new ones: a group, one of which both have schedules, and one that only one side knows of
            twin("anna", always.clone(), json!(["kick:anna"]), json!({})),
            twin("kick:anna", json!({}), json!(["anna"]), json!({})),
            twin("carl", always.clone(), json!(["kick:carl"]), json!({})),
            twin("kick:carl", always.clone(), json!(["carl"]), json!({})),
            twin("dora", always.clone(), json!(["kick:dora", "kick:dora"]), json!({})),
            twin("kick:dora", json!({}), json!([]), long),
        ]);
        assert_eq!(import(&to, &file).await, [7, 3, 1]);
        let after = channels(&to);
        assert!(before.iter().all(|row| after.contains(row)), "{after:#?}");
        assert_eq!(one::<i64>(&to, "SELECT COUNT(*) FROM schedules WHERE login IN ('vexa', 'bob', 'kick:bob', 'web:example.tv')"), 3);
        twins_fit(&to);
        let twins = |login: &str| crate::channels::own_rules(&to.db.lock().unwrap(), login).twins;
        assert_eq!((twins("anna"), twins("kick:anna")), (vec!["kick:anna".to_string()], vec!["anna".to_string()]));
        assert!([LOFI, "carl", "kick:carl", "dora", "kick:dora"].iter().all(|login| twins(login).is_empty()));
        // the schedules of both stay when their link goes
        assert_eq!(one::<i64>(&to, "SELECT COUNT(*) FROM schedules WHERE login IN ('carl', 'kick:carl')"), 2);
    }

    #[tokio::test]
    async fn a_backups_damaged_channels_are_left_out() {
        let to = crate::test_state();
        // an extension that offers "best" alone and has no pages
        crate::services::extension::tests::scripted(&to, "xray7", "");
        let mut file = exported(&to).await;
        let with = |key: &str, change: Value| {
            let mut channel = json!({ "key": key, "name": "", "schedules": { "always": { "quality": "best" } } });
            channel.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            channel
        };
        let site = |url: &str| json!({ "site": { "url": url, "tool": "yt-dlp", "judge": "yt-dlp" } });
        let mut listed = vec![
            json!(7),
            json!("vexa"),
            json!({ "key": "vexa" }),
            with("", json!({})),
            with("Vexa", json!({})),
            with("https://twitch.tv/vexa", json!({})),
            with("../../etc", json!({})),
            with("twitch:vexa", json!({})),
            with("a", json!({ "schedules": {} })),
            with("a", json!({ "schedules": [] })),
            with("a", json!({ "schedules": { "current": { "quality": "best" } } })),
            with("a", json!({ "schedules": { "sometimes": { "quality": "best" } } })),
            with("a", json!({ "schedules": { "always": { "quality": "4k" } } })),
            with("ta:a", json!({ "schedules": { "always": { "quality": "x".repeat(21) } } })),
            with("a", json!({ "schedules": { "planned": { "quality": "best" } } })),
            with(
                "a",
                json!({ "schedules": { "planned": { "quality": "best", "plan": { "weekly": { "weekdays": [8], "every": 1, "start": "2026-01-01" } } } } }),
            ),
            with("a", json!({ "rules": { "hours": [5, 5] } })),
            with("a", json!({ "rules": { "priority": 7 } })),
            with("a", json!({ "cleanup": { "keep_last": -1 } })),
            with("xray7:a", json!({ "schedules": { "always": { "quality": "720p" } } })),
            with("web:a", json!({})),
            with("web:a", json!({ "site": { "url": "https://example.tv", "tool": "sh", "judge": "yt-dlp" } })),
            with("web:a", site("http://169.254.169.254/latest")),
            with("web:a", site("http://user:pass@example.tv/")),
            with("web:a", site("file:///etc/passwd")),
            with("web:a", site("https://www.twitch.tv/vexa")),
        ];
        let bad = listed.len() as u64;
        file["settings"]["channels"] = json!(listed);
        assert_eq!(import(&to, &file).await, [0, 0, bad]);
        // the good ones, without what isn't good in them; the second of each is one too many
        let more = json!({ "name": "A\u{1b}nna", "page": "javascript:alert(1)", "picture": "http://169.254.169.254/a.png",
            "rules": { "twins": ["a", "ta:a", "\u{0}"], "transcode_args": "-y /config/x", "min_minutes": 3 } });
        listed.extend([with("ta:anna", more.clone()), with("ta:anna", json!({})), with("vexa", more)]);
        listed.push(with("xray7:anna", json!({ "page": "https://elsewhere.example/anna" })));
        listed.extend([with("web:x", site("https://EXAMPLE.tv/A#b")), with("web:y", site("https://example.tv/A/"))]);
        file["settings"]["channels"] = json!(listed);
        assert_eq!(import(&to, &file).await, [4, 0, bad + 2]);
        assert_eq!(
            crate::all::<String>(&to, "SELECT login || '=' || display_name FROM schedules ORDER BY login"),
            ["ta:anna=Anna", "vexa=vexa", "web:example.tv-a=example.tv-a", "xray7:anna=anna"]
        );
        assert_eq!(one::<String>(&to, "SELECT url FROM sites"), "https://example.tv/A");
        assert_eq!(one::<i64>(&to, "SELECT (SELECT COUNT(*) FROM channel_pages) + (SELECT COUNT(*) FROM channel_pictures)"), 0);
        let rules = crate::channels::own_rules(&to.db.lock().unwrap(), "vexa");
        assert_eq!(rules, crate::channels::Rules { min_minutes: Some(3), ..Default::default() });

        // more than any install has
        file["settings"]["channels"] = (0..5002).map(|n| with(&format!("c{n}"), json!({}))).collect();
        assert_eq!(import(&to, &file).await, [5000, 0, 2]);
    }

    #[tokio::test]
    async fn a_backup_from_before_brings_no_channels() {
        let mut file = exported(&with_channels()).await;
        assert!(file["settings"].as_object_mut().unwrap().remove("channels").is_some());
        let to = crate::test_state();
        assert_eq!((import(&to, &file).await, channels(&to).len()), ([0, 0, 0], 0));
        // a list that is none changes nothing at all
        file["settings"]["channels"] = json!("vexa");
        file["settings"]["client_id"] = json!("other");
        assert!(call(&to, "POST", "/settings/import", Some(json!({ "file": file })), None).await.status.is_client_error());
        assert_eq!(to.setting("client_id").as_deref(), Some(""));
    }

    #[tokio::test]
    async fn a_backup_keeps_the_settings_of_a_service_that_isnt_installed() {
        let s = crate::test_state();
        let keys = json!({
            "https://github.com/anna/extensions": format!("ed25519:{}", "A".repeat(43)),
            "https://github.com/bea/extensions": format!("ml-dsa-65:{}", "A".repeat(2603)),
        });
        let keys = keys.to_string();
        let rows = [
            ("service_ids", r#"{"ta":"tapioca"}"#),
            ("rules_tapioca", r#"{"min_minutes":7}"#),
            ("retention_tapioca", r#"{"keep_last":3}"#),
            ("folder_template_tapioca", "{service}/x"),
            ("tapioca_proxy", "socks5://user:pw@proxy.example:1080"),
            ("tapioca_session", "abc123"),
            ("extension_catalogs", r#"["https://github.com/anna/extensions"]"#),
            ("extension_keys", &keys),
        ];
        for (key, value) in rows {
            s.set_setting(key, value).unwrap();
        }
        let to = moved(&s).await;
        for (key, value) in rows {
            let kept = to.setting(key).unwrap_or_default();
            assert!(
                kept == value
                    || (key.starts_with("rules_") && kept.contains(r#""min_minutes":7"#))
                    || (key.starts_with("retention_") && kept.contains(r#""keep_last":3"#)),
                "{key}: {kept}"
            );
        }
        assert_eq!(crate::channels::rules(&to.db.lock().unwrap(), "ta:anna").min_minutes, Some(7));
    }

    #[tokio::test]
    async fn a_backup_cant_write_other_settings_as_an_extensions() {
        let s = crate::test_state();
        let ai = json!({
            "service_ids": r#"{"yt":"evil","ok":"BAD ID","push":"push"}"#,
            "push_key": "mine", "admin_password": "x", "rules_ai": r#"{"min_minutes":1}"#, "folder_template_uniform2": "a\nb",
            "extension_catalogs": r#"["https://github.com/anna/extensions", "github.com/anna/extensions/", "http://example.com/x", "https://169.254.169.254/x"]"#,
        });
        let settings = json!({ "client_id": "", "client_secret": "", "oauth_token": "", "poll_interval_secs": 60, "download_path": s.config_dir, "ai": ai });
        let file = json!({ "format": "tapedeck-settings", "version": 1, "settings": settings });
        let restored = call(&s, "POST", "/settings/import", Some(json!({ "file": file })), None).await;
        assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
        for key in ["push_key", "admin_password", "rules_ai", "folder_template_uniform2"] {
            assert_eq!(s.setting(key), None, "{key}");
        }
        assert_eq!(s.setting("extension_catalogs").as_deref(), Some(r#"["https://github.com/anna/extensions"]"#));
        assert_eq!(crate::Platform::of("yt:UCSJ4gkVC6NrvII8umztf0Ow"), crate::Platform::YouTube);

        // one that is refused changes nothing, not even what a prefix is taken for
        let ai = json!({ "service_ids": r#"{"vic9":"victor9"}"#, "rules_victor9": "nonsense" });
        let settings = json!({ "client_id": "", "client_secret": "", "oauth_token": "", "poll_interval_secs": 60, "download_path": s.config_dir, "ai": ai });
        let file = json!({ "format": "tapedeck-settings", "version": 1, "settings": settings });
        let refused = call(&s, "POST", "/settings/import", Some(json!({ "file": file })), None).await;
        assert_eq!((refused.status, crate::Platform::of("vic9:anna")), (StatusCode::BAD_REQUEST, crate::Platform::Missing(None)));
    }
}
