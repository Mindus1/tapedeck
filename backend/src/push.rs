//! Web Push: notifications to a browser or the installed app itself, encrypted to the device (RFC 8291) and signed with
//! the server's key (VAPID, RFC 8292).

use crate::{St, notify as targets};
use aws_lc_rs::{
    aead,
    agreement::{self, ECDH_P256},
    encoding::{AsBigEndian, EcPrivateKeyBin},
    hmac,
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64URL};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::time::Duration;

/// The groups a device can ask for, see `notify::group`.
pub const EVENTS: [&str; 3] = ["live", "saved", "problems"];

pub const BAD_KEYS: &str = "The push subscription's keys are not valid";

const RECORD_SIZE: usize = 4096;
/// The salt, the record size, the key id's length and the key id, which is the sender's public point.
const HEADER_LEN: usize = 16 + 4 + 1 + 65;

/// A new VAPID key pair: base64url PKCS#8, as the `push_key` setting holds it.
pub fn new_key() -> String {
    B64URL.encode(EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).expect("no randomness"))
}

fn key_pair(key: &str) -> Option<EcdsaKeyPair> {
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &B64URL.decode(key).ok()?).ok()
}

/// The key pair's uncompressed public point as base64url: the browser's `applicationServerKey`.
pub fn public_key(key: &str) -> Option<String> {
    Some(B64URL.encode(key_pair(key)?.public_key()))
}

/// HKDF (RFC 5869) for at most 32 bytes of output, where both of its steps are one HMAC.
fn hkdf(salt: &[u8], secret: &[u8], info: &[&[u8]]) -> hmac::Tag {
    let prk = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, salt), secret);
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, prk.as_ref()), &[&info.concat()[..], &[1]].concat())
}

/// The `aes128gcm` body for a device's keys. `ephemeral` is the sender's private scalar, a new one for each message.
/// `None` for keys that aren't a point or have the wrong length, and for a message over the 4096 bytes every push
/// service takes.
pub fn encrypt(message: &[u8], p256dh: &[u8], auth: &[u8], salt: &[u8; 16], ephemeral: &[u8]) -> Option<Vec<u8>> {
    if p256dh.len() != 65 || auth.len() != 16 || HEADER_LEN + message.len() + 1 + aead::AES_128_GCM.tag_len() > RECORD_SIZE {
        return None;
    }
    let sender = agreement::PrivateKey::from_private_key(&ECDH_P256, ephemeral).ok()?;
    let public = sender.compute_public_key().ok()?;
    let device = agreement::UnparsedPublicKey::new(&ECDH_P256, p256dh);
    let input = agreement::agree(&sender, device, (), |secret| Ok(hkdf(auth, secret, &[b"WebPush: info\0", p256dh, public.as_ref()])));
    let input = input.ok()?;
    let key = hkdf(salt, input.as_ref(), &[b"Content-Encoding: aes128gcm\0"]);
    let nonce = hkdf(salt, input.as_ref(), &[b"Content-Encoding: nonce\0"]);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &key.as_ref()[..16]).ok()?);
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce.as_ref()[..aead::NONCE_LEN]).ok()?;
    // 2 ends the last record's message, and there is only one record
    let mut sealed = [message, &[2]].concat();
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut sealed).ok()?;
    Some([&salt[..], &(RECORD_SIZE as u32).to_be_bytes(), &[65], public.as_ref(), &sealed].concat())
}

/// The `Authorization` value that tells the push service who sends: `subject` is where this server is reached.
pub fn vapid(endpoint: &str, subject: &str, key: &str, now: i64) -> Option<String> {
    let audience = reqwest::Url::parse(endpoint).ok()?.origin().ascii_serialization();
    let part = |json: Value| B64URL.encode(json.to_string());
    let claims = json!({ "aud": audience, "exp": now + 12 * 3600, "sub": subject });
    let signed = format!("{}.{}", part(json!({ "typ": "JWT", "alg": "ES256" })), part(claims));
    let pair = key_pair(key)?;
    let signature = pair.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
    Some(format!("vapid t={signed}.{}, k={}", B64URL.encode(signature), B64URL.encode(pair.public_key())))
}

/// `encrypt` with a new salt and sender's key, for the keys as a browser gives them.
fn seal(message: &[u8], p256dh: &str, auth: &str) -> Option<Vec<u8>> {
    let mut salt = [0u8; 16];
    SystemRandom::new().fill(&mut salt).ok()?;
    let sender: EcPrivateKeyBin = agreement::PrivateKey::generate(&ECDH_P256).ok()?.as_be_bytes().ok()?;
    encrypt(message, &B64URL.decode(p256dh).ok()?, &B64URL.decode(auth).ok()?, &salt, sender.as_ref())
}

/// Whether this is the address of a browser's own push service. The admin types the notification targets, but this one
/// comes from any viewer's browser, so it must not lead the server anywhere else, such as into its own network.
fn push_service(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else { return false };
    // Chrome's (jmt17 on its beta, dev and canary channels), then Firefox's, Edge's and Safari's
    let known = |host: &str| {
        ["fcm.googleapis.com", "jmt17.google.com"].contains(&host)
            || [".push.services.mozilla.com", ".notify.windows.com", ".push.apple.com"].iter().any(|suffix| host.ends_with(suffix))
    };
    let plain = url.port().is_none() && url.username().is_empty() && url.password().is_none() && endpoint.len() <= 2048;
    url.scheme() == "https" && plain && url.host_str().is_some_and(known)
}

/// Whether a device can be sent to at this address with these keys, else why not.
pub fn check(endpoint: &str, p256dh: &str, auth: &str) -> Result<(), &'static str> {
    if !push_service(endpoint) {
        return Err("This browser's push service isn't supported");
    }
    seal(b"", p256dh, auth).map(drop).ok_or(BAD_KEYS)
}

/// The server's key pair, made the first time it is needed. Nothing but `public_key` of it may leave the server.
pub fn key(s: &St) -> rusqlite::Result<String> {
    let db = s.db.lock().unwrap();
    if let Some(key) = db.query_row("SELECT value FROM settings WHERE key = 'push_key'", [], |r| r.get(0)).optional()? {
        return Ok(key);
    }
    let key = new_key();
    db.execute("INSERT INTO settings(key, value) VALUES ('push_key', ?1)", [&key])?;
    Ok(key)
}

pub struct Device {
    endpoint: String,
    p256dh: String,
    auth: String,
    origin: String,
}

const DEVICE: &str = "SELECT endpoint, p256dh, auth, origin FROM push_subscriptions";

fn device(r: &rusqlite::Row) -> rusqlite::Result<Device> {
    Ok(Device { endpoint: r.get(0)?, p256dh: r.get(1)?, auth: r.get(2)?, origin: r.get(3)? })
}

/// The viewer's own device with this address.
pub fn device_of(s: &St, endpoint: &str, viewer: &str) -> rusqlite::Result<Option<Device>> {
    let db = s.db.lock().unwrap();
    db.query_row(&format!("{DEVICE} WHERE endpoint = ?1 AND viewer = ?2"), [endpoint, viewer], device).optional()
}

/// Sends a message, or says why the push service didn't take it, for the log: without the device's address (who knows it
/// can send to it), so without reqwest's error, which names it. A device the service no longer knows is forgotten.
pub async fn send(s: &St, d: &Device, key: &str, message: &Value) -> Result<(), targets::Failure> {
    let failed = |why: &str| targets::Failure::from(why.to_string());
    let body = seal(message.to_string().as_bytes(), &d.p256dh, &d.auth).ok_or_else(|| failed("a message couldn't be encrypted"))?;
    let authorization = vapid(&d.endpoint, &d.origin, key, crate::now()).ok_or_else(|| failed("a message couldn't be signed"))?;
    let request = s.http.post(&d.endpoint).header("TTL", 86400).header("Content-Encoding", "aes128gcm");
    let sent = request.header("Authorization", authorization).body(body).timeout(Duration::from_secs(15)).send().await;
    let again = targets::again(&sent);
    let status = match sent {
        Ok(res) if res.status().is_success() => return Ok(()),
        Ok(res) => res.status(),
        Err(e) if e.is_timeout() && again.is_none() => return Err(failed("a push service didn't answer in time")),
        Err(_) => return Err(targets::Failure { again, ..failed("a push service couldn't be reached") }),
    };
    if matches!(status.as_u16(), 404 | 410) {
        let forgotten = s.db.lock().unwrap().execute("DELETE FROM push_subscriptions WHERE endpoint = ?1", [&d.endpoint]);
        forgotten.map_err(|e| e.to_string())?;
    }
    Err(targets::Failure { again, ..failed(&format!("a push service answered {status}")) })
}

/// What a device is told: the UI's service worker words it.
fn message(s: &St, kind: &str, login: &str, history_id: Option<i64>) -> rusqlite::Result<Value> {
    let (name, title): (String, String) = s.db.lock().unwrap().query_row(
        "SELECT COALESCE((SELECT display_name FROM history WHERE id = ?2),
                         (SELECT display_name FROM schedules WHERE login = ?1 AND display_name IS NOT NULL), ''),
                COALESCE((SELECT title FROM history WHERE id = ?2), '')",
        params![login, history_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // a message has one record to fit in, and some sites' titles are whole descriptions
    let short = |text: String| text.chars().take(200).collect::<String>();
    Ok(json!({ "kind": kind, "name": short(crate::display_name(login, &name)), "title": short(title), "history_id": history_id }))
}

/// The devices that want a group of events. Problems are the admins'. A single sign-on user's devices get something only
/// while they are signed in in a browser, since their provider may have taken their access away (a device they linked
/// isn't the provider's word), and problems only while they are signed in as an admin and were one the last time they
/// signed in.
fn devices(s: &St, group: &str) -> rusqlite::Result<Vec<Device>> {
    let db = s.db.lock().unwrap();
    let sql = format!(
        "{DEVICE} WHERE EXISTS(SELECT 1 FROM json_each(events) WHERE value = ?1)
         AND CASE WHEN viewer GLOB 'sso:*' THEN
            EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.id = s.user
                   WHERE s.user = viewer AND s.device IS NULL AND s.expires_at > ?2
                   AND (?1 != 'problems' OR (s.role = 'admin' AND u.role = 'admin')))
         ELSE ?1 != 'problems' OR push_subscriptions.role = 'admin' END"
    );
    db.prepare(&sql)?.query_map(params![group, crate::now()], device)?.collect()
}

/// Sends an activity entry to every device that wants its group.
pub async fn notify(s: St, kind: String, login: String, history_id: Option<i64>) {
    let Some(group) = targets::group(&kind) else { return };
    let ready = devices(&s, group).and_then(|devices| match devices.is_empty() {
        true => Ok(None),
        false => Ok(Some((devices, key(&s)?, message(&s, &kind, &login, history_id)?))),
    });
    let (devices, key, message) = match ready {
        Ok(Some(ready)) => ready,
        Ok(None) => return,
        Err(e) => return warn!("Push: {e}"),
    };
    // all at once: a push service that doesn't answer would hold up everyone else's for its 15 s
    let mut sending = tokio::task::JoinSet::new();
    for d in devices {
        let (s, key, message) = (s.clone(), key.clone(), message.clone());
        sending.spawn(async move {
            if let Err(e) = targets::retried(|| send(&s, &d, &key, &message)).await {
                warn!("Push: {e}");
            }
        });
    }
    sending.join_all().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    // RFC 8291, section 5 and appendix A
    const PLAINTEXT: &[u8] = b"When I grow up, I want to be a watermelon";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const RECEIVER_PUBLIC: &str = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const SENDER_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    fn bytes(text: &str) -> Vec<u8> {
        B64URL.decode(text).unwrap()
    }

    fn example(message: &[u8], p256dh: &[u8], auth: &[u8]) -> Option<Vec<u8>> {
        encrypt(message, p256dh, auth, &bytes(SALT).try_into().unwrap(), &bytes(SENDER_PRIVATE))
    }

    #[test]
    fn encrypts_the_rfc_8291_example() {
        let body = example(PLAINTEXT, &bytes(RECEIVER_PUBLIC), &bytes(AUTH)).unwrap();
        assert_eq!(B64URL.encode(&body), BODY);
        // the salt, the record size, the key id's length and the sender's public point
        assert_eq!((&body[..16], &body[16..20], body[20], body[21]), (&bytes(SALT)[..], &4096u32.to_be_bytes()[..], 65, 4));
    }

    #[test]
    fn signs_a_vapid_token() {
        let key = new_key();
        let public = public_key(&key).unwrap();
        let header = vapid("https://push.example.net/send/abc", "https://td.example", &key, 1000).unwrap();
        let (token, k) = header.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(k, public);
        let [head, payload, signature] = token.split('.').collect::<Vec<_>>()[..] else { panic!("{token}") };
        let json = |part: &str| serde_json::from_slice::<Value>(&bytes(part)).unwrap();
        assert_eq!(json(head), json!({ "typ": "JWT", "alg": "ES256" }));
        assert_eq!(json(payload), json!({ "aud": "https://push.example.net", "exp": 1000 + 12 * 3600, "sub": "https://td.example" }));
        let public = bytes(&public);
        assert_eq!((public.len(), public[0]), (65, 4));
        let signed = format!("{head}.{payload}");
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public).verify(signed.as_bytes(), &bytes(signature)).unwrap();
        assert!(vapid("not a url", "", &key, 0).is_none() && vapid("https://push.example.net", "", "no key", 0).is_none());
    }

    #[test]
    fn refuses_bad_keys() {
        let (p256dh, auth) = (bytes(RECEIVER_PUBLIC), bytes(AUTH));
        assert!(example(b"x", &p256dh[..64], &auth).is_none());
        assert!(example(b"x", &p256dh, &auth[..15]).is_none());
        let mut off_the_curve = p256dh.clone();
        off_the_curve[64] ^= 1;
        assert!(example(b"x", &off_the_curve, &auth).is_none());
        // push services take 4096 bytes: 86 of header, the message, its delimiter and the 16 of the tag
        assert_eq!(example(&[b'x'; 3993], &p256dh, &auth).unwrap().len(), 4096);
        assert!(example(&[b'x'; 3994], &p256dh, &auth).is_none());
    }

    type Log = std::sync::Arc<std::sync::Mutex<Vec<(String, axum::http::HeaderMap, Vec<u8>)>>>;

    /// A push service: what it was sent, by path; it answers with the status the path ends with, else 201.
    async fn service() -> (String, Log) {
        let log = Log::default();
        let seen = log.clone();
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let seen = seen.clone();
            async move {
                let (parts, body) = req.into_parts();
                let path = parts.uri.path().to_string();
                let status = path.rsplit('/').next().and_then(|s| s.parse().ok()).unwrap_or(201);
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
                seen.lock().unwrap().push((path, parts.headers, body));
                axum::http::StatusCode::from_u16(status).unwrap()
            }
        });
        (crate::test_serve(app).await, log)
    }

    fn subscribe(s: &St, endpoint: &str, viewer: &str, role: &str, events: &str) {
        crate::exec(
            s,
            "INSERT INTO push_subscriptions(endpoint, p256dh, auth, viewer, role, events, origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'https://td.example')",
            [endpoint, RECEIVER_PUBLIC, AUTH, viewer, role, events],
        );
    }

    fn paths(log: &Log) -> Vec<String> {
        let mut paths: Vec<String> = log.lock().unwrap().iter().map(|(path, ..)| path.clone()).collect();
        paths.sort();
        paths
    }

    #[tokio::test]
    async fn sends_a_push_for_the_events_a_device_chose() {
        let s = crate::test_state();
        let (base, log) = service().await;
        subscribe(&s, &format!("{base}/live"), "admin", "admin", r#"["live"]"#);
        subscribe(&s, &format!("{base}/saved"), "admin", "admin", r#"["saved"]"#);
        s.activity("recording_started", "vexa", None, "Vexa went live".into());
        crate::until(|| !log.lock().unwrap().is_empty()).await;
        // once this one is through, a second push for the first would be too
        notify(s.clone(), "recording_saved".into(), "vexa".into(), None).await;
        notify(s.clone(), "cleanup".into(), "vexa".into(), None).await; // in no group
        assert_eq!(paths(&log), ["/live", "/saved"]);
        let log = log.lock().unwrap();
        let (_, headers, body) = &log[0];
        assert_eq!((&headers["ttl"], &headers["content-encoding"]), (&"86400".parse().unwrap(), &"aes128gcm".parse().unwrap()));
        let public = public_key(&key(&s).unwrap()).unwrap();
        let authorization = headers["authorization"].to_str().unwrap();
        assert!(authorization.starts_with("vapid t=") && authorization.ends_with(&format!(", k={public}")));
        assert_eq!((&body[16..20], body[20], body[21]), (&4096u32.to_be_bytes()[..], 65, 4));
        // neither the salt nor the sender's key comes twice
        assert_ne!(body[..16], log[1].2[..16]);
        assert_ne!(body[21..86], log[1].2[21..86]);
    }

    #[test]
    fn says_what_happened_to_what() {
        let s = crate::test_state();
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, display_name, title) VALUES (7, 'vexa', 0, 'done', 'Vexa', 'Boss rush');
             INSERT INTO schedules(login, kind, quality, display_name) VALUES ('kick:bob', 'always', 'best', 'Bob');",
        );
        let of = |login: &str, id: Option<i64>| message(&s, "recording_saved", login, id).unwrap();
        assert_eq!(of("vexa", Some(7)), json!({ "kind": "recording_saved", "name": "Vexa", "title": "Boss rush", "history_id": 7 }));
        assert_eq!(of("kick:bob", None), json!({ "kind": "recording_saved", "name": "Bob", "title": "", "history_id": null }));
        assert_eq!((&of("", None)["name"], &of("nobody", None)["name"]), (&json!(""), &json!("nobody")));
        // whatever a site calls its stream, the message fits
        crate::seed(&s, "UPDATE history SET title = replace(hex(zeroblob(5000)), '0', char(1))");
        let long = of("vexa", Some(7)).to_string();
        assert!(seal(long.as_bytes(), RECEIVER_PUBLIC, AUTH).is_some(), "{}", long.len());
    }

    #[tokio::test]
    async fn drops_a_subscription_the_service_no_longer_knows() {
        let s = crate::test_state();
        let (base, log) = service().await;
        for status in [404, 410, 429, 500] {
            subscribe(&s, &format!("{base}/{status}"), "admin", "admin", r#"["live"]"#);
        }
        let (silent, _) = crate::hangs_up().await;
        subscribe(&s, &format!("{silent}/gone"), "admin", "admin", r#"["live"]"#);
        notify(s.clone(), "recording_started".into(), "vexa".into(), None).await;
        // the two that may only be busy were asked twice more
        assert_eq!(paths(&log), ["/404", "/410", "/429", "/429", "/429", "/500", "/500", "/500"]);
        let left: String =
            crate::one(&s, "SELECT group_concat(substr(endpoint, -4), ' ') FROM (SELECT endpoint FROM push_subscriptions ORDER BY rowid)");
        assert_eq!(left, "/429 /500 gone");
    }

    #[test]
    fn knows_the_browsers_push_services() {
        for endpoint in [
            "https://fcm.googleapis.com/fcm/send/a",
            "https://FCM.googleapis.com:443/wp/a",
            "https://jmt17.google.com/fcm/send/a",
            "https://updates.push.services.mozilla.com/wpush/v2/a",
            "https://wns2-par02p.notify.windows.com/w/?token=a",
            "https://web.push.apple.com/a",
        ] {
            assert!(push_service(endpoint), "{endpoint}");
        }
        for endpoint in [
            "http://fcm.googleapis.com/a",
            "https://fcm.googleapis.com:8443/a",
            "https://evil.fcm.googleapis.com/a",
            "https://fcm.googleapis.com.evil.example/a",
            "https://evilpush.apple.com/a",
            "https://push.apple.com/a",
            "https://evil.example/web.push.apple.com",
            "https://evil.example#.push.apple.com",
            "https://evil.example\\.push.apple.com/a",
            "https://web.push.apple.com@evil.example/a",
            "https://user:password@web.push.apple.com/a",
            "https://192.168.1.1/a",
            "https://localhost/a",
            "web.push.apple.com",
            &format!("https://web.push.apple.com/{}", "a".repeat(2048)),
        ] {
            assert!(!push_service(endpoint), "{endpoint}");
        }
    }

    #[tokio::test]
    async fn a_failure_names_no_address() {
        let s = crate::test_state();
        let (base, _) = service().await;
        let (silent, _) = crate::hangs_up().await;
        for endpoint in [format!("{base}/secret/500"), format!("{base}/secret/410"), format!("{silent}/secret")] {
            subscribe(&s, &endpoint, "admin", "admin", "[]");
            let device = device_of(&s, &endpoint, "admin").unwrap().unwrap();
            let e = send(&s, &device, &key(&s).unwrap(), &json!({})).await.unwrap_err().to_string();
            assert!(!e.contains("secret") && !e.contains("127.0.0.1"), "{e}");
        }
    }

    #[tokio::test]
    async fn a_single_sign_on_user_gets_pushes_while_signed_in() {
        let s = crate::test_state();
        let (base, log) = service().await;
        subscribe(&s, &format!("{base}/alice"), "sso:u-1", "admin", r#"["live","problems"]"#);
        let sign_in = |role: &str, left: i64| {
            crate::seed(
                &s,
                &format!(
                    "INSERT INTO users(id, name, role, first_seen) VALUES ('sso:u-1', 'alice', '{role}', 0)
                        ON CONFLICT(id) DO UPDATE SET role = excluded.role;
                     INSERT INTO sessions(token_hash, role, user, expires_at) VALUES (hex(randomblob(8)), '{role}', 'sso:u-1', {})",
                    crate::now() + left
                ),
            )
        };
        let got = async || {
            log.lock().unwrap().clear();
            for kind in ["recording_started", "recording_failed"] {
                notify(s.clone(), kind.into(), "vexa".into(), None).await;
            }
            log.lock().unwrap().len()
        };
        sign_in("admin", -1);
        assert_eq!(got().await, 0); // expired
        sign_in("admin", 600);
        assert_eq!(got().await, 2);
        // an admin no longer: the older session is still open, but the last sign-in says viewer
        sign_in("viewer", 600);
        assert_eq!(got().await, 1);
        sign_in("admin", 600);
        assert_eq!(got().await, 2);
        // what is left is a viewer's session
        crate::seed(&s, "DELETE FROM sessions WHERE role = 'admin'");
        assert_eq!(got().await, 1);
        crate::seed(&s, "DELETE FROM sessions");
        assert_eq!(got().await, 0);
        // a device they linked isn't a sign-in: it outlives them at the provider
        crate::seed(
            &s,
            &format!(
                "INSERT INTO sessions(token_hash, role, user, device, expires_at) VALUES ('tv', 'admin', 'sso:u-1', 'TV', {})",
                crate::now() + 600
            ),
        );
        assert_eq!(got().await, 0);
        sign_in("admin", 600);
        assert_eq!(got().await, 2);
    }

    #[tokio::test]
    async fn a_viewer_gets_no_problems() {
        let s = crate::test_state();
        let (base, log) = service().await;
        // as if a request had got it stored
        subscribe(&s, &format!("{base}/viewer"), "viewer", "viewer", r#"["live","problems"]"#);
        subscribe(&s, &format!("{base}/admin"), "admin", "admin", r#"["problems"]"#);
        notify(s.clone(), "recording_failed".into(), "vexa".into(), None).await;
        assert_eq!(paths(&log), ["/admin"]);
        notify(s.clone(), "recording_started".into(), "vexa".into(), None).await;
        assert_eq!(paths(&log), ["/admin", "/viewer"]);
    }
}
