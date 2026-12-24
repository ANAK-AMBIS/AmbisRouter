//! Dashboard (`web/dist`) ditanam ke dalam exe, jadi perubahan hasil build web harus memicu
//! kompilasi ulang.
fn main() {
    println!("cargo:rerun-if-changed=web/dist");
    println!("cargo:rerun-if-changed=assets");
    if !std::path::Path::new("web/dist/index.html").is_file() {
        println!(
            "cargo:warning=web/dist belum ada; exe dibuat tanpa dashboard. Jalankan `npm ci && npm run build` di folder web dulu."
        );
    }
    #[cfg(feature = "desktop")]
    windows_resources();
}

/// Ikon dan keterangan yang tampil di Explorer; ikon tray memakai yang sama. Manifestnya membuat
/// jendela pesan memakai gaya Windows sekarang dan tidak buram di layar beresolusi tinggi.
#[cfg(feature = "desktop")]
fn windows_resources() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/ambis-router.ico", "1")
        .set_manifest_file("assets/windows.manifest")
        .set("ProductName", "AmbisRouter")
        .set("FileDescription", "AmbisRouter")
        .compile()
        .expect("resource Windows (butuh windres di PATH)");
}
