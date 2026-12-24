//! Lokasi data di disk, mengikuti `src/lib/db/paths.js` + `src/lib/dataDir.js`.

use std::path::{Path, PathBuf};

/// Nama aplikasi referensi; dipakai untuk direktori data default.
const REFERENCE_APP_NAME: &str = "9router";
/// Nama data dir milik AmbisRouter sendiri (pengguna lama).
const AMBIS_APP_NAME: &str = "ambis-router";
/// File config gaya lama AmbisRouter, penanda bahwa direktori berisi data Ambis.
const AMBIS_CONFIG_FILE: &str = "ambis-config.json";

#[derive(Clone, Debug)]
pub struct Paths {
    pub data_dir: PathBuf,
    /// Database milik AmbisRouter sendiri, bukan salinan tata letak 9router.
    own: bool,
}

impl Paths {
    /// Resolusi direktori data: `DATA_DIR` eksplisit → data dir Ambis lama → default OS.
    pub fn resolve(configured: Option<impl AsRef<Path>>) -> Self {
        if let Some(configured) = configured {
            let configured = configured.as_ref();
            if !is_unusable_unix_path_on_windows(configured)
                && ensure_dir(configured).is_ok() {
                    return Self {
                        data_dir: configured.to_path_buf(),
                        own: false,
                    };
                }
        }

        for candidate in [platform_default(AMBIS_APP_NAME), platform_default(REFERENCE_APP_NAME)] {
            if candidate.join(AMBIS_CONFIG_FILE).exists() || candidate.join("db").exists() {
                return Self::at(candidate);
            }
        }

        Self::at(platform_default(REFERENCE_APP_NAME))
    }

    /// Direktori data untuk root proyek (dipakai test dan mode portable).
    pub fn at(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            own: false,
        }
    }

    /// Tata letak AmbisRouter: `<dir>/ambis-router.sqlite`. Namanya sengaja berbeda dari milik
    /// 9router, karena folder datanya bisa sama dan kedua program tidak boleh menulis file yang
    /// sama. File JSON lama 9router di folder itu juga tidak ikut diimpor.
    pub fn own(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            own: true,
        }
    }

    pub fn imports_legacy(&self) -> bool {
        !self.own
    }

    pub fn db_dir(&self) -> PathBuf {
        if self.own {
            return self.data_dir.clone();
        }
        self.data_dir.join("db")
    }

    /// Nama file sama dengan referensi supaya bisa menunjuk database yang sudah ada.
    pub fn data_file(&self) -> PathBuf {
        self.db_dir().join(if self.own { "ambis-router.sqlite" } else { "data.sqlite" })
    }

    pub fn backups_dir(&self) -> PathBuf {
        // Folder backup dipangkas otomatis, jadi namanya harus khas milik AmbisRouter.
        self.db_dir().join(if self.own { "ambis-router-backups" } else { "backups" })
    }

    /// File JSON gaya lama yang diimpor sekali saat database masih kosong.
    pub fn legacy_main(&self) -> PathBuf {
        self.data_dir.join("db.json")
    }

    pub fn legacy_usage(&self) -> PathBuf {
        self.data_dir.join("usage.json")
    }

    pub fn legacy_disabled(&self) -> PathBuf {
        self.data_dir.join("disabledModels.json")
    }

    pub fn legacy_details(&self) -> PathBuf {
        self.data_dir.join("request-details.json")
    }

    /// Penanda bahwa impor JSON lama sudah selesai; mencegah impor ulang setelah
    /// pengguna menghapus `data.sqlite`.
    pub fn migrated_marker(&self) -> PathBuf {
        self.db_dir().join(".migrated-from-json")
    }

    pub fn legacy_files(&self) -> [PathBuf; 4] {
        [
            self.legacy_main(),
            self.legacy_usage(),
            self.legacy_disabled(),
            self.legacy_details(),
        ]
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [self.data_dir.clone(), self.db_dir(), self.backups_dir()] {
            ensure_dir(&dir)?;
        }
        Ok(())
    }
}

fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)
}

/// Referensi mengabaikan `DATA_DIR` bergaya Unix di Windows (biasanya dari `.env` yang
/// ditulis untuk Docker) karena path itu tidak valid di sana.
fn is_unusable_unix_path_on_windows(path: &Path) -> bool {
    cfg!(windows) && path.to_string_lossy().starts_with('/')
}

/// `%APPDATA%\<app>` di Windows, `~/.<app>` di sistem lain.
fn platform_default(app_name: &str) -> PathBuf {
    if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join("AppData").join("Roaming")));
        if let Some(appdata) = appdata {
            return appdata.join(app_name);
        }
    }
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(format!(".{app_name}"))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_paths_match_reference_layout() {
        let paths = Paths::at("D:/data");
        assert_eq!(paths.data_file(), PathBuf::from("D:/data/db/data.sqlite"));
        assert_eq!(paths.backups_dir(), PathBuf::from("D:/data/db/backups"));
        assert_eq!(paths.migrated_marker(), PathBuf::from("D:/data/db/.migrated-from-json"));
        assert_eq!(paths.legacy_main(), PathBuf::from("D:/data/db.json"));
    }

    #[test]
    fn own_layout_never_touches_reference_files() {
        let own = Paths::own("D:/data");
        let reference = Paths::at("D:/data");
        assert_eq!(own.data_file(), PathBuf::from("D:/data/ambis-router.sqlite"));
        assert_ne!(own.data_file(), reference.data_file());
        assert_ne!(own.backups_dir(), reference.backups_dir());
        assert!(!own.imports_legacy());
    }

    #[test]
    fn explicit_data_dir_wins() {
        // Buat dir di workspace target (proses cargo-test tak bisa tulis %TEMP% di sandbox).
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
        std::fs::create_dir_all(&base).expect("create workspace temp base");
        let dir = base.join(format!("paths-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let paths = Paths::resolve(Some(&dir));
        assert_eq!(paths.data_dir, dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_dir_is_platform_specific() {
        let paths = Paths::resolve(None::<PathBuf>);
        let name = paths.data_dir.file_name().unwrap().to_string_lossy().to_string();
        if cfg!(windows) {
            assert_eq!(name, "9router");
        } else {
            assert_eq!(name, ".9router");
        }
    }
}
