# AmbisRouter — Plan Lengkap

> **Status: SUPERSEDED (sebagian).**
> Rencana yang berlaku sekarang ada di [`PLAN-REWRITE-9ROUTER.md`](./PLAN-REWRITE-9ROUTER.md):
> rewrite penuh ke flow referensi `9router`, host **Laravel Rust**, parity fungsional inti,
> dashboard Svelte 5 dipertahankan. Isi di bawah tetap berguna sebagai catatan historis
> keputusan desain awal (bridge SQLite read-only, satu crate).

## Keputusan desain

1. Rust menggantikan **core routing** 9router, bukan dashboard-nya.
2. UI 9router tetap jalan sebagai proses Next.js terpisah (`:20127`). Rust serve `/v1/*` di `:20128`.
3. Jembatan config: Rust **baca SQLite 9router** (read-only) di `%USERPROFILE%\.9router\db\data.sqlite`. Provider, key, combo, alias tetap dikelola dari UI lama.
4. Satu crate dulu, modul saja (`config`, `store`, `provider`, `translator`, `gateway`, `usage`). Pecah workspace kalau sudah perlu.
5. Urutan prioritas: passthrough → adapter generik → translasi format → fallback → usage → provider khusus.

## Arsitektur target

```
CLI (Claude/Codex/Cline/...)
        |
        v  http://host:20128/v1
  Rust gateway (axum + tokio)
        |
        +-- read-only --> ~/.9router/db/data.sqlite   (config dari UI lama)
        +-- append ----> ~/.9router/usage.jsonl
        +-- HTTP ------> upstream provider

Browser --> Next.js 9router :20127 --> SQLite yang sama
```

Data flows satu arah untuk config. Rust tidak menulis DB 9router di fase ini, jadi tidak ada konflik dengan UI.

## Fondasi (sudah ada)

- Repo bersih + origin `ANAK-AMBIS/AmbisRouter.git`.
- `Cargo.toml`, `src/lib.rs`, `src/main.rs`, `tests/proxy.rs`.
- `/v1/models`, `/v1/chat/completions` forward + SSE, API-key auth.
- `cargo test` hijau. Toolchain pin GNU.

## Fase 1 — Config bridge

Tujuan: gateway baca konfigurasi dari 9router, bukan dari env.

- Tambah `rusqlite` (feature `bundled`) + `serde`/`serde_json`.
- Modul `store`: buka SQLite read-only, query tabel:
  - `settings(id, data)`
  - `providerConnections(id, provider, authType, name, email, priority, isActive, data)`
  - `providerNodes(id, type, name, data)`
  - `apiKeys(id, key, name, machineId, isActive, accessRestricted, accessAllow)`
  - `combos(id, name, kind, models)`
  - `kv(scope, key, value)` untuk `modelAliases`, `customModels`, `pricing`
- Modul `config`: struct `Settings`, `Connection`, `Combo`, `ApiKey`, `ModelAlias`; reload tiap 5 detik atau saat mtime file berubah.
- `/v1/models` dibangun dari alias + customModels + combo, bukan `MODELS` env.
- Test: fixture `.sqlite` kecil, assert parsing dan reload.

**Selesai jika:** tambah provider lewat UI 9router muncul di `/v1/models` Rust tanpa restart.

## Fase 2 — Provider adapter generik

Tujuan: satu request bisa dikirim ke provider OpenAI-compatible.

- Trait `Executor` dengan method async `execute(ProviderRequest) -> ProviderResponse<stream>`.
- Implementasi `HttpExecutor`: baseUrl + header auth dari `providerConnections.data`.
- Handle prefiks `openai-compatible-*` dan `anthropic-compatible-*`, field `providerSpecificData.apiType` (`chat` / `responses`).
- Model string `provider/model` di-parse jadi `(provider, model)`.
- Test: mock upstream, assert header `Authorization` dan body sama.

**Selesai jika:** `curl /v1/chat/completions` dengan model `openai-compatible-chat-xxx/gpt-4o-mini` balas SSE dari upstream.

## Fase 3 — Translasi format

Tujuan: satu endpoint menerima OpenAI, Claude, Gemini; menerjemahkan ke format provider.

- Port `detectFormat(body)` dari `open-sse/services/provider.js`: `openai`, `openai-responses`, `claude`, `gemini`, `antigravity`.
- Request translator:
  - OpenAI → Claude: `messages[].content` string ↔ array `type:text`, `system`, `tool_calls` ↔ `tool_use`, `tool` ↔ `tool_result`, `image_url` ↔ `image.source`.
  - OpenAI ↔ Responses API: `messages` ↔ `input`.
- Response/SSE translator:
  - Claude `message_start`/`content_block_delta`/`message_stop` → OpenAI `chat.completion.chunk` + `[DONE]`.
  - usage normalisasi ke `prompt_tokens`/`completion_tokens`.
- Golden test: simpan pasangan input/output JSON di `tests/fixtures/`.

**Selesai jika:** request `/v1/messages` (Claude format) sukses di-forward ke provider Anthropic-compatible, dan balikannya bisa dibaca client OpenAI.

## Fase 4 — Routing: combo + account fallback

Tujuan: fitur inti 9router yang bikin failover jalan.

- Model resolver: alias → combo → `provider/model`; deteksi combo nesteds.
- Pemilih akun: urutkan `providerConnections` by `priority`, skip yang `isActive = 0` atau sedang cooldown.
- Cooldown in-memory: `HashMap<connectionId, Instant>`; isi dari `rateLimitedUntil` / `lastError`.
- Retry: 401/403 → refresh token (kalau ada `refreshToken`) → retry sekali.
- Combo strategy `fallback` dulu; `sticky` / `fusion` / `smart` masuk backlog.
- Stream safety: client disconnect → drop stream upstream; flush `[DONE]` di akhir; error jadi SSE error chunk kalau sudah mulai streaming.
- Test: upstream #1 429 → upstream #2 sukses; combo model A mati → model B sukses.

**Selesai jika:** simulate 429 pada akun pertama, request tetap sukses lewat akun kedua tanpa client error.

## Fase 5 — Usage & observability

- Append satu baris JSON per request ke `usage.jsonl`: timestamp, model, provider, connectionId, status, latency_ms, prompt/completion tokens.
- Endpoint internal `/health` dan `/stats` (aggregat dari file).
- `tracing` + `RUST_LOG`; **jangan pernah log token / api key mentah**.
- Rotasi file sederhana berdasarkan ukuran.

**Selesai jika:** usage bisa dihitung ulang dari file dan tidak ada secret di log.

## Fase 6 — Integrasi dengan UI lama

- Jalankan dua proses: Next.js `:20127` (dashboard + manajemen) dan Rust `:20128` (gateway).
- Arahkan CLI: `ANTHROPIC_BASE_URL=http://host:20128/v1`, `OPENAI_BASE_URL=http://host:20128/v1`.
- Tulis `docker-compose.yml` / script `run.ps1` untuk dua proses ini.
- Opsi lanjutan (belum masuk scope): Rust serve static export Next.js dan proxy `/api/*` ke proses lama.

**Selesai jika:** Claude Code / Codex bisa jalan penuh lewat gateway Rust, konfigurasi tetap di-edit dari dashboard lama.

## Fase 7 — Backlog (setelah inti stabil)

| Item | Catatan |
|---|---|
| OAuth device flow + token refresh | Claude, Codex, Gemini, Qwen, GitHub, Kiro |
| Provider browser-backed | Gemini web, Kiro, Cursor — butuh CDP client Rust, paling berat |
| Cloud sync, SAML, MITM/headroom | Bergantung infra eksternal |
| Combo `fusion` / `smart` / `sticky` | Butuh judge model + state sesi |
| CLI + tray Rust | UI lama sudah cukup |

## Estimasi (solo, full-time)

| Fase | Estimasi |
|---|---|
| 1. Config bridge | 2–3 hari |
| 2. Adapter generik | 3–5 hari |
| 3. Translasi format | 1–2 minggu |
| 4. Combo + fallback | 1–2 minggu |
| 5. Usage + observability | 2–3 hari |
| 6. Integrasi UI | 2–3 hari |
| **Total sampai bisa dipakai** | **~4–6 minggu** |
| Fase 7 (parity penuh) | 3–6 bulan, terus mengejar upstream |

## Strategi test

- **Unit:** `detectFormat`, translator, parser model, cooldown logic.
- **Integration:** mock upstream pakai axum di port random (pola sudah ada di `tests/proxy.rs`).
- **Golden:** fixture request/response 9router vs Rust, diff JSON.
- **E2E:** satu CLI nyata (Claude Code atau Codex) diarahkan ke gateway.
- **Regresi:** setiap selesai fase, jalankan `cargo test` + satu curl manual.

## Risiko

1. Skema SQLite 9router berubah tiap rilis → pin commit upstream, catat versi di README, adaptor query terpusat di `store`.
2. Provider berbasis browser ganti DOM/endpoint terus → tunda sampai Fase 7.
3. SSE paling rawan bug: partial chunk, disconnect, `[DONE]` ganda → golden test wajib.
4. Secret di SQLite dan log → read-only DB, masking di logger.
5. Toolchain MSVC tanpa `link.exe` → `rust-toolchain.toml` sudah pin GNU.

## Langkah berikutnya

Mulai Fase 1: tambah `rusqlite` + modul `store`/`config`, fixture SQLite minimal, test parsing.
