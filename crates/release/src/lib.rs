//! Format pembaruan: `update.json` berisi versi dan sidik jari setiap file, `update.json.sig`
//! berisi tanda tangan Ed25519-nya. Aplikasi memakai [`verify`]; alur rilis memakai [`sign`].

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// Ikut ditandatangani, supaya tanda tangan untuk hal lain tidak pernah berlaku di sini.
const CONTEXT: &[u8] = b"ambis-router update v1\n";
const DATA_CONTEXT: &[u8] = b"ambis-router provider-data v1\n";

/// Data provider bertanda tangan, di halaman rilis maupun di folder data pengguna.
pub const DATA_FILE: &str = "provider-data.signed";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    /// Kuncinya target, misalnya `windows-x86_64`.
    pub files: BTreeMap<String, Asset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl Asset {
    pub fn of(name: &str, bytes: &[u8]) -> Self {
        Self { name: name.into(), size: bytes.len() as u64, sha256: hex(&Sha256::digest(bytes)) }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `1.2.3`. Bentuk lain ditolak, supaya urutan versi tidak pernah meragukan.
pub fn parse_version(text: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = text
        .split('.')
        .map(|part| part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok()).flatten())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Kunci baru: (rahasia, publik), keduanya base64.
pub fn generate_key() -> Result<(String, String), String> {
    let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "kunci gagal dibuat")?;
    let secret = STANDARD.encode(secret.as_ref());
    let public = public_key(&secret)?;
    Ok((secret, public))
}

fn key_pair(secret: &str) -> Result<Ed25519KeyPair, String> {
    let bytes = STANDARD.decode(secret.trim()).map_err(|_| "kunci rahasia bukan base64")?;
    Ed25519KeyPair::from_pkcs8(&bytes).map_err(|_| "kunci rahasia tidak dikenali".into())
}

pub fn public_key(secret: &str) -> Result<String, String> {
    Ok(STANDARD.encode(key_pair(secret)?.public_key()))
}

/// Isi data provider dari repo, belum bertanda tangan.
pub fn data_bundle(repo: &Path) -> Result<Vec<u8>, String> {
    let mut bundle = serde_json::Map::new();
    for (name, file) in [
        ("info", "crates/engine/assets/data.json"),
        ("registry", "crates/engine/assets/registry.json"),
        ("models", "crates/engine/assets/provider-models.json"),
        ("pricing", "crates/engine/assets/pricing.json"),
        ("capabilities", "crates/engine/assets/capabilities.json"),
        ("catalog", "crates/shared/assets/catalog.json"),
    ] {
        let text = std::fs::read_to_string(repo.join(file)).map_err(|e| format!("{file}: {e}"))?;
        bundle.insert(name.into(), serde_json::from_str(&text).map_err(|e| format!("{file}: {e}"))?);
    }
    serde_json::to_vec(&bundle).map_err(|e| e.to_string())
}

fn sign_as(context: &[u8], bytes: &[u8], secret: &str) -> Result<String, String> {
    Ok(STANDARD.encode(key_pair(secret)?.sign(&[context, bytes].concat())))
}

fn check(context: &[u8], bytes: &[u8], signature: &str, public: &str) -> Result<(), String> {
    let public = STANDARD.decode(public.trim()).map_err(|_| "kunci publik rusak")?;
    let signature = STANDARD.decode(signature.trim()).map_err(|_| "tanda tangan pembaruan rusak")?;
    UnparsedPublicKey::new(&ED25519, public)
        .verify(&[context, bytes].concat(), &signature)
        .map_err(|_| "tanda tangan pembaruan tidak cocok".into())
}

pub fn sign(manifest: &[u8], secret: &str) -> Result<String, String> {
    sign_as(CONTEXT, manifest, secret)
}

/// Isi [`DATA_FILE`]: tanda tangan di baris pertama, lalu JSON-nya. Satu file, supaya data dan
/// tanda tangan tidak pernah terunduh dari dua versi berbeda.
pub fn seal_data(json: &[u8], secret: &str) -> Result<Vec<u8>, String> {
    Ok([sign_as(DATA_CONTEXT, json, secret)?.as_bytes(), b"\n", json].concat())
}

/// JSON di dalam [`DATA_FILE`], hanya kalau tanda tangannya cocok dengan `public`.
pub fn open_data<'a>(file: &'a [u8], public: &str) -> Result<&'a [u8], String> {
    let end = file.iter().position(|byte| *byte == b'\n').ok_or("data provider terpotong")?;
    let (signature, json) = (&file[..end], &file[end + 1..]);
    check(DATA_CONTEXT, json, &String::from_utf8_lossy(signature), public)?;
    Ok(json)
}

/// Isi `update.json`, hanya kalau tanda tangannya cocok dengan `public`.
pub fn verify(manifest: &[u8], signature: &str, public: &str) -> Result<Manifest, String> {
    check(CONTEXT, manifest, signature, public)?;
    let manifest: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("update.json rusak: {e}"))?;
    if parse_version(&manifest.version).is_none() {
        return Err(format!("nomor versi '{}' tidak dikenali", manifest.version));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_signed_bytes_are_accepted() {
        let (secret, public) = generate_key().unwrap();
        let manifest = Manifest {
            version: "1.2.3".into(),
            notes: "catatan".into(),
            files: [("windows-x86_64".to_owned(), Asset::of("a.exe", b"isi"))].into(),
        };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let signature = sign(&bytes, &secret).unwrap();
        assert_eq!(verify(&bytes, &format!("{signature}\n"), &public).unwrap(), manifest);

        let changed = String::from_utf8(bytes.clone()).unwrap().replace("1.2.3", "1.2.4");
        assert!(verify(changed.as_bytes(), &signature, &public).is_err());
        assert!(verify(&bytes, &signature, &generate_key().unwrap().1).is_err());
        assert!(verify(&bytes, "", &public).is_err());
        assert!(verify(&bytes, &signature, "").is_err());
        // Tanda tangan atas isi yang sama tanpa konteks tidak berlaku.
        let bare = STANDARD.encode(key_pair(&secret).unwrap().sign(&bytes));
        assert!(verify(&bytes, &bare, &public).is_err());
    }

    #[test]
    fn sealed_data_opens_only_unchanged_and_only_as_data() {
        let (secret, public) = generate_key().unwrap();
        let file = seal_data(b"{\"a\":1}", &secret).unwrap();
        assert_eq!(open_data(&file, &public).unwrap(), b"{\"a\":1}");
        let mut changed = file.clone();
        *changed.last_mut().unwrap() = b' ';
        assert!(open_data(&changed, &public).is_err());
        assert!(open_data(&file, &generate_key().unwrap().1).is_err());
        assert!(open_data(b"", &public).is_err());
        // Tanda tangan rilis aplikasi tidak berlaku untuk data, dan sebaliknya.
        let json = br#"{"version":"1.2.3","files":{}}"#;
        let release = sign(json, &secret).unwrap();
        assert!(verify(json, &release, &public).is_ok());
        assert!(open_data(&[release.as_bytes(), b"\n", json].concat(), &public).is_err());
        let sealed = seal_data(json, &secret).unwrap();
        let signature = String::from_utf8_lossy(&sealed[..sealed.len() - json.len()]).into_owned();
        assert!(verify(json, &signature, &public).is_err());
    }

    #[test]
    fn versions() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        for bad in ["", "1", "1.2", "1.2.3.4", "v1.2.3", "1.2.3-beta", "1..3", "+1.2.3"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }
}
