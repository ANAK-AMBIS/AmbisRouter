//! Dashboard (`web/dist`) ditanam ke dalam exe, jadi perubahan hasil build web harus memicu
//! kompilasi ulang.
fn main() {
    println!("cargo:rerun-if-changed=web/dist");
    if !std::path::Path::new("web/dist/index.html").is_file() {
        println!(
            "cargo:warning=web/dist belum ada; exe dibuat tanpa dashboard. Jalankan `npm ci && npm run build` di folder web dulu."
        );
    }
}
