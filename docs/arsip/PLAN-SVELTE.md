# PLAN — Migrasi Dashboard Leptos → Svelte

Status: **diekskusi**. Implementasi Svelte 5 + Vite selesai; `crates/web` (Leptos/WASM/trunk) sudah dihapus. Dokumen ini dipertahankan sebagai referensi rencana.

Ringkasan hasil: `npm run check` 0 error/0 warning, 5 test Vitest lulus, 195 test Rust lulus, `cargo check --all-targets` ok, bundle 61,8 KB gzip (target <100 KB), katalog 143 preset/1267 model, 168 PNG provider. Smoke test server: `/`, PNG provider, asset JS, `/health`, `/api/auth/status` semuanya 200.

## 1. Keputusan utama

| Keputusan | Pilihan | Alasan |
|---|---|---|
| Framework | **Svelte 5 + Vite, SPA** | Axum sudah serve static + fallback `index.html` di [`src/lib.rs:143-155`](src/lib.rs#L143-L155). Tidak perlu SSR/hydration. |
| SvelteKit | **Tidak dipakai** | Menambah adapter, routing, dan runtime Node yang tidak diperlukan untuk dashboard lokal satu binary. |
| Routing | Tab-state + deep-link hash tanpa dependency router | `#/providers`, `#/media/2`, dll; back/forward lewat `hashchange`. |
| Auth | Pakai endpoint JWT cookie yang sudah ada | [`src/dashboard_auth.rs`](src/dashboard_auth.rs), `/api/auth/status|login|logout|reset-password`. Basic auth lama di [`crates/web/src/api.rs:8-35`](crates/web/src/api.rs#L8-L35) bersifat in-memory dan hilang saat reload. |
| Tipe | Generate TS dari `ambis-shared` via `ts-rs` | `ambis-shared` sudah jadi source of truth server + UI. |
| Katalog provider | Generate TS dari script yang sudah ada | [`scripts/gen-provider-catalog.mjs`](scripts/gen-provider-catalog.mjs) sudah parse registry 9router. |

Target ukuran: bundle awal **< 100 KB gzip** (sekarang ~486 KB gzip: WASM 473 KB + glue 7 KB + CSS 6 KB).

---

## 2. Fakta audit (baseline)

### UI sekarang — [`crates/web/src/app.rs`](crates/web/src/app.rs)
- 14 tab (`PAGE_TITLES` 11-26), navigasi via `active_tab` + `media_open`/`media_child`, bukan router.
- Layar benar-benar ada:
  1. Endpoint & Key (1437-1543): API keys, aliases, import.
  2. Providers (1036-1135) + ProviderDetail (1137-1305): toggle, hapus, round-robin, sticky limit.
  3. Combo & Vision Adapter (1562-1676): create/edit, reorder.
  4. Usage (1678-1756): 4 stat card, graph interaktif, tabel request.
  5. Playground (455-689): chat non-streaming `stream:false`.
  6. Settings (1795-1848) + modal tambah provider (1853-1920).
- Placeholder `EmptyPage` (427-440): Quota Tracker, Token Saver, CLI Tools, 7 subview Media, Proxy Pools, Skills, Console Log, Translator.
- Global search (927, 1034) dipakai lintas halaman.

### API dipakai UI — [`crates/web/src/api.rs:45-85`](crates/web/src/api.rs#L45-L85)
- `load_all()` (961-985): `GET /api/connections`, `/api/combos`, `/api/aliases`, `/api/keys`, `/api/settings`, `/api/usage`.
- Mutasi: `POST /api/connections`, `PATCH|DELETE /api/connections/{id}`, `POST|DELETE /api/keys/{id}`, `PUT /api/aliases`, `DELETE /api/aliases/{name}`, `POST /api/combos`, `DELETE /api/combos/{id}`, `PUT /api/settings`, `POST /api/import/9router`.
- Gateway: `GET /v1/models`, `POST /v1/chat/completions` (tanpa auth admin).
- Setiap mutasi memanggil ulang `load_all()` (987-999) — tanpa cache/optimistic update.

### Styling & aset
- Satu stylesheet global 713 baris, dark theme via CSS vars, selector elemen polos, breakpoint 900px/640px.
- ~173 PNG provider di `crates/web/dist/providers/`, dipanggil `/providers/{id}.png`.
- Katalog: `crates/shared/src/providers.rs` (118 provider, 143 preset, 1267 model).

### Build & deploy
- Docker: [`Dockerfile:8-14`](Dockerfile#L8-L14) pasang target wasm + trunk, build web lalu Rust; runtime salin dist dan set `WEB_DIST` (20-25).
- Lokal: [`run.ps1:4-12`](run.ps1#L4-L12) jalankan trunk bila `dist/index.html` belum ada.
- Compose: [`docker-compose.yml:12`](docker-compose.yml#L12) `WEB_DIST=/app/crates/web/dist`.
- Test: 43 file integrasi Rust di `tests/`; **belum ada test frontend**.

### Hotspot yang perlu perhatian khusus
- `build_graph` 127-200 + drag/pan/zoom 731-768 + SVG 800-832 + inline style 847-877.
- Combo reorder bersifat destruktif: hapus semua lalu POST ulang (`reorder_combos` 414-425); edit juga DELETE+POST (1595-1609).
- `segment()` 43-54 punya aturan encode sendiri; `encodeURIComponent` JS beda pada `!'()*`.
- `PUT /api/settings` dipanggil penuh dari 3 tempat (1244, 1259, 1811) → risiko overwrite stale.
- Dropdown kustom dengan scrim + Escape + ARIA (316-412), sengaja bukan `<select>`.
- Tidak ada SSE, polling, upload file, atau crypto di browser. Console Log masih placeholder — jangan janikan live log di migrasi ini.

---

## 3. Target struktur repo

```text
web/
  package.json              # svelte, vite, typescript, vitest, ts-rs via script Rust
  vite.config.ts            # base: '/', build.outDir: 'dist'
  tsconfig.json
  index.html
  static/providers/*.png    # pindah dari crates/web/dist/providers
  src/
    main.ts
    App.svelte
    app.css                 # hasil konversi crates/web/style.css
    lib/
      api.ts                # fetch wrapper: credentials:'include', parse error
      types.generated.ts    # output ts-rs
      catalog.generated.ts  # output script katalog
      stores.ts             # session + data + ui state
      utils.ts              # segment(), maskKey(), formatting
    components/
      Sidebar.svelte  Topbar.svelte  Modal.svelte  Dropdown.svelte
      DataTable.svelte  EmptyPage.svelte  StatCard.svelte  UsageGraph.svelte
    pages/
      EndpointKeys.svelte  Providers.svelte  ProviderDetail.svelte
      Combos.svelte  Usage.svelte  Playground.svelte  Settings.svelte
```

Perubahan repo:
- Hapus `crates/web` dari workspace [`Cargo.toml:7`](Cargo.toml#L7) dan hapus direktorinya **di fase cutover**, bukan di awal.
- `WEB_DIST` berubah ke `web/dist` di [`Dockerfile:25`](Dockerfile#L25), [`docker-compose.yml:12`](docker-compose.yml#L12), dan default di [`src/lib.rs:146`](src/lib.rs#L146).
- [`README.md:3-11`](README.md#L3-L11) dan `:25-31` update instruksi build.
- [`run.ps1`](run.ps1) ganti trunk → `npm ci && npm run build`.

---

## 4. Strategi tipe & katalog

### Tipe
1. Tambah dependency `ts-rs` ke `crates/shared` (dev/feature `ts`).
2. Turunkan `#[cfg_attr(feature = "ts", derive(ts_rs::TS))]` pada DTO yang dipakai dashboard:
   `Settings`, `Connection`, `ProviderNode`, `ApiKey`, `Combo`, `Snapshot`, `Credentials`, `ProviderRequest`, `Route`, `UsageEvent`, `Format`.
3. Tambah test `export_bindings` yang menulis `web/src/lib/types.generated.ts`.
4. Script `scripts/export-types.ps1` + npm script `types:export`; file generated **di-commit**.
5. CI/check: jalankan export lalu `git diff --exit-code -- web/src/lib/types.generated.ts`.

### Katalog provider
1. Ubah [`scripts/gen-provider-catalog.mjs`](scripts/gen-provider-catalog.mjs) supaya selain `providers.rs`, menulis `web/src/lib/catalog.generated.ts` berisi `PRESETS` + `PROVIDER_MODELS`.
2. Salin PNG dari `crates/web/dist/providers` ke `web/static/providers`.
3. Jangan tambah endpoint backend baru — script yang sudah ada cukup.

---

## 5. Strategi auth

Ganti Basic in-memory dengan sesi cookie yang sudah disediakan backend:

1. `api.ts` selalu `credentials: 'include'`; tidak ada header `Authorization` buatan.
2. Saat mount: `GET /api/auth/status` → simpan state `authenticated`, `requireLogin`, `hasPassword`.
3. Jika `requireLogin && !authenticated` → tampilkan halaman login; `POST /api/auth/login {password}`.
4. `401` dari `/api/*` → logout ke halaman login, bukan retry tanpa henti.
5. Settings: ganti form password lama dengan `POST /api/auth/reset-password`; tambah tombol logout.
6. `/v1/*` tetap memakai API key gateway, bukan cookie admin.

---

## 6. Fase kerja

### Fase 0 — Fondasi (0,5 hari)
- [ ] Init `web/` (Vite + Svelte 5 + TS + Vitest), `npm ci` berhasil.
- [ ] `app.css` = copy `crates/web/style.css`; pastikan selector elemen polos tetap global (bukan scoped Svelte).
- [ ] `api.ts`, `stores.ts`, `utils.ts` (port `segment()` dari `app.rs:43-54`).
- [ ] `App.svelte` + `Sidebar`/`Topbar` dengan 14 tab dan search global.

**Selesai jika:** `npm run dev` menampilkan shell + 8 placeholder sama seperti sekarang.

### Fase 1 — Endpoint & Key (1 hari)
- [ ] `EndpointKeys.svelte`: form + tabel key, form + tabel alias, tombol import.
- [ ] `DataTable.svelte`: search, sorting ringan, aksi baris.
- [ ] Mutasi → `load_all()` ulang, parity dengan `app.rs:987-999`.

**Selesai jika:** CRUD key/alias + import bisa dipakai; payload request identik dengan `app.rs`.

### Fase 2 — Providers (1,5 hari)
- [ ] `Providers.svelte`: 4 kategori preset, kartu + logo, toggle bulk.
- [ ] `ProviderDetail.svelte`: tabel connection, toggle/hapus, round-robin + sticky limit, grid model.
- [ ] `Dropdown.svelte` + `Modal.svelte` port dari `app.rs:316-412` dan `1853-1920` (Escape, scrim, ARIA).
- [ ] Mask key di UI (sekarang `masked_key` 261-267; tabel key sengaja menampilkan penuh — putuskan: **tetap tampil penuh** untuk parity, atau sembunyikan sebagai perbaikan terpisah).

**Selesai jika:** tambah provider, toggle, hapus, dan ubah strategi bekerja.

### Fase 3 — Combo (1 hari)
- [ ] `Combos.svelte`: form comma-separated model, kartu chip, reorder naik/turun.
- [ ] Pertahankan perilaku DELETE+POST reorder, tapi tampilkan status "menyimpan…" karena operasi destruktif.

**Selesai jika:** reorder + edit + hapus menghasilkan urutan sama dengan Leptos.

### Fase 4 — Usage (1,5 hari)
- [ ] `StatCard` ×4 dari `/api/usage`.
- [ ] `UsageGraph.svelte`: ekstrak `build_graph` jadi pure function `lib/graph.ts`; Svelte reactive derived + pointer drag/pan/zoom + reset + detail panel.
- [ ] Tabel request detail dengan key yang stabil (jangan pakai `e.to_string()` seperti `app.rs:1736`).

**Selesai jika:** interaksi graph setara; test unit `graph.ts` lulus.

### Fase 5 — Settings, Playground, auth (1 hari)
- [ ] `Settings.svelte`: gateway form + auth reset-password + logout + import.
- [ ] `Playground.svelte`: model dropdown, thread in-memory, chat non-streaming.
- [ ] `api.ts` + halaman login JWT cookie sesuai §5.

**Selesai jika:** login bertahan setelah reload (beda dari sekarang), chat & settings bekerja.

### Fase 6 — Routing & polish (selesai, 0,5 hari)
- [x] Sinkronkan tab aktif ke `location.hash` (`#/providers`, dll) — tanpa dependency router.
- [x] Deep link + back/forward.
- [x] Audit aksesibilitas ringan: label input, `aria-*` dropdown, dialog fokus + Escape. Focus trap penuh tidak ditambahkan.

### Fase 7 — Cutover (0,5 hari)
- [ ] Build `web/dist`, ubah `WEB_DIST` ke path baru.
- [ ] Update Dockerfile (tahap builder Node + Vite), run.ps1, docker-compose, README.
- [ ] Hapus `crates/web`, `Trunk.toml`, dependency leptos/gloo-net/base64 dari workspace.
- [ ] Regression smoke + rollback tag.

---

## 7. Build & deploy detail

`Dockerfile` builder:
```dockerfile
FROM node:22-alpine AS web
WORKDIR /web
COPY web/package.json web/package-lock.json* ./
RUN npm ci
COPY web/ ./
RUN npm run build            # -> /web/dist

FROM rust:1.83-slim AS builder
# ... existing rust steps, tanpa rustup target wasm & trunk ...
COPY --from=web /web/dist /app/web/dist
RUN cargo build --release
```
Runtime: `COPY --from=builder /app/web/dist /app/web/dist`, `ENV WEB_DIST=/app/web/dist`.
Hapus `cargo install trunk` dan `rustup target add wasm32-unknown-unknown`.

Lokal Windows: `run.ps1` → `npm ci` + `npm run build` bila `web/dist/index.html` belum ada, lalu `cargo run --release`.

---

## 8. Testing

- [ ] `npm run check` — `svelte-check` + `tsc --noEmit`.
- [ ] Vitest (tanpa framework berat):
  - `utils.segment()` vs Kasus `!'()*` dan unicode.
  - `api.ts`: error parsing, cookie credentials, status 401.
  - `stores.ts`: `load_all()` urutan & reload setelah mutasi.
  - `graph.ts`: agregasi node/edge dari fixture `/api/usage`.
  - `combo reorder`: urutan hasil DELETE+POST.
- [ ] Rust: `cargo test` tetap hijau (43 file di `tests/`).
- [ ] Smoke manual checklist: login → reload → 4 layar → CRUD → chat → logout.
- [ ] Verify bundle: `npm run build` + gzip total `< 100 KB`.

---

## 9. Risiko & mitigasi

| Risiko | Mitigasi |
|---|---|
| CSS scoped Svelte tidak kena selector elemen polos | Taruh semua CSS di `app.css` di-import global; bungkus `:global(...)` bila perlu. |
| Auth berubah perilaku | Uji `/api/auth/status` dengan `requireLogin` true/false; fallback logout jelas. |
| Katalog drift | Generated TS + diff check di CI; regenerasi dari script yang sama. |
| Combo reorder gagal di tengah loop | Tampilkan status + disable tombol saat operasi; dokumentasikan batasan (backend belum punya PUT reorder). |
| `PUT /api/settings` overwrite | Refresh settings setelah mutasi provider; jangan simpan salinan lama di store. |
| Rollback | Tahan commit penghapusan `crates/web` sampai smoke selesai; `WEB_DIST` bisa ditukar ke dist lama. |

---

## 10. Estimasi

~**7-9 hari kerja** untuk parity 6 layar + auth + build cutover. Fase 6 sudah ikut dikerjakan; placeholder screens sengaja kosong. Tidak ada pekerjaan backend baru yang wajib — seluruh endpoint sudah tersedia.

## 11. Di luar scope

- Mengisi 8 halaman `EmptyPage` (Quota Tracker, Token Saver, CLI Tools, Media, Proxy Pools, Skills, Console Log, Translator).
- SSE / live log / streaming chat — belum ada di backend UI sekarang.
- SSR, SvelteKit, PWA, i18n.
- Mengubah API gateway `/v1/*`.
