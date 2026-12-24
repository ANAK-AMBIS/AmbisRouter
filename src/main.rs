// Dibuka lewat klik dua kali: tanpa jendela terminal. Dari terminal, keluarannya tetap tampil.
#![cfg_attr(all(windows, feature = "desktop"), windows_subsystem = "windows")]

#[cfg(all(windows, feature = "desktop"))]
mod tray;

use ambis_router::local_guard::{bind_host, own_address, port};
use ambis_router::database::Database;
use ambis_router::oauth::refresh::keep_fresh;
use ambis_router::update::{self, Source, Stop, Updater};
use ambis_router::provider_data::{self, ProviderData};
use ambis_router::{
    app, cli_tools, console_log, data_dir, desktop, live_models, router, setup, Components, WritableConfigStore,
};
use std::fs::{File, TryLockError};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

const HELP: &str = "\
AmbisRouter: router AI lokal

  ambis-router                  jalankan server dan buka dashboard
  ambis-router --no-browser     jalankan tanpa membuka browser
  ambis-router reset-password   buat password dashboard baru
  ambis-router quit             hentikan yang sedang jalan
  ambis-router uninstall        lepaskan alat coding dari router, lalu berhenti
  ambis-router --version

Pengaturan lewat environment: PORT, HOST, DATA_DIR, ALLOWED_HOSTS, OPEN_BROWSER=0";

/// Dibuat oleh `quit` di folder data; server yang jalan melihatnya lalu berhenti.
const QUIT_FILE: &str = "ambis-router.quit";

fn main() -> ExitCode {
    desktop::attach_console();
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(console_log::Capture)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => start(true),
        ["--no-browser"] => start(false),
        ["reset-password"] => new_password().map(|password| println!("Password dashboard baru: {password}")),
        ["quit"] => quit(),
        ["uninstall"] => uninstall(),
        ["--version" | "-V"] => {
            println!("ambis-router {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--help" | "-h" | "help"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => Err(format!("perintah tidak dikenal: {}\n\n{HELP}", args.join(" "))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("\n{message}");
            if args.is_empty() || args == ["--no-browser"] {
                desktop::alert(&message);
            }
            if args.is_empty() {
                wait_before_closing();
            }
            ExitCode::FAILURE
        }
    }
}

fn new_password() -> Result<String, String> {
    let components = open_data(&data_dir())?;
    setup::reset_password(&*components.config).map_err(|e| config_error(&e))
}

/// Hentikan instance yang memakai folder data ini, dan tunggu sampai benar-benar berhenti.
fn quit() -> Result<(), String> {
    let dir = data_dir();
    if !dir.join(LOCK_FILE).exists() || lock(&dir)?.is_some() {
        return Ok(());
    }
    let request = dir.join(QUIT_FILE);
    std::fs::write(&request, "").map_err(|e| format!("{} gagal dibuat: {e}", request.display()))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(200));
        if lock(&dir)?.is_some() {
            return Ok(());
        }
    }
    let _ = std::fs::remove_file(&request);
    Err("AmbisRouter tidak mau berhenti. Tutup dulu lewat ikon tray atau Task Manager.".into())
}

/// Dipanggil sebelum aplikasi dihapus: tanpa ini, alat coding tetap menunjuk ke router yang sudah
/// tidak ada. Datanya tidak dihapus.
fn uninstall() -> Result<(), String> {
    quit()?;
    if desktop::autostart() == Some(true) {
        desktop::set_autostart(false)?;
    }
    let dir = data_dir();
    if !ambis_router::database::Database::file(&dir).is_file() {
        return Ok(());
    }
    let components = open_data(&dir)?;
    let snap = components.config.load().map_err(|e| config_error(&e))?;
    let keys: Vec<&str> = snap.api_keys.iter().map(|key| key.key.as_str()).collect();
    let Some(machine) = &components.machine else { return Ok(()) };
    for tool in cli_tools::Tool::ALL {
        if ["connected", "stale"].iter().any(|state| cli_tools::status(tool, machine, &keys)["state"] == *state) {
            match cli_tools::restore(tool, machine, &keys) {
                Ok(_) => println!("{} dikembalikan ke pengaturan lamanya.", tool.id()),
                // Satu alat yang gagal tidak boleh menahan yang lain.
                Err(error) => eprintln!("{} tidak bisa dikembalikan: {error}", tool.id()),
            }
        }
    }
    Ok(())
}

fn start(browser: bool) -> Result<(), String> {
    let (stop, stops) = unbounded_channel();
    #[cfg(all(windows, feature = "desktop"))]
    {
        let running = Arc::new(tray::Running::default());
        let (shown, sender) = (running.clone(), stop.clone());
        tray::run(running, stop, new_password, move || supervise(browser, sender, stops, &|server| shown.set(server)))
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    supervise(browser, stop, stops, &|_| {})
}

/// Diberi tahu saat server siap (alamat dan pembaruannya), dan `None` saat berhenti.
type Notify<'a> = &'a (dyn Fn(Option<(String, Arc<Updater>)>) + Sync);

/// Jalankan server sampai diminta berhenti. Pembaruan yang gagal menghidupkan lagi versi ini.
fn supervise(
    mut browser: bool,
    stop: UnboundedSender<Stop>,
    mut stops: UnboundedReceiver<Stop>,
    notify: Notify,
) -> Result<(), String> {
    // Diambil sekarang: di Linux jawabannya berubah setelah file exe dipindahkan.
    let exe = std::env::current_exe().map_err(|e| format!("lokasi exe tidak diketahui: {e}"))?;
    let mut problem = None;
    loop {
        let runtime = tokio::runtime::Runtime::new().map_err(|e| format!("Server gagal dimulai: {e}"))?;
        let updater = Arc::new(Updater::new(Source::built_in(), exe.clone(), stop.clone(), problem.take()));
        let outcome = runtime.block_on(serve(browser, updater, &mut stops, notify));
        notify(None);
        // Semua tugas latar harus mati sebelum kunci folder data dilepas ke versi baru.
        runtime.shutdown_timeout(Duration::from_secs(5));
        let Some((reason, lock)) = outcome? else { return Ok(()) };
        drop(lock);
        let Stop::Update(staged) = reason else { return Ok(()) };
        match update::replace(&exe, &staged, &["--no-browser"], reachable()?) {
            Ok(child) => return hand_over(child),
            Err(error) => {
                tracing::error!("{error}");
                problem = Some(error);
                browser = false;
            }
        }
    }
}

/// Di terminal, proses ini tetap menunggu versi baru supaya terminalnya tidak terlepas.
fn hand_over(mut child: std::process::Child) -> Result<(), String> {
    if !desktop::ACTIVE {
        let _ = child.wait();
    }
    Ok(())
}

/// Alamat yang bisa dihubungi dari komputer ini sendiri.
fn reachable() -> Result<SocketAddr, String> {
    let host = bind_host()?;
    Ok(SocketAddr::new(if host.is_unspecified() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { host }, port()?))
}

/// `None` kalau instance lain sudah jalan. Selain itu alasan berhenti, dengan kunci folder data
/// yang masih dipegang.
async fn serve(
    browser: bool,
    updater: Arc<Updater>,
    stops: &mut UnboundedReceiver<Stop>,
    notify: Notify<'_>,
) -> Result<Option<(Stop, File)>, String> {
    let host = bind_host()?;
    let port = port()?;
    let browser = browser && std::env::var("OPEN_BROWSER").map_or(true, |v| v != "0" && v != "false");
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("folder data {} gagal dibuat: {e}", dir.display()))?;

    // Dipegang sampai server selesai; sistem operasi melepasnya juga kalau proses mati mendadak.
    let lock = match lock(&dir)? {
        Some(lock) => lock,
        None => {
            let url = std::fs::read_to_string(dir.join("ambis-router.url")).unwrap_or_default();
            println!("AmbisRouter sudah berjalan di {url}");
            if browser && !url.is_empty() {
                open_browser(&url);
            }
            return Ok(None);
        }
    };
    // Sebelum apa pun dibuat: password pertama hanya ditampilkan sekali, saat server jalan. Browser
    // juga tidak boleh membuka program lain yang memakai port ini.
    drop(tokio::net::TcpListener::bind((host, port)).await.map_err(|e| port_error(port, &e))?);
    desktop::sync_installed_version(update::VERSION);
    let quit_file = dir.join(QUIT_FILE);
    let _ = std::fs::remove_file(&quit_file);

    let mut components = open_data(&dir)?;
    components.updater = Some(updater.clone());
    components.provider_data = Some(Arc::new(ProviderData::open(provider_data::Source::built_in(), &dir)));
    let components = Arc::new(components);
    let password = announce_first_run(&*components.config)?;

    let url = own_address();
    let _ = std::fs::write(dir.join("ambis-router.url"), &url);
    println!("\nDashboard: {url}\nBase URL : {url}/v1\nData     : {}\n", dir.display());
    if !host.is_loopback() {
        tracing::warn!("HOST={host}: router bisa diakses perangkat lain di jaringan");
    }
    let browser = browser && host.is_loopback();
    tokio::spawn(keep_fresh(components.clone()));
    tokio::spawn(update::keep_checking(components.clone()));
    tokio::spawn(provider_data::keep_fresh(components.clone()));
    tokio::spawn(live_models::keep_synced(components.clone()));
    let server = app::application(router(components), &Database::file(&dir)).serve((host, port));
    tokio::pin!(server);
    let ready = async {
        if wait_until_ready(reachable()?).await {
            notify(Some((url.clone(), updater.clone())));
            // Jendela password menunggu pengguna, jadi tidak boleh menahan server.
            std::thread::spawn(move || {
                if let Some(password) = password {
                    show_password(&password);
                }
                if browser {
                    open_browser(&url);
                }
            });
        }
        std::future::pending::<Result<Stop, String>>().await
    };
    let reason = tokio::select! {
        result = &mut server => result.map(|()| Stop::Quit).map_err(|e| port_error(port, &e)),
        result = ready => result,
        Some(reason) = stops.recv() => Ok(reason),
        () = asked_to_quit(&quit_file) => Ok(Stop::Quit),
    }?;
    Ok(Some((reason, lock)))
}

async fn asked_to_quit(file: &PathBuf) {
    while std::fs::remove_file(file).is_err() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

const LOCK_FILE: &str = "ambis-router.lock";

/// `None` kalau instance lain sedang memegang folder data yang sama.
fn lock(dir: &Path) -> Result<Option<File>, String> {
    let path = dir.join(LOCK_FILE);
    let file = File::create(&path).map_err(|e| format!("{} gagal dibuat: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("{} gagal dikunci: {e}", path.display())),
    }
}

/// Mengembalikan password kalau baru dibuat.
fn announce_first_run(config: &dyn WritableConfigStore) -> Result<Option<String>, String> {
    let created = setup::ensure_access(config).map_err(|e| config_error(&e))?;
    if let Some(password) = &created.password {
        println!("\nPassword dashboard: {password}");
        println!("Simpan sekarang, karena hanya ditampilkan sekali. Lupa: ambis-router reset-password");
    }
    if created.api_key.is_some() {
        println!("API key pertama sudah dibuat; salin dari dashboard, menu Endpoint & Key.");
    }
    let snap = config.load().map_err(|e| config_error(&e))?;
    if !snap.settings.require_api_key {
        tracing::warn!("API key untuk /v1 dimatikan di Settings; semua program di komputer ini bisa memakainya");
    }
    Ok(created.password)
}

/// Aplikasi desktop tidak punya terminal untuk menampilkan password.
fn show_password(password: &str) {
    let text = format!(
        "Password dashboard: {password}\n\nSimpan sekarang, karena hanya ditampilkan sekali. Kalau lupa, buat yang baru lewat ikon AmbisRouter di dekat jam.\n\nSalin ke clipboard?"
    );
    if desktop::ask(&text) && !desktop::copy_secret(password) {
        desktop::alert(&format!("Clipboard sedang dipakai program lain. Catat password ini: {password}"));
    }
}

fn open_data(dir: &Path) -> Result<Components, String> {
    Components::open(dir).map_err(|e| config_error(&e))
}

fn config_error(error: &dyn std::fmt::Display) -> String {
    format!(
        "Data di {} tidak bisa dibaca atau disimpan: {error}\nFile lama tidak diubah. Perbaiki isinya, atau pulihkan salinan dari folder ambis-router-backups.",
        data_dir().display()
    )
}

fn port_error(port: u16, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::AddrInUse {
        return format!(
            "Port {port} sedang dipakai program lain (9router juga memakai port ini).\nTutup program itu, atau pilih port lain lewat PORT."
        );
    }
    format!("Server gagal dijalankan di port {port}: {error}")
}

async fn wait_until_ready(address: SocketAddr) -> bool {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

fn open_browser(url: &str) {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let spawned = command.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if spawned.is_err() {
        println!("Browser tidak bisa dibuka otomatis; buka {url}");
    }
}

/// Exe yang diklik dua kali punya jendela sendiri yang langsung tertutup saat gagal, sebelum
/// pesannya sempat dibaca.
fn wait_before_closing() {
    use std::io::IsTerminal;
    if cfg!(windows) && std::io::stdin().is_terminal() {
        eprintln!("\nTekan Enter untuk menutup.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
