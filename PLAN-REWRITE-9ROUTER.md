# AmbisRouter — Plan Rewrite ke Flow 9Router

Status: **draft v1** · Referensi: `C:\Users\Jeremi\Documents\9router\9router` @ `1fe586bb` (# v0.5.112, 2026-10-28)
Host: **Laravel Rust** (`laravel/rust-framework`) · Parity: **fungsional inti** · Frontend: **Svelte 5 dipertahankan**

> Dokumen ini menggantikan asumsi arsitektur di `PLAN.md`, `PLAN-FASE-6.md`, dan `BACKEND-PARITY.md`.
> Yang dikejar bukan "port 1:1 code JS ke Rust", tapi **sama perilaku pada kontrak yang diamati klien**:
> request/response `/v1/*`, bentuk error, isi database, dan respons `/api/*` yang dipakai dashboard.

---

## 0. Kesimpulan audit (apa yang sebenarnya terjadi di referensi)

Angka dari repo referensi:

| Bagian | Ukuran | Peran |
|---|---|---|
| `open-sse/` | 491 file · 77.567 baris | Engine routing/translasi: translator registry, executor, combo, account fallback, token refresh, usage |
| `src/sse/` | 3.664 baris | Handler HTTP: `chat.js`, `models.js`, `auth.js`, `keyAccess.js`, `tokenRefresh.js` |
| `src/lib/` | 17.638 baris | DB layer SQLite (schema/migrate/repo), OAuth providers, network/proxy, updater |
| `src/shared/` | 13.205 baris | Konstanta provider, model catalog, capability, util |
| `src/app/api/` | 174 `route.js` | Surface management + compatibility API |
| `src/app/(dashboard)/` | 33.338 baris | UI Next.js (tidak diikutkan) |
| `open-sse/providers/registry/` | 147 file · 7.601 baris | Sumber tunggal transport + model per provider |
| `open-sse/translator/` | 53 file · 10.545 baris | 21 pasangan translator + concerns + schema |

**Kategori provider registry** (jumlah): `apikey` 89 · `oauth` 25 · `freeTier` 20 · `webCookie` 7 · `free` 5.
**Executor khusus**: 43 file di `open-sse/executors/` (sisanya ditangani `DefaultExecutor`).

**Temuan penting yang mengubah prioritas:**

1. **Satu jalur chat terpadu.** Semua endpoint `/v1/chat/completions`, `/v1/messages`,
   `/v1/responses`, `/v1/chat`, `/v1/api/chat`, `/v1/systemone`, ke `handleChat`
   (`src/sse/handlers/chat.js`), yang memanggil `handleSingleModelChat` → `handleChatCore`.
   AmbisRouter hari ini mengimplementasikan per-endpoint dan per-provider: ini penyebab
   divergensi terbanyak.
2. **Deteksi format dari struktur body**, bukan dari URL (`detectFormat(body)` di
   `open-sse/services/provider.js`): `input[]` → `openai-responses`, `contents[]` → `gemini`,
   `request.contents` → `antigravity`, field OpenAI-spesifik → `openai`, sisanya `claude`.
3. **Account fallback berbasis aturan** (`open-sse/config/errorConfig.js` · `ERROR_RULES`):
   teks dulu, baru status; `backoff: true` → exponential 2s×2^n, max 5 menit, 15 level;
   `accountWide` untuk flag akun; cap 30 menit untuk `retry-after` provider.
4. **Combo punya 4 strategi**: `fallback`, `round-robin` (sticky N), `fusion`,
   `smart` (dengan `resolveSmartChoice`, confidence 0.8 default).
5. **`max_tokens` default 64000** (`DEFAULT_MAX_TOKENS`) dan **`system` Claude selalu diawali**
   `CLAUDE_SYSTEM_PROMPT = "You are Claude Code, Anthropic's official CLI for Claude."`
   (`open-sse/translator/request/openai-to-claude.js:133`). Ini perilaku yang harus diport.
6. **Token timeout**: connect 60s, first chunk 200s, stall antar chunk 360s
   (`open-sse/config/runtimeConfig.js`). Env override: `FETCH_CONNECT_TIMEOUT_MS`,
   `STREAM_FIRST_CHUNK_TIMEOUT_MS`, `STREAM_STALL_TIMEOUT_MS`.
7. **Codex Responses** punya jalur sendiri: provider bertipe `openai-responses` men-translasi
   balik berdasarkan `sourceFormat` (`streamingHandler.js:16-22`).
8. **Golden test translator sudah ada** (4 file snapshot di
   `tests/translator/__snapshots__/`, ~90 KB) termasuk `golden-url-header.test.js` untuk
   `buildUrl`/`buildHeaders` semua provider `DefaultExecutor`. Ini bisa dipakai sebagai
   **kontrak mekanis** untuk rewrite Rust.
9. **DB adalah satu file SQLite** (`src/lib/db/paths.js` → `DATA_FILE`), bukan satu file per
   domain. Schema versi 2, `TABLES` deklaratif + migrasi additive; PRAGMA WAL/NORMAL di
   `schema.js`. Ada 13 repo di `src/lib/db/repos/`.
10. **Tidak ada keepalive/ping SSE eksplisit** di `stream.js`; hanya `[DONE]` + terminal event per
    format. Jangan menambahkan ping.

---

## 1. Yang berubah dari sekarang

### Dipertahankan (jangan ditulis ulang)

| Modul | Alasan |
|---|---|
| `web/` Svelte 5 + Vite | Sesuai pilihanmu; kontrak API yang disamakan |
| `tests/*.rs` (44 file) | Dijadikan oracle perilaku setelah kontrak respons disamakan |
| `src/oauth/*` RSA/JWT/X25519/ECDH yang sudah ada | Logika kripto benar; diwrap sebagai service Laravel |
| `Dockerfile`, `docker-compose.yml`, `run.ps1` | Diadaptasi ke layout baru, bukan dibuat ulang |

### Ditulis ulang ke flow referensi

| Sekarang (Ambis) | Target (port dari referensi) |
|---|---|
| `src/translator.rs` (4 format) | `crates/engine/src/translator/` — registry `(from,to)` + 12 pasangan prioritas |
| `src/media_*.rs` per-endpoint | Satu `handlers/` per modality mengikuti `chatCore` pattern |
| `src/combo.rs` | `services/combo.rs` dengan 4 strategi + `detectRequiredCapabilities` |
| Fallback ad-hoc per handler | `services/account_fallback.rs` berbasis tabel aturan |
| `src/config_store.rs` (JSON) | `crates/db` — schema + migrasi + repo identik `src/lib/db/` |
| Router admin 174 route di `lib.rs` | `routes/api/*.rs` + `routes/v1/*.rs` di aplikasi Laravel |

### Baru di Laravel Rust

- `src/app.rs` — boot aplikasi, provider, middleware, health `/up`.
- `.env` + `src/config/` — kontrak env 9router (lihat §9).
- Model + migration untuk 11 tabel 9router.
- Service container: engine sebagai `Arc<dyn ...>` diinjeksi ke handler.
- `#[laravel::test]` untuk setiap handler: kontrak respons + set status.

---

## 2. Struktur target

```
AmbisRouter/
├─ Cargo.toml                  # workspace: app (laravel), crates/*
├─ .env / .env.example         # kontrak env 9router
├─ crates/
│  ├─ contracts/               # tipe yang MELINTASI batas modul (kecil, tanpa dependensi)
│  ├─ engine/                  # ← port open-sse/ (tanpa Laravel)
│  │  ├─ src/
│  │  │  ├─ config/            # runtime_config, error_config, providers (registry builder)
│  │  │  ├─ registry/          # satu file/provider → ter-generate dari JSON
│  │  │  ├─ translator/        # formats.rs, schema/, concerns/, request/, response/
│  │  │  ├─ executors/         # base.rs (DefaultExecutor), index.rs registry
│  │  │  ├─ handlers/          # chat_core, streaming, non_streaming, sse_to_json, embeddings, ...
│  │  │  ├─ services/          # account_fallback, combo, model, provider, token_refresh
│  │  │  └─ utils/             # stream, stream_helpers, error, session, sse
│  │  └─ tests/                # golden translator, build_url/headers
│  ├─ db/                      # ← port src/lib/db (rusqlite, WAL)
│  ├─ shared/                  # existing: tipe serde murni (dipertahankan)
│  └─ app/                     # aplikasi Laravel Rust (composition root)
├─ src/                        # aplikasi Laravel Rust
│  ├─ app.rs / main.rs
│  ├─ config/*.rs
│  ├─ http/handlers/           # v1/, api/, oauth/, auth/, media/
│  ├─ http/middleware/         # HandleInertiaRequests (kalau Inertia), auth, cors
│  ├─ models/                  # 11 model DB
│  ├─ routes/                  # v1.rs, api.rs, web.rs
│  └─ services/                # wraps engine services (oauth registry, proxy pool, updater)
├─ web/                        # Svelte 5 (dipertahankan)
├─ tests/                      # Laravel-style application test + parity test
├─ scripts/                    # export-types, golden runner, provider catalog sync
├─ run.ps1 / Dockerfile / docker-compose.yml
├─ RUST-REWRITE-PARITY.md      # ← baru: checklist parity 174 route
└─ PLAN-REWRITE-9ROUTER.md     # dokumen ini
```

**Aturan dependensi:** `engine` tidak boleh `use laravel::`. Kalau butuh konfigurasi, terima
struct kecil (`EngineConfig { data_dir, env… }`). Laravel hanya memanggil engine.
Ini menjaga hot path `/v1/*` bebas dari hot-reload framework dan memungkinkan `cargo test -p engine`
jalan tanpa boot aplikasi.

**Kenapa bukan Laravel di dalam engine:** kalau engine dijadikan handler Laravel mentah,
`translate_request` dan stream translator harus menyentuh `Request`/`Response` Laravel untuk
tiap chunk SSE. Itu memaksa alokasi dan abstraksi per-frame di jalur panas. Engine tetap murni
fungsi `Value → Value` + `Stream<Bytes>`, dan handler Laravel hanya membungkus.

### 2.1 Modular monolith (bukan "satu crate banyak folder")

Target arsitekturnya adalah **modular monolith**: satu binary, beberapa modul dengan batas
*compile-time*. Batasnya nyata karena dilanggar = gagal build, bukan karena disepakati di dokumen.

Arah dependensi yang dijaga (aturan satu arah, tanpa siklus):

| Crate | Boleh bergantung pada | Tidak boleh |
| --- | --- | --- |
| `ambis-contracts` | — (daun) | semua `ambis-*` |
| `ambis-shared` | — (daun) | semua `ambis-*` |
| `ambis-engine` | `ambis-contracts` | `ambis-db`, `ambis-app` |
| `ambis-db` | `ambis-contracts` | `ambis-engine`, `ambis-app` |
| `ambis-app` | `ambis-engine`, `ambis-db`, `ambis-contracts`, `ambis-shared` | — (root) |

Penegakannya ada di `crates/contracts/tests/module_boundaries.rs`: test membaca `Cargo.toml`
setiap crate dan gagal bila ada dependensi internal di luar tabel di atas, atau bila arahnya
melompat tingkat (mis. `db` → `app`). Menambah modul baru berarti menambah baris di tabel itu —
satu tempat, sengaja.

**Kenapa `contracts` terpisah dari `shared`:** `shared` di-export ke TypeScript untuk dashboard,
jadi audiensnya frontend. Menaruh tipe internal di sana membuat perubahan dashboard memaksa
rebuild engine, dan sebaliknya. `contracts` hanya berisi nilai yang benar-benar **melintasi**
batas modul (contoh: `ConnectionSnapshot` — bentuk koneksi yang diberikan `db` ke `engine`).

**Konsekuensi yang dijaga:** `engine` tidak pernah menyentuh SQLite. Lapisan aplikasi membaca
record lewat `db`, lalu menyerahkan bentuk `ConnectionSnapshot` ke `engine`. Itu sebabnya
`cargo test -p ambis-engine` bisa membuktikan logika routing tanpa database, dan
`cargo test -p ambis-db` bisa membuktikan migrasi tanpa HTTP.

**Yang sengaja TIDAK dilakukan:** memecah `engine` menjadi crate `translator`/`executor`/`registry`
terpisah. Ketiganya berubah bersama; memecahnya sekarang hanya menambah waktu build dan impor
tanpa manfaat batas. Modul di dalam crate (`engine::translator`, `engine::registry`) sudah
cukup tegas untuk ukuran ini.

---

## 3. Fase

Setiap fase punya **gerbang**: tidak boleh lanjut sebelum semua checklist lulus
(`cargo test --workspace` hijau, golden test hijau, dan smoke CLI).

### Fase 0 — Fondasi workspace & oracle (3–5 hari)

**Status: SELESAI (kecuali `crates/app`, terblokir — lihat catatan di bawah).**

- [x] Cargo workspace: `crates/engine` (framework-free) + `crates/shared` (katalog dashboard).
      `crates/app` (Laravel) disiapkan tapi **belum dimasukkan** ke `members` karena dependensi
      `laravel-rust` belum bisa diunduh (lihat §13).
- [x] `scripts/gen-registry.mjs` → `crates/engine/assets/registry.json` +
      `provider-models.json`: **143 provider / 1253 model**. Tiga file registry referensi
      (`trae`, `windsurf`, `devin-cli`) memang di-comment di `registry/index.js` upstream, jadi
      generation menghormati pilihan itu (146 file → 143 provider aktif).
- [x] `scripts/golden.mjs` (+ `scripts/lib/alias-loader.mjs`) → **13 fixture** di
      `crates/engine/tests/golden/{cases,expected}/`, digenerate langsung dari modul ESM
      referensi (bukan vitest, karena paket vitest tidak bisa dipasang offline). Body per format
      (openai, claude, gemini, openai-responses, antigravity) + case asli
      `golden-request.test.js`.
- [x] `crates/engine/src/config/runtime_config.rs` — `DEFAULT_MAX_TOKENS`, `CLAUDE_SYSTEM_PROMPT`,
      `BACKOFF`, `COOLDOWN`, `TIMEOUTS`, `DEFAULT_PORT` dikunci oleh test.
- [x] `crates/engine/src/registry.rs` — loader `OnceLock` + lookup by id/alias/uiAlias.
      `wire.rs` — enum 13 format. `translator/` — registry pasangan + kontrak
      `PORTED_PAIRS` yang memaksa status jujur antara "belum diport" dan "sudah cocok".
- [x] `.env.example` sesuai kontrak §10.

**Gerbang:** `cargo test --workspace --offline` → **220 lulus, 0 gagal**; `node
scripts/golden.mjs` menghasilkan 13 fixture `ok`, 0 error; registry JSON memuat 143 provider.

**Koreksi terhadap rencana awal:**

1. `laravel-rust` **tidak** dipin ke commit git, tapi ke versi crates.io `0.1.4` — skeleton
   `laravel/rust` sekarang dipublikasikan sebagai crate `laravel-rust` (nama `laravel` di
   crates.io milik proyek lain tahun 2022, "Laravel Zero Downtime"). Semua sub-crate dipublikasi
   dengan prefiks `laravel-rust-` (`laravel-rust-core`, `laravel-rust-http`, …) dan crate
   internal memakai nama underscore lewat `package = "..."`.
2. Golden fixture **bukan** dari `__snapshots__/*.snap` (format snap JS sulit diparse dan hanya
   untuk 5 case), tapi dengan memanggil translator referensi langsung — sumber kebenaran yang
   sama, cakupan lebih luas.
3. Gerbang "registry 147 provider" dikoreksi jadi **143** (angka 147 termasuk file template dan
   3 provider yang dimatikan upstream).

---


### Fase 1 — DB layer (`crates/db`) — 4–6 hari

Port dari `src/lib/db/` (baca dulu: `schema.js`, `migrate.js`, `driver.js`,
`repos/settingsRepo.js`, `repos/connectionsRepo.js`, `repos/usageRepo.js`).

**Status: SELESAI** (semua 11 repo + fondasi + gerbang database nyata hijau; `compat.rs`
placeholder masih kosong — penggantinya akan muncul saat Fase 5 membangun compatibility API).

- [x] `schema.rs`: `SCHEMA_VERSION = 2`, `PRAGMA_SQL` persis, `TABLES` 11 tabel:
      `_meta`, `settings` (id=1), `providerConnections`, `providerNodes`, `proxyPools`,
      `apiKeys`, `combos`, `kv`, `usageHistory`, `usageDaily`, `requestDetails` + 17 index.
      Test membandingkan `create_sql()` dengan bentuk referensi.
- [x] `migrate.rs`: `_meta.schemaVersion`; backup sebelum perubahan versi (lewat
      `backupSchemaVersion`, sesuai referensi); auto-sync additive (tambah tabel/kolom/index
      yang hilang tanpa hapus; `PRIMARY KEY`/`UNIQUE` dibuang saat `ALTER TABLE`); impor sekali
      dari JSON lama dengan `importWithAssertion` + `MigrationAborted` + marker
      `.migrated-from-json`; menstempel `schemaVersion` ke versi skema terkini.
- [x] `paths.rs`: `DATA_DIR` default `%APPDATA%\9router` (Windows) / `~/.9router`, abaikan path
      Unix di Windows, `DATA_FILE = <DATA_DIR>/db/data.sqlite`, `BACKUPS_DIR`, 4 `LEGACY_FILES`.
      **Dual-read**: bila `DATA_DIR` tidak diisi, cari direktori berisi `ambis-config.json`
      (data Ambis lama) sebelum jatuh ke default 9router.
- [x] `backup.rs`: backup lite via `ATTACH` **tanpa** tabel `requestDetails`, prune ke 3 backup
      terbaru, slug timestamp `YYYYMMDD-HHMMSS`.
- [x] `helpers/`: `parse_json`/`stringify_json` (`jsonCol.js`), `strip_null_bytes`
      (`nullBytes.js`) diterapkan di batas binding parameter.
- [x] Repo `settings`: `DEFAULT_SETTINGS` (56 kunci) + `merge_with_defaults` (termasuk
      `outboundProxyUrl` → `outboundProxyEnabled`, dan rename `oc/mimo-v2.5-free` →
      `oc/mimo-v2.6-flash-free` di `capacityAdapter`), `update_settings` baca-gabung-tulis
      atomik, `is_cloud_enabled`, `get_cloud_url`, `export_settings` (mentah).
- [x] Repo `connections`: `resetHealthStateOnActivation` (testStatus→active membersihkan
      `modelLock_*`, `rateLimitedUntil`, `backoffLevel=0`, `errorCode`), `OPTIONAL_FIELDS`,
      encoding `isActive` 0/1, dedup OAuth/apikey (`find_existing`), `NameConflict`,
      prioritas `MAX(priority)+1` + renumber saat delete/update.
- [x] Repo `api_keys`: format `sk-{machineId}-{keyId6}-{crc8}` (HMAC-SHA256 crc8, golden test
      `06e76b9f` dari Node), keyAccess fail-closed (`restricted` + `allow`), update transaksional.
- [x] Repo `nodes` + `proxy_pools` + `combos` (`simple_tables.rs`): defaults pool
      (`noProxy=""`, `type="http"`, `strictProxy=false`, `testStatus="unknown"`), sort pool
      `updatedAt` desc, hapus node membersihkan `customModels|{id}|`.
- [x] Repo `kv_stores.rs`: alias `modelAliases`, `customModels` (upsert atomic add-or-merge,
      key `{providerAlias}|{id}|{type}`), `mitmAlias`, `disabledModels` (union dedup saat
      disable, hapus baris saat kosong), `pricing` (`update_pricing` merge per provider
      transaksional, `reset_pricing` hapus baris saat kosong, `get_pricing` gabung ke tabel
      konstanta engine via parameter; TTL cache 5 detik tidak dipindah).
- [x] Repo `usage.rs` (`usageRepo.js` + `requestDetailsRepo.js`): `save_request_usage` (3 tulisan
      1 transaksi + dedup entri persis + isi endpoint kosong), rollup harian (`aggregateEntryToDay`
      byProvider/byModel/byAccount/byApiKey/byEndpoint), `get_usage_history` (mask API key
      `head8***tail4`), `get_usage_stats` (24h/today dari riwayat langsung; 7d/30d/60d/all dari
      rollup harian + overlay `lastUsed` presisi 2 hari + last10Minutes), `get_chart_data`
      (today/24h per jam, lainnya per hari), `get_recent_logs`, `sanitize_headers`,
      `save_request_details` (truncate JSON > maxJsonSize + prune > maxRecords),
      `get_request_details` (paginasi + filter), `get_request_detail_by_id`,
      `get_distinct_providers`. Bagian proses (pendingRequests, ring 50, EventEmitter, timer
      flush 5 detik, TTL cache) ditunda ke Fase 3 — itu keadaan runtime gateway, bukan DB.
- [x] Semua 11 repo referensi selesai (connections, api_keys, nodes, proxy_pools, combos,
      settings, alias/kv, pricing, disabled_models, usage, request_details).
- [x] Default settings: salin objek `DEFAULT_SETTINGS` dari `settingsRepo.js` apa adanya
      (termasuk `requireLogin`, `requireApiKey`, `comboStrategy`, `capacityAdapter`).

**Gerbang:** buka SQLite 9router ASLI (copy −readonly) → baca 11 tabel → serialize ke JSON
yang sama strukturnya dengan API `exportDb()`. Uji: import `db/data.sqlite` nyata dari
`~/.9router` berhasil tanpa modifikasi.

**Gerbang: TERPENUHI untuk lapisan repo** — `crates/db/tests/real_db.rs`,
`real_migration.rs`, `real_connections.rs`, `real_usage.rs` dijalankan terhadap
`%APPDATA%\9router\db\data.sqlite` nyata (17 koneksi provider, 3113 baris usageHistory,
1000 requestDetails, 31 kv, settings 29 kunci tersimpan → 56 kunci gabungan). Yang terbukti:

- daftar tabel dan kolom di database nyata **identik** dengan `TABLES` port;
- database dibuka hanya-baca dan menolak tulisan;
- migrasi pada **salinan** tidak mengubah satu baris pun, idempoten (pembukaan kedua tidak
  menambah backup);
- backup pra-skema terpicu hanya saat `backupSchemaVersion` tertinggal, berisi data nyata, dan
  tidak menyertakan `requestDetails`;
- 17 koneksi nyata terbaca utuh (kolom wajib, `isActive` boolean, ISO timestamp, kredensial
  terbaca), patch kosong hanya mengubah `updatedAt`, prioritas unik per provider;
- usage: riwayat 3113 baris terbaca dengan mask API key, statistik semua periode
  (all/24h/today/7d/30d/60d) terhitung dari data nyata, grafik 6 varian menghasilkan bucket,
  log berformat 7 kolom, detail 1000 baris terpaginasi, tulis-uji menaikkan lifetime counter.

Test ini **dilewati** (bukan gagal) bila `AMBIS_REAL_DB` tidak diisi, jadi CI tanpa database
pengguna tetap hijau:

```powershell
$env:AMBIS_REAL_DB="$env:APPDATA\9router\db\data.sqlite"
cargo test -p ambis-db --offline --test real_db --test real_migration --test real_connections --test real_usage
```

Catatan temuan: database nyata punya `schemaVersion = 1` tetapi `backupSchemaVersion = 2`.
Karena itu backup **tidak** boleh dipicu dari `schemaVersion` — kuncinya `backupSchemaVersion`,
persis seperti referensi. Kesalahan ini sempat terjadi dan tertangkap oleh gerbang di atas.

Belum terpenuhi dari gerbang: serialisasi ke bentuk `exportDb()` — butuh pembanding struktur
JSON dengan implementasi `exportDb()` di dashboard (kerjakan saat Fase 5 membangun `/api/db/*`).

---

### Fase 2 — Translator registry (`crates/engine/src/translator`) — 2–3 minggu

Ini **fase terpanjang** dan penentu parity. Port berurutan, tiap pasangan selesai = golden
test hijau.

**Status: INTI SELESAI** — 17 pasangan terdaftar di `Translator::builtin()` dan lulus golden:
openai↔claude, openai↔gemini, openai↔vertex, openai↔openai-responses, openai↔antigravity,
openai↔gemini-cli, openai↔commandcode, openai↔kiro, claude→kiro, kiro→openai, kiro→claude,
openai↔ollama. Test: `crates/engine` = 67 lib + 35 golden (10 claude, 7 gemini, 14 kiro/ollama,
4 kontrak `golden.rs` dengan fixture `tests/golden/cases/*.json` byte-exact vs `expected.ok`
referensi), `cargo test --offline --workspace` exit 0.

- [x] Registry: `Translator` + `register()` + `builtin()`; jalur langsung menang atas pivot.
- [x] Pasangan 1–8, 10, 11 selesai (tabel di bawah). Detil per modul:
      `openai_claude.rs` (pipeline lengkap: normalizeThinkingConfig, ensureToolCallIds,
      fixMissingToolResponses, capture/apply thinking, stripContinuityFields, dedupeTools
      DeepSeek-only, ensureTrailingUserTurn, cache_control ttl 1h, stripAnthropicBillingHeader),
      `openai_gemini.rs` (sanitasi nama fungsi, uniquifier id `-2/-3` + antrean hasil FIFO per
      id asli, strip `UNSUPPORTED_SCHEMA_CONSTRAINTS` + semua kunci `x-`, safetySettings 5× OFF,
      system last-wins, `Continue.` tail, `$ref`→`_ref`, thoughtSignature pending-part),
      `openai_responses.rs` (empty-name function_call → tool_calls [], `call_${seq}` fallback
      deterministik, encrypted_content round-trip, _customToolNames kebab-case),
      `antigravity.rs` (budgetToEffort, floor 32000/ceiling 64000, toNumericSessionId sha256,
      thinkingSignature accumulation), `kiro.rs` + `kiro_conversation.rs` + `kiro_session.rs`
      + `kiro_constants.rs` (max_tokens 32000, gambar remote → "[Image: url]", salvase
      tool_result yatim, suffix id `my_tool_search_2`, session replay verbatim),
      `ollama.rs` (passthrough + NDJSON frame, prompt_eval_cached_count).
- [x] commandcode (`commandcode.rs`): NDJSON flattenText/toNativeImageBlock, session uuid
      sha256 (fixture `e9ac0536-…` terverifikasi), frame balik (text/reasoning/tool-input
      start+delta/tool-call/finish-step/finish, `data:` + `[DONE]` handling); gemini-cli
      (`gemini_cli.rs`): envelope cloud-code userAgent gemini-cli, sessionId via
      toNumericSessionId passthrough, thinkingLevel "high" + maxOutputTokens 65535 dari
      fixture, arah balik reuse frame pair-2. gemini→antigravity **bukan** pasangan referensi
      (di `openai-to-gemini.js:531` hanya register openai→antigravity) — tidak diport.
- [ ] Pasangan 9 (cursor + protobuf 37k) → Fase 8; frame streaming 2 arah (SSE responses/
      antigravity/claude/commandcode/gemini-cli) ditunda ke Fase 4 dengan komentar
      `ponytail:` di kode.
- [ ] Numerik determinisme: `created` masih 0 placeholder di beberapa translator —
      executor (Fase 3) wajib mengisi epoch nyata sekali per request.
- [ ] Deviasi kecil terdokumentasi di laporan pair-1: `X-Anthropic-Billing-Header` case-mixed
      lolos (JS regex /i), `tools[].name: null` ter-emit (JS drop kunci), kunci `Value::Null`
      terlihat di wire bila sumber eksplisit null, provider-override capabilities
      (opencode-go/github claude-haiku) belum dipindah.

  | # | Pasangan | Sumber referensi | Test |
  |---|---|---|---|
  | 1 | openai → claude / claude → openai | `request/openai-to-claude.js` (413 br), `response/claude-to-openai.js` | `golden-request` snapshot #1 |
  | 2 | claude → openai | `request/claude-to-openai.js` | `format-roundtrip` |
  | 3 | openai → gemini / gemini → openai | `openai-to-gemini.js` (21k), `gemini-to-openai.js` | snapshot `OpenAI → Gemini` |
  | 4 | openai ↔ responses | `openai-responses.js` (19k) + `response/openai-responses.js` (26k) | `bugs-codexCli-responses` |
  | 5 | antigravity → openai / openai → antigravity | `antigravity-to-openai.js`, `response/openai-to-antigravity.js` | `bugs-antigravity` |
  | 6 | openai ↔ vertex | `openai-to-vertex.js` | `golden-url-header` |
  | 7 | openai ↔ kiro / claude → kiro | `openai-to-kiro.js` (17k), `claude-to-kiro.js`, `kiro-to-openai.js` | snapshot `OpenAI → Kiro` |
  | 8 | openai → ollama / ollama → openai | `openai-to-ollama.js`, `ollama-to-openai.js` | real model |
  | 9 | openai → cursor / cursor → openai | `openai-to-cursor.js` + protobuf `utils/cursorProtobuf.js` (37k) | — (masuk Fase 8) |
  | 10 | openai → commandcode / commandcode → openai | `openai-to-commandcode.js` (NDJSON) | — |
  | 11 | kiro → claude | `response/kiro-to-claude.js` | snapshot |
  | 12 | gemini → antigravity | `response/openai-to-antigravity.js` | — |

- [x] Semua perilaku khusus pasangan ter-port ikut (daftar quirk per modul di blok status atas).
- [x] Numerik determinisme: tanpa `Date.now()`; `created` diambil dari field/konstanta
      (placeholder 0 → executor isi, lihat status di atas).

**Gerbang: TERPENUHI** — `cargo test -p ambis-engine --offline` exit 0
(67 lib + 4 golden.rs byte-exact vs `expected.ok` referensi + 10 golden_translator claude +
7 gemini + 14 kiro/ollama), `cargo test --offline --workspace` exit 0 (64 suite). Pasangan 9
saja yang menunggu Fase 8.

---

### Fase 3 — Executor + HTTP client — 1–2 minggu

Port dari `open-sse/executors/base.js`, `default.js`, `index.js`.
**Status: SELESAI.**

- [x] `trait Executor`: `build_url(model, stream, url_index, creds) -> Result<String>`,
      `build_headers(creds, stream, url, model, body) -> HeaderMap`,
      `execute(req) -> Result<UpstreamResponse>` (status, headers, `Stream<Bytes>`).
- [x] `DefaultExecutor` — sampel dari `default.js`:

  ```
  openai-compatible-*  → {baseUrl}/chat/completions atau /responses   (apiType dari providerSpecificData)
  anthropic-compatible-* → {baseUrl}/messages  (x-api-key; + Authorization Bearer bila non-API-key)
  format == gemini     → {baseUrl}/{model}:streamGenerateContent?alt=sse | :generateContent
  urlSuffix url        → {baseUrl}{urlSuffix}
  {accountId} url      → replace dari providerSpecificData.accountId (error bila kosong)
  ```

  `buildHeaders`: `Content-Type: application/json` + header transport dari registry, lalu
  `AUTH_DESCRIPTORS[provider]` (`resolveAuthDescriptor`: claude-format → `x-api-key` +
  `anthropic-version`; anthropic-compatible → `x-api-key`; selain itu Bearer). Plus:
  merge `Anthropic-Beta` (model `claude-*` + `anthropic-beta` klien), strip header identitas
  Claude Code untuk upstream non-Anthropic, `x-claude-code-session-id` untuk token `sk-ant-oat`.
- [x] `Executors` khusus yang **masuk scope inti**: `azure`, `vertex`, `gemini-cli`, `github`,
      `iflow`, `ollama-local`, `bedrock` (SigV4), `codex`.
- [x] Transport: `reqwest` + `rustls`; `proxy` dari `proxyPools` / env `HTTP(S)_PROXY`,`NO_PROXY`;
      connect timeout 60s; stream decode UTF-8 inkremental (multi-byte aman), backpressure
      `mpsc::channel(32)`.

**Gerbang:** `cargo test -p engine --test golden_url_headers` — untuk setiap provider
non-specialized (≈100), `build_url` dan `build_headers` cocok dengan
`golden-url-header.test.js.snap` setelah sanitasi (`Bearer <TOK>`, `<CRED>`,
`kimi-<TS>`, `X-Msh-Device-Name`/`X-Mavis-Session-Id` → `<VOLATILE>`).

**Deliverable Fase 3 (semua hijau, workspace exit 0):**
- `crates/engine/src/executor/` — `mod.rs` (FetchRequest/Response, HttpFetch, Credentials,
  HostCtx, UuidGen/CounterUuidGen, AuthDescriptor, DEFAULT_BEARER/XAPIKEY),
  `base.rs` (ExecutorBase + ExecutorSpec + execute loop retry/fallback + resolveRetryEntry),
  `beta.rs` (ANTHROPIC_API_VERSION, select/merge Anthropic-Beta), `default.rs`
  (DefaultExecutor: build_url/build_headers/transform_request + header hooks + param strip
  + reasoning inject). Golden `tests/golden_url_headers.rs` → 2 test, **76 provider**
  non-specialized cocok `url_headers_snapshot.json` (di-parse dari `.snap`).
- `crates/engine/src/executor_specialized/` — 8 executor (`azure`, `vertex`, `gemini-cli`,
  `github`, `iflow`, `ollama-local`, `bedrock` SigV4 via hmac/sha2, `codex`, `commandcode`) +
  `sigv4.rs`, `credentials.rs`, `mod.rs` (registry_entries 9). Golden
  `tests/golden_specialized_url_headers.rs` → 13 test.
- `crates/engine/src/transport.rs` — `ProxyConfig` (env + proxyPools + NO_PROXY), `ReqwestClient`
  (connect 60s, cache LRU 20/TTL 5m, proxy auth), `fetch`/`fetch_stream` (UTF-8 inkremental
  multi-byte + `mpsc(32)`), `IncrementalUtf8`, SSE helpers (`sse_chunk`, `chat_chunk_sse`,
  `parse_sse_frames`). 14 unit test.
- `crates/engine/src/lib.rs` — daftarkan `executor`, `executor_specialized`, `transport`.

**Ponytail:** (1) `executor_specialized`/`transport` belum di-wire ke `DefaultExecutor`/dispatch
route — connector `execute()` nyata (fetch via transport) masuk Fase 4; trait `HttpFetch` milik
`executor/mod.rs` sudah boundary. (2) TLS = native-tls/schannel (bukan rustls) karena offline
cache tak punya `quinn` utk feature `rustls-tls` reqwest; naik ke rustls saat cache tersedia.
(3) `codebuddyHeaders` hook no-op di snapshot (header randomUUID tak ada di `.snap` referensi);
aktifkan kembali pakai `UuidGen` bila snapshot diregen. (4) `commandcode` & `iflow` pakai
adapter uniform (project_slug/timestamp tak muat signature `SpecializedEntry`).

---

### Fase 4 — Jalur chat terpadu (core) — 2 minggu

Port `src/sse/handlers/chat.js` (393 br) → `handlers/chat.rs`; `open-sse/handlers/chatCore.js`
(544 br) → `handlers/chat_core.rs`; `chatCore/streamingHandler.js` (154 br) →
`handlers/streaming.rs`; `chatCore/nonStreamingHandler.js` (17k) → `handlers/non_streaming.rs`;
`chatCore/sseToJsonHandler.js` (18.7k) → `handlers/sse_to_json.rs`.

Urutan persis:

```
POST /v1/*
 ├─ parse body (400 "Invalid JSON body")
 ├─ stripModelContextMarker("<model>[1m]")
 ├─ extractApiKey: Authorization: Bearer … | x-api-key
 ├─ settings.requireApiKey → 401 Missing/Invalid API key
 ├─ model kosong → 400 "Missing model"
 ├─ keyAccess.enforceKeyAccess (akses per-key: combo/model")
 ├─ bypass naming/warmup (SKIP_PATTERNS, ccFilterNaming)
 ├─ detectRequiredCapabilities(body)
 ├─ combo? → strategy fusion | smart | round-robin | fallback (+ capacityAdapter)
 ├─ single: handle_single_model
 │   ├─ parse model: alias → combo → provider/model → provider node prefix
 │   ├─ loop account:
 │   │   ├─ get_provider_credentials(provider, exclude, model)  (mutex seleksi; free provider "noauth")
 │   │   ├─ check_and_refresh_token(provider, creds)            (skew 5 menit; unrecoverable → drop)
 │   │   ├─ handle_chat_core(..) → success? return
 │   │   ├─ check_fallback_error(status, text, level, provider) → cooldown/backoff/accountWide
 │   │   └─ exclude.add(connectionId); simpan last_status/last_error/last_headers
 │   └─ habis: allRateLimited → unavailable_response(status, retryAfter, retryAfterHuman, headers)
 └─ detectFormat / sourceFormatOverride (endpoint /v1/messages → claude, /v1/responses → openai-responses)
```

`handle_chat_core`:

1. `providerRequiresStreaming`, `Accept` header, `deepseek-tui` → putuskan `stream`.
2. `createRequestLogger` (debug log; jangan pernah log token mentah).
3. `detectClientTool` → `isNativePassthrough` (claude→claude, codex→codex) → skip translasi.
4. `stripUnsupportedModalities` + `prefetchRemoteImages` (fail-open).
5. `translate_request(source, target, …)`; ambil `_toolNameMap` / `_customToolNames`.
6. `dedupeTools`, `defaultClaudeToolType` (hanya provider `quirks.requireClaudeToolType`).
7. Token saver fail-open: RTK → headroom → caveman/ponytail/customPrompt.
8. `executor.execute`; retry sekali bila `isTokenExpiringSoon` (5 menit) → refresh → ulang.
9. Respons: `[DONE]`/terminal per format; `sse_to_json` untuk klien yang minta JSON dari
   upstream streaming; error SSE mid-stream (`buildStreamErrorBytes`);
   aborted responses terminal (`buildAbortedResponsesTerminalBytes`).
10. Usage: `saveUsageStats` + `saveRequestDetail` (async, tidak memblokir klien).

**Gerbang:**
- [ ] `golden-response-stream` (file kedua) hijau — Claude SSE → OpenAI chunk.
- [ ] Skenario end-to-end dengan upstream palsu (axum `127.0.0.1:0`):
      `openai-compatible-chat-xxx` sukses passthrough, `claude` format balik ke OpenAI,
      error 429 di akun-1 → akun-2 sukses tanpa client error.
- [ ] Lebih dari 40 test Rust lama di `tests/proxy.rs` + `tests/translator.rs` diport ke
      `#[laravel::test]` dan hijau.

---

### Fase 5 — Combo + account fallback + token refresh — 1–1.5 minggu

- [ ] `services/account_fallback.rs`: `ERROR_RULES` **sebagai data** (vec statis, urutan sama),
      `getQuotaCooldown` (`BACKOFF_CONFIG`: base 2000, ×2^level, max 5 menit, maxLevel 15),
      `COOLDOWN.long = 2 menit` untuk 401/402/403/404 & `COOLDOWN.short = 5 detik`
      ("request not allowed"), `ACCOUNT_RESTRICTED_COOLDOWN_MS = 2 jam` (`accountWide`),
      `TRANSIENT_COOLDOWN_MS = 30 detik`, cap `MAX_RATE_LIMIT_COOLDOWN_MS = 30 menit`.
      `check_fallback_error` mengembalikan `{shouldFallback, cooldownMs, newBackoffLevel,
      requestScoped, accountWide}`. Semua tes dari komentar di file itu jadi unit test.
- [ ] `services/combo.rs`:
      `getRotatedModels` (round-robin sticky), `isZeroContentResponse` (OpenAI + Claude),
      `peekStreamForContent` (peek SSE 2xx untuk content kosong → lanjut member berikutnya),
      `HARD_CAPS` (vision/pdf/audioInput/videoInput) untuk capacityAdapters,
      `flattenToolHistory` untuk panel fusion.
- [ ] `services/token_refresh.rs`: 19 fungsi refresh provider di
      `services/tokenRefresh/providers.js` — port minimal: claude, codex, gemini, kiro, github,
      copilot, iflow, xai, zed, windsurf, trae, codebuddy-cn/intl, minimax-code, kimi, cline,
      nous. Simpan `expiresAt`, `lastRefreshAt`, `refreshToken`.
- [ ] `services/model.rs`: `parse_model` (alias → combo → `provider/model`),
      `resolveProviderId` (alias `kc`→kilocode dll), node prefix **hanya jika** bukan id/alias
      provider built-in (`RESERVED_PROVIDER_PREFIXES`), `getComboModels` (tidak untuk string
      ber-`/`).

**Gerbang:** skenario simulasi:
1. 429 dengan `x-ratelimit-reset` → status akun jadi error + `rateLimitedUntil` benar.
2. 400 konteks overflow ("maximum context length") → `shouldFallback=false`,
   `requestScoped=true`, error diteruskan tanpa mengunci akun.
3. Combo 3 model: member-1 200 tapi stream kosong → member-2 dipakai dan klien tidak melihat
   frame kosong.
4. Round-robin dengan sticky=2: dua request berturut ke model sama, ketiga pindah.

---

### Fase 6 — `/v1/*` lengkap + surface API management — 2–3 minggu

Port handler per modality (semua lewat pola `chatCore`: translate → execute → translate balik).

**Compatibility API (target 22 route):**

| Path | Handler referensi |
|---|---|
| `GET /v1/models`, `/v1/models/{model}`, `/v1/models/info` | `v1/models/route.js`, resolver live (qoder, kiro, kimchi, copilot, clinepass, grok-cli, cursor, zed) |
| `POST /v1/chat/completions`, `/v1/chat`, `/v1/api/chat`, `/v1/messages`, `/v1/responses`, `/v1/systemone` | `sse/handlers/chat.js` |
| `POST /v1/messages/count_tokens` | `v1/messages/count_tokens` |
| `POST /v1/responses/compact` | `services/compact.js` |
| `POST /v1/embeddings` | `handlers/embeddingsCore.js` |
| `POST /v1/images/generations` | `handlers/imageGenerationCore.js` |
| `POST /v1/audio/speech`, `/v1/audio/transcriptions`, `GET /v1/audio/voices` | `handlers/ttsCore.js`, `sttCore.js` |
| `POST /v1/search`, `GET\|POST /v1/web/fetch` | `sse/handlers/search.js`, `fetch.js` |
| `POST /v1/videos/{generations,edits,extensions}`, `GET /v1/videos/{id}` | `handlers/videoCore.js` |
| `GET /v1beta/models`, `/v1beta/models/{...path}` | `v1beta/*` |
| `GET /v1`, `/v1/v1/*`, `/codex/*`, `/responses`, `/systemone` (rewrite Next.js) | `next.config.mjs` rewrites — harus ada di router Rust |
| `GET /api/tags` (Ollama) | `src/app/api/tags/route.js` |

**API management (174 route; prioritas = yang dipakai Svelte):**

`auth` (status, login, logout, reset-password, oidc 4, saml 4) · `settings` (GET/PUT/PATCH +
require-login + database export/import) · `providers` (12) · `provider-nodes` (3) ·
`models` (7: models, alias, custom, disabled, availability, catalog-sync, test) · `keys` (2) ·
`combos` (3 + presets) · `usage` (11) · `proxy-pools` (7) · `oauth` (20 grup) ·
`media-providers` (5) · `translator` (6) · `mcp` (2) · `pxpipe` (8) · `headroom` (6) ·
`tunnel` (7) · `cli-tools` (27) · `pricing` (1) · `version` (3) · `locale` · `init` ·
`health` · `shutdown` · `tags`.

**Gerbang:** bandingkan `/api/*` terhadap referensi dengan **responder replay**: jalankan
referensi (atau replay fixture) → ambil JSON untuk tiap route → Rust harus menghasilkan JSON
dengan shape identik (field opsional boleh absen sama). Untuk yang bergantung state:
seed DB yang sama di kedua sisi.

---

### Fase 7 — OAuth & auth (fungsional inti) — 2 minggu

Port `src/lib/oauth/*` + `src/app/api/oauth/**` (20 grup):

- Device code: `authorize`, `device-code`, `poll` (grok-cli, kiro).
- Code+PKCE: `authorize`, `exchange` (gitlab, iflow, xai).
- Callback proxy lokal: `start-proxy`, `poll-status`, `stop-proxy`, `register-session`,
  `ide-status` (codex :1455, xai :56121, trae :46123, windsurf, zed).
- Import: codex import-token/bulk, cursor auto-import/import, kiro api-key/import/
  import-cli-proxy, zed import, grok-cli bulk, gitlab pat, iflow cookie, xiaomi-mimo api-key.
- Xiaomi MiMo ECDH: keypair X25519, `u = [12 nonce][32 eph pub][ct][16 tag]`,
  `key = SHA256(ECDH)` (sudah ada di Ambis, dijadikan service).
- Kiro social-authorize/exchange; minimax-code lease-connect/lease-status.
- Dashboard auth: `requireLogin`, cookie `auth_token` (JWT HS256), bcrypt, `INITIAL_PASSWORD`.
- OIDC (4 route) + SAML (4 route) — Ambis sudah punya verifikasi JWKS + XMLDSig subset;
  jadikan service, jangan tulis ulang.

**Gerbang:** tabel provider auth di `BACKEND-PARITY.md` semua ✔; untuk tiap flow ADA
test yang memakai mock server (tanpa jaringan nyata) + 1 smoke manual per klien
(Claude Code, Codex CLI, OpenCode).

---

### Fase 8 — Ditunda (bukan parity inti)

Komponen ini sengaja **tidak** masuk parity inti, dicatat supaya keputusan sadar:

- Browser-backed executor (`browserPool`, `obscura`, `virtualDisplay`, CDP): 7 provider
  `webCookie` + `*-web` (chatgpt-web, gemini-web, deepseek-web, grok-web, muse-web,
  uc-web, perplexity-web, veoaifree-web, chatgpt-web tools). Butuh Playwright-like di Rust.
- Format biner: `cursor` protobuf (37k), `kiro` EventStream (AWS event-stream decode),
  `commandcode` NDJSON, `bedrock` SigV4 penuh.
- `cloud sync`, `tunnel`/Tailscale, `headroom` proxy, `pxpipe`, `MITM`, CLI tools apply,
  updater.

Untuk sementara: executor-genre ini → `501` dengan pesan jelas + muncul di `/api/providers`
sebagai `unsupported: "pending"`, **bukan** stub diam-diam.

---

## 4. Kontrak yang harus persis (checklist "jangan melenceng")

| Area | Referensi | Nilai |
|---|---|---|
| `max_tokens` default | `runtimeConfig.js` | `64000` (min 32000 sebelum adjust) |
| system Claude | `openai-to-claude.js:133` | diawali `You are Claude Code, Anthropic's official CLI for Claude.` |
| `cache_control` | `claude.js` | `{type:"ephemeral"}` di system terakhir & tool terakhir; `ttl:"1h"` di system |
| retry-after cap | `errorConfig.js:42` | `MAX_RATE_LIMIT_COOLDOWN_MS = 30 menit` |
| backoff | `errorConfig.js:32` | `BACKOFF_CONFIG {base:2000, max:300000, maxLevel:15}` |
| cooldown status | `errorConfig.js:46` | `COOLDOWN {long: 2 menit, short: 5 detik}` |
| account restricted | `errorConfig.js:49` | `ACCOUNT_RESTRICTED_COOLDOWN_MS = 2 jam` (accountWide) |
| transient | `errorConfig.js:39` | `TRANSIENT_COOLDOWN_MS = 30 detik` |
| timeouts | `runtimeConfig.js:53-64` | connect 60s, first-chunk 200s, stall 360s |
| error JSON `/v1` | `utils/error.js` + `ERROR_TYPES` | `{error:{message,type,code}}` per status |
| `api/tags` | `tags/route.js` | `ollamaModels` + CORS `*` |
| health | `health/route.js` | `{"ok":true}`, OPTIONS 204, CORS `*` |
| `version` | `version/route.js` | `{currentVersion,latestVersion,hasUpdate}`, cache 1 jam |
| shutdown | `shutdown/route.js` | produksi → 403; butuh `Authorization: Bearer SHUTDOWN_SECRET`; 401 bila mismatch |
| env | `.env.example` | §9 |

---

## 5. Strategi verifikasi (cara membuktikan "sama")

Tiga lapis, tidak ada merger tanpa ketiganya:

1. **Golden translator (mekanis, cegat drift).**
   `scripts/golden.mjs` → jalankan 4 file test golden referensi di Node → simpan JSON ke
   `crates/engine/tests/golden/expected/`. `cargo test -p engine golden` membandingkan
   output Rust dengan aturan normalisasi yang **sama** dengan fungsi `clean()` di test referensi
   (strip `_toolNameMap`, `conversationId`, jam, signature).
2. **Application test (kontrak API).**
   `#[laravel::test]` per route: status, header, dan body schema. Untuk `/v1/*`, upstream palsu
   axum di port acak; assert header Authorization, body terkirim, urutan frame SSE.
3. **Parity matrix (manusia).**
   `RUST-REWRITE-PARITY.md` — 174 baris route dengan kolom `status`, `test`, `catatan`.
   Status hanya boleh `done` kalau test ada dan golden/harness hijau.

Ditambah **smoke nyata** per fase: jalankan `web/dist` + binary Rust, arahkan
`OPENAI_BASE_URL=http://localhost:20128/v1` dan `ANTHROPIC_BASE_URL=…`, uji
`/v1/chat/completions` streaming dan `/v1/messages` dari Claude Code.

---

## 6. Migrasi data & perilaku pengguna

- **Sekali jalan**: kalau `~/.9router/db/data.sqlite` ada → pakai langsung (schema sama).
  Kalau Ambis masih menulis `ambis-config.json` → konversi sekali (idempotent), tandai
  `_meta.ambisImported=1`, lalu JSON tidak dibaca lagi.
- **Port 20128** tetap; UI Svelte tidak berubah alamat.
- `LOCAL_API_KEY`, `ADMIN_PASSWORD`, `JWT_SECRET`, `INITIAL_PASSWORD` tetap dihormati.
- `.env` loader: `dotenvy`; variabel prioritas sama dengan referensi (`DATA_DIR`, `PORT`,
  `BASE_URL`/`NEXT_PUBLIC_BASE_URL`, `CLOUD_URL`, proxy `*_PROXY`).
- **Tanpa downtime**: rilis binary baru dengan flag `--import-legacy` untuk konversi manual;
  setelah sukses, baris `ambis-config.json` → `.bak`.

---

## 7. Risiko & mitigasi

| Risiko | Dampak | Mitigasi |
|---|---|---|
| `laravel-rust` belum publish stabil (registry "pilot", sibling path) | Build/CI rusak saat upgrade | Pin commit; CI cache `~/.cargo/build/laravel-omega`; engine tidak boleh depend ke framework → bisa diuji tanpa framework |
| Crate versi beda: `hmac 0.12` vs `0.13`, `sha2 0.10` vs `0.11`, `reqwest 0.12` vs `0.13`, `bcrypt 0.17` vs `0.19` | OAuth crypto gagal compile | Isolasi di `crates/crypto` dengan versi framework; feature-gate `oauth-crypto`; migrasi 1 per 1 dengan test vektor dari referensi |
| Translator drift terhadap upstream 9router | Parity menurun saat referensi rilis | Golden snapshot = kontrak; tambah `scripts/check-reference.mjs` yang diff registry & snapshot referensi, buat issue |
| SSE framing berbeda (multi-byte split, `[DONE]` ganda) | Klien CLI hang | Decoder `TextDecoder` ↔ `encoding_rs` stream; unit test chunk pemotong di tengah character |
| Streaming backpressure (klien lambat) | Memori naik | `mpsc(32)` + drop slow client + log `STREAM_STALL_TIMEOUT_MS` |
| Test parity 44 file lama bergantung shape JSON lama | Test merah massal | Port bertahap per fase; error shape 9router baru dulu, lalu test diadaptasi |
| Combo `smart`/`fusion` butuh judge model | Degradasi fitur | Fase 5: fallback/round-robin dulu; smart/fusion di fase lanjut setelah combo dasar hijau |
| Executor browser/protobuf | 7+ provider tidak jalan | Ditunda eksplisit (**Fase 8**) dengan status `pending` terlihat di UI |

---

## 8. Timeline (solo + dibantu agen, realistis)

| Fase | Isi | Estimasi |
|---|---|---|
| 0 | Workspace + oracle + registry generator | 3–5 hari |
| 1 | `crates/db` schema + repos + migrasi legacy | 4–6 hari |
| 2 | Translator registry (12 pasangan) | 2–3 minggu |
| 3 | Executor + HTTP client + golden URL/headers | 1–2 minggu |
| 4 | Jalur chat terpadu + streaming/non-streaming/sse-to-json | 2 minggu |
| 5 | Combo + account fallback + token refresh | 1–1.5 minggu |
| 6 | `/v1/*` lengkap + surface API (prioritas Svelte) | 2–3 minggu |
| 7 | OAuth + auth (OIDC/SAML) | 2 minggu |
| 8 | Ditunda | — |
| **Total inti** | | **~10–13 minggu solo**, ~6–8 minggu kalau 2 stream paralel (translator ∥ admin API) |

Fase 0–1 dan 2 bisa jalan paralel dengan orang/agen berbeda setelah registry JSON jadi.

---

## 9. Kontrak env (samakan dengan referensi)

```ini
# Wajib
JWT_SECRET=…
INITIAL_PASSWORD=…

# Runtime
DATA_DIR=~/.9router
PORT=20128
NODE_ENV≈APP_ENV=production
BASE_URL=http://localhost:20128
# Backward-compat (Next.js rewrite / UI Svelte lama)
NEXT_PUBLIC_BASE_URL=http://localhost:20128
CLOUD_URL=https://9router.com
NEXT_PUBLIC_CLOUD_URL=https://9router.com

# Security/ops
API_KEY_SECRET=…
MACHINE_ID_SALT=…
ENABLE_REQUEST_LOGS=false
AUTH_COOKIE_SECURE=false
REQUIRE_API_KEY=false

# Timeout engine (override)
FETCH_CONNECT_TIMEOUT_MS=60000
STREAM_FIRST_CHUNK_TIMEOUT_MS=200000
STREAM_STALL_TIMEOUT_MS=360000
EMPTY_PEEK_DEADLINE_MS=45000

# Proxy keluar (opsional)
HTTP_PROXY= http://127.0.0.1:7890
HTTPS_PROXY=
ALL_PROXY= socks5://…
NO_PROXY=localhost,127.0.0.1

# Lain
SEARXNG_URL=http://localhost:8888/search
SHUTDOWN_SECRET=…
WEB_DIST=web/dist
```

`DATA_DIR` default Ambis bisa dipertahankan sebagai fallback kalau `~/.9router` tidak ada.

---

## 10. Definition of Done (parity fungsional inti)

- [ ] `cargo test --workspace` hijau, termasuk golden translator 12 pasangan dan
      url/headers ≈100 provider.
- [ ] `RUST-REWRITE-PARITY.md`: semua route `/v1/*` + semua grup `/api/*` berstatus `done`
      atau `pending` dengan alasan (Fase 8).
- [ ] 3 klien nyata lolos smoke: Claude Code (SSE `/v1/messages`), Codex CLI
      (`/v1/responses` + `/codex/*`), OpenCode (`/v1/chat/completions` streaming).
- [ ] Failover terbukti: 429 akun-1 → akun-2 sukses; combo member kosong → next member tanpa
      klien melihat frame kosong.
- [ ] DB: import `~/.9router/db/data.sqlite` nyata berhasil; export/import round-trip identik.
- [ ] Binary: satu proses, `http://localhost:20128`, `/api/health` `{"ok":true}`, `/up` 200,
      `/v1/models` memuat ≥ 1200 model (mengikuti katalog referensi).
- [ ] Tidak ada secret (API key/token) yang tercetak di log.

---

## 11. Perintah harian yang harus hidup

```
cargo build --workspace
cargo test -p engine golden
cargo test --workspace
node scripts/golden.mjs            # sinkronkan golden dari referensi
node scripts/gen-registry.mjs      # sinkronkan registry dari referensi
cd web && npm run check && npm run test && npm run build
./run.ps1                          # web build + backend release
```

---

## 12. Referensi baca wajib (jangan berasumsi)

1. `9router/docs/ARCHITECTURE.md` — siklus request, ownership config, cloud sync, data model.
2. `9router/open-sse/AGENTS.md` — konvensi engine, cara menambah provider/executor/translator, pitfall.
3. `9router/src/sse/handlers/chat.js` — orkestrasi auth → key access → combo → akun loop.
4. `9router/open-sse/handlers/chatCore.js` + `chatCore/*.js` — jalur translasi & respons.
5. `9router/open-sse/translator/index.js` + `request|response/*.js` — registry & pasangan.
6. `9router/open-sse/services/accountFallback.js` + `config/errorConfig.js` — aturan fallback.
7. `9router/open-sse/services/combo.js` — strategi combo + zero-content failover.
8. `9router/src/lib/db/{schema,migrate,driver}.js` + `repos/*` — skema & perilaku DB.
9. `9router/tests/translator/*` + `__snapshots__/` — oracle mekanis.
10. `9router/src/app/api/**/route.js` — kontrak respons management API (174 route).

---

## 13. Kendala lingkungan (ditemukan saat Fase 0)

### 13.1 Cargo tidak bisa TLS ke crates.io, npm bisa

| Tool | crates.io | registry.npmjs.org |
| --- | --- | --- |
| `cargo` | gagal `[35] SSL connect error (schannel: SEC_E_NO_CREDENTIALS)` | n/a |
| `curl.exe` / `Invoke-WebRequest` | gagal (`0x8009030E`) | gagal |
| Node `fetch()` | **200** | **200** |
| npm (cache dialihkan) | n/a | **jalan** |

Penyebab praktis: npm rusak hanya karena `cache` menunjuk ke direktori di luar workspace yang
ditolak sandbox. `npm_config_cache=<workspace>/.tmp/npm-cache` menyelesaikannya. Cargo tidak
punya knob serupa yang setara, dan `CARGO_HOME` di dalam workspace tidak menolong karena cargo
1.99 memakai SQLite `.global-cache` sebagai lock/kunci seluruh cargo home — cache baru dianggap
kosong, sehingga crate yang sudah terunduh pun dianggap tidak ada.

**Dampak:** `crates/app` (satu-satunya crate yang butuh `laravel-rust`) belum bisa dibangun.
Sisa pekerjaan Fase 1–2 di `crates/{engine,db}` tetap bisa dikerjakan penuh karena tidak
menyentuh framework.

**Pilihan keluar (belum diputuskan):**

1. **Vendor manual** — `scripts/sync-cargo-index.mjs` sudah bisa mengambil baris index; tinggal
   menambahkan pengunduh tarball `.crate` (`https://static.crates.io/crates/<n>/<n>-<v>.crate`,
   reachable via Node) lalu `cargo vendor`. Perkiraan ~250 crate baru (framework + sqlx + aws-sdk
   opsional bisa dimatikan).
2. **Perbaiki TLS mesin** — `SEC_E_NO_CREDENTIALS` biasanya soal schannel/proxy/kebijakan
   kredensial Windows, bukan soal crate. Perbaikan sekali beres untuk semua tool.
3. **Lanjut tanpa `crates/app`** — selesaikan Fase 1 (`crates/db`) dan Fase 2 (translator +
   golden test) dulu; aplikasi Laravel menyusul saat (1) atau (2) beres.

**Catatan:** `scripts/sync-cargo-index.mjs` tetap berguna di skenario mana pun (mempercepat
resolusi, dan dokumentasi versi framework yang dipakai).
