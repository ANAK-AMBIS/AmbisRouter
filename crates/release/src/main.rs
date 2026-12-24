//! Alat untuk pembuat rilis; tidak ikut dipasang ke pengguna. Cara pakai: docs/rilis.md.

use ambis_release::{generate_key, parse_version, public_key, sign, verify, Asset, Manifest};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = "\
ambis-release keygen <file kunci rahasia> <file kunci publik>
ambis-release manifest <versi> <folder file rilis> <file kunci publik> [file catatan]
    Kunci rahasia dibaca dari environment UPDATE_SIGNING_KEY.";

/// Nama file rilis: `ambis-router-<target>`, dengan `.exe` di Windows.
const PREFIX: &str = "ambis-router-";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen", secret, public] => keygen(Path::new(secret), Path::new(public)),
        ["manifest", version, dir, public] => manifest(version, Path::new(dir), Path::new(public), None),
        ["manifest", version, dir, public, notes] => {
            manifest(version, Path::new(dir), Path::new(public), Some(Path::new(notes)))
        }
        _ => Err(HELP.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(secret_file: &Path, public_file: &Path) -> Result<(), String> {
    let (secret, public) = generate_key()?;
    let mut options = fs::OpenOptions::new();
    // Kunci yang tertimpa membuat semua instalasi lama tidak bisa diperbarui lagi.
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(secret_file)
        .and_then(|mut file| file.write_all(secret.as_bytes()))
        .map_err(|e| format!("{}: {e}", secret_file.display()))?;
    fs::write(public_file, format!("{public}\n")).map_err(|e| format!("{}: {e}", public_file.display()))?;
    println!("Kunci rahasia: {}\nKunci publik : {}", secret_file.display(), public_file.display());
    Ok(())
}

fn manifest(version: &str, dir: &Path, public_file: &Path, notes: Option<&Path>) -> Result<(), String> {
    parse_version(version).ok_or("versi harus berbentuk 1.2.3")?;
    let read = |path: &Path| fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let text = |path: &Path| read(path).map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned());
    let secret = std::env::var("UPDATE_SIGNING_KEY").map_err(|_| "UPDATE_SIGNING_KEY belum diisi")?;
    let public = text(public_file)?;
    if public_key(&secret)? != public {
        return Err(format!("UPDATE_SIGNING_KEY bukan pasangan {}", public_file.display()));
    }

    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(target) = name.strip_prefix(PREFIX) {
            files.insert(target.trim_end_matches(".exe").to_owned(), Asset::of(&name, &read(&path)?));
        }
    }
    if files.is_empty() {
        return Err(format!("tidak ada file {PREFIX}* di {}", dir.display()));
    }
    let notes = notes.map(text).transpose()?.unwrap_or_default();
    let manifest = Manifest { version: version.into(), notes, files };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let signature = sign(&bytes, &secret)?;
    verify(&bytes, &signature, &public)?;
    let write = |name: &str, bytes: &[u8]| fs::write(dir.join(name), bytes).map_err(|e| format!("{name}: {e}"));
    write("update.json", &bytes)?;
    write("update.json.sig", signature.as_bytes())?;
    println!("{version}: {}", manifest.files.keys().cloned().collect::<Vec<_>>().join(", "));
    Ok(())
}
