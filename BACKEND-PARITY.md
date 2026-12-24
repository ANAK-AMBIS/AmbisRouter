# Backend parity 9router

Status: **core dashboard + sebagian OAuth** — bukan 174/174 route.

## Sudah di-port

| Grup | Route |
|---|---|
| Auth | `GET /api/auth/status`, `POST /api/auth/login`, `POST /api/auth/logout`, `POST /api/auth/reset-password` (password bcrypt + JWT HS256 cookie) |
| Settings | `GET/PUT/PATCH /api/settings`, `GET /api/settings/require-login`, `GET/POST /api/settings/database` |
| Provider | `GET/POST /api/providers`, `GET/PUT/DELETE /api/providers/{id}`, `GET /api/providers/client`, `GET/PUT /api/providers/{id}/overrides`, `POST /api/providers/{id}/test`, `GET/POST /api/providers/{id}/test-models`, `POST /api/providers/validate`, `POST /api/providers/test-batch` |
| Node | `GET/POST /api/provider-nodes`, `PUT/DELETE /api/provider-nodes/{id}` |
| Model | `GET/PUT /api/models`, `GET/PUT/DELETE /api/models/alias`, `GET/POST/DELETE /api/models/custom`, `GET/POST/DELETE /api/models/disabled`, `GET/POST /api/models/availability`, `GET /api/models/catalog-sync` |
| Key | `GET/POST /api/keys`, `DELETE /api/keys/{id}` |
| Combo | `GET/POST /api/combos`, `GET/PUT/DELETE /api/combos/{id}`, `GET /api/combos/presets` |
| Alias | `GET/PUT /api/aliases`, `DELETE /api/aliases/{name}` |
| Usage | `GET /api/usage`, `/stats`, `/history`, `/chart`, `/logs`, `/request-logs`, `/providers`, `/request-details`, `/stream` (SSE snapshot), `/{connectionId}` (sisa kuota akun) |
| Sistem | `GET /api/health`, `/api/init`, `/api/version`, `/api/tags` (+ OPTIONS), `POST /api/shutdown` |
| OAuth import | `POST /api/oauth/codex/{import-token,bulk-import}`, `GET/POST /api/oauth/cursor/{auto-import,import}`, `POST /api/oauth/kiro/{api-key,import,import-cli-proxy}`, `POST /api/oauth/zed/import`, `POST /api/oauth/grok-cli/bulk-import`, `POST /api/oauth/gitlab/pat`, `POST /api/oauth/iflow/cookie`, `POST /api/oauth/xiaomi-mimo/api-key`, `GET /api/oauth/xiaomi-mimo/auto-import` |
| OAuth device | `GET/POST /api/oauth/{grok-cli,kiro}/device-code`, `POST /api/oauth/{grok-cli,kiro}/poll` |
| OAuth login | `GET /api/oauth/{github,gemini-cli}/device-code`, `POST /api/oauth/{github,gemini-cli}/poll`, `GET /api/oauth/gemini-cli/callback` |
| OAuth code | `GET /api/oauth/{gitlab,iflow}/authorize`, `POST /api/oauth/{gitlab,iflow}/exchange` |
| OAuth codex | `GET /api/oauth/codex/{authorize,start-proxy,poll-status}`, `POST /api/oauth/codex/exchange` + callback proxy lokal port 1455 |
| OAuth native | `GET/POST /api/oauth/{xai,trae,windsurf,zed}/{authorize,start-proxy,poll-status,stop-proxy,ide-status,register-session,exchange}`, `POST /api/oauth/xai/manual-code` |
| OAuth web | `POST /api/oauth/{chatgpt-web,gemini-web,antigravity}/import` |
| OAuth mimo | `GET/POST /api/oauth/xiaomi-mimo/{authorize,ecdh,callback,poll-status,token,exchange}` |
| OAuth social/lease | `GET/POST /api/oauth/kiro/{social-authorize,social-exchange}`, `GET/POST /api/oauth/{minimax-code,minimax-code-global}/{lease-connect,lease-status}` |
| OIDC | `GET /api/auth/oidc/{providers,start,callback,test}` |
| SAML | `GET/POST /api/auth/saml/{metadata,start,acs,test}` |
| Deploy | `POST /api/proxy-pools/{id}/deploy/{vercel,netlify,deno,cloudflare}`, `POST /api/proxy-pools/{vercel,netlify,deno,cloudflare}-deploy` |
| Media | `POST /v1/embeddings`, `/v1/images/generations`, `/v1/audio/speech`, `/v1/audio/transcriptions`, `GET /v1/audio/voices` |
| Video | `POST /v1/videos/{generations,edits,extensions}`, `GET /v1/videos/{id}` |
| Chat | `POST /v1/chat/completions`, `/v1/messages`, `/v1/messages/count_tokens` (lokal), `/v1/responses`, `/v1/responses/compact` |
| Util | `POST /v1/search`, `/v1/systemone`, `GET|POST /v1/web/fetch`, `GET /v1/models/info` |
| Proxy pools | `GET/POST /api/proxy-pools`, `GET/PUT/DELETE /api/proxy-pools/{id}`, `POST /api/proxy-pools/{id}/test` |
| Aplikasi | `GET /api/app`, `PUT /api/app/autostart`, `POST /api/app/update/{check,install}`, `POST /api/app/provider-data/check`; `POST /api/shutdown` benar-benar menghentikan router |
| Batas API key | `PUT /api/keys/{id}` (`limit`, `expiresAt`, `accessAllow`, `note`), `GET /api/usage/keys`, `GET /api/usage/stats?keyId=` |
| Katalog | `GET /api/catalog`, `GET/POST /api/models/catalog-sync` |
| CLI tools | `GET /api/cli-tools`, `POST /api/cli-tools/{claude,codex,opencode,cline,copilot}/{apply,restore}`, `GET /api/cli-tools/all-statuses`, `GET/PUT /api/cli-tools/{tool}/settings` |
| Console Log | `GET/DELETE /api/logs`, `GET /api/logs/stream` (SSE; 1000 baris terakhir, hanya di memori) |
| Headroom | `GET /api/headroom/{status,extras}`, `POST /api/headroom/{start,stop,restart}` |
| Tunnel | `GET /api/tunnel/{status,tailscale-check}`, `POST /api/tunnel/{enable,disable}` |
| Translator | `GET /api/translator/{load,console-logs}`, `POST|PUT /api/translator/save`, `POST /api/translator/{translate,send}`, `GET /api/translator/console-logs/stream` |
| MCP | `GET /api/mcp/{plugin}`, `GET /api/mcp/{plugin}/sse`, `POST /api/mcp/{plugin}/message` |
| pxlpipe | `GET /api/pxpipe/{health,status,stats,logs}`, `POST /api/pxpipe/{start,stop,restart,install}` |
| Legacy bridge | `GET/PUT/PATCH /api/connections`, `PUT /api/settings`, `GET/POST /api/import/9router` (GET = pratinjau) |

Sumber data: `ambis-router.sqlite` (skema `crates/db`). Impor SQLite 9router juga membaca `proxyPools`, `usageHistory`, `requestDetails` (tanpa isi percakapan), `customModels`, `disabledModels`, `mitmAlias`, dan `apiKeys.accessRestricted/accessAllow`.

Acuannya 9router v0.6.5. Data engine dibuat dari salinannya: `node scripts/gen-registry.mjs` (provider dan model), `node scripts/gen-capabilities.mjs` (kemampuan model), `node scripts/gen-pricing.mjs` (harga), dan `node scripts/gen-provider-catalog.mjs` (katalog dashboard). Menerbitkannya tanpa rilis aplikasi: [docs/rilis.md](docs/rilis.md). Tes golden membandingkan hasil terjemahan dengan 9router asli.

Sengaja berbeda dari 9router di jalur chat:

- Klien OpenAI selalu menerima `[DONE]`, juga saat provider-nya Gemini.
- Stream yang kosong atau putus di tengah menjadi error yang terlihat klien, bukan jawaban kosong.
- Pool proxy dengan `strictProxy` yang mati menolak request, tidak pernah keluar lewat IP asli.
- Jawaban Kiro langsung diteruskan. 9router menahannya sampai selesai supaya bisa diam-diam mengulang jawaban yang rusak; di sini jawaban rusak menjadi error.
- Combo di dalam combo dibentangkan menjadi satu daftar; strategi yang dipakai adalah strategi combo terluar.
- CommandCode menerima nama folder netral (`/workspace`), bukan folder kerja router di komputer pengguna.
- Token berpikir tidak ditagih dua kali di hitungan biaya, karena sudah termasuk token output.
- Penghemat token mati sampai dinyalakan. Header `X-Ambis-Token-Saver: off` mematikannya untuk satu request.

Akun dan login:

- Refresh token banyak provider hanya berlaku sekali. Kalau akun diimpor dari 9router yang **masih dipakai**, salah satu dari keduanya akan terputus begitu yang lain memperpanjang login. Login ulang di sini memberi akun ini tokennya sendiri.
- Login Gemini CLI dan Antigravity memakai client OAuth Google dari `GEMINI_OAUTH_CLIENT_ID/SECRET` dan `ANTIGRAVITY_OAUTH_CLIENT_ID/SECRET`, dibaca saat berjalan atau ditanam saat kompilasi.
- Login yang belum bisa diperpanjang otomatis: Qoder, Muse, Nous, dan Trae.

## Belum di-port

- Dari v0.6.5: login ChatGPT dan Google AI Ultra (tidak ada di katalog), tingkat berpikir `persistent` Codex, lanjutan jawaban panjang Gemini 4, format berpikir Antigravity, login OAuth OpenCode Go/Zen, Jina Search, dan enkripsi data replay. Perubahan lain di `codex.js` belum ditinjau satu per satu.
- Daftar model langsung hanya untuk akun ber-API key. Akun login (Claude, Codex, Copilot, dan lain-lain) memakai katalog bawaan. Batas token yang disebut provider di daftar itu belum dipakai, dan harga tidak diambil dari models.dev.

- Chat: provider yang butuh protokol khusus (Antigravity, Cursor, Zed, Qoder, OpenCode gratis, MiMo gratis, Bedrock xAI, dan semua `*-web`) menjawab 501. `capacityAdapter` 9router belum ada.
- Kuota provider di luar Claude, Codex, GitHub Copilot, Kiro, Gemini CLI, CodeBuddy CN, GLM, DeepSeek, Kimi, MiniMax, OpenCode Go, dan Command Code.
- Proxy pool yang gagal dites tidak dimatikan otomatis seperti di 9router, supaya akunnya tidak diam-diam memakai IP asli.
- OAuth masih belum: beberapa provider langka. Kiro social dan minimax lease sudah ada (network hanya via env override).
- Xiaomi MiMo ECDH sudah memakai X25519 + AES-256-GCM sesuai 9router: `publicKey` = base64 SPKI 44-byte, `u` = `[12 nonce][32 eph pub][ct][16 GCM tag]`, key = SHA256(ECDH). Mode jaringan masih stub tanpa `OAUTH_XIAOMI_MIMO_BASE_URL`.
- OIDC/SAML login.
- Media belum: polling task video async 9router dan provider-specific endpoint tersisa; video sekarang passthrough upstream.
- CLI tools hanya mengatur lima alat; 9router punya lebih banyak. Alat lain hanya dilaporkan ada atau tidaknya di `all-statuses`.
- Headroom start/stop hanya state in-memory (spawn proses jika `HEADROOM_BIN`); tunnel/tailscale hanya state (cek versi jika `TAILSCALE_BIN`).
- Translator SSE hanya snapshot event lalu tutup; MCP `tools/call` stub + SSE handshake event (tanpa plugin nyata); pxlpipe install stub, proses hanya spawn bila `PXL_PIPE_BIN` diset.
- `usage/stream` SSE mengirim satu snapshot event lalu tutup; bukan long-lived stream + keepalive 9router.
- PUT combo hanya menyimpan field typed `Combo` (`name`, `kind`, `models`); field tambahan digema di respons tetapi tidak dipersisten.
- Ikon tray dan jalan saat login hanya di Windows; di Linux dan macOS dijalankan dari terminal.
- Deploy masih stub bila env `DEPLOY_*_BIN` tidak diset; tidak ada fetch/shell/process exit tanpa env.
- OIDC `id_token` diverifikasi JWKS via `jsonwebtoken` (kid, alg, iss, aud, nonce, exp). SAML RSA-SHA256 signature diverifikasi dari `SAML_IDP_CERT` (atau `settings.extra.samlCert`), termasuk digest assertion + `InResponseTo`; AuthnRequest sudah DEFLATE RFC1951. XMLDSig masih subset: SignedInfo dipakai apa adanya tanpa C14N penuh — tambah binding xmlsec/libxml2 untuk IdP eksotis. `/api/auth/status` masih melaporkan `oidcConfigured:false`.

Urutan kerja berikutnya ada di [RENCANA-LOKAL.md](RENCANA-LOKAL.md).
