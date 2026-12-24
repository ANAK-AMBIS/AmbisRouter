//! Pembaruan dari rilis GitHub. Router hanya melihat apakah ada versi baru; mengunduh dan
//! memasangnya menunggu pengguna menekan tombol. File yang tanda tangan atau sidik jarinya tidak
//! cocok dibuang, dan versi baru yang gagal jalan diganti lagi dengan yang lama.

use std::fs;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use ambis_release::{hex, parse_version, verify, Asset, Manifest};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedSender;

use crate::Components;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_MANIFEST: usize = 256 * 1024;
pub(crate) const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Alasan server berhenti.
#[derive(Debug, PartialEq)]
pub enum Stop {
    Quit,
    /// Exe baru yang sudah diperiksa, siap menggantikan yang sekarang.
    Update(PathBuf),
}

/// Kosong selama kunci rilis belum dibuat.
pub(crate) fn public_key() -> &'static str {
    option_env!("AMBIS_UPDATE_KEY").unwrap_or(include_str!("../release/update-key.pub")).trim()
}

pub(crate) fn releases() -> &'static str {
    let url = option_env!("AMBIS_RELEASES_URL").unwrap_or("https://github.com/ANAK-AMBIS/AmbisRouter/releases");
    url.trim_end_matches('/')
}

/// Pengguna tidak mematikan pemeriksaan harian di Settings.
pub(crate) fn may_check(components: &Components) -> bool {
    components.loader.snapshot().settings.extra.get("autoUpdateCheck") != Some(&Value::Bool(false))
}

/// Tempat mengambil rilis dan kunci untuk memeriksanya.
#[derive(Clone, Debug)]
pub struct Source {
    pub releases: String,
    pub key: String,
    pub target: String,
}

impl Source {
    /// Ditentukan saat exe dirilis, bukan lewat environment pengguna. `None` kalau exe dibuat
    /// sendiri dari kode sumber.
    pub fn built_in() -> Option<Self> {
        let key = public_key();
        let target = option_env!("AMBIS_RELEASE_TARGET").unwrap_or("");
        (!key.is_empty() && !target.is_empty()).then(|| Self {
            releases: releases().into(),
            key: key.into(),
            target: target.into(),
        })
    }
}

#[derive(Default)]
struct State {
    latest: Option<Manifest>,
    checked: Option<SystemTime>,
    error: Option<String>,
    installing: bool,
}

pub struct Updater {
    source: Option<Source>,
    exe: PathBuf,
    stop: UnboundedSender<Stop>,
    state: Mutex<State>,
}

impl Updater {
    /// `problem`: kegagalan pembaruan sebelumnya, supaya terlihat di dashboard.
    pub fn new(source: Option<Source>, exe: PathBuf, stop: UnboundedSender<Stop>, problem: Option<String>) -> Self {
        Self { source, exe, stop, state: Mutex::new(State { error: problem, ..State::default() }) }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stop(&self, stop: Stop) {
        let _ = self.stop.send(stop);
    }

    /// Versi baru yang bisa dipasang, kalau ada.
    pub fn available(&self) -> Option<String> {
        self.state().latest.as_ref().map(|manifest| manifest.version.clone())
    }

    pub fn status(&self) -> Value {
        let state = self.state();
        let latest = state.latest.as_ref().zip(self.source.as_ref()).map(|(manifest, source)| {
            json!({
                "version": manifest.version,
                "notes": manifest.notes,
                "size": manifest.files.get(&source.target).map(|asset| asset.size),
            })
        });
        json!({
            "current": VERSION,
            "supported": self.source.is_some(),
            "releases": self.source.as_ref().map(|source| &source.releases),
            "latest": latest,
            "checkedAt": state.checked.map(|at| chrono::DateTime::<chrono::Utc>::from(at).to_rfc3339()),
            "error": state.error,
            "installing": state.installing,
        })
    }

    /// Lihat rilis terbaru. Hasil maupun kegagalannya ikut tersimpan untuk `status`.
    pub async fn check(&self) -> Result<(), String> {
        let source = self.source()?;
        let result = newer_release(source).await;
        let mut state = self.state();
        state.checked = Some(SystemTime::now());
        match result {
            Ok(latest) => {
                state.latest = latest;
                state.error = None;
                Ok(())
            }
            Err(error) => {
                state.error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn source(&self) -> Result<&Source, String> {
        self.source.as_ref().ok_or_else(|| "Exe ini dibuat dari kode sumber, jadi tidak diperbarui dari sini.".into())
    }

    /// Berhenti setelah jeda singkat, supaya jawaban untuk dashboard sampai lebih dulu.
    pub fn stop_soon(&self, reason: Stop) {
        let stop = self.stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = stop.send(reason);
        });
    }

    /// Unduh dan periksa `version`, yaitu versi yang disetujui pengguna; rilis lain ditolak.
    /// Hasilnya exe yang siap dipasang lewat [`Stop::Update`].
    pub async fn fetch(&self, version: &str) -> Result<PathBuf, String> {
        let source = self.source()?;
        let asset = {
            let mut state = self.state();
            let latest = state.latest.as_ref().filter(|manifest| manifest.version == version);
            let latest = latest.ok_or("Versi itu bukan yang terbaru lagi. Periksa pembaruan dulu.")?;
            let asset = latest.files.get(&source.target).cloned().ok_or("File untuk komputer ini tidak ada.")?;
            if state.installing {
                return Err("Pembaruan sedang dipasang.".into());
            }
            state.installing = true;
            asset
        };
        let staged = sibling(&self.exe, "baru");
        let result = async {
            download(source, version, &asset, &staged).await?;
            runs_as(&staged, version).await
        }
        .await;
        if let Err(error) = result {
            let _ = fs::remove_file(&staged);
            let mut state = self.state();
            state.installing = false;
            state.error = Some(error.clone());
            return Err(error);
        }
        Ok(staged)
    }
}

/// Periksa sekali sehari, kecuali dimatikan di Settings.
pub async fn keep_checking(components: Arc<Components>) {
    let Some(updater) = components.updater.clone().filter(|updater| updater.source.is_some()) else {
        return;
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    loop {
        let due = updater.state().checked.is_none_or(|at| at.elapsed().is_ok_and(|age| age >= DAY));
        if due && may_check(&components) {
            match updater.check().await {
                Ok(()) => {
                    if let Some(version) = updater.available() {
                        tracing::info!("versi {version} tersedia; pasang dari dashboard, menu Settings");
                    }
                }
                Err(error) => tracing::warn!("pembaruan tidak bisa diperiksa: {error}"),
            }
        }
        // Lebih sering dari sehari, karena jam ini berhenti selama laptop tidur.
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        // Sampai di sini versi ini terbukti jalan, jadi exe lama tidak dibutuhkan lagi.
        clean(&updater.exe);
    }
}

async fn newer_release(source: &Source) -> Result<Option<Manifest>, String> {
    let url = format!("{}/latest/download/update.json", source.releases);
    let Some(manifest) = small_file(&url, MAX_MANIFEST).await? else {
        return Ok(None);
    };
    let signature = small_file(&format!("{url}.sig"), MAX_MANIFEST).await?.ok_or("Rilis terbaru tidak bertanda tangan.")?;
    let manifest = verify(&manifest, &String::from_utf8_lossy(&signature), &source.key)?;
    // Rilis lama yang sah pun ditolak, supaya tidak ada yang bisa menurunkan versi.
    if parse_version(&manifest.version) <= parse_version(VERSION) {
        return Ok(None);
    }
    if !manifest.files.contains_key(&source.target) {
        return Err(format!("Versi {} belum punya file untuk {}.", manifest.version, source.target));
    }
    Ok(Some(manifest))
}

async fn get(url: &str) -> Result<reqwest::Response, String> {
    let client = reqwest::Client::builder()
        .user_agent("AmbisRouter")
        .https_only(url.starts_with("https://"))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    client.get(url).send().await.map_err(|_| "Tempat rilis tidak bisa dihubungi. Periksa internet Anda.".to_owned())
}

/// `None` kalau filenya tidak ada, misalnya karena belum pernah ada rilis.
pub(crate) async fn small_file(url: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut response = get(url).await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!("Tempat rilis menjawab {}.", response.status()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Unduhan terputus.")? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            return Err("File di tempat rilis terlalu besar.".into());
        }
    }
    Ok(Some(bytes))
}

async fn download(source: &Source, version: &str, asset: &Asset, to: &Path) -> Result<(), String> {
    if asset.name.contains(['/', '\\', '?', '#']) {
        return Err("Nama file rilis tidak sah.".into());
    }
    let mut response = get(&format!("{}/download/v{version}/{}", source.releases, asset.name)).await?;
    if !response.status().is_success() {
        return Err(format!("Unduhan gagal: tempat rilis menjawab {}.", response.status()));
    }
    let failed = |e: std::io::Error| {
        format!("{} tidak bisa ditulis ({e}). Pasang versi baru secara manual dari halaman rilis.", to.display())
    };
    let mut file = fs::File::create(to).map_err(failed)?;
    let (mut hash, mut size) = (Sha256::new(), 0u64);
    while let Some(chunk) = response.chunk().await.map_err(|_| "Unduhan terputus. Coba lagi.")? {
        size += chunk.len() as u64;
        if size > asset.size {
            break;
        }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(failed)?;
    }
    if size != asset.size || hex(&hash.finalize()) != asset.sha256 {
        return Err("File yang diunduh tidak sama dengan yang ditandatangani, jadi dibuang.".into());
    }
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(failed)?;
    file.sync_all().map_err(failed)
}

/// Exe yang tidak bisa jalan di komputer ini ketahuan sebelum yang lama disentuh.
async fn runs_as(exe: &Path, version: &str) -> Result<(), String> {
    let mut command = tokio::process::Command::new(exe);
    command.arg("--version").stdin(Stdio::null()).kill_on_drop(true);
    // Antivirus bisa memeriksa file baru cukup lama.
    let output = tokio::time::timeout(Duration::from_secs(60), command.output()).await;
    match output {
        Ok(Ok(output)) if String::from_utf8_lossy(&output.stdout).trim() == format!("ambis-router {version}") => Ok(()),
        _ => Err(format!("Versi {version} tidak bisa dijalankan di komputer ini.")),
    }
}

/// `ambis-router.exe` → `ambis-router.baru.exe`, di folder yang sama supaya bisa di-rename.
fn sibling(exe: &Path, tag: &str) -> PathBuf {
    let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
    exe.with_file_name(match exe.extension() {
        Some(ext) => format!("{stem}.{tag}.{}", ext.to_string_lossy()),
        None => format!("{stem}.{tag}"),
    })
}

fn clean(exe: &Path) {
    for tag in ["lama", "baru"] {
        let _ = fs::remove_file(sibling(exe, tag));
    }
}

/// Ganti exe lalu jalankan yang baru sampai menjawab di `address`. Kalau gagal, exe lama kembali
/// ke tempatnya dan pemanggil boleh menjalankan server lagi. Server harus sudah berhenti.
pub fn replace(exe: &Path, staged: &Path, args: &[&str], address: SocketAddr) -> Result<Child, String> {
    let old = sibling(exe, "lama");
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|e| format!("Exe lama tidak bisa dipindahkan: {e}"))?;
    if let Err(error) = fs::rename(staged, exe) {
        return Err(put_back(&old, exe, format!("Exe baru tidak bisa dipasang: {error}")));
    }
    let mut child = match Command::new(exe).args(args).spawn() {
        Ok(child) => child,
        Err(error) => return Err(put_back(&old, exe, format!("Versi baru tidak bisa dijalankan: {error}"))),
    };
    if answers(&mut child, address) {
        return Ok(child);
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(put_back(&old, exe, "Versi baru gagal jalan.".into()))
}

fn put_back(old: &Path, exe: &Path, problem: String) -> String {
    // Windows melepas file proses yang baru dimatikan setelah jeda singkat.
    for _ in 0..50 {
        let _ = fs::remove_file(exe);
        if fs::rename(old, exe).is_ok() {
            return format!("{problem} Versi lama dipakai lagi.");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    format!("{problem} Versi lama ada di {}.", old.display())
}

fn answers(child: &mut Child, address: SocketAddr) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        if up(address).is_ok_and(|up| up) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

fn up(address: SocketAddr) -> std::io::Result<bool> {
    let mut stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(b"GET /up HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut head = [0; 12];
    stream.read_exact(&mut head)?;
    Ok(&head == b"HTTP/1.1 200")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siblings_keep_the_extension() {
        assert_eq!(sibling(Path::new("a/ambis-router.exe"), "baru"), Path::new("a/ambis-router.baru.exe"));
        assert_eq!(sibling(Path::new("a/ambis-router"), "lama"), Path::new("a/ambis-router.lama"));
    }

    #[test]
    fn a_new_version_that_does_not_run_is_rolled_back() {
        let dir = std::env::temp_dir().join(format!("ambis-update-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (exe, staged) = (dir.join("r.exe"), dir.join("r.baru.exe"));
        fs::write(&exe, "lama").unwrap();
        fs::write(&staged, "bukan program").unwrap();
        let error = replace(&exe, &staged, &[], "127.0.0.1:1".parse().unwrap()).unwrap_err();
        assert!(error.contains("Versi lama dipakai lagi"), "{error}");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "lama");
        assert!(!staged.exists() && !dir.join("r.lama.exe").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
