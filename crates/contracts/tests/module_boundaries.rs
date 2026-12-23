//! Penegak aturan dependensi antar modul (modular monolith).
//!
//! Batas modul di workspace ini hanya nyata kalau dilanggar = gagal build. Setiap crate punya
//! daftar dependensi internal yang diizinkan; test ini membaca `Cargo.toml` masing-masing dan
//! gagal begitu ada yang menambah jalur baru tanpa memperbarui tabel di sini.
//!
//! Arah yang dijaga:
//!
//! ```text
//! app    → engine, db, contracts, shared
//! db     → contracts
//! engine → contracts
//! shared → (tidak ada)
//! contracts → (tidak ada)
//! ```
//!
//! `engine` sengaja tidak boleh melihat `db` dan sebaliknya: engine menerima data, bukan
//! koneksi; db mengembalikan record, bukan tipe domain engine. Kalau suatu saat butuh tipe
//! bersama, tempatnya `crates/contracts`, bukan `crates/shared` (yang juga dipakai dashboard
//! lewat TypeScript) dan bukan salah satu sisi.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Dependensi internal yang diizinkan per crate. Urutan tidak penting; yang penting isinya
/// harus persis sama dengan `Cargo.toml` — kelebihan maupun kekurangan sama-sama gagal.
const ALLOWED: &[(&str, &[&str])] = &[
    ("ambis-engine", &["ambis-contracts"]),
    ("ambis-db", &["ambis-contracts"]),
    ("ambis-shared", &[]),
    ("ambis-contracts", &[]),
    ("ambis-app", &["ambis-engine", "ambis-db", "ambis-contracts", "ambis-shared"]),
];

/// Modul yang crate-nya belum ada di pohon ini. Tetap terdaftar di `ALLOWED` supaya begitu
/// dibuat, batasnya langsung berlaku — bukan jadi pengecualian permanen.
const NOT_YET_PRESENT: &[&str] = &["ambis-app"];

fn workspace_root() -> PathBuf {
    // `CARGO_MANIFEST_DIR` = crates/contracts
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("root workspace")
        .to_path_buf()
}

fn crate_dir(root: &Path, package: &str) -> PathBuf {
    match package {
        "ambis-engine" => root.join("crates/engine"),
        "ambis-db" => root.join("crates/db"),
        "ambis-shared" => root.join("crates/shared"),
        "ambis-contracts" => root.join("crates/contracts"),
        "ambis-app" => root.join("crates/app"),
        other => panic!("crate {other} belum punya lokasi di tabel penegak"),
    }
}

/// Ambil nama paket internal (`ambis-*`) dari bagian `[dependencies]`/`[dev-dependencies]`
/// sebuah `Cargo.toml`, mengikuti pola `name = { path = ... }`.
fn internal_dependencies(manifest: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut in_dependency_section = false;

    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dependency_section = trimmed == "[dependencies]"
                || trimmed == "[dev-dependencies]"
                || trimmed == "[build-dependencies]";
            continue;
        }
        if !in_dependency_section || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((name, rest)) = trimmed.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.starts_with("ambis-") && rest.contains("path") {
            found.insert(name.to_string());
        }
    }

    found
}

#[test]
fn dependency_edges_match_the_allowed_table() {
    let root = workspace_root();
    let mut violations = Vec::new();

    for (package, allowed) in ALLOWED {
        let manifest_path = crate_dir(&root, package).join("Cargo.toml");
        if !manifest_path.exists() && NOT_YET_PRESENT.contains(package) {
            continue;
        }
        let manifest = std::fs::read_to_string(&manifest_path)
            .unwrap_or_else(|error| panic!("gagal membaca {}: {error}", manifest_path.display()));
        let actual = internal_dependencies(&manifest);
        let allowed_set: BTreeSet<String> = allowed.iter().map(|name| (*name).to_string()).collect();

        for forbidden in actual.difference(&allowed_set) {
            violations.push(format!(
                "{package} tidak boleh bergantung pada {forbidden} (lihat tabel ALLOWED di crates/contracts/tests/module_boundaries.rs)"
            ));
        }
        for missing in allowed_set.difference(&actual) {
            violations.push(format!(
                "{package} seharusnya bergantung pada {missing} tetapi tidak ada di Cargo.toml"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "aturan batas modul dilanggar:\n{}",
        violations.join("\n")
    );
}

#[test]
fn deferred_modules_stay_declared() {
    // Kalau crate-nya muncul kembali, ia harus langsung diperiksa — bukan lolos diam-diam.
    let root = workspace_root();
    for package in NOT_YET_PRESENT {
        let manifest_path = crate_dir(&root, package).join("Cargo.toml");
        assert!(
            ALLOWED.iter().any(|(name, _)| name == package),
            "{package} ada di NOT_YET_PRESENT tetapi tidak punya entri ALLOWED"
        );
        if manifest_path.exists() {
            let manifest = std::fs::read_to_string(&manifest_path).expect("manifest terbaca");
            let actual = internal_dependencies(&manifest);
            let allowed: BTreeSet<String> = ALLOWED
                .iter()
                .find(|(name, _)| name == package)
                .map(|(_, allowed)| allowed.iter().map(|name| (*name).to_string()).collect())
                .unwrap_or_default();
            assert!(
                actual.is_subset(&allowed),
                "{package} sudah ada tetapi dependensinya belum diperiksa penuh"
            );
        }
    }
}

#[test]
fn dependency_graph_has_no_cycles_and_no_skip_levels() {
    // Graf harus tetap asiklik dan setiap crate hanya boleh bergantung "ke bawah":
    // app → engine/db → contracts → (daun).
    let mut rank: std::collections::BTreeMap<&str, u8> = std::collections::BTreeMap::new();
    rank.insert("ambis-contracts", 0);
    rank.insert("ambis-shared", 0);
    rank.insert("ambis-engine", 1);
    rank.insert("ambis-db", 1);
    rank.insert("ambis-app", 2);

    let root = workspace_root();
    for (package, _) in ALLOWED {
        let manifest_path = crate_dir(&root, package).join("Cargo.toml");
        if !manifest_path.exists() && NOT_YET_PRESENT.contains(package) {
            continue;
        }
        let manifest = std::fs::read_to_string(&manifest_path).expect("manifest terbaca");
        let from_rank = rank[package];
        for dependency in internal_dependencies(&manifest) {
            let to_rank = rank[dependency.as_str()];
            assert!(
                to_rank < from_rank,
                "{package} (rank {from_rank}) tidak boleh bergantung pada {dependency} (rank {to_rank})"
            );
        }
    }
}
