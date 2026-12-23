# AmbisRouter — Plan Fase 6 ke atas (UI full Rust / Leptos)

> **Status 2026-11-29:** Fase 6, 7, 8 selesai dan terverifikasi. 48 test hijau; `trunk build --release` sukses; smoke test `/`, `/api/*`, `.wasm` sukses. Fase 9 (finishing/deploy) belum dikerjakan.

## Asumsi & kondisi saat ini

- Fase 1–5 selesai: config bridge SQLite, executor, translasi, fallback, usage. **34 test hijau.**
- Sekarang masih satu crate. [src/contracts.rs](src/contracts.rs) mencampur tipe murni dan tipe server (`axum`, `rusqlite`, `reqwest`, `futures`).
- UI akan ditulis ulang pakai **Leptos client-only → WASM**. Backend tetap axum.
- Tidak memakai dashboard 9router lagi. Satu binary, satu alamat: `http://localhost:20128`.

## Prinsip

1. Satu origin: `/` (UI), `/api/*` (manajemen), `/v1/*` (gateway) dari binary yang sama.
2. Source of truth config pindah ke `~/.9router/ambis-config.json`. SQLite 9router jadi **import sekali**, bukan dibaca terus.
3. Kontrak `/api/*` stabil — UI bisa diganti lagi tanpa ubah server.
4. `/v1/*` tetap auth pakai API key; dashboard auth terpisah.

---

## Fase 6 — Pemisahan workspace + config writer

**Tujuan:** siapkan tipe bersama yang bisa dikompilasi ke WASM, dan config yang bisa ditulis.

### Tugas

1. Ubah jadi workspace 3 crate:

| Crate | Isi | Dependency |
|---|---|---|
| `crates/shared` | `Format`, `Settings`, `Connection`, `ProviderNode`, `ApiKey`, `Combo`, `Snapshot`, `Route`, `UsageEvent`, `Credentials`, `ProviderRequest`, `ApiError` | `serde`, `serde_json` saja |
| `crates/server` | crate sekarang. `contracts.rs` tinggal re-export shared + tipe server: `ProviderResponse`, `ByteStream`, `BridgeError`, trait, `data_dir` | axum, reqwest, rusqlite, dll |
| `crates/web` | Leptos, target `wasm32-unknown-unknown` | leptos, gloo-net, shared |

2. `BridgeError` **tetap di server**. `shared` pakai `ApiError { message: String }` yang `Serialize`. Mapping dilakukan di boundary HTTP. Ini menghindari pelanggaran orphan rule saat `From<reqwest::Error>`.
3. `WritableConfigStore`:
   - path: `DATA_DIR/ambis-config.json`
   - baca/tulis atomik: tulis ke `.tmp`, lalu `rename`
   - satu `Mutex<()>` writer di proses
   - kalau file belum ada → import otomatis dari `db/data.sqlite` lewat `SqliteStore`
4. `POST /api/import/9router` — import manual dari SQLite lama.

### Test

- Fixture SQLite → import → JSON → `ConfigLoader` reload.
- Tulis dua kali berturut → file valid, tidak corrupt.
- `cargo check -p shared --target wasm32-unknown-unknown` hijau.

### Selesai jika

`cargo test` hijau dan `shared` bisa di-check sebagai WASM.

---

## Fase 7 — CRUD API + auth dashboard

**Tujuan:** backend siap dikonsumsi UI.

### Endpoint

| Method | Path |
|---|---|
| GET, PUT | `/api/settings` |
| GET, POST, PATCH, DELETE | `/api/connections` |
| GET, POST, DELETE | `/api/combos` |
| GET, PUT, DELETE | `/api/aliases` |
| GET, POST, DELETE | `/api/keys` |
| GET | `/api/usage`, `/api/stats` |
| POST | `/api/import/9router` |

Semua request/response pakai tipe dari `crates/shared`.

### Auth

- Basic auth dari env `ADMIN_PASSWORD`, dipakai untuk `/api/*` dan static UI.
- `/v1/*` **tidak berubah** — tetap `LOCAL_API_KEY` / tabel api keys.
- Kalau `ADMIN_PASSWORD` kosong: auth dashboard mati, server wajib bind `127.0.0.1`.

### Perubahan runtime

- `ConfigLoader` sekarang baca `ambis-config.json` (TTL 5 detik).
- `SqliteStore` hanya dipakai saat import.
- Middleware auth dipisah: `require_admin` untuk `/api`, `require_auth` untuk `/v1`.

### Test

- Integration test tiap endpoint pakai axum port random.
- Assert 401 tanpa kredensial.
- CRUD round-trip: POST → GET → PATCH → DELETE.
- Setelah update connection, `/v1/models` berubah dalam ≤5 detik.

### Selesai jika

Semua endpoint bisa dipanggil curl dan perubahan langsung tercermin di gateway tanpa restart.

---

## Fase 8 — UI Leptos (full Rust)

**Tujuan:** dashboard bisa dibuka di browser, ditulis seluruhnya di Rust.

### Toolchain

```
rustup target add wasm32-unknown-unknown
cargo install trunk
```

Client-only dulu. `cargo-leptos` + SSR (`leptos_axum`) ditunda — menambah kompleksitas tanpa manfaat untuk dashboard lokal.

### Struktur `crates/web`

- `src/main.rs` — `mount_to_body(|| view! { <App/> })`
- `src/app.rs` — signal `Snapshot`, fetch `/api/*` pakai `gloo_net::http::Request`
- Komponen: `Providers`, `Combos`, `Aliases`, `Keys`, `Settings`, `Usage`
- `style.css` biasa (CSS tetap CSS)
- Satu halaman + sidebar/tab. Tabel + form. Submit → POST → reload signal. Tidak perlu router.

### Serving

- `tower-http` feature `fs` → `ServeDir::new("crates/web/dist")`, fallback ke `index.html`.
- Pastikan `.wasm` ter-serve sebagai `application/wasm`.
- UI dan API satu origin → tidak perlu CORS.
- JS glue dari `wasm-bindgen` tetap ada (kecil, generated) — tidak bisa dihindari.

### Dev loop

- `trunk serve --watch` untuk UI saat develop.
- Atau build sekali (`trunk build --release`) lalu jalankan server, buka `http://localhost:20128`.

### Test

- `trunk build --release` sukses.
- `curl http://localhost:20128/` → HTML.
- `curl` file `.wasm` → 200 + `content-type: application/wasm`.
- Smoke manual: tambah provider dari UI, lalu `/v1/models` berubah.

### Selesai jika

Bisa manage provider/kombo/alias/key sepenuhnya dari browser, tanpa menyentuh DB atau JSON manual.

---

## Fase 9 — Finishing & local deploy

- `run.ps1` / `docker-compose.yml`: build web → jalankan server.
- Settings page: ubah password, refresh interval, base URL.
- Error toast di UI saat API gagal.
- README: cara build, alamat, port, env.
- Opsi LAN: bind `0.0.0.0` + **wajib** `ADMIN_PASSWORD`.

### Selesai jika

`cargo run` (setelah `trunk build`) langsung menyajikan UI di `http://localhost:20128`.

---

## Fase 10 — Backlog (di luar plan ini)

OAuth/device flow + refresh, provider browser-backed via CDP, cloud sync, combo `fusion`/`smart`/`sticky`, CLI/tray Rust, TLS.

---

## Estimasi

| Fase | Estimasi |
|---|---|
| 6. Workspace + config writer | 2–3 hari |
| 7. CRUD API + auth | 2–3 hari |
| 8. UI Leptos | 5–8 hari |
| 9. Finishing + deploy lokal | 2–3 hari |
| **Total Fase 6–9** | **~2–3 minggu** |

## Risiko

1. `wasm-bindgen` / `trunk` versi tidak cocok → pin versi di `Cargo.toml`.
2. Pemisahan tipe salah → orphan rule. Pakai `ApiError` di `shared`, `BridgeError` di server.
3. Config JSON ditulis dua proses → single writer lock + atomic rename.
4. Debug WASM lebih sulit dari HTMX → simpan endpoint `/api/*` yang bisa di-curl untuk isolasi bug.
5. Basic auth bukan untuk internet. Kalau diekspos ke LAN, wajib `ADMIN_PASSWORD`.

## Urutan eksekusi

Fase 6 → Fase 7 → Fase 8 → Fase 9. Fase 6 menentukan semua sisanya, jadi dikerjakan serial sebelum fan-out UI.
