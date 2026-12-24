//! Ikon tray Windows. Server jalan di thread lain; thread utama memutar pesan jendela.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ambis_router::desktop;
use ambis_router::update::{Stop, Updater};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, SetTimer, TranslateMessage, MSG};

/// Diisi server saat siap, dan dikosongkan saat berhenti.
#[derive(Default)]
pub struct Running {
    server: Mutex<Option<(String, Arc<Updater>)>>,
    changed: AtomicBool,
}

impl Running {
    pub fn set(&self, server: Option<(String, Arc<Updater>)>) {
        *self.server.lock().unwrap_or_else(|e| e.into_inner()) = server;
        self.changed.store(true, Ordering::Release);
    }

    fn get(&self) -> Option<(String, Arc<Updater>)> {
        self.server.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct Tray {
    _icon: TrayIcon,
    open: MenuItem,
    update: MenuItem,
    login: CheckMenuItem,
    password: MenuItem,
    quit: MenuItem,
}

const CHECK: &str = "Periksa pembaruan…";

impl Tray {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let open = MenuItem::new("Buka dashboard", true, None);
        let update = MenuItem::new(CHECK, true, None);
        let login = CheckMenuItem::new("Jalan saat login", true, desktop::autostart() == Some(true), None);
        let password = MenuItem::new("Buat password baru…", true, None);
        let quit = MenuItem::new("Keluar", true, None);
        let menu = Menu::with_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &update,
            &login,
            &password,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let icon = TrayIconBuilder::new()
            .with_icon(Icon::from_resource(1, None)?)
            .with_tooltip("AmbisRouter")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self { _icon: icon, open, update, login, password, quit })
    }
}

/// Jalankan `server` di thread lain dan tampilkan ikon sampai ia selesai.
pub fn run(
    running: Arc<Running>,
    stop: UnboundedSender<Stop>,
    new_password: fn() -> Result<String, String>,
    server: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let server = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(server)
        .map_err(|e| format!("Server gagal dimulai: {e}"))?;
    // SAFETY: timer tanpa jendela, mengirim WM_TIMER ke thread ini.
    unsafe { SetTimer(std::ptr::null_mut(), 0, 500, None) };
    let mut tray: Option<Tray> = None;
    while !server.is_finished() {
        // SAFETY: `message` milik kita dan diisi GetMessageW sebelum dipakai.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            if GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) <= 0 {
                let _ = stop.send(Stop::Quit);
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let Some((url, updater)) = running.get() else {
            tray = None;
            continue;
        };
        if running.changed.swap(false, Ordering::AcqRel) {
            tray = Tray::new().inspect_err(|e| tracing::warn!("ikon tray tidak bisa ditampilkan: {e}")).ok();
        }
        let Some(tray) = &tray else { continue };
        let label = updater.available().map_or(CHECK.to_owned(), |version| format!("Pasang versi {version}…"));
        if tray.update.text() != label {
            tray.update.set_text(label);
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            let left = MouseButton::Left;
            if matches!(event, TrayIconEvent::Click { button, button_state: MouseButtonState::Up, .. } if button == left) {
                crate::open_browser(&url);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let id = event.id();
            if id == tray.open.id() {
                crate::open_browser(&url);
            } else if id == tray.update.id() {
                crate::open_browser(&format!("{url}/#/settings"));
            } else if id == tray.login.id() {
                // Windows sudah membalik centangnya; samakan lagi dengan keadaan sebenarnya.
                if let Err(error) = desktop::set_autostart(tray.login.is_checked()) {
                    desktop::alert(&error);
                }
                tray.login.set_checked(desktop::autostart() == Some(true));
            } else if id == tray.password.id() {
                if desktop::ask("Ganti password dashboard dengan yang baru? Password lama tidak berlaku lagi.") {
                    match new_password() {
                        Ok(password) => crate::show_password(&password),
                        Err(error) => desktop::alert(&error),
                    }
                }
            } else if id == tray.quit.id() {
                let _ = stop.send(Stop::Quit);
            }
        }
    }
    drop(tray);
    server.join().unwrap_or_else(|_| Err("Server berhenti karena kesalahan di dalam program.".into()))
}
