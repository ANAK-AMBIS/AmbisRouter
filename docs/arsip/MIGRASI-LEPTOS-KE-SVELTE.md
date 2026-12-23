# Rencana Migrasi Frontend Leptos → Svelte — AmbisRouter

**Lokasi proyek:** `C:\Users\Jeremi\Documents\AmbisRouter`
**Keadaan awal:** dashboard Leptos CSR → WASM via Trunk (`crates/web/src/main.rs:6-8` mount `app::App`); 14 tab berbasis `active_tab` tanpa router; 4 layar penuh, 8 `EmptyPage`, 1 Playground chat, 1 modal provider.
**Target:** SPA Svelte + TypeScript statis. Output build tetap `crates/web/dist`. Server Axum `src/lib.rs:143-155`, `WEB_DIST`, dan seluruh endpoint `/api/*` serta `/v1/*` tidak diubah secara fungsional.
**Batasan lingkup:** port 1:1 perilaku yang ada. Streaming chat, live console log, login JWT, dan masking secret adalah fitur baru — dicatat terpisah (Fase 7), bukan bagian port.

---

## 1. Keputusan arsitektur: Vite + Svelte SPA (bukan SvelteKit)

| Aspek | Vite + Svelte SPA | SvelteKit + `adapter-static` |
|---|---|---|
| Serving | Satu `index.html` + aset hashed → persis 1:1 pengganti output Trunk (`index.html`, `*_bg.wasm`, hashed CSS, `providers/`) | Menghasilkan `/_app/immutable/*` dan butuh konfigurasi `prerender`/`fallback: 'index.html'` |
| Peran server | Nol. Axum sudah `ServeDir` + fallback `index.html`, sudah memegang `/api` dan `/v1` | SSR/`load`/form action/endpoint server tidak terpakai; hanya menambah `svelte.config.js` + adapter |
| Risiko fallback | Tidak ada; satu `index.html` di root | Directory request berisiko kena nested `index.html` (audit risk) — harus diverifikasi |
| Routing | `history.pushState` + store kecil (~30 baris) | File-based routing — bukan kebutuhan untuk 14 tab |
| Dependency | `svelte`, `vite`, `@sveltejs/vite-plugin-svelte`, `typescript`, `svelte-check`, `vitest` | + `@sveltejs/kit`, `@sveltejs/adapter-static`, konvensi `src/routes` |
| SEO/SSR | Tidak relevan: dashboard lokal, auth di client | Tidak memberi manfaat di sini |

**Keputusan:** pakai **Vite + Svelte SPA**. Alasan utama: Axum adalah satu binary yang menyajikan aset statis dan sudah melakukan SPA fallback; SvelteKit tidak punya peran server di arsitektur ini dan justru menambah struktur aset + risiko fallback. Vite menggantikan Trunk dengan diff paling kecil.

**Routing:** `src/lib/router.ts` memakai History API (`pushState`, `popstate`) + writable store `currentPath`. Deep link ditangani fallback Axum (`src/lib.rs:153-155`). Tidak pakai pustaka routing pihak ketiga.

**Jalur naik (upgrade path):** jika kelak butuh SSR/file-based routing, pindah ke SvelteKit + `adapter-node` di belakang Axum reverse-proxy. Tidak dilakukan sekarang.

---

## 2. Strategi tipe TypeScript ↔ `ambis-shared`

### 2.1 Evaluasi opsi

| Opsi | Cocok? | Alasan |
|---|---|---|
| `ts-rs` derive di `crates/shared` | Sebagian | Wire shape beda dengan serde struct: `Settings` serialisasi snake_case tapi `GET /api/settings` balas camelCase + field turunan; `Connection` serialisasi `auth_type`/`is_active` tapi `/api/providers*` balas `authType`/`isActive`; `ProviderPreset`/`ModelPreset` tidak punya serde derive. Type hasil generate menyesatkan. |
| `typeshare` | Sebagian | Masalah sama, lebih ringan, tetapi tetap tidak menangkap endpoint `Json<Value>` yang tidak bertipe. |
| Manual + validasi runtime | **Ya** | Endpoint dashboard mayoritas untyped (`src/contracts.rs:136` → `Json<Value>`). Type ditulis dari wire JSON nyata, divalidasi di boundary fetch. |

### 2.2 Keputusan

**Manual type + zod**, dengan generator katalog yang sudah ada dipakai ulang. Tidak menambah dependensi Rust ke toolchain frontend.

- `src/lib/api/types.ts` — tipe sesuai wire:
  - `SettingsView` (camelCase dari `GET /api/settings`: `requireApiKey`, `comboStrategy`, `comboStickyRoundRobinLimit`, `enableRequestLogs`, `enableTranslator`, `hasPassword`, `oidcConfigured`, `extra`).
  - `ConnectionLegacy` (snake_case: `id`, `provider`, `auth_type`, `name?`, `email?`, `priority`, `is_active`, `data`) untuk `/api/connections`.
  - `ConnectionScrubbed` (camelCase: `authType`, `isActive`, `defaultModel`, `testStatus`, `lastError`, `lastTested`, `providerSpecificData`, `createdAt?`, `updatedAt?`) untuk `/api/providers*`.
  - `ApiKey` (`isActive` + snake_case lain), `Combo` (`id`, `name`, `kind?`, `models`), `ProviderNode`, `UsageEvent` (`ts_ms`, `latency_ms`, `prompt_tokens`, …), `AliasMap = Record<string,string>`.
- `src/lib/api/schemas.ts` — schema zod per response. Perhatikan asimetri: `POST /api/combos` dan `DELETE /api/combos/{id}` balas `Combo` langsung, sedangkan `GET`/`PUT /api/combos/{id}` dibungkus `{combo}`. Dua schema berbeda.
- `src/lib/api/client.ts` — mirror `crates/web/src/api.rs:45-85`:
  - `getJson(path)` → `/api${path}`, Basic header, `parse` = JSON saat ok / teks response sebagai string error (`api.rs:37-43`).
  - `sendJson(method, path, body)` → `/api${path}`, Basic + JSON body.
  - `getJsonPlain(path)` / `postJsonPlain(path, body)` → `/${path}`, **tanpa** Authorization (`/v1/models`, `/v1/chat/completions`).
  - `segment(v)` — port `app.rs:43-54` persis: encode semua byte kecuali `A-Za-z0-9-_.~`. **Jangan** pakai `encodeURIComponent` (meninggalkan `! ' ( ) *` tanpa encoding → target path beda).
  - Tidak ada `.credentials(...)` eksplisit, mengikuti `api.rs:46-47` (default same-origin).
- Drift guard dua lapis:
  1. Wajib — `npm run api:check` (`scripts/check-api.mjs`): fetch 6 GET (`/api/connections`, `/api/combos`, `/api/aliases`, `/api/keys`, `/api/settings`, `/api/usage`) + `/v1/models` ke backend yang jalan, validasi dengan zod. Menangkap perubahan wire yang tidak terlihat oleh TypeScript.
  2. Opsional — `ts-rs` hanya untuk struct yang wire === serde (`UsageEvent`, `Combo`, `ProviderNode`), hasil generate di-check-in ke `src/lib/api/generated.ts`; tes Rust gagal bila regenerate berubah. Lewati untuk struct lain.
- Katalog: `scripts/gen-provider-catalog.mjs` saat ini hanya menulis `crates/shared/src/providers.rs`. Extend skrip itu untuk emit **`crates/web/src/lib/catalog/providers.json` + `models.json`** dalam satu regenerasi. `src/lib/catalog/index.ts` menyediakan `visible()`, `presets(category)`, `get(id)`, `models_for(pid)` — tidak menduplikasi 118 provider/143 preset/1267 model secara manual.

---

## 3. Target layout repo

```
crates/web/
├── index.html                    # Vite entry; buang 3 <link data-trunk> (7-9), tambah <div id="app"> + module script
├── package.json                  # npm; lockfile di-commit (Docker pakai npm ci)
├── package-lock.json
├── tsconfig.json
├── vite.config.ts                # build.outDir 'dist', emptyOutDir true, base '/'
├── static/
│   └── providers/*.png           # 168 PNG dipindah dari crates/web/providers/
├── src/
│   ├── main.ts                   # mount App.svelte + import './style.css'
│   ├── style.css                 # dari crates/web/style.css (713 baris)
│   ├── App.svelte
│   ├── routes.ts
│   └── lib/
│       ├── api/{client,types,schemas}.ts
│       ├── catalog/{index.ts,providers.json,models.json}
│       ├── auth/auth.ts
│       ├── stores/{data,search,settings}.ts
│       ├── router.ts
│       ├── utils/{segment,mask,reorder}.ts
│       ├── components/
│       │   {AppShell,Sidebar,Topbar,Dropdown,SearchBox,Modal,EmptyPage,ConfirmDialog,Icon}.svelte
│       └── pages/
│           {EndpointKeys,Providers,ProviderDetail,Combos,Usage,UsageGraph,
│            Playground,Settings,Placeholder}.svelte
└── dist/                         # generated, gitignored, output npm run build
```

**Dihapus:** `crates/web/Cargo.toml`, `crates/web/Trunk.toml`, `crates/web/src/{main,app,api}.rs`, `crates/web/providers/` (lama), semua artifact lama di `crates/web/dist/` (`.trunk-lock`, `ambis-web-*.js`, `*_bg.wasm`, hashed CSS lama).

**Tidak diubah:** `src/lib.rs:143-155`, `docker-compose.yml:12`, `Dockerfile:25`, `src/admin_api/*`, `src/contracts.rs`, `crates/shared/*` (kecuali extend skrip generator).

---

## 4. Fase implementasi (urutan wajib)

### Fase 1 — Fondasi build & pipeline

**Checklist**
- [ ] `crates/web/package.json` scripts: `dev`, `build` (`vite build`), `preview`, `check` (`svelte-check`), `test` (`vitest run`), `api:check` (`node scripts/check-api.mjs`).
- [ ] `vite.config.ts`: `build.outDir: 'dist'`, `emptyOutDir: true`, `base: '/'`; aset hashed.
- [ ] `crates/web/index.html`: hapus baris 7-9, pasang `<div id="app"></div>` + `<script type="module" src="/src/main.ts">`.
- [ ] `src/main.ts` mount `App.svelte`; `src/style.css` di-import **global**. Selector bare element (`style.css:320-321`, `351-359`, `428-437`) tidak kena scoped style Svelte — bungkus dengan `:global(...)` atau biarkan di stylesheet global.
- [ ] Pindah 168 PNG `crates/web/providers/` → `crates/web/static/providers/`; hapus folder lama.
- [ ] Hapus `crates/web/Cargo.toml`, `crates/web/Trunk.toml`, `crates/web/src/{main,app,api}.rs`.
- [ ] `Cargo.toml:7` → `members = ["crates/shared"]`; regenerate `Cargo.lock`.
- [ ] `.dockerignore`: tambah `node_modules`, `crates/web/dist`. `.gitignore`: tambah `/crates/web/dist`, `/crates/web/node_modules`.
- [ ] Bersihkan `crates/web/dist/` dari artifact Trunk sebelum build pertama.
- [ ] `Dockerfile`: hapus baris 8-9 (`rustup target add wasm32...`, `cargo install trunk`) dan baris 13 (`trunk build --release`). Tambah stage:
      ```
      FROM node:22-bookworm-slim AS web-builder
      WORKDIR /app/crates/web
      COPY crates/web/package.json crates/web/package-lock.json ./
      RUN npm ci
      COPY crates/web/ ./
      RUN npm run build          # -> /app/crates/web/dist
      ```
      Ubah baris 21 → `COPY --from=web-builder /app/crates/web/dist /app/crates/web/dist`. Pertahankan baris 1-7, 14, 16-20, 23-27.
- [ ] `run.ps1`: hapus blok trunk baris 4-12 (termasuk guard baris 6 yang melewati build kalau `dist/index.html` ada). Selalu jalankan `npm ci` + `npm run build` di `crates/web` sebelum `cargo build --release`; pertahankan baris 14-19.
- [ ] `README.md:3,9,28-30,65-71`: Leptos/WASM → Svelte statis; ganti perintah trunk dengan `cd crates/web && npm ci && npm run build`; hapus `cargo check -p ambis-web --target wasm32-unknown-unknown` (baris 70); tambah `npm run check`/`npm run test`. `README.md:45` (`WEB_DIST`) tetap.
- [ ] `PLAN-FASE-6.md:1-3,9,33,98-140,144-154,176-184`: tandai superseded atau rewrite referensi Trunk/WASM → Vite/Svelte (dokumentasi saja).
- [ ] `docker-compose.yml` tidak diubah.

**Acceptance**
- `npm ci && npm run build && npm run check` hijau; `cargo build --release` dan `cargo test` hijau.
- Binary jalan: `GET /` balas HTML dengan `<script type="module">`, tanpa `*_bg.wasm`; `GET /providers/anthropic.png` → 200; `GET /settings` (deep link) → `index.html` yang sama.
- `docker compose build` sukses tanpa Rust target wasm maupun Trunk di image.

### Fase 2 — Kontrak API, tipe, auth store, data store

**Checklist**
- [ ] `src/lib/api/client.ts` + `types.ts` + `schemas.ts` sesuai §2.2.
- [ ] `src/lib/utils/segment.ts`: port `segment` `app.rs:43-54`.
- [ ] `src/lib/auth/auth.ts`: password in-memory, `auth_header` = `Basic btoa('admin:'+password)` (`api.rs:15-21`); dipakai `getJson`/`sendJson`, tidak dipakai plain helpers.
- [ ] `src/lib/stores/data.ts`: `load_all()` (6 GET berurutan, `app.rs:961-985`) dan `mutate()` (semua mutation → `load_all()`, `987-999`). Tanpa optimistic update/cache — perilaku lama dipertahankan dulu.
- [ ] `src/lib/stores/search.ts`: `query` writable (927), filter keys/aliases/providers/combos/usage (1034).
- [ ] `src/lib/stores/settings.ts`: satu sumber `settings` dengan fungsi merge eksplisit sebelum PUT (lihat Fase 4b).
- [ ] `scripts/check-api.mjs` untuk `npm run api:check`.
- [ ] Extend `scripts/gen-provider-catalog.mjs` menghasilkan JSON katalog; `src/lib/catalog/index.ts` konsumsi JSON itu.

**Acceptance**
- `npm run check` tanpa error TS.
- `npm run api:check` lolos untuk 6 GET + `/v1/models` pada backend berjalan.
- `segment('a b/c') === 'a%20b%2Fc'` dan `segment('a!b') === 'a%21b'` (bukan `a!b` seperti `encodeURIComponent`).
- `getJson('/settings')` mengirim Basic header hanya saat password di-set; `getJsonPlain('/v1/models')` tidak mengirim header.

### Fase 3 — App shell & navigasi

**Checklist**
- [ ] `App.svelte` + `AppShell.svelte`: sidebar + topbar membungkus semua page.
- [ ] `src/routes.ts` + `src/lib/router.ts`: path per tab (`/endpoint`, `/providers`, `/providers/:id`, `/combos`, `/usage`, `/quota`, `/token-saver`, `/cli`, `/media/:kind`, `/pools`, `/skills`, `/console`, `/translator`, `/settings`, `/playground`). Ganti `active_tab`/`media_open`/`media_child` (`925-926`, `1321-1395`) dan `page_class` (`285-291`) yang menyembunyikan DOM — pakai `{#if}`/slot, inactive page tidak di-render.
- [ ] `PAGE_TITLES` (`11-26`) dan `MEDIA_NAMES` (`27-36`) jadi konstanta `src/routes.ts`.
- [ ] `Sidebar.svelte`: media submenu 7 item (`1360-1378`), tombol import (`1400-1405`) → `POST /api/import/9router`.
- [ ] `Topbar.svelte`: input search (`1416-1422`), crumb + endpoint label (`1410-1428`), endpoint hardcoded `http://localhost:20128/v1` (`1443-1447`), banner loading/error (`1431-1435`).
- [ ] `Dropdown.svelte`: port `app.rs:316-412` — grouped items, scrim close, Escape, ARIA roles; CSS `361-401` via `:global`. **Jangan** ganti `<select>` (komentar `316-317`: tidak bisa di-theme).
- [ ] `Icon.svelte`: inline SVG path dari `app.rs:230-259`.

**Acceptance**
- Klik tab mengubah URL; back/forward bekerja; deep link `/media/tts` dan `/providers/:id` tersaji via fallback.
- Search menampilkan hasil gabungan dari keys/aliases/providers/combos/usage.
- Escape menutup dropdown; klik scrim menutup dropdown; peran ARIA sesuai semula.

### Fase 4 — Layar data inti

#### 4a. Endpoint & Key (`app.rs:1437-1543`)
- [ ] Card endpoint hardcoded `http://localhost:20128/v1` (`1443-1447`).
- [ ] Form tambah key → `POST /api/keys` (`1456`, body `{key, name}`); tabel keys searchable (`1467-1497`); hapus → `DELETE /api/keys/{segment(id)}` (`1489`).
- [ ] Form alias → `PUT /api/aliases` (`1507`, body `{name, target}`); tabel alias; hapus → `DELETE /api/aliases/{segment(name)}` (`1534`).
- [ ] **Keputusan parity:** sel `k.key` tetap menampilkan key utuh (`1487`). Dicatat sebagai hutang keamanan → Fase 7.

**Acceptance:** setiap mutation memicu `load_all()`; form error dari `parse` (teks response) tampil; `segment` dipakai untuk id dan name.

#### 4b. Providers + detail + modal (`app.rs:1036-1135`, `1137-1305`, `1853-1920`)
- [ ] Empat kategori preset `webCookie`, `oauth`, `freeTier`, `apikey` (`1552-1555`); class kategori (`220-228`); logo `/providers/{id}.png` (`1074`, `1084`); jumlah connection; bulk on/off loop `PATCH /api/connections/{segment(id)}` per connection (`1113-1119`) lalu `load_all()`.
- [ ] Detail: back button, hero/logo (`1142`, `1153`), tabel connection dengan `masked_key` (`261-267`), aksi Toggle `PATCH /api/connections/{id}` (`1211-1215`) dan Hapus `DELETE /api/connections/{id}` (`1216-1220`, body `{}`).
- [ ] Kontrol round-robin + sticky limit → `PUT /api/settings` (`1244`, `1259`). **Wajib merge** dengan state settings terbaru: dua call site (`1233-1264` dan `1800-1825`) dulu serialize objek utuh; store Svelte yang stale bisa menimpa field lain. Ambil `GET /api/settings` segar sebelum PUT.
- [ ] Grid `models_for(pid)` (`1266-1303`) dari `src/lib/catalog/providers.json`.
- [ ] Modal (`1853-1920`): grouped preset dropdown (`1879-1906`), autofill provider/authType/baseURL (`1898-1905`), field id/name/auth type/base URL/credential (`1908-1912`), body `{data:{baseUrl,apiKey}}` (`1866-1873`), submit `POST /api/connections` (`1875`).

**Acceptance:** bulk toggle N connection → N PATCH + 6 GET; toggle single → PATCH + `load_all()`; body modal persis bentuk lama; credential di tabel connection ter-mask, key mentah hanya di halaman Key; PUT settings tidak menghapus field yang tidak diedit.

#### 4c. Combo & reorder (`app.rs:1562-1676`, `414-425`)
- [ ] Banner (`1576-1579`), form comma-separated model IDs (`1580-1620`), cards + chip (`1625-1675`).
- [ ] Naik/turun: port `reorder_combos` — `DELETE /api/combos/{segment(id)}` untuk semua combo (`418`) lalu re-`POST /api/combos` dengan id eksplisit (`422`). Edit juga DELETE + POST (`1595-1609`).
- [ ] `ConfirmDialog.svelte` sebelum replay (perbaikan UX; perilaku akhir sama).
- [ ] `src/lib/utils/reorder.ts` beri `ponytail:` comment: batas = PUT reorder endpoint; naikkan saat `PUT /api/combos/{id}` mendukung reorder.

**Acceptance:** urutan pasca-reorder identik; id dipertahankan; gagal di tengah loop menghasilkan error banner (perilaku lama dipertahankan, risiko didokumentasikan di §6).

#### 4d. Usage + graph (`app.rs:1678-1756`, `127-200`, `691-920`)
- [ ] 4 stat cards (`1683-1720`); tabel detail searchable (`1722-1755`); `GET /api/usage` via `load_all()` (`975`).
- [ ] `UsageGraph.svelte`: `$derived` graph dari `build_graph` (`127-200`); pointer drag, pan, wheel zoom, reset (`731-768`); SVG path `d` + edge class dinamis (`800-832`); inline `transform:translate...scale` (`795-798`) dan `left/top/width/height` node (`860-863`); selection highlight + detail panel (`892-917`); CSS `538-597`.
- [ ] Key tabel: ganti `e.to_string()` (`1736`) dengan `${ts_ms}-${model}-${connectionId ?? ''}-${index}` agar baris identik tidak collide.

**Acceptance:** drag/pan/zoom/reset/highlight berfungsi; agregasi graph sama dengan 2 unit test lama (`app.rs:1924-1955`) yang dipindah ke Vitest; baris duplikat tidak salim timpa di keyed each.

### Fase 5 — Playground chat (`app.rs:455-689`)
- [ ] Dropdown model: `GET /v1/models` via `getJsonPlain` (`473`), baca `data[].id`.
- [ ] Thread list + new chat (`507-520`, `599-618`), bubble (`636-669`), composer (`671-680`), state busy/error.
- [ ] `POST /v1/chat/completions` via `postJsonPlain` (`559`), body `{model, messages, stream:false, temperature:0.7}` (`553-559`), parse `choices[0].message.content` (`560-577`). Tanpa Authorization.
- [ ] Thread disimpan in-memory saja.

**Acceptance:** tidak ada `EventSource` atau stream fetch; body persis `stream:false`; error response tampil sebagai teks. Catatan di kode: streaming = work baru, bukan port (audit: tidak ada SSE di frontend lama).

### Fase 6 — Placeholder & Settings

- [ ] `Placeholder.svelte` = port `EmptyPage` (`427-440`) untuk 8 halaman: Quota (`1759-1761`), Token Saver (`1762-1764`), CLI Tools (`1765-1767`), Proxy Pools (`1774-1776`), Skills (`1777-1779`), Console Log (`1780-1782`), Translator (`1783-1785`) — plus 7 subview media (`1768-1773`, judul berganti, body sama) dengan tag `Belum tersedia di build Rust`.
- [ ] `Settings.svelte`: form gateway requireApiKey + comboStrategy → `PUT /api/settings` (`1800-1825`, `1811`); form password → `set_password()` lalu `load_all()` (`1826-1839`, `1832-1833`); tombol kedua import → `POST /api/import/9router` (`1843-1845`).
- [ ] **Auth parity:** `auth.ts` menyimpan password di memory; Basic header pada semua `/api/*`; `/v1/*` tanpa auth. Tidak ada cookie/JWT/localStorage/sessionStorage/logout/validasi password — sama seperti `api.rs:8-35`. Password hilang saat reload.

**Acceptance:** 7 placeholder + 7 subview media menampilkan judul benar; perilaku auth identik (hilang saat reload); SETTINGS PUT mengirim objek lengkap hasil merge, bukan signal stale.

### Fase 7 — Testing, hardening opsional, cutover

- [ ] Port 2 unit test `app.rs:1924-1955` (dropdown grouping, graph aggregation) ke Vitest — pure function, tanpa DOM.
- [ ] `scripts/smoke.mjs`: assert `GET /`, `/settings`, hashed asset, `/providers/anthropic.png`.
- [ ] Jalankan `npm run check`, `npm run test`, `npm run api:check`, `cargo test`, `cargo check --all-targets`.
- [ ] Hardening terpisah (keputusan produk, bukan port):
  - Masking `k.key` di `1487` dan credential di `1912`; opsi hapus kolom raw.
  - Adopsi JWT cookie yang sudah ada: `GET /api/auth/status`, `POST /api/auth/login` (HttpOnly `auth_token`, SameSite=Lax, Path=/, Max-Age=86400), `POST /api/auth/logout`, `POST /api/auth/reset-password` (`src/admin_api/mod.rs:89-92`). Menggantikan Basic in-memory → perilaku baru.
  - SSE baru (jika diminta): `GET /api/usage/stream`, `GET /api/translator/console-logs/stream`, `POST /v1/chat/completions` streaming. Perhatikan `BACKEND-PARITY.md:53`: SSE snapshot satu event lalu close, bukan keepalive.
- [ ] Tag `pre-svelte` sebelum merge; hapus source Leptos setelah stabil satu sprint.

**Acceptance:** semua command di atas hijau; smoke lolos di lokal dan di container.

---

## 5. Strategi pengujian

| Lapisan | Sebelum | Sesudah | Catatan |
|---|---|---|---|
| Rust backend | 43 file `tests/*.rs`, ~200 `#[test]`/`#[tokio::test]` | Tidak berubah | `cargo test`, `cargo check --all-targets` |
| Web crate Rust | 2 unit test `app.rs:1924-1955` | Dihapus bersama crate | Logika dipindah ke Vitest |
| Frontend unit | Tidak ada | Vitest: `build_graph`, filter search, `segment`, preset grouping, rencana reorder | Pure function; tidak perlu jsdom |
| Frontend component | Tidak ada | Opsional 1 smoke test `AppShell` + `Dropdown` (@testing-library/svelte) | Tambah hanya jika diperlukan |
| Kontrak API | Tidak ada | `npm run api:check` — validasi zod terhadap 6 GET + `/v1/models` | Jalan sebelum rilis |
| Static serving | Tidak ada (catatan `PLAN-FASE-6.md:121,133-135` sudah usang) | `scripts/smoke.mjs`: `/`, `/settings`, hashed asset, `/providers/*.png` | `.wasm` smoke check dihapus |
| Tipe | `cargo check -p ambis-web --target wasm32...` | `npm run check` (`svelte-check`) | Baris README:70 dihapus |

---

## 6. Risiko & mitigasi

| Risiko | Sumber | Mitigasi |
|---|---|---|
| Commit `crates/web/dist/index.html` membuat `run.ps1:6` skip build → UI Leptos lama tetap tersaji | `run.ps1:6`, 173 file dist ter-commit | Hapus artifact lama, gitignore `dist`, gui build selalu jalan (Fase 1) |
| SvelteKit `/_app/immutable/*` + nested `index.html` | audit risk | Dihindari dengan memilih Vite SPA; deep link tetap diverifikasi smoke |
| Docker tanpa Node; lockfile campuran pnpm lokal vs npm Docker | Dockerfile:5-7,17-18 | Pin `node:22-bookworm-slim`, commit `package-lock.json`, `npm ci` di Docker dan lokal |
| `Cargo.toml:7` workspace churn; README:70 rusak | build findings | `members = ["crates/shared"]`, regenerate `Cargo.lock`, hapus perintah wasm check |
| 168 PNG 404 | Trunk `copy-dir` (`index.html:9`) | Pindah ke `crates/web/static/providers/`; smoke check PNG |
| camelCase vs snake_case antar endpoint | `Settings`, `Connection`, `/api/providers*` | Tipe/schema per endpoint, zod di boundary, tidak ada tipe global tunggal |
| Combo reorder destruktif DELETE-semua + re-POST; gagal di tengah loop | `app.rs:414-425`, `1595-1609` | Pertahankan dulu + `ConfirmDialog`; rencana naik ke `PUT /api/combos/{id}` saat endpoint ada |
| `encodeURIComponent` beda dari `segment` | `app.rs:43-54` | Port byte-level; unit test `a!b`, spasi, slash |
| Stale `settings` store menimpa field saat PUT | `1244`, `1259`, `1811` | Fetch segar + merge eksplisit sebelum PUT |
| Basic auth tanpa persistensi; secret tampil di DOM | `api.rs:8-13`, `1487`, `1872`, `1912` | Parity dulu; hardening JWT/masking di Fase 7 sebagai keputusan terpisah |
| Graph port bukan sekadar markup | `127-200`, `731-768`, `800-832` | `$derived` + pointer event reconciliation; uji agregasi via Vitest |
| Keyed each tabrakan baris usage identik | `1736` | Composite key `ts_ms-model-connectionId-index` |
| Global CSS tidak kena scoped style Svelte | `style.css:320-321,351-359,428-437` | Import global + `:global(...)`; SRI/hashed CSS lama dibuang |

---

## 7. Rollback

1. Tag commit sebelum migrasi: `git tag pre-svelte`. Source Leptos (`crates/web/src/*.rs`, `Cargo.toml`, `Trunk.toml`) tetap bisa diambil dari tag/branch ini.
2. Rollback penuh = revert kumpulan perubahan: `Dockerfile`, `run.ps1`, `Cargo.toml` + `Cargo.lock` (workspace member), `README.md`, `PLAN-FASE-6.md`, `.gitignore`, `.dockerignore`, restore `crates/web/dist` dari tag, restore `crates/web/src/*.rs` + `Cargo.toml` + `Trunk.toml` + `providers/`.
3. Karena path output `crates/web/dist` dan `WEB_DIST` tidak berubah, `src/lib.rs:143-155` dan `docker-compose.yml` **tidak perlu di-rollback**.
4. Tidak ada perubahan skema data: `ambis-config.json`, `usage.jsonl`, dan endpoint backend tidak disentuh → rollback UI tidak memerlukan migrasi data.
5. Rollback parsial per fase: hentikan sebelum Fase 4b jika kontrak API belum stabil; shell Svelte + placeholder masih bisa berjalan di atas backend yang sama.
6. Verifikasi pasca-rollback: `.\run.ps1` menyajikan UI lama di `http://localhost:20128`, `GET /health` → 200.

---

## 8. Estimasi usaha (kasar, satu developer)

| Fase | Estimasi | Catatan |
|---|---|---|
| 1 — Fondasi build & pipeline | 0,5–1 hari | Paling banyak diff file konfigurasi |
| 2 — API, tipe, auth, data store | 1–1,5 hari | Termasuk extend generator katalog |
| 3 — Shell & routing | 1–1,5 hari | Dropdown custom paling lama |
| 4a — Endpoint & Key | 0,5 hari | |
| 4b — Providers + detail + modal | 1,5 hari | Paling banyak endpoint |
| 4c — Combo + reorder | 0,5–1 hari | |
| 4d — Usage + graph | 2 hari | Hotspot terberat |
| 5 — Playground chat | 1 hari | Non-streaming |
| 6 — Placeholder & Settings | 0,5–1 hari | |
| 7 — Test, hardening, cutover | 1–2 hari | +2–3 hari jika JWT/masking/SSE diambil |

**Total parity:** ~10–12 hari kerja (~2–2,5 minggu).
**Dengan hardening auth/SSE:** +2–3 hari kerja.
**Tidak termasuk:** penulisan `PUT /api/combos/{id}` reorder (perubahan backend), streaming chat, dan implementasi penuh halaman placeholder yang masih kosong di backend.
