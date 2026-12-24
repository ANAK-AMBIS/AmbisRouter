//! Bagian yang hanya ada di exe desktop Windows (fitur `desktop`): jendela pesan, clipboard, dan
//! jalan saat login. Di build lain semuanya tidak melakukan apa-apa.

pub use imp::*;

#[cfg(all(windows, feature = "desktop"))]
mod imp {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_YESNO,
    };
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    /// Aplikasi berjalan tanpa jendela terminal, dengan ikon di tray.
    pub const ACTIVE: bool = true;

    const NAME: &str = "AmbisRouter";
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Tempat Task Manager mencatat program yang dimatikan pengguna di tab Startup.
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    /// Ditulis Inno Setup; GUID-nya sama dengan `AppId` di installer/ambis-router.iss.
    const INSTALLED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{7D0B6C52-3E0B-4C52-9A35-5C1F3A8E6B21}_is1";

    /// Dijalankan dari terminal: keluarannya tampil di terminal itu.
    pub fn attach_console() {
        // SAFETY: tidak menerima pointer; gagal kalau tidak ada terminal, dan itu tidak apa-apa.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn message_box(text: &str, style: u32) -> i32 {
        let (text, title) = (wide(text), wide(NAME));
        // SAFETY: kedua teks diakhiri nol dan hidup sampai jendelanya ditutup.
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), style | MB_SETFOREGROUND) }
    }

    pub fn alert(text: &str) {
        message_box(text, MB_OK | MB_ICONERROR);
    }

    pub fn ask(text: &str) -> bool {
        message_box(text, MB_YESNO | MB_ICONINFORMATION) == IDYES
    }

    /// Salin rahasia tanpa masuk ke riwayat clipboard Windows.
    pub fn copy_secret(text: &str) -> bool {
        let format = wide("ExcludeClipboardContentFromMonitorProcessing");
        // SAFETY: clipboard ditutup lagi sebelum keluar, dan setiap blok memori berukuran sesuai
        // isinya; kepemilikannya pindah ke Windows lewat SetClipboardData.
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return false;
            }
            EmptyClipboard();
            put(RegisterClipboardFormatW(format.as_ptr()), &[0]);
            let done = put(CF_UNICODETEXT.into(), &wide(text));
            CloseClipboard();
            done
        }
    }

    unsafe fn put(format: u32, data: &[u16]) -> bool {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(data));
        let target = GlobalLock(memory).cast::<u16>();
        if target.is_null() {
            return false;
        }
        target.copy_from_nonoverlapping(data.as_ptr(), data.len());
        GlobalUnlock(memory);
        !SetClipboardData(format, memory).is_null()
    }

    fn command() -> Option<String> {
        Some(format!("\"{}\" --no-browser", std::env::current_exe().ok()?.display()))
    }

    /// Apakah exe ini jalan saat login. `None` kalau tidak didukung.
    pub fn autostart() -> Option<bool> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let ours = user
            .open_subkey(RUN)
            .and_then(|key| key.get_value::<String, _>(NAME))
            .is_ok_and(|value| command().is_some_and(|ours| ours.eq_ignore_ascii_case(&value)));
        let refused = user
            .open_subkey(APPROVED)
            .and_then(|key| key.get_raw_value(NAME))
            .is_ok_and(|value| value.bytes.first().is_some_and(|flag| flag % 2 == 1));
        Some(ours && !refused)
    }

    pub fn set_autostart(on: bool) -> Result<(), String> {
        let change = || -> std::io::Result<()> {
            let user = RegKey::predef(HKEY_CURRENT_USER);
            let (run, _) = user.create_subkey(RUN)?;
            if on {
                run.set_value(NAME, &command().ok_or(std::io::ErrorKind::NotFound)?)?;
            } else {
                ignore_missing(run.delete_value(NAME))?;
            }
            match user.open_subkey_with_flags(APPROVED, winreg::enums::KEY_SET_VALUE) {
                Ok(key) => ignore_missing(key.delete_value(NAME)),
                Err(error) => ignore_missing(Err(error)),
            }
        };
        change().map_err(|e| format!("Jalan saat login tidak bisa diubah: {e}"))
    }

    /// Setelah memperbarui diri sendiri, nomor versi di daftar aplikasi Windows masih milik
    /// installer. Tidak melakukan apa-apa untuk versi portable.
    pub fn sync_installed_version(version: &str) {
        let change = || -> std::io::Result<()> {
            let user = RegKey::predef(HKEY_CURRENT_USER);
            let access = winreg::enums::KEY_READ | winreg::enums::KEY_SET_VALUE;
            let key = user.open_subkey_with_flags(INSTALLED, access)?;
            let folder: String = key.get_value("InstallLocation")?;
            let exe = std::env::current_exe()?;
            if exe.parent() == Some(std::path::Path::new(folder.trim_end_matches('\\'))) {
                key.set_value("DisplayVersion", &version)?;
            }
            Ok(())
        };
        let _ = change();
    }

    fn ignore_missing(result: std::io::Result<()>) -> std::io::Result<()> {
        match result {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

#[cfg(not(all(windows, feature = "desktop")))]
mod imp {
    pub const ACTIVE: bool = false;

    pub fn attach_console() {}

    pub fn alert(_: &str) {}

    pub fn ask(_: &str) -> bool {
        false
    }

    pub fn copy_secret(_: &str) -> bool {
        false
    }

    pub fn sync_installed_version(_: &str) {}

    pub fn autostart() -> Option<bool> {
        None
    }

    pub fn set_autostart(_: bool) -> Result<(), String> {
        Err("Jalan saat login hanya tersedia di aplikasi Windows.".into())
    }
}
