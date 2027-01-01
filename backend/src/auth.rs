use crate::{SET_SETTING, St, backup, now, setting_in};
use aws_lc_rs::{
    digest, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use axum::{
    Json,
    extract::{ConnectInfo, Query, Request, State},
    http::{Extensions, HeaderMap, Method, StatusCode, header, request::Parts},
    middleware::Next,
    response::{AppendHeaders, IntoResponse, Redirect, Response},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as B64URL},
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU32;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Viewer,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Viewer => "viewer",
        }
    }
}

const SESSION_SECS: i64 = 30 * 24 * 3600;

/// How long a linked device (a TV's media player) stays signed in unused; each use starts it again.
const DEVICE_SECS: i64 = 365 * 24 * 3600;
/// How long a device's code waits to be confirmed, and how often the device may ask whether it was.
const CODE_SECS: i64 = 600;
const POLL_SECS: i64 = 5;
/// Codes waiting at once: plenty for a household, too few to make guessing one worth it.
const OPEN_CODES: i64 = 10;
/// And from one address, which asks without a login: it can't keep every other device from getting a code.
const OPEN_CODES_EACH: i64 = 3;
/// A code's letters, read off a TV: no 0 and O, no 1, I and L.
const CODE_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

const ADMIN_READS: [&str; 13] = [
    "/extensions",
    "/folders",
    "/logs",
    "/notify",
    "/vods",
    "/twitch/follows",
    "/kick/follows",
    "/ai/",
    // its settings and where recordings would move: the server's folders
    "/storage/",
    "/security/",
    "/system",
    "/shares",
    // what the admins watched lets recordings go
    "/cleanup",
];

/// What a login doesn't guard: logging in, and a play link, whose token its handler checks (players like mpv have no
/// session cookie).
fn open(path: &str) -> bool {
    path.starts_with("/auth/") || path.starts_with("/play/")
}

/// Whether a request may go through. Without an admin password nothing is protected; logging in is
/// always allowed; viewers may read all but `ADMIN_READS`, only admins change anything.
pub fn allowed(protected: bool, role: Option<Role>, method: &Method, path: &str) -> Result<(), StatusCode> {
    if !protected || open(path) {
        return Ok(());
    }
    let read = method == Method::GET || method == Method::HEAD;
    match role {
        None => Err(StatusCode::UNAUTHORIZED),
        Some(Role::Admin) => Ok(()),
        // the server's folders, its log (which names them, and what runs where), the notification targets (whose
        // addresses are tokens), looking VODs up to download them, what calls a service with the admin's account or
        // key (follows, AI models), the configuration only Settings shows and what was shared with whom are the admin's
        Some(Role::Viewer) if read && !ADMIN_READS.iter().any(|p| path.starts_with(p)) => Ok(()),
        // where a viewer stopped watching, what they watched and what they starred are their own, and a play link only
        // lets them watch elsewhere
        Some(Role::Viewer) if method == Method::PUT && ["/progress", "/watched", "/star"].iter().any(|own| path.ends_with(own)) => Ok(()),
        // as is what they set under Appearance; the handlers refuse the viewer password (`person`)
        Some(Role::Viewer) if method == Method::PUT && path == "/now/layout" => Ok(()),
        Some(Role::Viewer) if (method == Method::PUT || method == Method::POST) && path == "/appearance" => Ok(()),
        Some(Role::Viewer) if method == Method::POST && path.ends_with("/play-link") => Ok(()),
        // the days a plan falls on: a POST for the plan in its body, which changes nothing
        Some(Role::Viewer) if method == Method::POST && path == "/plan/days" => Ok(()),
        // bookmarks are their own too: the handlers only ever touch the asking viewer's
        Some(Role::Viewer) if method == Method::POST && path.ends_with("/bookmarks") => Ok(()),
        Some(Role::Viewer) if (method == Method::PATCH || method == Method::DELETE) && path.starts_with("/bookmarks/") => Ok(()),
        // and so are the devices they get notifications on
        Some(Role::Viewer) if path.starts_with("/push/") => Ok(()),
        Some(Role::Viewer) => Err(StatusCode::FORBIDDEN),
    }
}

/// Logins are refused for 10 minutes after 5 failed attempts in a row.
pub fn locked(failures: u32, last_failure: i64, now: i64) -> bool {
    failures >= 5 && now - last_failure < 600
}

/// Whose failed logins count together: the client's address, an IPv6 one by its /64 (what one connection gets), so
/// one client can't lock out the others. Behind a reverse proxy that isn't in `TRUSTED_PROXIES`, every client is
/// the proxy.
pub fn client(address: Option<IpAddr>) -> IpAddr {
    match address.map(|ip| ip.to_canonical()) {
        Some(IpAddr::V6(ip)) => IpAddr::V6(Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))),
        Some(ip) => ip,
        None => IpAddr::from([0, 0, 0, 0]),
    }
}

/// An address or range of `TRUSTED_PROXIES`: `10.0.0.5`, `172.16.0.0/12`, `fd00::/8`.
#[derive(Debug, PartialEq)]
pub struct Net {
    addr: IpAddr,
    bits: u32,
}

impl Net {
    fn parse(text: &str) -> Option<Net> {
        let text = text.trim();
        let (addr, bits) = text.split_once('/').map_or((text, None), |(addr, bits)| (addr, Some(bits)));
        let addr = addr.parse::<IpAddr>().ok()?.to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            Some(bits) => bits.parse().ok().filter(|&b| b <= max)?,
            None => max,
        };
        Some(Net { addr, bits })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => self.bits == 0 || (u32::from(net) ^ u32::from(ip)) >> (32 - self.bits) == 0,
            (IpAddr::V6(net), IpAddr::V6(ip)) => self.bits == 0 || (u128::from(net) ^ u128::from(ip)) >> (128 - self.bits) == 0,
            _ => false,
        }
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let whole = if self.addr.is_ipv4() { 32 } else { 128 };
        if self.bits == whole { write!(f, "{}", self.addr) } else { write!(f, "{}/{}", self.addr, self.bits) }
    }
}

/// `TRUSTED_PROXIES`: comma-separated addresses and ranges; one that is neither is left out, and the log says so.
pub fn trusted_proxies(list: &str) -> Vec<Net> {
    let parsed = |text: &str| {
        let net = Net::parse(text);
        if net.is_none() {
            warn!("TRUSTED_PROXIES: \"{}\" is no address or range, left out", text.trim());
        }
        net
    };
    list.split(',').filter(|text| !text.trim().is_empty()).filter_map(parsed).collect()
}

fn is_proxy(proxies: &[Net], ip: IpAddr) -> bool {
    proxies.iter().any(|net| net.contains(ip))
}

/// The connection's address, which `main::serve` puts in.
pub fn peer(extensions: &Extensions) -> Option<IpAddr> {
    extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical())
}

/// The client behind a request: the connection's address, or, when that is a trusted proxy, the last address in its
/// `X-Forwarded-For` that isn't one of them (a client can put anything before it, not after).
pub fn client_address(peer: Option<IpAddr>, headers: &HeaderMap, proxies: &[Net]) -> Option<IpAddr> {
    let trusted = |ip: IpAddr| is_proxy(proxies, ip);
    if !peer.is_some_and(trusted) {
        return peer;
    }
    // some proxies add the port
    let address = |a: &str| a.parse().ok().or_else(|| a.parse::<std::net::SocketAddr>().ok().map(|a| a.ip()));
    let entries: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).collect();
    // from the right, up to the first entry that is no address: skipping it would take what the client wrote before it
    let chain: Vec<IpAddr> = entries.iter().rev().map_while(|a| address(a.trim())).collect();
    chain.iter().copied().find(|&ip| !trusted(ip)).or(chain.last().copied()).or(peer)
}

/// `pbkdf2-sha256$<iterations>$<salt>$<hash>`, the same key derivation as encrypted backups.
pub fn hash_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    SystemRandom::new().fill(&mut salt).expect("no randomness");
    let iterations = NonZeroU32::new(backup::ITERATIONS).unwrap();
    let mut hash = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, iterations, &salt, password.as_bytes(), &mut hash);
    format!("pbkdf2-sha256${iterations}${}${}", B64.encode(salt), B64.encode(hash))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let [_, iterations, salt, hash] = parts[..] else { return false };
    let (Some(iterations), Ok(salt), Ok(hash)) = (iterations.parse().ok().and_then(NonZeroU32::new), B64.decode(salt), B64.decode(hash))
    else {
        return false;
    };
    pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, iterations, &salt, password.as_bytes(), &hash).is_ok()
}

// Only the hash of a session token is stored, so a copy of the database can't be used to log in.
pub fn token_hash(token: &str) -> String {
    B64.encode(digest::digest(&digest::SHA256, token.as_bytes()))
}

fn password(s: &St, key: &str) -> Option<String> {
    s.setting(key).filter(|p| !p.is_empty())
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
}

/// The session cookie, else a linked device's token as `Authorization: Bearer`. Never one in the address, which would
/// end up in logs and histories.
fn session_token(headers: &HeaderMap) -> Option<&str> {
    let bearer = || headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim);
    cookie(headers, "session").or_else(bearer)
}

pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).expect("no randomness");
    B64URL.encode(bytes)
}

/// A user's name as Tapedeck keeps and logs it: without control characters, which could forge a log line, trimmed,
/// at most 200 characters.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    name.trim().chars().take(200).collect()
}

/// Whether a name from outside can be a user's id as it is: kept, logged, and never two people's.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= 200 && !id.chars().any(char::is_control)
}

/// The name in the trusted proxy's user header, which logs the request in as an admin. A header sent twice names
/// nobody: which one would be the user is anyone's guess. Neither does one that would have to be cut or cleaned to be
/// an id (not UTF-8, control characters, over 200 characters), since two people could end up as one.
fn proxy_user(s: &St, headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(s.proxy_header.as_ref()?).iter();
    let (value, None) = (values.next()?, values.next()) else { return None };
    let name = std::str::from_utf8(value.as_bytes()).ok()?.trim();
    plain_id(name).then(|| name.to_string())
}

/// The session cookie's role, its user (single sign-on only) and that user's name.
fn session(s: &St, headers: &HeaderMap) -> Option<(Role, Option<String>, Option<String>)> {
    session_in(&s.db.lock().unwrap(), headers)
}

fn session_in(db: &rusqlite::Connection, headers: &HeaderMap) -> Option<(Role, Option<String>, Option<String>)> {
    let hash = token_hash(session_token(headers)?);
    // a device a single sign-on user linked works only while that user has a browser session, which the provider let in
    // within the last 30 days: someone removed there keeps no device past their last session
    let (role, user, name): (String, _, _) = db
        .query_row(
            "SELECT s.role, s.user, u.name FROM sessions s LEFT JOIN users u ON u.id = s.user WHERE s.token_hash = ?1 AND s.expires_at > ?2
             AND (s.device IS NULL OR s.user IS NULL OR s.user NOT GLOB 'sso:*'
                  OR EXISTS(SELECT 1 FROM sessions b WHERE b.user = s.user AND b.device IS NULL AND b.expires_at > ?2))",
            rusqlite::params![hash, now()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()??;
    // a linked device stays signed in while it is used; its last use is noted once a minute at most
    let _ = db.execute(
        "UPDATE sessions SET last_used = ?2, expires_at = ?2 + ?3 WHERE token_hash = ?1 AND device IS NOT NULL AND COALESCE(last_used, 0) < ?2 - 60",
        rusqlite::params![hash, now(), DEVICE_SECS],
    );
    Some((if role == "admin" { Role::Admin } else { Role::Viewer }, user, name))
}

/// The role behind the request: the trusted proxy's user header, else the session cookie.
fn role(s: &St, headers: &HeaderMap) -> Option<Role> {
    if proxy_user(s, headers).is_some() {
        return Some(Role::Admin);
    }
    session(s, headers).map(|(role, ..)| role)
}

/// A name for the user from their ID token's claims.
pub fn user_name(claims: &Value) -> String {
    ["preferred_username", "name", "email", "sub"]
        .into_iter()
        .filter_map(|c| claims[c].as_str())
        .map(clean_name)
        .find(|n| !n.is_empty())
        .unwrap_or_default()
}

/// The ID token's `sub`, unless it is empty, longer than 200 characters or has control characters: it becomes the
/// user's id, which is kept and logged.
pub fn claim_sub(claims: &Value) -> Option<&str> {
    claims["sub"].as_str().filter(|sub| plain_id(sub))
}

/// Adds a user the first time they log in (`true`), else keeps their name and role up to date.
pub fn enroll(db: &rusqlite::Connection, id: &str, name: &str, role: Role) -> rusqlite::Result<bool> {
    // the copies happen only with the user row: one without the other would never be copied again
    let tx = db.unchecked_transaction()?;
    let added = tx.execute(
        "INSERT INTO users(id, name, role, first_seen) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(id) DO NOTHING",
        rusqlite::params![id, name, role.name(), now()],
    )? == 1;
    if added {
        // someone new starts where their role stood, not from nothing. What they saved after an earlier enroll failed
        // (the proxy's user goes on without a row) stays theirs, and must not fail this one.
        tx.execute(
            "INSERT OR IGNORE INTO watch_progress(viewer, history_id, position, updated_at)
             SELECT ?1, history_id, position, updated_at FROM watch_progress WHERE viewer = ?2",
            rusqlite::params![id, role.name()],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO stars(viewer, history_id) SELECT ?1, history_id FROM stars WHERE viewer = ?2",
            rusqlite::params![id, role.name()],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO appearances(viewer, settings) SELECT ?1, settings FROM appearances WHERE viewer = ?2",
            rusqlite::params![id, role.name()],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO now_layouts(viewer, layout) SELECT ?1, layout FROM now_layouts WHERE viewer = ?2",
            rusqlite::params![id, role.name()],
        )?;
    } else {
        tx.execute("UPDATE users SET name = ?2, role = ?3 WHERE id = ?1", rusqlite::params![id, name, role.name()])?;
        // no longer an admin: neither are the browsers and devices they signed in while they were
        if role == Role::Viewer {
            tx.execute("UPDATE sessions SET role = ?2 WHERE user = ?1", [id, role.name()])?;
            // linked, but its token isn't fetched yet
            tx.execute("UPDATE device_codes SET role = ?2 WHERE user = ?1", [id, role.name()])?;
        }
    }
    tx.commit()?;
    Ok(added)
}

/// Whose watch progress, stars and bookmarks a request reads and writes: a single sign-on or proxy user's id (`sso:<sub>`,
/// `proxy:<name>`; the prefix keeps it from ever being a role's), else the role a password logged in as. Locks `db`.
pub fn viewer(s: &St, headers: &HeaderMap) -> String {
    if password(s, "admin_password").is_none() {
        return Role::Admin.name().into();
    }
    if let Some(name) = proxy_user(s, headers) {
        let id = format!("proxy:{name}");
        let db = s.db.lock().unwrap();
        // the header comes with every request, so a known user isn't written again
        let added = match db.query_row("SELECT 1 FROM users WHERE id = ?1", [&id], |_| Ok(())).optional() {
            Ok(Some(())) => Ok(false),
            Ok(None) => enroll(&db, &id, &name, Role::Admin),
            Err(e) => Err(e),
        };
        if let Err(e) = added {
            warn!("Can't add the proxy's user {name}: {e}");
        }
        return id;
    }
    match session(s, headers) {
        Some((_, Some(user), _)) => user,
        Some((role, None, _)) => role.name().into(),
        // a protected install's request without a session (a play link, the login, a session that ended after `guard`
        // let it through) gets the least key, so nothing personal ever lands on the admin's
        None => Role::Viewer.name().into(),
    }
}

/// The `viewer` what is set under Settings › Appearance is kept for; nobody after the viewer password: several people may
/// share it, and one's theme would be everyone's. Locks `db`.
pub fn person(s: &St, headers: &HeaderMap) -> Option<String> {
    Some(viewer(s, headers)).filter(|viewer| viewer != Role::Viewer.name())
}

/// Who is asking (everyone is admin while there is no admin password).
pub fn role_of(s: &St, headers: &HeaderMap) -> Role {
    match password(s, "admin_password") {
        // a session that ended after `guard` let the request through (a viewer logging out) is no admin's
        Some(_) => role(s, headers).unwrap_or(Role::Viewer),
        None => Role::Admin,
    }
}

/// Whether a request `guard` let in still may at the moment it writes something that takes the role `needed`: its session
/// may have ended since, or be only a viewer's. Takes the locked `db`, so that neither happens before what is written next.
pub fn still_allowed(s: &St, db: &rusqlite::Connection, headers: &HeaderMap, needed: Role) -> Result<(), (StatusCode, String)> {
    let protected = db.query_row("SELECT 1 FROM settings WHERE key = 'admin_password' AND value != ''", [], |_| Ok(())).optional();
    if matches!(protected, Ok(None)) || proxy_user(s, headers).is_some() {
        return Ok(());
    }
    match session_in(db, headers) {
        None => Err((StatusCode::UNAUTHORIZED, LOG_IN.into())),
        Some((Role::Viewer, ..)) if needed == Role::Admin => Err((StatusCode::FORBIDDEN, ONLY_WATCH.into())),
        Some(_) => Ok(()),
    }
}

/// Names public DNS doesn't hand out, so no other site can make them point at this server.
const LOCAL_SUFFIXES: [&str; 7] = [".local", ".lan", ".home", ".home.arpa", ".internal", ".localhost", ".fritz.box"];

const UNTRUSTED_HOST: &str = "Tapedeck doesn't answer on this address: add it to ALLOWED_HOSTS";

/// A `Host` (or an `ALLOWED_HOSTS` entry) as a lowercase name without port and trailing dot.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    let name = match host.strip_prefix('[') {
        Some(ipv6) => ipv6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    name.trim_end_matches('.').to_string()
}

/// `ALLOWED_HOSTS`: comma-separated names, e.g. `tapedeck.example.com, nas.tail1234.ts.net`.
pub fn allowed_hosts(list: &str) -> Vec<String> {
    list.split(',').map(host_name).filter(|h| !h.is_empty()).collect()
}

/// Whether a request sent to `host` may reach the API while no login protects it, or while a proxy's header
/// logs it in. A site the user visits could otherwise point a name it owns at this server (DNS rebinding) and
/// use the API as its own, the proxy's header included. IP addresses, names without a dot (`tower`,
/// `localhost`), local-only names and `ALLOWED_HOSTS` can't be taken over that way.
pub fn trusted_host(host: Option<&str>, allowed: &[String]) -> bool {
    // only clients that aren't browsers leave it out
    let Some(host) = host else { return true };
    let name = host_name(host);
    name.parse::<IpAddr>().is_ok()
        || !name.contains('.')
        || LOCAL_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        || allowed.contains(&name)
}

/// Whether a request that changes something comes from another site's page (CSRF): browsers name where it
/// comes from in `Sec-Fetch-Site`, older ones only send `Origin`, which is compared with the host it went to.
/// Clients that aren't browsers (the CLI, mpv, curl) send neither.
pub fn cross_site(method: &Method, headers: &HeaderMap) -> bool {
    if [Method::GET, Method::HEAD, Method::OPTIONS].contains(method) {
        return false;
    }
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        return !matches!(site, "same-origin" | "none");
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return false };
    let target = forwarded(headers, "x-forwarded-host").or(forwarded(headers, "host"));
    !matches!((origin.split_once("://"), target), (Some((_, from)), Some(to)) if from.eq_ignore_ascii_case(to))
}

const LOG_IN: &str = "Log in to continue";
pub const ONLY_WATCH: &str = "Viewers can watch recordings but not change anything";

/// The largest body a route takes (a channel's picture); `guard` reads no more, and of a stranger's request only this much.
pub const MAX_BODY: usize = 10 << 20;
const MAX_OPEN_BODY: usize = 64 << 10;
/// How long a request's body may take to arrive.
const BODY_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 60 });

/// Whether a request may go on, as things stand: `guard` asks when it comes and again once its body is in.
fn admit(s: &St, via_proxy: bool, req: &Parts) -> Result<(), (StatusCode, &'static str)> {
    let protected = password(s, "admin_password").is_some();
    // the proxy answers only for the names it is set up for, so what comes through it needs no check of its own
    let header_from_anywhere = s.proxy_header.is_some() && s.trusted_proxies.is_empty();
    let host = req.headers.get(header::HOST).and_then(|v| v.to_str().ok()).or(req.uri.host());
    if !via_proxy && (!protected || header_from_anywhere) && !trusted_host(host, &s.allowed_hosts) {
        return Err((StatusCode::FORBIDDEN, UNTRUSTED_HOST));
    }
    if cross_site(&req.method, &req.headers) {
        return Err((StatusCode::FORBIDDEN, "Requests from other websites are refused"));
    }
    let role = if protected { role(s, &req.headers) } else { Some(Role::Admin) };
    allowed(protected, role, &req.method, req.uri.path()).map_err(|code| match code {
        StatusCode::UNAUTHORIZED => (code, LOG_IN),
        _ => (code, ONLY_WATCH),
    })
}

/// Whether a request comes through a trusted proxy. Once the proxies are named, their login header counts only from them:
/// it is taken out of any other request.
fn via_proxy(s: &St, req: &mut Parts) -> bool {
    let via_proxy = peer(&req.extensions).is_some_and(|ip| is_proxy(&s.trusted_proxies, ip));
    if let Some(name) = &s.proxy_header
        && !s.trusted_proxies.is_empty()
        && !via_proxy
    {
        req.headers.remove(name.as_str());
    }
    via_proxy
}

/// Sends whoever isn't logged in from a page to the login: the app's frame is in every page's HTML. A browser that follows
/// a link on another site leaves the session cookie out (`SameSite=Strict`), so the login page asks who it is and sends
/// them back.
pub async fn guard_pages(State(s): State<St>, req: Request, next: Next) -> Response {
    let (mut req, body) = req.into_parts();
    via_proxy(&s, &mut req);
    let path = req.uri.path();
    // the scripts, styles and pictures are the login page's too
    let page = path.strip_suffix(".html").or((!path.contains('.')).then_some(path));
    let guarded = page.is_some_and(|page| page != "/login" && page != "/share");
    if guarded && password(&s, "admin_password").is_some() && role(&s, &req.headers).is_none() {
        return login_page(None, req.uri.path_and_query().map_or(path, |asked| asked.as_str())).into_response();
    }
    next.run(Request::from_parts(req, body)).await
}

pub async fn guard(State(s): State<St>, req: Request, next: Next) -> Response {
    let (mut req, body) = req.into_parts();
    let via_proxy = via_proxy(&s, &mut req);
    if let Err(refused) = admit(&s, via_proxy, &req) {
        return refused.into_response();
    }
    // A handler reads the body after this, and its sender can hold it back: past a password change or a sign-out, or
    // until a login protects the server. So the body of what changes something is read here, and the request asked
    // about again once all of it is in. What is open without a login is read here too: whoever reaches the port could
    // otherwise keep connections open for good, until there are no file descriptors left for a capture.
    if req.method == Method::GET || req.method == Method::HEAD {
        return next.run(Request::from_parts(req, body)).await;
    }
    let (limit, too_large) = match open(req.uri.path()) {
        true => (MAX_OPEN_BODY, "The request is larger than 64 KB"),
        false => (MAX_BODY, "The upload is larger than 10 MB"),
    };
    let body = match tokio::time::timeout(BODY_WAIT, axum::body::to_bytes(body, limit)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return (StatusCode::PAYLOAD_TOO_LARGE, too_large).into_response(),
        Err(_) => return (StatusCode::REQUEST_TIMEOUT, "The upload took longer than a minute").into_response(),
    };
    match admit(&s, via_proxy, &req) {
        Ok(()) => next.run(Request::from_parts(req, body.into())).await,
        Err(refused) => refused.into_response(),
    }
}

/// A one-minute admin session for the `tapedeck` command on the server (cli.rs): who can write the
/// database may change everything anyway.
pub fn cli_session(db: &rusqlite::Connection) -> rusqlite::Result<String> {
    let token = random_token();
    db.execute(
        "INSERT INTO sessions(token_hash, role, expires_at) VALUES (?1, 'admin', ?2)",
        rusqlite::params![token_hash(&token), now() + 60],
    )?;
    Ok(token)
}

/// How long a play link stays valid after its last use.
const PLAY_SECS: i64 = 6 * 3600;

/// How many player links a recording has at once. Viewers make them too, so the oldest go when one more is made, and
/// asking for links over and over doesn't fill the table.
const PLAYER_LINKS: i64 = 20;

/// A link that plays one recording without a login, for a player on the viewer's computer (mpv, VLC). Like a session's, only
/// its token's hash is stored.
pub fn play_link(db: &rusqlite::Connection, history_id: i64) -> rusqlite::Result<String> {
    let token = random_token();
    db.execute("DELETE FROM play_links WHERE expires_at <= ?1", [now()])?;
    db.execute(
        "DELETE FROM play_links WHERE history_id = ?1 AND token_hash NOT IN
            (SELECT token_hash FROM play_links WHERE history_id = ?1 ORDER BY created_at DESC LIMIT ?2)",
        rusqlite::params![history_id, PLAYER_LINKS - 1],
    )?;
    db.execute(
        "INSERT INTO play_links(token_hash, history_id, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![token_hash(&token), history_id, now(), now() + PLAY_SECS],
    )?;
    Ok(token)
}

/// How much of its time a player's link has to have used up before a use extends it again.
const EXTEND_AFTER: i64 = 60;

/// The recording a player's link opens, while it is outside the trash, and when the link ends. Using it keeps it valid for
/// longer, so one stays alive while a player streams through it, but no longer than a login lasts: whoever lost theirs keeps
/// no link either.
pub fn play_target(db: &rusqlite::Connection, token: &str) -> rusqlite::Result<Option<(i64, i64)>> {
    let hash = token_hash(token);
    let found: Option<(i64, i64, i64)> = db
        .query_row(
            "SELECT history_id, expires_at, COALESCE(created_at, ?2) FROM play_links
             WHERE token_hash = ?1 AND expires_at > ?2 AND EXISTS(SELECT 1 FROM history h WHERE h.id = play_links.history_id AND h.deleted_at IS NULL)",
            rusqlite::params![hash, now()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((history_id, expires_at, created_at)) = found else { return Ok(None) };
    // not with every request: a player asks for a video in many ranges, and each write waits for the disk
    let extended = (now() + PLAY_SECS).min(created_at + SESSION_SECS);
    if extended - expires_at < EXTEND_AFTER {
        return Ok(Some((history_id, expires_at)));
    }
    db.execute("UPDATE play_links SET expires_at = ?2 WHERE token_hash = ?1", rusqlite::params![hash, extended])?;
    Ok(Some((history_id, extended)))
}

pub fn end_session(db: &rusqlite::Connection, token: &str) -> rusqlite::Result<usize> {
    db.execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash(token)])
}

/// A new session for `role` and, after single sign-on, its user, as a Set-Cookie header value.
fn open_session(db: &rusqlite::Connection, role: Role, user: Option<&str>, headers: &HeaderMap) -> rusqlite::Result<String> {
    let token = random_token();
    db.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])?;
    db.execute(
        "INSERT INTO sessions(token_hash, role, user, expires_at) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![token_hash(&token), role.name(), user, now() + SESSION_SECS],
    )?;
    Ok(format!("session={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_SECS}{}", secure(headers)))
}

/// The first value of a header a reverse proxy sets, e.g. `X-Forwarded-Proto: https, http`.
fn forwarded<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()).map(str::trim)
}

/// `; Secure` when the browser came over HTTPS, as the proxy in front says. Over plain HTTP (in a LAN) the browser
/// would drop a secure cookie, and a forged header only makes the caller's own cookie stricter, so it needs no trust.
pub fn secure(headers: &HeaderMap) -> &'static str {
    if forwarded(headers, "x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https")) { "; Secure" } else { "" }
}

fn failed(code: StatusCode, msg: impl ToString) -> Response {
    (code, msg.to_string()).into_response()
}

pub const WRONG_PASSWORD: &str = "Wrong password";

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

/// Password checks running at once: each is a PBKDF2 hash (about 0.1 s of CPU), so a burst of logins queues up
/// here instead of taking every core.
static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// What the password belongs to, of those `stored` with their hashes, and the hash it matched.
pub async fn check_password<T: Send + 'static>(given: String, stored: Vec<(T, String)>) -> Option<(T, String)> {
    let turn = CHECKS.acquire().await.expect("never closed");
    // the turn goes with the hash: a request dropped while it runs must not let the next one start beside it
    let found = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        stored.into_iter().find(|(_, hash)| verify_password(&given, hash))
    });
    found.await.expect("a password check panicked")
}

/// One try at a password. It counts as a failure before the check, so the requests that come while it runs see it; while a
/// client is locked none get through, so one attempt per lock is the one that starts it.
pub struct Attempt {
    client: IpAddr,
    from: String,
    /// When the failure before this one was.
    before: i64,
    /// How many there are with this one, and when it was.
    counted: (u32, i64),
    locks: bool,
}

impl Attempt {
    pub fn start(s: &St, headers: &HeaderMap, extensions: &Extensions) -> Result<Attempt, (StatusCode, String)> {
        let address = client_address(peer(extensions), headers, &s.trusted_proxies);
        let mut all = s.login_failures.lock().unwrap();
        // a day later a client starts over, so the list stays as long as one day's attempts
        all.retain(|_, (_, at)| now() - *at < 86400);
        let f = all.entry(client(address)).or_default();
        if locked(f.0, f.1, now()) {
            return Err((StatusCode::TOO_MANY_REQUESTS, "Too many wrong passwords. Try again in 10 minutes.".into()));
        }
        let before = f.1;
        *f = (f.0 + 1, now());
        Ok(Attempt { client: client(address), from: shown_address(address), before, counted: *f, locks: locked(f.0, f.1, now()) })
    }

    pub fn failed(&self, s: &St) {
        warn!("Wrong password from {}", self.from);
        if self.locks {
            s.activity("login_locked", "", None, format!("Logins from {} locked for 10 minutes after too many wrong passwords", self.from));
        }
    }

    /// Takes back only this attempt: whoever knows a lesser password could otherwise reset the count between guesses at the
    /// admin's. Its time goes too, or it would start a lock (and keep the count from expiring) as if it had failed; but not
    /// if others came while it was checked, or the time before it would let those expire.
    pub fn take_back(&self, s: &St) {
        if let Some(f) = s.login_failures.lock().unwrap().get_mut(&self.client) {
            if *f == self.counted {
                f.1 = self.before;
            }
            f.0 = f.0.saturating_sub(1);
        }
    }
}

/// A password login's session, unless the password was changed while it was checked: the change ended every session,
/// and the old password must not open one after it.
fn session_while_current(s: &St, key: &str, hash: &str, role: Role, headers: &HeaderMap) -> rusqlite::Result<Option<String>> {
    let db = s.db.lock().unwrap();
    let current = db.query_row("SELECT 1 FROM settings WHERE key = ?1 AND value = ?2", [key, hash], |_| Ok(())).optional()?;
    current.map(|()| open_session(&db, role, None, headers)).transpose()
}

/// Who a login came from, for the log: the client's own address, not the /64 its failures count under.
fn shown_address(address: Option<IpAddr>) -> String {
    address.map_or("an unknown address".into(), |ip| ip.to_string())
}

pub async fn login(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Json(b): Json<Login>) -> Response {
    let attempt = match Attempt::start(&s, &headers, &extensions) {
        Ok(attempt) => attempt,
        Err(locked) => return locked.into_response(),
    };
    let stored = [("admin_password", Role::Admin), ("viewer_password", Role::Viewer)]
        .into_iter()
        .filter_map(|(key, role)| Some(((role, key), password(&s, key)?)))
        .collect();
    let entered = match check_password(b.password, stored).await {
        Some(((role, key), hash)) => session_while_current(&s, key, &hash, role, &headers).map(|cookie| cookie.map(|c| (role, c))),
        None => Ok(None),
    };
    let (role, cookie) = match entered {
        Ok(Some(entered)) => entered,
        Ok(None) => {
            attempt.failed(&s);
            return failed(StatusCode::UNAUTHORIZED, WRONG_PASSWORD);
        }
        Err(e) => return failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    info!("Logged in as {} from {} with the password", role.name(), attempt.from);
    match role {
        Role::Admin => drop(s.login_failures.lock().unwrap().remove(&attempt.client)),
        Role::Viewer => attempt.take_back(&s),
    }
    ([(header::SET_COOKIE, cookie)], Json(json!({ "role": role }))).into_response()
}

/// The push subscription of the browser that logs out.
#[derive(Deserialize)]
pub struct Leaving {
    endpoint: String,
}

/// Ends the session, and with it the notifications to the browser that had it: whoever logs in there next isn't who they
/// were for. The browser is logged out even where that can't be written, but told.
pub async fn logout(State(s): State<St>, headers: HeaderMap, leaving: Option<Json<Leaving>>) -> Response {
    // open without a login, which has no notifications to end
    let person = role(&s, &headers).map(|_| viewer(&s, &headers));
    let ended = {
        let db = s.db.lock().unwrap();
        let push = leaving.zip(person).map_or(Ok(0), |(Json(b), person)| {
            db.execute("DELETE FROM push_subscriptions WHERE endpoint = ?1 AND viewer = ?2", [b.endpoint, person])
        });
        session_token(&headers).map_or(Ok(0), |token| end_session(&db, token)).and(push)
    };
    let cleared = [(header::SET_COOKIE, format!("session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}", secure(&headers)))];
    match ended {
        Ok(_) => (cleared, StatusCode::NO_CONTENT).into_response(),
        Err(e) => (cleared, failed(StatusCode::INTERNAL_SERVER_ERROR, e)).into_response(),
    }
}

/// Whether the share links outlive what ends the sessions: an admin may have given them to people who are to keep them.
#[derive(Deserialize)]
pub struct Shares {
    #[serde(default)]
    keep_shares: bool,
}

impl Shares {
    pub const ENDED: Shares = Shares { keep_shares: false };
}

/// Ends what outlives a session: the links for players, which their holders may have passed on, the share links unless
/// they are kept, the devices that get notifications, and the codes of devices waiting to be linked, which become
/// sessions once confirmed.
fn end_handed_out(db: &rusqlite::Connection, shares: &Shares) -> rusqlite::Result<()> {
    if !shares.keep_shares {
        db.execute("DELETE FROM share_items", [])?;
    }
    db.execute_batch("DELETE FROM play_links; DELETE FROM push_subscriptions; DELETE FROM device_codes;")
}

/// Ends every session but the caller's and what was handed out (`end_handed_out`), e.g. after logging in on a borrowed
/// device.
pub async fn sign_out_others(State(s): State<St>, headers: HeaderMap, Query(shares): Query<Shares>) -> Response {
    let mine = session_token(&headers).map(token_hash).unwrap_or_default();
    let db = s.db.lock().unwrap();
    match end_handed_out(&db, &shares).and_then(|_| db.execute("DELETE FROM sessions WHERE token_hash != ?1", [mine])) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Serialize)]
pub struct Me {
    role: Option<Role>,
    protected: bool,
    viewer_password_set: bool,
    /// The single sign-on button's name, while it is on.
    oidc: Option<String>,
    /// Who logged in through single sign-on or the proxy; a password login has no name.
    name: Option<String>,
    /// `AppState::old_image`, for admins: they can change where the image comes from.
    old_image: bool,
}

pub async fn me(State(s): State<St>, headers: HeaderMap) -> Json<Me> {
    let protected = password(&s, "admin_password").is_some();
    let (role, name) = match proxy_user(&s, &headers) {
        Some(name) => (Some(Role::Admin), Some(name)),
        None if !protected => (Some(Role::Admin), None),
        None => session(&s, &headers).map_or((None, None), |(role, _, name)| (Some(role), name)),
    };
    let oidc = oidc_on(&s.db.lock().unwrap()).map(|c| c.name);
    let old_image = s.old_image && role == Some(Role::Admin);
    Json(Me { role, name, protected, viewer_password_set: password(&s, "viewer_password").is_some(), oidc, old_image })
}

/// Absent: unchanged, empty: removed, else the new password.
#[derive(Deserialize)]
pub struct Passwords {
    admin: Option<String>,
    viewer: Option<String>,
}

/// Sets or removes the passwords (admins only, see `allowed`). Removing the admin password removes the
/// viewer password too and ends every session. A new admin password ends the other sessions and logs the
/// caller in, so turning protection on doesn't lock them out. Changing the viewer password ends the viewers' sessions.
pub async fn set_passwords(State(s): State<St>, headers: HeaderMap, Query(shares): Query<Shares>, Json(b): Json<Passwords>) -> Response {
    let too_short = |p: &Option<String>| p.as_deref().is_some_and(|p| !p.is_empty() && p.chars().count() < 8);
    if too_short(&b.admin) || too_short(&b.viewer) {
        return failed(StatusCode::BAD_REQUEST, "Passwords need at least 8 characters");
    }
    let admin_after = match b.admin.as_deref() {
        Some(p) => !p.is_empty(),
        None => password(&s, "admin_password").is_some(),
    };
    if b.viewer.as_deref().is_some_and(|p| !p.is_empty()) && !admin_after {
        return failed(StatusCode::BAD_REQUEST, "Set an admin password first");
    }
    // hashed before anything changes: the old password must not log in, hand out a link or link a device in between.
    // Off the runtime's threads, as a login's check is: a hash is made to take its time.
    let (viewer, admin) = (b.viewer.clone(), b.admin.clone());
    let hashed = tokio::task::spawn_blocking(move || {
        let hash = |p: &String| if p.is_empty() { String::new() } else { hash_password(p) };
        (viewer.as_ref().map(hash), admin.as_ref().map(hash))
    });
    let (viewer, admin) = hashed.await.expect("hashing a password panicked");
    let db = s.db.lock().unwrap();
    // the hash took its time, and another change may have ended the session that asked for this one
    if let Err(refused) = still_allowed(&s, &db, &headers, Role::Admin) {
        return refused.into_response();
    }
    let saved = (|| -> rusqlite::Result<Option<String>> {
        let tx = db.unchecked_transaction()?;
        if let Some(v) = &viewer {
            tx.execute(SET_SETTING, ["viewer_password", v])?;
            tx.execute("DELETE FROM sessions WHERE role = 'viewer'", [])?;
        }
        if let Some(a) = &admin {
            tx.execute(SET_SETTING, ["admin_password", a])?;
            if a.is_empty() {
                tx.execute(SET_SETTING, ["viewer_password", ""])?;
            }
            tx.execute("DELETE FROM sessions", [])?;
        }
        end_handed_out(&tx, &shares)?;
        let cookie = admin.as_ref().filter(|a| !a.is_empty()).map(|_| open_session(&tx, Role::Admin, None, &headers)).transpose()?;
        tx.commit()?;
        Ok(cookie)
    })();
    match saved {
        Ok(Some(cookie)) => ([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// A code to type on another device: eight of `CODE_LETTERS`, as `KQ7F-M2XD`.
fn user_code() -> String {
    let mut bytes = [0u8; 8];
    SystemRandom::new().fill(&mut bytes).expect("no randomness");
    let letters: String = bytes.iter().map(|b| CODE_LETTERS[*b as usize % CODE_LETTERS.len()] as char).collect();
    format!("{}-{}", &letters[..4], &letters[4..])
}

/// A code as typed (lowercase, spaces, without its dash) as `user_code` writes it.
fn typed_code(code: &str) -> String {
    let letters: String = code.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    if letters.len() == 8 { format!("{}-{}", &letters[..4], &letters[4..]) } else { letters }
}

#[derive(Deserialize)]
pub struct NewDevice {
    name: String,
}

/// A device asks to be linked (RFC 8628's device authorization): it shows the code, someone logged in confirms it on
/// `/link`, and the device fetches its token with `device_token`. Only where there is a login to link it to.
pub async fn device_code(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Json(b): Json<NewDevice>) -> Response {
    if password(&s, "admin_password").is_none() {
        return failed(StatusCode::NOT_FOUND, "Devices can be linked once an admin password is set");
    }
    let name = clean_name(&b.name);
    if name.is_empty() {
        return failed(StatusCode::BAD_REQUEST, "Name the device");
    }
    let (device_code, code) = (random_token(), user_code());
    let from = client(client_address(peer(&extensions), &headers, &s.trusted_proxies)).to_string();
    let added = (|| -> rusqlite::Result<bool> {
        let db = s.db.lock().unwrap();
        db.execute("DELETE FROM device_codes WHERE expires_at <= ?1", [now()])?;
        let waiting = "SELECT COUNT(*), COALESCE(SUM(address = ?1), 0) FROM device_codes";
        let (all, theirs): (i64, i64) = db.query_row(waiting, [&from], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if all >= OPEN_CODES || theirs >= OPEN_CODES_EACH {
            return Ok(false);
        }
        db.execute(
            "INSERT INTO device_codes(device_hash, user_code, name, expires_at, address) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![token_hash(&device_code), code, name, now() + CODE_SECS, from],
        )?;
        Ok(true)
    })();
    let link = format!("{}/link", origin(&headers));
    let answer = json!({
        "device_code": device_code, "user_code": code, "verification_uri": link,
        "verification_uri_complete": format!("{link}?code={code}"), "expires_in": CODE_SECS, "interval": POLL_SECS,
    });
    match added {
        Ok(true) => Json(answer).into_response(),
        Ok(false) => failed(StatusCode::TOO_MANY_REQUESTS, "Too many devices are waiting to be linked. Try again in 10 minutes."),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// A waiting code's `name, expires_at, role, user, denied, polled_at`.
type Waiting = (String, i64, Option<String>, Option<String>, bool, i64);

#[derive(Deserialize)]
pub struct DeviceToken {
    device_code: String,
}

/// Where a device's code stands: RFC 8628's errors until someone confirmed it, then the device's token, once.
pub async fn device_token(State(s): State<St>, Json(b): Json<DeviceToken>) -> Response {
    let hash = token_hash(&b.device_code);
    let error = |code: &str| (StatusCode::BAD_REQUEST, Json(json!({ "error": code }))).into_response();
    let db = s.db.lock().unwrap();
    let row: rusqlite::Result<Option<Waiting>> = db
        .query_row("SELECT name, expires_at, role, user, denied, polled_at FROM device_codes WHERE device_hash = ?1", [&hash], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .optional();
    let (name, expires_at, role, user, denied, polled_at) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return error("expired_token"),
        Err(e) => return failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let done = || db.execute("DELETE FROM device_codes WHERE device_hash = ?1", [&hash]);
    if expires_at <= now() || denied {
        let _ = done();
        return error(if denied { "access_denied" } else { "expired_token" });
    }
    let Some(role) = role else {
        let _ = db.execute("UPDATE device_codes SET polled_at = ?2 WHERE device_hash = ?1", rusqlite::params![hash, now()]);
        return error(if now() - polled_at < POLL_SECS - 1 { "slow_down" } else { "authorization_pending" });
    };
    let token = random_token();
    let linked = db
        .execute(
            "INSERT INTO sessions(token_hash, role, user, device, created_at, last_used, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            rusqlite::params![token_hash(&token), role, user, name, now(), now() + DEVICE_SECS],
        )
        .and_then(|_| done());
    match linked {
        Ok(_) => Json(json!({ "access_token": token, "token_type": "Bearer" })).into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct Confirm {
    code: String,
    /// The role an admin gives the device; a viewer's is a viewer's.
    role: Option<Role>,
}

/// The name of the device waiting with `code`, for someone logged in. A wrong code counts like a wrong password, so
/// the codes waiting can't be guessed.
fn waiting(s: &St, headers: &HeaderMap, extensions: &Extensions, code: &str) -> Result<String, (StatusCode, String)> {
    if role(s, headers).is_none() {
        return Err((StatusCode::UNAUTHORIZED, LOG_IN.into()));
    }
    let client = client(client_address(peer(extensions), headers, &s.trusted_proxies));
    if s.login_failures.lock().unwrap().get(&client).is_some_and(|f| locked(f.0, f.1, now())) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "Too many wrong codes. Try again in 10 minutes.".into()));
    }
    let name = s.db.lock().unwrap().query_row(
        "SELECT name FROM device_codes WHERE user_code = ?1 AND expires_at > ?2 AND role IS NULL AND NOT denied",
        rusqlite::params![typed_code(code), now()],
        |r| r.get::<_, String>(0),
    );
    match name.optional() {
        Ok(Some(name)) => Ok(name),
        Ok(None) => {
            let mut all = s.login_failures.lock().unwrap();
            let f = all.entry(client).or_default();
            *f = (f.0 + 1, now());
            Err((StatusCode::NOT_FOUND, "No device is waiting with this code".into()))
        }
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

/// Which device a code on `/link` belongs to, before it is confirmed.
pub async fn device_check(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Json(b): Json<Confirm>) -> Response {
    match waiting(&s, &headers, &extensions, &b.code) {
        Ok(name) => Json(json!({ "name": name })).into_response(),
        Err((code, why)) => failed(code, why),
    }
}

/// Links the device: it gets the role (an admin's pick, a viewer by default; a viewer links only viewers) and the person
/// who confirmed it, so its watch progress and stars are theirs.
pub async fn device_approve(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Json(b): Json<Confirm>) -> Response {
    let name = match waiting(&s, &headers, &extensions, &b.code) {
        Ok(name) => name,
        Err((code, why)) => return failed(code, why),
    };
    let role = if role_of(&s, &headers) == Role::Admin { b.role.unwrap_or(Role::Viewer) } else { Role::Viewer };
    let person = viewer(&s, &headers);
    let user = Some(person).filter(|p| p != Role::Admin.name() && p != Role::Viewer.name());
    let linked = s.db.lock().unwrap().execute(
        "UPDATE device_codes SET role = ?2, user = ?3 WHERE user_code = ?1",
        rusqlite::params![typed_code(&b.code), role.name(), user],
    );
    match linked {
        Ok(_) => {
            info!("Device {name} linked as {}", role.name());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Turns the device away: its next question for the token is answered `access_denied`.
pub async fn device_deny(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Json(b): Json<Confirm>) -> Response {
    if let Err((code, why)) = waiting(&s, &headers, &extensions, &b.code) {
        return failed(code, why);
    }
    match s.db.lock().unwrap().execute("UPDATE device_codes SET denied = 1 WHERE user_code = ?1", [typed_code(&b.code)]) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// A linked device as Settings lists it; `user` is the name of who linked it with single sign-on or a proxy's login.
#[derive(Serialize)]
pub struct Device {
    id: i64,
    name: String,
    role: Role,
    user: Option<String>,
    created_at: Option<i64>,
    last_used: Option<i64>,
}

pub async fn devices(State(s): State<St>) -> Response {
    let db = s.db.lock().unwrap();
    let listed = db
        .prepare(
            "SELECT s.rowid, s.device, s.role, u.name, s.created_at, s.last_used FROM sessions s LEFT JOIN users u ON u.id = s.user
             WHERE s.device IS NOT NULL AND s.expires_at > ?1 ORDER BY s.created_at DESC",
        )
        .and_then(|mut q| {
            q.query_map([now()], |r| {
                let role: String = r.get(2)?;
                Ok(Device {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: if role == "admin" { Role::Admin } else { Role::Viewer },
                    user: r.get(3)?,
                    created_at: r.get(4)?,
                    last_used: r.get(5)?,
                })
            })?
            .collect()
        });
    match listed {
        Ok(devices) => Json::<Vec<Device>>(devices).into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Ends a linked device's token; it has to be linked again.
pub async fn remove_device(State(s): State<St>, axum::extract::Path(id): axum::extract::Path<i64>) -> Response {
    match s.db.lock().unwrap().execute("DELETE FROM sessions WHERE rowid = ?1 AND device IS NOT NULL", [id]) {
        Ok(0) => failed(StatusCode::NOT_FOUND, "No such device"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failed(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub const OIDC_KEYS: [&str; 7] =
    ["oidc_issuer", "oidc_client_id", "oidc_client_secret", "oidc_name", "oidc_groups_claim", "oidc_admin_group", "oidc_viewer_group"];

/// Single sign-on through any OpenID Connect provider; group membership decides the role.
#[derive(Serialize, Deserialize)]
pub struct Oidc {
    issuer: String,
    client_id: String,
    /// Write-only: empty keeps the stored one.
    #[serde(default, skip_serializing)]
    client_secret: String,
    #[serde(default, skip_deserializing)]
    client_secret_set: bool,
    /// The login button's "Log in with …".
    name: String,
    groups_claim: String,
    admin_group: String,
    viewer_group: String,
}

impl Oidc {
    /// What decides whom it lets in; the button's name and the secret don't.
    fn admits(&self) -> [&str; 5] {
        [&self.issuer, &self.client_id, &self.groups_claim, &self.admin_group, &self.viewer_group]
    }
}

fn oidc(db: &rusqlite::Connection) -> Oidc {
    let get = |key: &str| setting_in(db, &format!("oidc_{key}")).unwrap_or_default();
    let or = |value: String, default: &str| if value.is_empty() { default.to_string() } else { value };
    let client_secret = get("client_secret");
    Oidc {
        issuer: get("issuer"),
        client_id: get("client_id"),
        client_secret_set: !client_secret.is_empty(),
        client_secret,
        name: or(get("name"), "SSO"),
        groups_claim: or(get("groups_claim"), "groups"),
        admin_group: get("admin_group"),
        viewer_group: get("viewer_group"),
    }
}

/// Only next to an admin password, which stays the way in when the provider is down.
fn oidc_on(db: &rusqlite::Connection) -> Option<Oidc> {
    let c = oidc(db);
    let complete = !c.issuer.is_empty() && !c.client_id.is_empty() && !c.admin_group.is_empty();
    (complete && setting_in(db, "admin_password").is_some_and(|p| !p.is_empty())).then_some(c)
}

pub async fn get_oidc(State(s): State<St>) -> Json<Oidc> {
    Json(oidc(&s.db.lock().unwrap()))
}

/// Why single sign-on can't be turned on with these values, before its provider is asked.
pub fn oidc_refused(s: &St, issuer: &str, client_id: &str, admin_group: &str) -> Option<&'static str> {
    if password(s, "admin_password").is_none() {
        return Some("Set an admin password first");
    }
    if client_id.is_empty() || admin_group.is_empty() {
        return Some("Single sign-on needs a client ID and an admin group");
    }
    crate::metadata_url(issuer).then_some(crate::METADATA_REFUSED)
}

/// Saves the settings of `OIDC_KEYS` in `rows`. Another provider, client or group lets in other people, so whoever single
/// sign-on let in so far is signed out, all but the one asking, and keeps no link but the `shares` left. The devices they get notifications on
/// or are linking work only while they are signed in.
pub fn save_oidc(s: &St, headers: &HeaderMap, rows: &[(&str, String)], shares: &Shares) -> Result<(), (StatusCode, String)> {
    let db = s.db.lock().unwrap();
    // what comes before this takes its time (the provider's answer, a backup's key), past a new password or a sign-out,
    // and what is saved here logs its users in as admins from then on
    still_allowed(s, &db, headers, Role::Admin)?;
    let save = || -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        let before = oidc(&tx);
        for (key, value) in rows {
            tx.execute(SET_SETTING, [*key, value])?;
        }
        if oidc(&tx).admits() != before.admits() {
            let mine = session_token(headers).map(token_hash).unwrap_or_default();
            tx.execute("DELETE FROM sessions WHERE user GLOB 'sso:*' AND token_hash != ?1", [mine])?;
            // a link doesn't say who made it: all of them go, unless single sign-on hasn't let anyone in yet
            let tables = if shares.keep_shares { &["play_links"][..] } else { &["play_links", "share_items"] };
            for table in tables {
                tx.execute(&format!("DELETE FROM {table} WHERE EXISTS(SELECT 1 FROM users WHERE id GLOB 'sso:*')"), [])?;
            }
        }
        tx.commit()
    };
    save().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Saves the setup; an empty issuer turns single sign-on off.
pub async fn put_oidc(State(s): State<St>, headers: HeaderMap, Query(shares): Query<Shares>, Json(b): Json<Oidc>) -> Response {
    let issuer = b.issuer.trim();
    if !issuer.is_empty() {
        if let Some(why) = oidc_refused(&s, issuer, b.client_id.trim(), b.admin_group.trim()) {
            return failed(StatusCode::BAD_REQUEST, why);
        }
        if let Err(e) = discover(&s, issuer).await {
            return failed(StatusCode::BAD_REQUEST, e);
        }
    }
    let mut rows = vec![
        ("oidc_issuer", issuer.to_string()),
        ("oidc_client_id", b.client_id.trim().to_string()),
        ("oidc_name", b.name.trim().to_string()),
        ("oidc_groups_claim", b.groups_claim.trim().to_string()),
        ("oidc_admin_group", b.admin_group.trim().to_string()),
        ("oidc_viewer_group", b.viewer_group.trim().to_string()),
    ];
    if !b.client_secret.trim().is_empty() {
        rows.push(("oidc_client_secret", b.client_secret.trim().to_string()));
    }
    match save_oidc(&s, &headers, &rows, &shares) {
        Ok(()) => get_oidc(State(s)).await.into_response(),
        Err(refused) => refused.into_response(),
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: Option<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

/// Whether what `url` answers is the provider's word: it comes over TLS, or from this machine itself (a loopback
/// address), where nobody is in between. The ID token's signature isn't checked, so nothing else tells the provider
/// from someone on the way to it.
fn provider_only(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return false };
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    url.scheme() == "https" || (url.scheme() == "http" && host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

async fn discover(s: &St, issuer: &str) -> Result<Discovery, String> {
    let issuer = issuer.trim_end_matches('/');
    if !provider_only(issuer) {
        return Err("The issuer URL must start with https://".into());
    }
    let url = format!("{issuer}/.well-known/openid-configuration");
    let res = s.http.get(&url).send().await.and_then(|r| r.error_for_status()).map_err(|e| format!("Can't read {url}: {e}"))?;
    let d: Discovery = res.json().await.map_err(|e| format!("{url} is not an OpenID configuration: {e}"))?;
    // OIDC Discovery 4.3: an ID token's `iss` is compared with the document's, so that has to be the issuer set up here
    if d.issuer.trim_end_matches('/') != issuer {
        return Err(format!("The provider at this address calls itself {}: enter that as the issuer URL", d.issuer));
    }
    // Tapedeck asks these itself; the provider names them
    let asked = [Some(&d.token_endpoint), d.userinfo_endpoint.as_ref()];
    if asked.into_iter().flatten().any(|e| crate::metadata_url(e)) {
        return Err(crate::METADATA_REFUSED.into());
    }
    if !asked.into_iter().flatten().all(|e| provider_only(e)) {
        return Err("The provider's token and user info addresses must start with https://".into());
    }
    Ok(d)
}

/// The scheme and host a request was sent to, as the proxy in front says.
pub fn origin(headers: &HeaderMap) -> String {
    let proto = forwarded(headers, "x-forwarded-proto").unwrap_or("http");
    let host = forwarded(headers, "x-forwarded-host").or(forwarded(headers, "host")).unwrap_or("localhost");
    format!("{proto}://{host}")
}

/// Where the provider sends the browser back to; the provider only accepts the address registered with it.
fn redirect_uri(headers: &HeaderMap) -> String {
    format!("{}/api/auth/oidc/callback", origin(headers))
}

// Lax, since the provider's redirect back is a cross-site navigation; it lives only as long as one login.
const OIDC_COOKIE: &str = "HttpOnly; SameSite=Lax; Path=/api/auth/oidc";

/// What the login page may say about a failed single sign-on: Tapedeck's own words only, so neither the provider nor
/// someone sending a link can put text of theirs there. The details are in the log. The login page knows the same list.
const SSO_ERRORS: [&str; 8] = [
    "Single sign-on is off",
    "The login took too long. Try again.",
    "This login was started in another browser. Try again.",
    "The provider refused the login",
    "Your account is in neither the admin nor the viewer group",
    "The provider's ID token names no user",
    "The provider's user info is for another user",
    SSO_FAILED,
];

const SSO_FAILED: &str = "Single sign-on failed. The server's log says why.";

/// Where a login may lead afterwards: a page of this app, whatever `next` says. To a browser, `/\host` and `/<tab>/host`
/// are another site, and so is `/.//host` once its dots are resolved. The login page has the same rule (`loginTarget`).
fn login_target(next: &str) -> String {
    let resolved = reqwest::Url::parse("http://x").unwrap().join(next);
    let path = resolved.as_ref().ok().and_then(|url| url.as_str().strip_prefix("http://x"));
    path.filter(|path| path.starts_with('/') && !path.starts_with("//")).unwrap_or("/").to_string()
}

/// The login page with what it may say about `error`, which the caller has logged; details after a colon stay there. The
/// next login from there still leads to `next`.
fn to_login(error: &str, next: &str) -> Redirect {
    let says = |known: &str| error.strip_prefix(known).is_some_and(|rest| rest.is_empty() || rest.starts_with(": "));
    login_page(Some(SSO_ERRORS.iter().find(|known| says(known)).unwrap_or(&SSO_FAILED)), next)
}

fn login_page(error: Option<&str>, next: &str) -> Redirect {
    let mut url = reqwest::Url::parse("http://x/login").unwrap();
    if let Some(error) = error {
        url.query_pairs_mut().append_pair("error", error);
    }
    if !next.is_empty() {
        url.query_pairs_mut().append_pair("next", next);
    }
    Redirect::to(&format!("/login?{}", url.query().unwrap_or_default()))
}

#[derive(Deserialize)]
pub struct Start {
    /// The page the login was for, which the login page got as its `next`.
    #[serde(default)]
    next: String,
}

/// Logs why a single sign-on failed. No login is needed to get here, so a client gets a few lines, not all of the log.
fn log_sso_failure(s: &St, address: Option<IpAddr>, e: &str) {
    let mut all = s.sso_failures.lock().unwrap();
    all.retain(|_, (_, at)| now() - *at < 86400);
    let f = all.entry(client(address)).or_default();
    if !locked(f.0, f.1, now()) {
        *f = (f.0 + 1, now());
        warn!("Single sign-on failed from {}: {e}", shown_address(address));
    }
}

/// Sends the browser to the provider (authorization code flow with PKCE).
pub async fn oidc_start(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Query(Start { next }): Query<Start>) -> Response {
    let on = oidc_on(&s.db.lock().unwrap());
    let Some(c) = on else { return to_login("Single sign-on is off", &next).into_response() };
    let refused = |e: &str| {
        log_sso_failure(&s, client_address(peer(&extensions), &headers, &s.trusted_proxies), e);
        to_login(e, &next).into_response()
    };
    let d = match discover(&s, &c.issuer).await {
        Ok(d) => d,
        Err(e) => return refused(&e),
    };
    let (state, verifier, nonce) = (random_token(), random_token(), random_token());
    let challenge = B64URL.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    // Authelia only hands out groups for this scope; others don't know it
    let scope = if d.scopes_supported.iter().any(|x| x == "groups") { "openid profile groups" } else { "openid profile" };
    let params = [
        ("response_type", "code"),
        ("client_id", &c.client_id),
        ("redirect_uri", &redirect_uri(&headers)),
        ("scope", scope),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    let Ok(url) = reqwest::Url::parse_with_params(&d.authorization_endpoint, params) else {
        return refused("The provider's authorization endpoint is not a URL");
    };
    // a browser drops a cookie of more than 4 KB, and the login would fail with it
    let next = B64URL.encode(if next.len() <= 2000 { &next } else { "" });
    let cookie = format!("oidc={state}.{verifier}.{nonce}.{next}; {OIDC_COOKIE}; Max-Age=600{}", secure(&headers));
    ([(header::SET_COOKIE, cookie)], Redirect::to(url.as_str())).into_response()
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// The provider's redirect back: logs the browser in, or sends it to the login page with the reason.
pub async fn oidc_callback(State(s): State<St>, headers: HeaderMap, extensions: Extensions, Query(q): Query<Callback>) -> Response {
    let clear = format!("oidc=; {OIDC_COOKIE}; Max-Age=0{}", secure(&headers));
    let next = cookie(&headers, "oidc").and_then(|c| String::from_utf8(B64URL.decode(c.rsplit('.').next()?).ok()?).ok());
    let next = next.unwrap_or_default();
    // nothing to log while it is off: anyone can ask, and each line pushes older ones out of the log
    let on = oidc_on(&s.db.lock().unwrap());
    let Some(c) = on else {
        return ([(header::SET_COOKIE, clear)], to_login("Single sign-on is off", &next)).into_response();
    };
    let address = client_address(peer(&extensions), &headers, &s.trusted_proxies);
    match oidc_login(&s, &c, &headers, q).await {
        Ok((role, name, session)) => {
            info!("Logged in as {name} ({}) from {} with single sign-on", role.name(), shown_address(address));
            let cookies = AppendHeaders([(header::SET_COOKIE, session), (header::SET_COOKIE, clear)]);
            (cookies, Redirect::to(&login_target(&next))).into_response()
        }
        Err(e) => {
            log_sso_failure(&s, address, &e);
            ([(header::SET_COOKIE, clear)], to_login(&e, &next)).into_response()
        }
    }
}

#[derive(Deserialize)]
struct Tokens {
    id_token: String,
    access_token: String,
}

/// The role and name a login through the provider gets, and the session's cookie.
async fn oidc_login(s: &St, c: &Oidc, headers: &HeaderMap, q: Callback) -> Result<(Role, String, String), String> {
    if let Some(e) = q.error_description.or(q.error) {
        return Err(format!("The provider refused the login: {}", e.chars().take(200).collect::<String>()));
    }
    let started = cookie(headers, "oidc").ok_or("The login took too long. Try again.")?;
    let [state, verifier, nonce, _next] = started.split('.').collect::<Vec<_>>()[..] else {
        return Err("The login took too long. Try again.".into());
    };
    if q.state.as_deref() != Some(state) {
        return Err("This login was started in another browser. Try again.".into());
    }
    let code = q.code.ok_or("The provider sent no code")?;
    let d = discover(s, &c.issuer).await?;
    let redirect = redirect_uri(headers);
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("code_verifier", verifier),
        ("client_id", &c.client_id),
    ];
    if !c.client_secret.is_empty() {
        form.push(("client_secret", &c.client_secret));
    }
    let res = s.http.post(&d.token_endpoint).form(&form).send().await.map_err(|e| format!("Can't reach the provider: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("The provider didn't accept the login: {}", res.text().await.unwrap_or_default()));
    }
    let tokens: Tokens = res.json().await.map_err(|e| format!("The provider sent no ID token: {e}"))?;
    // ponytail: the signature isn't checked, which OIDC Core 3.1.3.7 allows for an ID token fetched over TLS straight
    // from the token endpoint (`discover` takes no other). If one ever comes through the browser, verify it against the
    // provider's jwks_uri.
    let claims = id_token_claims(&tokens.id_token).ok_or("The provider's ID token is not a JWT")?;
    check_id_token(&claims, &d.issuer, &c.client_id, nonce, now())?;
    let sub = claim_sub(&claims).ok_or("The provider's ID token names no user")?;
    let mut groups = claim_groups(&claims, &c.groups_claim);
    if groups.is_empty()
        && let Some(url) = &d.userinfo_endpoint
    {
        let res = s.http.get(url).bearer_auth(&tokens.access_token).send().await.and_then(|r| r.error_for_status());
        let info: Value = res.map_err(|e| format!("Can't read the user info: {e}"))?.json().await.map_err(|e| e.to_string())?;
        // OIDC Core 5.3.2: an answer about someone else must not decide this user's role
        if info["sub"].as_str() != Some(sub) {
            return Err("The provider's user info is for another user".into());
        }
        groups = claim_groups(&info, &c.groups_claim);
    }
    let (user, name) = (format!("sso:{sub}"), user_name(&claims));
    // The provider answers when it likes, past the moment an admin turned it off or put another in its place. Asked and
    // logged in under one lock, so that nothing changes in between.
    let db = s.db.lock().unwrap();
    if oidc_on(&db).is_none_or(|current| current.admits() != c.admits()) {
        return Err("Single sign-on was turned off or changed during the login".into());
    }
    let Some(role) = oidc_role(&groups, &c.admin_group, &c.viewer_group) else {
        // out of both groups: neither do the browsers and devices they signed in before stay
        db.execute("DELETE FROM sessions WHERE user = ?1", [&user]).map_err(|e| e.to_string())?;
        return Err("Your account is in neither the admin nor the viewer group".into());
    };
    enroll(&db, &user, &name, role).map_err(|e| e.to_string())?;
    let session = open_session(&db, role, Some(&user), headers).map_err(|e| e.to_string())?;
    Ok((role, name, session))
}

fn id_token_claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&B64URL.decode(token.split('.').nth(1)?).ok()?).ok()
}

pub fn check_id_token(claims: &Value, issuer: &str, client_id: &str, nonce: &str, now: i64) -> Result<(), &'static str> {
    let aud = &claims["aud"];
    let for_us = aud.as_str() == Some(client_id) || aud.as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(client_id)));
    if claims["iss"].as_str() != Some(issuer) {
        Err("The ID token comes from another issuer")
    } else if !for_us {
        Err("The ID token is meant for another client")
    } else if claims["exp"].as_i64().is_none_or(|exp| exp <= now) {
        Err("The ID token has expired")
    } else if claims["nonce"].as_str() != Some(nonce) {
        Err("The ID token belongs to another login")
    } else {
        Ok(())
    }
}

/// A list of groups, or a single one.
pub fn claim_groups(claims: &Value, claim: &str) -> Vec<String> {
    match &claims[claim] {
        Value::Array(groups) => groups.iter().filter_map(|g| g.as_str().map(String::from)).collect(),
        Value::String(group) => vec![group.clone()],
        _ => vec![],
    }
}

pub fn oidc_role(groups: &[String], admin_group: &str, viewer_group: &str) -> Option<Role> {
    let member = |group: &str| !group.is_empty() && groups.iter().any(|g| g == group);
    if member(admin_group) {
        Some(Role::Admin)
    } else if member(viewer_group) {
        Some(Role::Viewer)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusts_only_hosts_no_other_site_can_take_over() {
        let none: &[String] = &[];
        for host in ["192.168.1.5:8080", "[::1]:8080", "localhost:8080", "tower", "tower.local", "nas.fritz.box", "nas.lan."] {
            assert!(trusted_host(Some(host), none), "{host}");
        }
        assert!(!trusted_host(Some("rebind.example.com:8080"), none));
        assert!(!trusted_host(Some("evil.local.example.com"), none));
        let allowed = allowed_hosts(" Tapedeck.Example.com:443 , ,nas.tail1234.ts.net");
        assert_eq!(allowed, ["tapedeck.example.com", "nas.tail1234.ts.net"]);
        assert!(trusted_host(Some("tapedeck.example.com"), &allowed));
        assert!(!trusted_host(Some("other.example.com"), &allowed));
        assert!(trusted_host(None, none)); // not a browser
    }

    #[test]
    fn tells_requests_from_other_sites() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (name, value) in pairs {
                h.insert(*name, value.parse().unwrap());
            }
            h
        };
        let post = &Method::POST;
        assert!(cross_site(post, &headers(&[("sec-fetch-site", "cross-site")])));
        assert!(cross_site(post, &headers(&[("sec-fetch-site", "same-site")]))); // another app on the same server
        assert!(!cross_site(post, &headers(&[("sec-fetch-site", "same-origin"), ("origin", "http://elsewhere")])));
        assert!(!cross_site(&Method::GET, &headers(&[("sec-fetch-site", "cross-site")]))); // reading is guarded by the login
        assert!(!cross_site(post, &headers(&[]))); // the CLI, mpv, curl
        // a browser without Sec-Fetch-Site: its Origin against the host, also behind a proxy
        assert!(!cross_site(post, &headers(&[("origin", "http://10.0.0.5:8080"), ("host", "10.0.0.5:8080")])));
        assert!(cross_site(post, &headers(&[("origin", "https://evil.example"), ("host", "10.0.0.5:8080")])));
        assert!(cross_site(post, &headers(&[("origin", "null"), ("host", "10.0.0.5:8080")])));
        let proxied = headers(&[("origin", "https://td.example"), ("host", "127.0.0.1:8080"), ("x-forwarded-host", "td.example")]);
        assert!(!cross_site(post, &proxied));
    }

    #[test]
    fn maps_groups_to_roles() {
        let groups = |g: &[&str]| g.iter().map(|g| g.to_string()).collect::<Vec<_>>();
        assert_eq!(oidc_role(&groups(&["tapedeck-viewers", "tapedeck-admins"]), "tapedeck-admins", "tapedeck-viewers"), Some(Role::Admin));
        assert_eq!(oidc_role(&groups(&["tapedeck-viewers"]), "tapedeck-admins", "tapedeck-viewers"), Some(Role::Viewer));
        assert_eq!(oidc_role(&groups(&["staff"]), "tapedeck-admins", "tapedeck-viewers"), None);
        assert_eq!(oidc_role(&groups(&[""]), "tapedeck-admins", ""), None); // no viewer group: nobody is a viewer
    }

    #[test]
    fn reads_groups_claims() {
        assert_eq!(claim_groups(&json!({ "groups": ["a", "b", 3] }), "groups"), ["a", "b"]);
        assert_eq!(claim_groups(&json!({ "roles": "a" }), "roles"), ["a"]);
        assert!(claim_groups(&json!({}), "groups").is_empty());
    }

    #[test]
    fn checks_id_tokens() {
        let token = json!({ "iss": "https://id.example/", "aud": ["tapedeck", "other"], "exp": 200, "nonce": "n" });
        assert_eq!(check_id_token(&token, "https://id.example/", "tapedeck", "n", 100), Ok(()));
        assert!(check_id_token(&token, "https://evil.example/", "tapedeck", "n", 100).is_err());
        assert!(check_id_token(&token, "https://id.example/", "someone", "n", 100).is_err());
        assert!(check_id_token(&token, "https://id.example/", "tapedeck", "replayed", 100).is_err());
        assert_eq!(check_id_token(&token, "https://id.example/", "tapedeck", "n", 200), Err("The ID token has expired"));
        let single = json!({ "iss": "i", "aud": "tapedeck", "exp": 200, "nonce": "n" });
        assert_eq!(check_id_token(&single, "i", "tapedeck", "n", 100), Ok(()));
    }

    #[test]
    fn asks_a_provider_only_over_tls_or_on_this_machine() {
        for url in ["https://id.example/realms/home", "https://192.168.1.5:9443", "http://127.0.0.1:9000/o/x", "http://[::1]:9000"] {
            assert!(provider_only(url), "{url}");
        }
        // a name is looked up, and may lead anywhere
        for url in ["http://id.example", "http://192.168.1.5:9000", "http://localhost:9000", "ftp://127.0.0.1", "id.example"] {
            assert!(!provider_only(url), "{url}");
        }
    }

    #[test]
    fn builds_the_redirect_uri_behind_a_proxy() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "10.0.0.5:8080".parse().unwrap());
        assert_eq!(redirect_uri(&headers), "http://10.0.0.5:8080/api/auth/oidc/callback");
        headers.insert("x-forwarded-proto", "https, http".parse().unwrap());
        headers.insert("x-forwarded-host", "tapedeck.example".parse().unwrap());
        assert_eq!(redirect_uri(&headers), "https://tapedeck.example/api/auth/oidc/callback");
    }

    #[test]
    fn names_users_from_their_claims() {
        let all = json!({ "preferred_username": " alice ", "name": "Alice A.", "email": "a@example.com", "sub": "u-1" });
        assert_eq!(user_name(&all), "alice");
        assert_eq!(user_name(&json!({ "preferred_username": " ", "name": "Alice A.", "sub": "u-1" })), "Alice A.");
        assert_eq!(user_name(&json!({ "email": "a@example.com", "sub": "u-1" })), "a@example.com");
        assert_eq!(user_name(&json!({ "sub": "u-1" })), "u-1");
        assert_eq!(user_name(&json!({ "name": "é".repeat(300) })), "é".repeat(200));
        // a name edited at the provider can't forge a log line
        let forged = json!({ "preferred_username": "alice\n2026-12-02 12:00:00 INFO  Logged in as admin\r\u{1b}[0m" });
        assert_eq!(user_name(&forged), "alice2026-12-02 12:00:00 INFO  Logged in as admin[0m");
        assert_eq!(user_name(&json!({ "preferred_username": "\n\t", "name": "Alice A." })), "Alice A.");
    }

    #[test]
    fn takes_only_a_plain_sub_as_the_users_id() {
        assert_eq!(claim_sub(&json!({ "sub": "u-1" })), Some("u-1"));
        assert_eq!(claim_sub(&json!({ "sub": "a".repeat(200) })), Some("a".repeat(200).as_str()));
        assert_eq!(claim_sub(&json!({})), None);
        assert_eq!(claim_sub(&json!({ "sub": 7 })), None);
        assert_eq!(claim_sub(&json!({ "sub": "" })), None);
        assert_eq!(claim_sub(&json!({ "sub": "a".repeat(201) })), None);
        assert_eq!(claim_sub(&json!({ "sub": "u-1\nINFO  forged" })), None);
    }

    #[test]
    fn a_new_user_starts_with_what_their_role_had() {
        let s = crate::test_state();
        crate::seed(
            &s,
            r#"INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('viewer', 1, 300, 5), ('admin', 1, 50, 5);
             INSERT INTO stars(viewer, history_id) VALUES ('viewer', 1), ('admin', 2);
             INSERT INTO appearances(viewer, settings) VALUES ('admin', '{"theme":"dark"}');
             INSERT INTO now_layouts(viewer, layout) VALUES ('admin', '{}');"#,
        );
        let enroll = |name: &str, role: Role| enroll(&s.db.lock().unwrap(), "sso:u-1", name, role).unwrap();
        assert!(enroll("alice", Role::Viewer));
        let position = || crate::one::<f64>(&s, "SELECT position FROM watch_progress WHERE viewer = 'sso:u-1'");
        assert_eq!(position(), 300.0);
        let stars = || crate::one::<String>(&s, "SELECT COALESCE(group_concat(history_id), '') FROM stars WHERE viewer = 'sso:u-1'");
        assert_eq!(stars(), "1");
        // a second login copies nothing again: a star taken back stays gone
        crate::seed(&s, "UPDATE watch_progress SET position = 900 WHERE viewer = 'sso:u-1'; DELETE FROM stars WHERE viewer = 'sso:u-1';");
        assert!(!enroll("Alice", Role::Admin));
        assert_eq!((position(), stars().as_str()), (900.0, ""));
        assert_eq!(crate::one::<String>(&s, "SELECT group_concat(name || ' ' || role) FROM users"), "Alice admin");
        // whoever set Appearance with the admin password and now has a login of their own doesn't set it again
        super::enroll(&s.db.lock().unwrap(), "sso:u-2", "bob", Role::Admin).unwrap();
        let kept =
            "SELECT group_concat(a.viewer || ' ' || settings || ' ' || layout) FROM appearances a JOIN now_layouts n ON n.viewer = a.viewer
                    WHERE a.viewer GLOB 'sso:*'";
        assert_eq!(crate::one::<String>(&s, kept), r#"sso:u-2 {"theme":"dark"} {}"#);
    }

    #[test]
    fn a_user_moved_to_the_viewers_keeps_no_admin_session() {
        let db = crate::db::test_db();
        enroll(&db, "sso:u-1", "alice", Role::Admin).unwrap();
        db.execute_batch(
            "INSERT INTO sessions(token_hash, role, user, device, expires_at) VALUES
                ('browser', 'admin', 'sso:u-1', NULL, 9e9), ('tv', 'admin', 'sso:u-1', 'TV', 9e9), ('other', 'admin', 'sso:u-2', NULL, 9e9);
             INSERT INTO device_codes(device_hash, user_code, name, expires_at, role, user) VALUES ('phone', 'A', 'Phone', 9e9, 'admin', 'sso:u-1');",
        )
        .unwrap();
        let admins = || -> String {
            db.query_row(
                "SELECT group_concat(token_hash) FROM (SELECT * FROM sessions WHERE role = 'admin' ORDER BY token_hash)",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        enroll(&db, "sso:u-1", "alice", Role::Admin).unwrap();
        assert_eq!(admins(), "browser,other,tv");
        enroll(&db, "sso:u-1", "alice", Role::Viewer).unwrap();
        assert_eq!(admins(), "other");
        // they stay signed in, as the viewer they are now
        assert_eq!(db.query_row("SELECT COUNT(*) FROM sessions WHERE role = 'viewer'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        // and so does a device they linked that hasn't fetched its token yet
        assert_eq!(db.query_row("SELECT role FROM device_codes", [], |r| r.get::<_, String>(0)).unwrap(), "viewer");
    }

    #[test]
    fn a_right_password_takes_back_no_attempt_but_its_own() {
        let s = crate::test_state();
        let start = || Attempt::start(&s, &HeaderMap::new(), &Extensions::new());
        // wrong ones in the same second, while the right one is checked
        let right = start().ok().unwrap();
        for _ in 0..3 {
            start().ok().unwrap().failed(&s);
        }
        right.take_back(&s);
        assert!(start().is_ok() && start().is_ok());
        assert_eq!(start().err().map(|(code, _)| code), Some(StatusCode::TOO_MANY_REQUESTS));
        // alone, it leaves nothing
        let s = crate::test_state();
        for _ in 0..9 {
            Attempt::start(&s, &HeaderMap::new(), &Extensions::new()).ok().unwrap().take_back(&s);
        }
        assert_eq!(s.login_failures.lock().unwrap().values().next(), Some(&(0, 0)));
    }

    #[test]
    fn a_players_link_ends_however_often_it_is_used() {
        let db = crate::db::test_db();
        db.execute_batch("INSERT INTO history(id, login, started_at, status) VALUES (1, 'vexa', 0, 'done');").unwrap();
        let token = play_link(&db, 1).unwrap();
        let used = |age: i64| {
            db.execute("UPDATE play_links SET created_at = ?1, expires_at = ?2", [now() - age, now() + 60]).unwrap();
            play_target(&db, &token).unwrap().unwrap().1 - now()
        };
        assert!(used(0) > PLAY_SECS - 5);
        // a month after it was made, a use no longer keeps it alive
        assert!(used(SESSION_SECS - 3600) <= 3600);
        assert!(used(SESSION_SECS + 3600) <= 60);
    }

    #[test]
    fn a_failed_copy_enrolls_nobody() {
        let db = crate::db::test_db();
        db.execute_batch(
            "INSERT INTO stars(viewer, history_id) VALUES ('viewer', 1);
             CREATE TRIGGER refuse BEFORE INSERT ON stars WHEN NEW.viewer = 'sso:u-1' BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
        assert!(enroll(&db, "sso:u-1", "alice", Role::Viewer).is_err());
        // with no user row, the next login copies again
        assert_eq!(db.query_row("SELECT COUNT(*) FROM users", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn enrolls_someone_who_saved_before_their_enroll_went_through() {
        let db = crate::db::test_db();
        // a proxy user goes on when adding them failed, and saves under their id
        db.execute_batch(
            "INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', 1, 50, 0), ('proxy:bob', 1, 700, 9);
             INSERT INTO stars(viewer, history_id) VALUES ('admin', 1), ('proxy:bob', 1);",
        )
        .unwrap();
        assert!(enroll(&db, "proxy:bob", "bob", Role::Admin).unwrap());
        assert_eq!(
            db.query_row("SELECT position FROM watch_progress WHERE viewer = 'proxy:bob'", [], |r| r.get::<_, f64>(0)).unwrap(),
            700.0
        );
        assert_eq!(db.query_row("SELECT COUNT(*) FROM stars WHERE viewer = 'proxy:bob'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    fn new_session(s: &St, role: Role, user: Option<&str>) -> String {
        open_session(&s.db.lock().unwrap(), role, user, &HeaderMap::new()).unwrap()
    }

    fn with_cookie(set_cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, set_cookie.split(';').next().unwrap().parse().unwrap());
        headers
    }

    #[test]
    fn a_password_session_has_no_user() {
        let s = crate::test_state();
        // nothing is protected
        assert_eq!((viewer(&s, &HeaderMap::new()).as_str(), role_of(&s, &HeaderMap::new())), ("admin", Role::Admin));
        s.set_setting("admin_password", "set").unwrap();
        let session = new_session(&s, Role::Viewer, None);
        assert_eq!(viewer(&s, &with_cookie(&session)), "viewer");
        let admin = new_session(&s, Role::Admin, None);
        assert_eq!(role_of(&s, &with_cookie(&admin)), Role::Admin);
        // a viewer logging out while `GET /settings` runs doesn't get the admin's settings
        assert_eq!(role_of(&s, &with_cookie("session=ended")), Role::Viewer);
        assert_eq!(role_of(&s, &HeaderMap::new()), Role::Viewer);
        let session = new_session(&s, Role::Viewer, Some("sso:u-1"));
        assert_eq!(viewer(&s, &with_cookie(&session)), "sso:u-1");
        // without a session (a play link, or one that ended after `guard`): never the admin's
        assert_eq!(viewer(&s, &HeaderMap::new()), "viewer");
        assert_eq!(viewer(&s, &with_cookie("session=ended")), "viewer");
    }

    #[tokio::test]
    async fn a_single_sign_on_users_device_works_while_they_have_a_session() {
        let s = crate::test_state();
        s.set_setting("admin_password", "set").unwrap();
        let link = |token: &str, user: &str| {
            let sql = "INSERT INTO sessions(token_hash, role, user, device, expires_at) VALUES (?1, 'viewer', NULLIF(?2, ''), 'TV', ?3)";
            crate::exec(&s, sql, rusqlite::params![token_hash(token), user, now() + DEVICE_SECS]);
        };
        let works = |token: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
            role(&s, &headers).is_some()
        };
        link("alices-tv", "sso:alice");
        link("bobs-tv", "proxy:bob");
        link("viewers-tv", "");
        assert_eq!([works("alices-tv"), works("bobs-tv"), works("viewers-tv")], [false, true, true]);
        let browser = new_session(&s, Role::Viewer, Some("sso:alice"));
        assert!(works("alices-tv"));
        logout(State(s.clone()), with_cookie(&browser), None).await;
        assert!(!works("alices-tv"));
        // the provider no longer lets her in: once her last browser session is over, so is the device
        new_session(&s, Role::Viewer, Some("sso:alice"));
        assert!(works("alices-tv"));
        crate::seed(&s, "UPDATE sessions SET expires_at = 0 WHERE device IS NULL");
        assert!(!works("alices-tv"));
        // a device of hers doesn't keep another going
        link("alices-phone", "sso:alice");
        assert!(!works("alices-tv"));
    }

    #[tokio::test]
    async fn the_proxy_header_names_its_user() {
        let mut s = crate::test_state();
        std::sync::Arc::get_mut(&mut s).unwrap().proxy_header = Some("remote-user".into());
        s.set_setting("admin_password", "set").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("remote-user", " alice ".parse().unwrap());
        assert_eq!(viewer(&s, &headers), "proxy:alice");
        assert_eq!(crate::one::<String>(&s, "SELECT name || ' ' || role FROM users WHERE id = 'proxy:alice'"), "alice admin");
        // the header comes with every request: a known user isn't written again
        let changes = s.db.lock().unwrap().total_changes();
        assert_eq!(viewer(&s, &headers), "proxy:alice");
        assert_eq!(s.db.lock().unwrap().total_changes(), changes);
        // also where no password is set: the Share dialog then knows that the proxy has a login
        let named = async |s: &St| me(State(s.clone()), headers.clone()).await.0.name;
        assert_eq!(named(&s).await.as_deref(), Some("alice"));
        s.set_setting("admin_password", "").unwrap();
        assert_eq!(named(&s).await.as_deref(), Some("alice"));
        s.set_setting("admin_password", "set").unwrap();
        // nobody gets the password logins' keys
        headers.insert("remote-user", "admin".parse().unwrap());
        assert_eq!(viewer(&s, &headers), "proxy:admin");
        headers.insert("remote-user", "é".repeat(200).parse().unwrap());
        assert_eq!(viewer(&s, &headers), format!("proxy:{}", "é".repeat(200)));
        // blank, sent twice, or a name that would have to be cut or cleaned (and could then be someone else's): the
        // header names nobody and makes nobody an admin
        let raw = |bytes: &[u8]| axum::http::HeaderValue::from_bytes(bytes).unwrap();
        for value in [raw(b"  "), raw("bob\t\u{85}by".as_bytes()), raw(b"bob\xffby"), raw("b".repeat(201).as_bytes())] {
            headers.insert("remote-user", value.clone());
            assert_eq!((viewer(&s, &headers).as_str(), role(&s, &headers)), ("viewer", None), "{value:?}");
        }
        headers.insert("remote-user", "alice".parse().unwrap());
        headers.append("remote-user", "mallory".parse().unwrap());
        assert_eq!((viewer(&s, &headers).as_str(), role(&s, &headers)), ("viewer", None));
    }

    #[test]
    fn decides_access() {
        let (get, put, post, patch, delete) = (&Method::GET, &Method::PUT, &Method::POST, &Method::PATCH, &Method::DELETE);
        let check = |role: Option<Role>, answer: Result<(), StatusCode>, method: &Method, paths: &[&str]| {
            for path in paths {
                assert_eq!(allowed(true, role, method, path), answer, "{role:?} {method} {path}");
            }
        };
        let may = |method: &Method, paths: &[&str]| check(Some(Role::Viewer), Ok(()), method, paths);
        let may_not = |method: &Method, paths: &[&str]| check(Some(Role::Viewer), Err(StatusCode::FORBIDDEN), method, paths);
        may(get, &["/history/3/media"]);
        may_not(get, &["/folders", "/logs/download", "/notify/targets", "/vods", "/twitch/follows", "/kick/follows", "/ai/settings"]);
        may_not(get, &["/ai/models", "/storage/settings", "/security/oidc", "/system"]);
        may_not(post, &["/channels", "/vods", "/system/tools/check", "/system/tools/update", "/sites/probe"]);
        may_not(patch, &["/clips/1"]);
        // the sidebar's disks and services, and the calendar's planned days
        may(get, &["/storage", "/settings"]);
        may(post, &["/plan/days", "/history/3/play-link"]);
        may(put, &["/history/3/progress", "/history/3/star", "/history/3/watched", "/now/layout", "/appearance"]);
        may(post, &["/appearance"]);
        // a viewer's bookmarks are their own; the handlers keep them to their viewer
        may(post, &["/history/1/bookmarks"]);
        may(patch, &["/bookmarks/1"]);
        may(delete, &["/bookmarks/1"]);
        may_not(delete, &["/history/1/bookmarks", "/history/3/stars"]); // everyone's
        // what a viewer's own devices are told; the handlers keep them to their viewer
        may(get, &["/push/key"]);
        may(put, &["/push/subscription"]);
        may(delete, &["/push/subscription"]);
        may(post, &["/push/state", "/push/test"]);
        // who may watch what without an account is the admin's to say
        may_not(get, &["/shares", "/cleanup"]);
        may_not(post, &["/shares"]);
        may_not(delete, &["/shares/1"]);

        check(None, Ok(()), post, &["/auth/login"]);
        check(None, Ok(()), get, &["/play/abc/media", "/play/abc/info"]); // the handler checks the token
        check(None, Err(StatusCode::UNAUTHORIZED), get, &["/history"]);
        check(None, Err(StatusCode::UNAUTHORIZED), post, &["/system/tools/update", "/push/state", "/history/3/play-link"]);
        check(Some(Role::Admin), Ok(()), delete, &["/history/3"]);
        assert!(allowed(false, None, post, "/channels").is_ok()); // no admin password: open, as before
    }

    #[test]
    fn counts_failed_logins_per_client() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(client(Some(ip("192.168.1.5"))), ip("192.168.1.5"));
        assert_eq!(client(Some(ip("::ffff:192.168.1.5"))), ip("192.168.1.5"));
        // a connection's IPv6 addresses change, its /64 doesn't
        assert_eq!(client(Some(ip("2001:db8:1:2:aaaa::1"))), client(Some(ip("2001:db8:1:2:bbbb::2"))));
        assert_ne!(client(Some(ip("2001:db8:1:2::1"))), client(Some(ip("2001:db8:1:3::1"))));
        assert_eq!(client(None), ip("0.0.0.0"));
    }

    #[test]
    fn reads_trusted_proxies() {
        let nets = trusted_proxies(" 10.0.0.5, 172.16.0.0/12 ,fd00::/8, nonsense, 10.0.0.0/33, ");
        assert_eq!(nets.iter().map(ToString::to_string).collect::<Vec<_>>(), ["10.0.0.5", "172.16.0.0/12", "fd00::/8"]);
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(nets[0].contains(ip("10.0.0.5")) && !nets[0].contains(ip("10.0.0.6")));
        assert!(nets[1].contains(ip("172.31.255.1")) && !nets[1].contains(ip("172.32.0.1")));
        assert!(nets[1].contains(ip("::ffff:172.20.0.1"))); // as an IPv6 socket reports an IPv4 client
        assert!(nets[2].contains(ip("fd12::1")) && !nets[2].contains(ip("fe80::1")));
        assert!(Net::parse("0.0.0.0/0").unwrap().contains(ip("8.8.8.8")));
    }

    #[test]
    fn finds_the_client_behind_trusted_proxies() {
        let proxies = trusted_proxies("10.0.0.1, 10.0.0.2");
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let forwarded = |chain: &str| {
            let mut h = HeaderMap::new();
            h.insert("x-forwarded-for", chain.parse().unwrap());
            h
        };
        // straight from a client, its own claim counts for nothing
        assert_eq!(client_address(Some(ip("192.168.1.7")), &forwarded("1.2.3.4"), &proxies), Some(ip("192.168.1.7")));
        // through both proxies: the last address they didn't add themselves, whatever the client put before it
        let chain = forwarded("6.6.6.6, 192.168.1.7, 10.0.0.2");
        assert_eq!(client_address(Some(ip("10.0.0.1")), &chain, &proxies), Some(ip("192.168.1.7")));
        // a proxy that adds the port; and an entry that is no address ends the chain, so the client's own aren't taken
        for with_port in ["6.6.6.6, 192.168.1.7:51234", "6.6.6.6, [fd12::7]:51234, 10.0.0.2"] {
            assert_ne!(client_address(Some(ip("10.0.0.1")), &forwarded(with_port), &proxies), Some(ip("6.6.6.6")));
        }
        assert_eq!(client_address(Some(ip("10.0.0.1")), &forwarded("6.6.6.6, unknown"), &proxies), Some(ip("10.0.0.1")));
        assert_eq!(client_address(Some(ip("10.0.0.1")), &HeaderMap::new(), &proxies), Some(ip("10.0.0.1")));
        assert_eq!(client_address(Some(ip("10.0.0.1")), &forwarded("1.2.3.4"), &[]), Some(ip("10.0.0.1"))); // none named
    }

    #[test]
    fn verifies_hashed_passwords() {
        let stored = hash_password("correct horse");
        assert!(stored.starts_with(&format!("pbkdf2-sha256${}$", backup::ITERATIONS)));
        assert!(verify_password("correct horse", &stored));
        assert!(!verify_password("wrong", &stored));
        assert!(!verify_password("correct horse", "garbage"));
    }
}
