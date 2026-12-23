# AmbisRouter

Router AI yang dipasang di komputer sendiri, versi Rust dari [9router](https://github.com/decolua/9router). Satu exe berisi server dan dashboard, satu alamat `http://127.0.0.1:20128`.

Rencana kerja: [RENCANA-LOKAL.md](RENCANA-LOKAL.md).

## Arsitektur

```
web/           dashboard Svelte 5 + Vite + TypeScript, build pakai npm → web/dist
crates/shared  tipe serde murni (dipakai server)
src/app.rs     aplikasi Laravel Rust: siklus hidup server, middleware, /up
src/           gateway /v1/*, CRUD /api/*, OAuth, dashboard tertanam (web/dist)
src/chat.rs    pilih akun, pindah akun, catat pemakaian untuk endpoint chat
crates/engine  registry provider, terjemahan format, pengiriman ke provider, proxy
crates/db      penyimpanan SQLite (belum dipakai exe, lihat Tahap 3)
```

Konfigurasi sumber kebenaran: `DATA_DIR/ambis-config.json` (atomic write). Data 9router disalin lewat tombol impor di Settings; database aslinya hanya dibaca.

Cakupan route: [BACKEND-PARITY.md](BACKEND-PARITY.md). Katalog: 118 provider, 143 preset, 1267 model.

## Jalankan

Windows (PowerShell):

```
.\run.ps1
```

Manual:

```
cd web && npm ci && npm run build && cd ..
cargo run --release
```

Saat pertama dijalankan, terminal menampilkan password dashboard (sekali saja) dan API key pertama dibuat otomatis. Lupa password:

```
ambis-router reset-password
```

Kalau dijalankan lewat `run.ps1` (datanya di `local-data`), pakai `.\run.ps1 reset-password`.

Dashboard ditanam ke exe saat kompilasi, jadi `npm run build` harus jalan sebelum `cargo build`. Exe hasilnya bisa disalin ke mana saja tanpa folder repo.

Pakai `npm install` kalau `web/package-lock.json` belum ada.

Frontend dev (Vite hot reload, backend jalan terpisah):

```
cd web && npm install && npm run dev
```

Set `WEB_DIST=web/dist` supaya backend membaca dashboard dari folder, bukan dari yang tertanam.

Docker:

```
docker compose up --build
```

Buka `http://localhost:20128`. Password pertama ada di `docker compose logs`.

## Keamanan

- Server hanya mendengarkan di `127.0.0.1`. `HOST=0.0.0.0` membukanya ke jaringan.
- Request dengan `Host` atau `Origin` asing ditolak, jadi situs yang sedang dibuka di browser tidak bisa memakai router. Domain sendiri didaftarkan lewat `ALLOWED_HOSTS`.
- Dashboard wajib login dan `/v1` wajib API key sejak awal. Lima kali salah password mengunci login selama satu menit.
- Kredensial provider dan API key tersamar di respons API. Pengecualian: tombol salin API key, dan ekspor cadangan di `/api/settings/database`.
- Satu folder data hanya dipakai satu proses. Menjalankan exe kedua kali membuka dashboard yang sudah jalan.

## Env

- `DATA_DIR` — default `%APPDATA%\AmbisRouter` (Windows) atau `~/.ambis-router`. Instalasi lama yang sudah punya `~/.9router/ambis-config.json` tetap memakai folder itu
- `PORT` — default `20128`
- `HOST` — default `127.0.0.1`
- `ALLOWED_HOSTS` — nama domain tambahan, dipisah koma
- `OPEN_BROWSER` — `0` = jangan buka browser saat start
- `WEB_DIST` — baca dashboard dari folder ini, bukan dari yang tertanam
- `ADMIN_PASSWORD` — Basic auth legacy untuk `/api/*`; kosong = auth mati (dev, bind localhost)
- `JWT_SECRET` / `INITIAL_PASSWORD` — auth dashboard gaya 9router (cookie `auth_token`, bcrypt). Tanpa `INITIAL_PASSWORD`, password pertama dibuat acak
- `LOCAL_API_KEY` — override auth; kosong = tabel `apiKeys` + `settings.requireApiKey`
- `UPSTREAM_BASE_URL` — dipakai semua koneksi yang tidak punya `baseUrl`, menggantikan alamat bawaan provider; **harus termasuk `/v1`**
- `STREAM_FIRST_CHUNK_TIMEOUT_MS` / `STREAM_STALL_TIMEOUT_MS` — batas menunggu jawaban pertama (200 detik) dan jeda di tengah stream (360 detik)
- `AMBIS_ALLOW_PRIVATE_UPSTREAMS` — `0` = tolak provider di localhost/LAN
- `OAUTH_*_BASE_URL`, `OIDC_*`, `SAML_*`, `DEPLOY_*_BIN`, `UPDATE_BIN` — override endpoint/CLI native; tanpa env kebanyakan OAuth/deploy balas stub aman
- `RUST_LOG` — default `info`

## Endpoint utama

- `GET /up`, `GET /health`, `GET /stats` (perlu login)
- `POST /v1/chat/completions` (OpenAI), `/v1/messages` (Claude), `/v1/responses` (Codex) — semua format klien bisa memakai semua provider yang didukung, termasuk stream dan tool
- `POST /v1/messages/count_tokens` — taksiran lokal, tidak menghubungi provider
- `GET /v1/models`, `/v1/{embeddings,images/generations,audio/*,search,systemone,web/fetch,videos/*}`
- `/api/{settings,connections,keys,combos,aliases,usage,proxy-pools,tags,provider-nodes,translator,mcp,pxpipe,cli-tools}`
- `/api/oauth/*` — import, device, authorize, native, web, kiro social, minimax lease, mimo ECDH
- `/api/auth/{oidc,saml}/*` — SSO login
- `POST /api/import/9router`

Semua `/v1` memakai API key lewat `Authorization: Bearer`, `x-api-key`, atau `x-goog-api-key`. Model ditulis `provider/model`, nama alias, atau nama combo.

Provider yang jalur chat-nya belum didukung menjawab 501: Antigravity, Kiro, Cursor, Zed, Qoder, OpenCode gratis, MiMo gratis, Bedrock xAI, dan semua provider `*-web`.

Usage ditulis ke `DATA_DIR/usage.jsonl` saat jawaban selesai, dengan token dari provider. Kalau provider tidak melaporkannya, angkanya ditaksir. Klien yang memutus lebih dulu tercatat dengan status 499.

## Test

```
cargo test
cargo check --all-targets
cd web && npm ci && npm run check && npm run test && npm run build
```

`rust-toolchain.toml` pin `stable-x86_64-pc-windows-gnu` karena toolchain MSVC tanpa `link.exe`. Dockerfile meng-override ke GNU Linux.

## Status

Route inti dashboard + auth + OAuth + media/video/native + CLI/headroom/tunnel + translator/MCP/pxlpipe + probes + usage SSE sudah di-port. Test Rust: **605 passed, 0 failed** (24 Desember 2026, Windows).

Peringatan produksi:

- Xiaomi MiMo ECDH sudah X25519 + AES-256-GCM; mode jaringan tetap stub tanpa `OAUTH_XIAOMI_MIMO_BASE_URL`.
- OIDC `id_token` diverifikasi JWKS (`jsonwebtoken`). SAML RSA-SHA256 + digest assertion diverifikasi; AuthnRequest DEFLATE. XMLDSig masih subset tanpa C14N penuh.
- Deploy, updater, CLI `apply`, headroom/tunnel process control masih stub tanpa env bin.
- SSE translator/MCP/usage memakai snapshot singkat, bukan stream panjang 9router.

Tambah binding xmlsec untuk C14N penuh + wrapper native sebelum dipakai sungguhan di produksi. Belum: TLS/LAN hardening, cloud sync, combo `fusion`/`smart`/`sticky`, CLI/tray Rust.
