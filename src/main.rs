use ambis_router::local_guard::bind_host;
use ambis_router::database::Database;
use ambis_router::oauth::refresh::keep_fresh;
use ambis_router::{app, data_dir, router, setup, Components, WritableConfigStore};
use std::fs::{File, TryLockError};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;
use tracing_subscriber::EnvFilter;

const DEFAULT_PORT: u16 = 20128;

const HELP: &str = "\
AmbisRouter: router AI lokal

  ambis-router                  jalankan server dan buka dashboard
  ambis-router --no-browser     jalankan tanpa membuka browser
  ambis-router reset-password   buat password dashboard baru
  ambis-router --version

Pengaturan lewat environment: PORT, HOST, DATA_DIR, ALLOWED_HOSTS, OPEN_BROWSER=0";

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => serve(true).await,
        ["--no-browser"] => serve(false).await,
        ["reset-password"] => reset_password(),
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
            if args.is_empty() {
                wait_before_closing();
            }
            ExitCode::FAILURE
        }
    }
}

fn reset_password() -> Result<(), String> {
    let components = open_data(&data_dir())?;
    let password = setup::reset_password(&*components.config).map_err(|e| config_error(&e))?;
    println!("Password dashboard baru: {password}");
    Ok(())
}

async fn serve(browser: bool) -> Result<(), String> {
    let host = bind_host()?;
    let port = match std::env::var("PORT").ok().filter(|p| !p.is_empty()) {
        Some(raw) => raw.parse().map_err(|_| format!("PORT harus angka 1-65535 (sekarang: {raw})"))?,
        None => DEFAULT_PORT,
    };
    let browser = browser && std::env::var("OPEN_BROWSER").map_or(true, |v| v != "0" && v != "false");
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("folder data {} gagal dibuat: {e}", dir.display()))?;

    // Dipegang sampai proses selesai; sistem operasi melepasnya juga kalau proses mati mendadak.
    let _lock = match lock(&dir)? {
        Some(lock) => lock,
        None => {
            let url = std::fs::read_to_string(dir.join("ambis-router.url")).unwrap_or_default();
            println!("AmbisRouter sudah berjalan di {url}");
            if browser && !url.is_empty() {
                open_browser(&url);
            }
            return Ok(());
        }
    };

    let components = std::sync::Arc::new(open_data(&dir)?);
    announce_first_run(&*components.config)?;

    // Alamat yang bisa dibuka dari komputer ini sendiri.
    let reachable = if host.is_unspecified() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { host };
    let url = format!("http://{}", SocketAddr::new(reachable, port));
    // Diperiksa lebih dulu supaya browser tidak membuka program lain yang memakai port ini.
    drop(tokio::net::TcpListener::bind((host, port)).await.map_err(|e| port_error(port, &e))?);
    let _ = std::fs::write(dir.join("ambis-router.url"), &url);
    println!("\nDashboard: {url}\nBase URL : {url}/v1\nData     : {}\n", dir.display());
    if !host.is_loopback() {
        tracing::warn!("HOST={host}: router bisa diakses perangkat lain di jaringan");
    }
    if browser && host.is_loopback() {
        tokio::spawn(open_when_ready(SocketAddr::new(reachable, port), url));
    }

    tokio::spawn(keep_fresh(components.clone()));
    app::application(router(components), &Database::file(&dir))
        .serve((host, port))
        .await
        .map_err(|e| port_error(port, &e))
}

/// `None` kalau instance lain sedang memegang folder data yang sama.
fn lock(dir: &Path) -> Result<Option<File>, String> {
    let path = dir.join("ambis-router.lock");
    let file = File::create(&path).map_err(|e| format!("{} gagal dibuat: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("{} gagal dikunci: {e}", path.display())),
    }
}

fn announce_first_run(config: &dyn WritableConfigStore) -> Result<(), String> {
    let created = setup::ensure_access(config).map_err(|e| config_error(&e))?;
    if let Some(password) = created.password {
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
    Ok(())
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

async fn open_when_ready(address: SocketAddr, url: String) {
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            open_browser(&url);
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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
