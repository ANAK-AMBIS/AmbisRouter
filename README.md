# AmbisRouter

Gateway Rust + dashboard Svelte 5 + Vite + TypeScript untuk 9router. Satu binary, satu alamat `http://localhost:20128`.

## Arsitektur

```
web/           dashboard Svelte 5 + Vite + TypeScript, build pakai npm → web/dist
crates/shared  tipe serde murni (dipakai server)
src/           server axum: gateway /v1/* + CRUD /api/* + OAuth + static UI (web/dist)
```

Konfigurasi sumber kebenaran: `DATA_DIR/ambis-config.json` (atomic write). SQLite 9router dibaca sekali lewat `POST /api/import/9router`, lalu tidak dipakai lagi saat runtime.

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

Pakai `npm install` kalau `web/package-lock.json` belum ada.

Frontend dev (Vite hot reload, backend jalan terpisah):

```
cd web && npm install && npm run dev
```

Backend tetap `cargo run --release` untuk API; `WEB_DIST` arah ke `web/dist` hasil build.

Docker:

```
docker compose up --build
```

Buka `http://localhost:20128`.

## Env

- `DATA_DIR` — default `~/.9router`
- `PORT` — default `20128`
- `WEB_DIST` — default `web/dist` (Docker: `/app/web/dist`)
- `ADMIN_PASSWORD` — Basic auth legacy untuk `/api/*`; kosong = auth mati (dev, bind localhost)
- `JWT_SECRET` / `INITIAL_PASSWORD` — auth dashboard gaya 9router (cookie `auth_token`, bcrypt, default `123456`)
- `LOCAL_API_KEY` — override auth; kosong = tabel `apiKeys` + `settings.requireApiKey`
- `UPSTREAM_BASE_URL` — fallback kalau connection tanpa `baseUrl`; **harus termasuk `/v1`**
- `OAUTH_*_BASE_URL`, `OIDC_*`, `SAML_*`, `DEPLOY_*_BIN`, `UPDATE_BIN` — override endpoint/CLI native; tanpa env kebanyakan OAuth/deploy balas stub aman
- `RUST_LOG` — default `info`

## Endpoint utama

- `GET /health`, `GET /stats`
- `GET /v1/models`, `POST /v1/chat/completions` — auth API key
- `/v1/{embeddings,images/generations,audio/*,search,systemone,web/fetch,messages,responses,videos/*}`
- `/api/{settings,connections,keys,combos,aliases,usage,proxy-pools,tags,provider-nodes,translator,mcp,pxpipe,cli-tools}`
- `/api/oauth/*` — import, device, authorize, native, web, kiro social, minimax lease, mimo ECDH
- `/api/auth/{oidc,saml}/*` — SSO login
- `POST /api/import/9router`

Usage ditulis ke `DATA_DIR/usage.jsonl`.

## Test

```
cargo test
cargo check --all-targets
cd web && npm ci && npm run check && npm run test && npm run build
```

`rust-toolchain.toml` pin `stable-x86_64-pc-windows-gnu` karena toolchain MSVC tanpa `link.exe`. Dockerfile meng-override ke GNU Linux.

## Status

Route inti dashboard + auth + OAuth + media/video/native + CLI/headroom/tunnel + translator/MCP/pxlpipe + probes + usage SSE sudah di-port. Test: **195 passed, 0 failed**.

Peringatan produksi:

- Xiaomi MiMo ECDH sudah X25519 + AES-256-GCM; mode jaringan tetap stub tanpa `OAUTH_XIAOMI_MIMO_BASE_URL`.
- OIDC `id_token` diverifikasi JWKS (`jsonwebtoken`). SAML RSA-SHA256 + digest assertion diverifikasi; AuthnRequest DEFLATE. XMLDSig masih subset tanpa C14N penuh.
- Deploy, updater, CLI `apply`, headroom/tunnel process control masih stub tanpa env bin.
- SSE translator/MCP/usage memakai snapshot singkat, bukan stream panjang 9router.

Tambah binding xmlsec untuk C14N penuh + wrapper native sebelum dipakai sungguhan di produksi. Belum: TLS/LAN hardening, cloud sync, combo `fusion`/`smart`/`sticky`, CLI/tray Rust.
