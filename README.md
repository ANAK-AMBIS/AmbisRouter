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
src/combo.rs   urutan model combo; fusion dan smart ada di src/ensemble.rs
src/cli_tools/ mengatur Claude Code, Codex, OpenCode, Cline, dan Copilot
src/update.rs  pembaruan bertanda tangan; format rilisnya di crates/release
src/tray.rs    ikon tray Windows (fitur `desktop`)
installer/     installer Windows; dibuat lewat scripts/package.ps1
src/oauth/     login provider; refresh.rs memperpanjang token sebelum habis
src/token_saver/  penghemat token (RTK, Caveman, Ponytail, Headroom)
crates/engine  registry provider, terjemahan format, pengiriman ke provider, proxy
crates/db      skema, migrasi, dan backup SQLite; dipakai lewat src/database.rs
```

Config dan riwayat pemakaian tersimpan di `DATA_DIR/ambis-router.sqlite`. Cadangannya ada di `DATA_DIR/ambis-router-backups/`, dibuat otomatis sebelum impor dan sebelum memulihkan config; tiga yang terakhir disimpan. Rute gaya Laravel bisa memakai database yang sama lewat `laravel::db`.

Versi lama menyimpan data di `ambis-config.json` dan `usage.jsonl`. Saat pertama dijalankan, versi ini memindahkan isinya sekali ke SQLite, lalu memindahkan kedua file itu ke folder cadangan. Kalau JSON-nya rusak, aplikasi berhenti dengan pesan dan file tidak disentuh.

Data 9router disalin lewat **Settings → Periksa data 9router**: dashboard menunjukkan dulu apa yang baru, berbeda, dan sama. Data di sini hanya diganti kalau Anda mencentangnya, dan impor boleh diulang tanpa membuat data ganda. Password, login, dan aturan API key tidak ikut diimpor, begitu juga isi percakapan di riwayat 9router. Database aslinya hanya dibaca.

Cakupan route: [BACKEND-PARITY.md](BACKEND-PARITY.md). Katalog mengikuti 9router v0.6.5: 154 provider, 1582 model.

## Pasang

Unduhan ada di [halaman rilis](https://github.com/ANAK-AMBIS/AmbisRouter/releases).

- **Windows, dipasang:** jalankan `AmbisRouter-Setup-….exe`. Tidak butuh hak admin, Node, atau Rust.
- **Windows, portable:** ekstrak `AmbisRouter-…-portable.zip`, lalu klik dua kali `ambis-router.exe`. Datanya di folder `data` di sebelahnya.
- **Linux dan macOS:** ekstrak `.tar.gz`, lalu jalankan `./ambis-router` di terminal. Belum ada ikon tray.

Windows SmartScreen bisa memperingatkan karena exe-nya belum memakai sertifikat berbayar.

Saat pertama dijalankan, sebuah jendela menampilkan password dashboard, lalu browser terbuka. Setelah itu ikon AmbisRouter ada di dekat jam: klik untuk membuka dashboard, klik kanan untuk jalan saat login (mati kalau tidak dinyalakan), password baru, dan keluar.

**Pembaruan:** router memeriksa halaman rilis GitHub sekali sehari dan hanya memberi tahu; matikan di **Settings → Aplikasi**. Versi baru diunduh dan dipasang setelah Anda menekan tombolnya. File yang tanda tangannya tidak cocok ditolak, dan kalau versi baru gagal jalan, versi lama dipakai lagi.

**Data provider** (alamat, model, dan harga) diperiksa pada saat yang sama dan langsung diperbarui tanpa mengganti program, asalkan tanda tangannya cocok. Selain itu, daftar model diambil langsung dari provider tiap enam jam lewat satu akun ber-API key; kalau gagal, daftar terakhir tetap dipakai.

**Menghapus:** lewat Settings → Apps di Windows. Alat coding yang tersambung dikembalikan ke pengaturan lamanya. Data Anda hanya dihapus kalau Anda memilihnya. Untuk versi portable, jalankan `.\ambis-router.exe uninstall` dulu, baru hapus foldernya.

Membuat rilis: [docs/rilis.md](docs/rilis.md).

## Jalankan dari kode sumber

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

## Menyambungkan alat coding

1. Tambahkan akun di **Providers**.
2. Buka **CLI Tools**, pilih model atau combo, lalu tekan **Sambungkan** pada alat yang dipakai.
3. Buka ulang alatnya.

| Alat | File yang diubah |
|---|---|
| Claude Code | `~/.claude/settings.json`; `~/.claude.json` hanya untuk melewati pengenalan pada pemakaian pertama |
| Codex | `~/.codex/config.toml` |
| OpenCode | `~/.config/opencode/opencode.json` atau `.jsonc` |
| Cline | `~/.cline/data/globalState.json`, `secrets.json`, dan `settings/providers.json` kalau ada |
| Copilot | `chatLanguageModels.json` di folder pengguna VS Code |

Hanya isian yang diperlukan yang diubah; komentar dan setelan lain tetap. File asli disalin ke sebelahnya sebagai `….ambis-backup`. **Kembalikan yang lama** memulihkan isian itu saja, jadi perubahan lain sesudahnya tidak hilang. File yang isinya rusak tidak disentuh. API key router tersimpan di file-file itu, seperti kredensial alat lain. Kalau `PORT` berubah, halaman ini menandai alat yang perlu disambung ulang.

## Keamanan

- Server hanya mendengarkan di `127.0.0.1`. `HOST=0.0.0.0` membukanya ke jaringan.
- Request dengan `Host` atau `Origin` asing ditolak, jadi situs yang sedang dibuka di browser tidak bisa memakai router. Domain sendiri didaftarkan lewat `ALLOWED_HOSTS`.
- Dashboard wajib login dan `/v1` wajib API key sejak awal. Lima kali salah password mengunci login selama satu menit.
- Kredensial provider dan API key tersamar di respons API. Pengecualian: tombol salin API key, dan ekspor cadangan di `/api/settings/database`.
- Satu folder data hanya dipakai satu proses. Menjalankan exe kedua kali membuka dashboard yang sudah jalan.

## Env

- `DATA_DIR` — default untuk versi yang dipasang: `%APPDATA%\AmbisRouter` (Windows) atau `~/.ambis-router`. Instalasi lama yang datanya ada di `~/.9router` tetap memakai folder itu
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
- `OAUTH_*_BASE_URL`, `OIDC_*`, `SAML_*`, `DEPLOY_*_BIN` — override endpoint/CLI native; tanpa env kebanyakan OAuth/deploy balas stub aman
- `GEMINI_OAUTH_CLIENT_ID` / `GEMINI_OAUTH_CLIENT_SECRET` — client OAuth Google untuk login Gemini CLI; `ANTIGRAVITY_OAUTH_CLIENT_ID` / `_SECRET` untuk memperpanjang login Antigravity. Kalau diisi saat `cargo build`, nilainya ikut tertanam di exe
- `HEADROOM_URL` / `HEADROOM_API_KEY` — layanan Headroom untuk penghemat token; setelan di dashboard menang atas `HEADROOM_URL`
- `RUST_LOG` — default `info`

## Endpoint utama

- `GET /up`, `GET /health`, `GET /stats` (perlu login)
- `POST /v1/chat/completions` (OpenAI), `/v1/messages` (Claude), `/v1/responses` (Codex) — semua format klien bisa memakai semua provider yang didukung, termasuk stream dan tool
- `POST /v1/messages/count_tokens` — taksiran lokal, tidak menghubungi provider
- `GET /v1/models`, `/v1/{embeddings,images/generations,audio/*,search,systemone,web/fetch,videos/*}`
- `/api/{settings,connections,keys,combos,aliases,usage,proxy-pools,tags,provider-nodes,translator,mcp,pxpipe,cli-tools,app}`
- `/api/oauth/*` — import, device, authorize, native, web, kiro social, minimax lease, mimo ECDH
- `/api/auth/{oidc,saml}/*` — SSO login
- `GET /api/import/9router` (pratinjau), `POST` dengan `{"overwrite": false}` (jalankan)

Semua `/v1` memakai API key lewat `Authorization: Bearer`, `x-api-key`, atau `x-goog-api-key`. Model ditulis `provider/model`, nama alias, atau nama combo.

Setiap API key bisa diberi batas dolar atau token (harian, mingguan, bulanan, atau sekali saja), masa berlaku, dan daftar model yang boleh dipakai, di **Endpoint & Key → Atur**. Key yang melewati batas dijawab 429 `quota_exceeded`, dan yang kedaluwarsa 401 `key_expired`. Pemakaian dihitung setelah jawaban selesai, jadi request yang sedang jalan bisa sedikit melewati batas.

Provider yang jalur chat-nya belum didukung menjawab 501: Antigravity, Cursor, Zed, Qoder, OpenCode gratis, MiMo gratis, Bedrock xAI, dan semua provider `*-web`.

Akun yang gagal (limit, kuota habis, token ditolak) diistirahatkan bertahap, dan request pindah ke akun berikutnya tanpa terlihat klien. Limit satu model tidak menghentikan model lain di akun yang sama, dan `Retry-After` dari provider dipatuhi. Kalau semua akun habis, klien menerima error terakhir beserta waktu tunggunya.

Combo bekerja dengan empat cara: berurutan (fallback), bergiliran (round robin), semua menjawab lalu dirangkum (fusion), atau satu model kecil memilih (smart).

Biaya dihitung dari harga API per model. Untuk akun langganan angkanya hanya taksiran nilai pemakaian, bukan tagihan.

Usage dicatat ke SQLite saat jawaban selesai, dengan token dari provider. Kalau provider tidak melaporkannya, angkanya ditaksir. Klien yang memutus lebih dulu tercatat dengan status 499.

## Test

```
cargo test
cargo check --all-targets
cd web && npm ci && npm run check && npm run test && npm run build
```

`rust-toolchain.toml` pin `stable-x86_64-pc-windows-gnu` karena toolchain MSVC tanpa `link.exe`. Dockerfile meng-override ke GNU Linux.

## Status

Route inti dashboard + auth + OAuth + media/video/native + CLI/headroom/tunnel + translator/MCP/pxlpipe + probes + usage SSE sudah di-port. Test Rust: **715 passed, 0 failed** (24 Desember 2026, Windows).

Peringatan produksi:

- Xiaomi MiMo ECDH sudah X25519 + AES-256-GCM; mode jaringan tetap stub tanpa `OAUTH_XIAOMI_MIMO_BASE_URL`.
- OIDC `id_token` diverifikasi JWKS (`jsonwebtoken`). SAML RSA-SHA256 + digest assertion diverifikasi; AuthnRequest DEFLATE. XMLDSig masih subset tanpa C14N penuh.
- Deploy dan headroom/tunnel process control masih stub tanpa env bin.
- SSE translator/MCP/usage memakai snapshot singkat, bukan stream panjang 9router.

Tambah binding xmlsec untuk C14N penuh + wrapper native sebelum dipakai sungguhan di produksi. Belum: TLS/LAN hardening.
