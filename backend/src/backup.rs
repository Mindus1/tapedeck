use crate::{channels::Rules, plan::Plan, sites::Tool, storage::Policy};
use aws_lc_rs::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, num::NonZeroU32};

const FORMAT: &str = "tapedeck-settings";
// OWASP's recommendation for PBKDF2-HMAC-SHA256; many tests log in, and it takes a third of a second in a debug build
pub const ITERATIONS: u32 = if cfg!(test) { 1_000 } else { 600_000 };

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Settings {
    pub client_id: String,
    pub client_secret: String,
    pub oauth_token: String,
    pub poll_interval_secs: u64,
    pub download_path: String,
    /// The transcription, AI and storage settings (`ai::SETTING_KEYS`, `storage::SETTING_KEYS`), the API
    /// key included; files from before they existed have none.
    #[serde(default)]
    pub ai: BTreeMap<String, String>,
    /// Each a `Channel`, read one by one so that a damaged one costs only itself. Files from before they were in it have none.
    #[serde(default)]
    pub channels: Vec<serde_json::Value>,
}

/// What it takes to record a channel on another install.
#[derive(Serialize, Deserialize)]
pub struct Channel {
    pub key: String,
    pub name: String,
    /// By their kind. A pause isn't in it, nor is "this stream": both are over with the stream they are about.
    #[serde(default)]
    pub schedules: BTreeMap<String, Schedule>,
    #[serde(default)]
    pub rules: Rules,
    #[serde(default)]
    pub cleanup: Policy,
    /// The address of the picture its platform gave.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// The page its extension named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<Site>,
}

impl Channel {
    pub fn is_empty(&self) -> bool {
        self.schedules.is_empty() && self.rules == Rules::default() && self.cleanup == Policy::default()
    }
}

#[derive(Serialize, Deserialize)]
pub struct Schedule {
    pub quality: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The stream that was on when "next stream" was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<String>,
}

/// Another site as `sites` keeps it, its address whole: the tools need the token that may be in it.
#[derive(Serialize, Deserialize)]
pub struct Site {
    pub url: String,
    pub tool: Tool,
    pub judge: Tool,
}

/// The exported file: `settings` in plain text, or `encrypted` with AES-256-GCM under a
/// password-derived key.
#[derive(Serialize, Deserialize)]
pub struct File {
    format: String,
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted: Option<Encrypted>,
}

#[derive(Serialize, Deserialize)]
struct Encrypted {
    kdf: String,
    iterations: u32,
    salt: String,
    nonce: String,
    data: String,
}

fn key(password: &str, salt: &[u8], iterations: u32) -> Result<aead::LessSafeKey, String> {
    // the file names its own count: a made-up one mustn't keep a core busy for hours
    let iterations = NonZeroU32::new(iterations).filter(|n| n.get() <= 10 * ITERATIONS).ok_or("Damaged file")?;
    let mut key = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, iterations, salt, password.as_bytes(), &mut key);
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key).map_err(|_| "Cannot create key")?;
    Ok(aead::LessSafeKey::new(key))
}

pub fn export(settings: Settings, password: Option<&str>) -> Result<File, String> {
    let Some(password) = password.filter(|p| !p.is_empty()) else {
        return Ok(File { format: FORMAT.into(), version: 1, settings: Some(settings), encrypted: None });
    };
    let rng = SystemRandom::new();
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; aead::NONCE_LEN]);
    rng.fill(&mut salt).and_then(|_| rng.fill(&mut nonce)).map_err(|_| "No randomness")?;
    let mut data = serde_json::to_vec(&settings).map_err(|e| e.to_string())?;
    key(password, &salt, ITERATIONS)?
        .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(FORMAT), &mut data)
        .map_err(|_| "Encryption failed")?;
    let encrypted = Encrypted {
        kdf: "pbkdf2-sha256".into(),
        iterations: ITERATIONS,
        salt: B64.encode(salt),
        nonce: B64.encode(nonce),
        data: B64.encode(data),
    };
    Ok(File { format: FORMAT.into(), version: 1, settings: None, encrypted: Some(encrypted) })
}

pub fn import(file: File, password: Option<&str>) -> Result<Settings, String> {
    if file.format != FORMAT || file.version != 1 {
        return Err("Not a Tapedeck settings file".into());
    }
    match (file.settings, file.encrypted) {
        (Some(settings), _) => Ok(settings),
        (None, Some(enc)) => {
            let password = password.filter(|p| !p.is_empty()).ok_or("This file is encrypted: enter its password")?;
            let damaged = |_| "Damaged file".to_string();
            let salt = B64.decode(&enc.salt).map_err(damaged)?;
            let nonce: [u8; aead::NONCE_LEN] = B64.decode(&enc.nonce).map_err(damaged)?.try_into().map_err(|_| "Damaged file")?;
            let mut data = B64.decode(&enc.data).map_err(damaged)?;
            let plain = key(password, &salt, enc.iterations)?
                .open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(FORMAT), &mut data)
                .map_err(|_| "Wrong password or damaged file")?;
            serde_json::from_slice(plain).map_err(|e| e.to_string())
        }
        (None, None) => Err("The file contains no settings".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{File, Settings, export, import};

    fn sample() -> Settings {
        Settings {
            client_id: "id".into(),
            client_secret: "secret".into(),
            oauth_token: "token".into(),
            poll_interval_secs: 60,
            download_path: "/recordings".into(),
            ai: [("ai_engine".to_string(), "cloud".to_string())].into(),
            channels: vec![serde_json::json!({ "key": "vexa", "name": "Vexa" })],
        }
    }

    // through JSON, like a downloaded and re-uploaded file
    fn roundtrip(file: File) -> File {
        serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap()
    }

    #[test]
    fn exports_and_imports_settings() {
        let plain = roundtrip(export(sample(), None).unwrap());
        assert_eq!(import(plain, None).unwrap(), sample());

        let file = serde_json::to_string(&export(sample(), Some("pw")).unwrap()).unwrap();
        assert!(!file.contains("secret")); // encrypted, not just encoded
        let encrypted = || serde_json::from_str::<File>(&file).unwrap();
        assert_eq!(import(encrypted(), Some("pw")).unwrap(), sample());
        assert_eq!(import(encrypted(), Some("wrong")).unwrap_err(), "Wrong password or damaged file");
        assert!(import(encrypted(), None).is_err());

        let mut huge: File = encrypted();
        huge.encrypted.as_mut().unwrap().iterations = u32::MAX;
        assert_eq!(import(huge, Some("pw")).unwrap_err(), "Damaged file");
    }
}
