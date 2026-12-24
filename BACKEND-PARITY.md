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
| Usage | `GET /api/usage`, `/stats`, `/history`, `/chart`, `/logs`, `/request-logs`, `/providers`, `/request-details`, `/stream` (SSE snapshot) |
| Sistem | `GET /api/health`, `/api/init`, `/api/version`, `/api/tags` (+ OPTIONS), `POST /api/shutdown` |
| OAuth import | `POST /api/oauth/codex/{import-token,bulk-import}`, `GET/POST /api/oauth/cursor/{auto-import,import}`, `POST /api/oauth/kiro/{api-key,import,import-cli-proxy}`, `POST /api/oauth/zed/import`, `POST /api/oauth/grok-cli/bulk-import`, `POST /api/oauth/gitlab/pat`, `POST /api/oauth/iflow/cookie`, `POST /api/oauth/xiaomi-mimo/api-key`, `GET /api/oauth/xiaomi-mimo/auto-import` |
| OAuth device | `GET/POST /api/oauth/{grok-cli,kiro}/device-code`, `POST /api/oauth/{grok-cli,kiro}/poll` |
| OAuth code | `GET /api/oauth/{gitlab,iflow}/authorize`, `POST /api/oauth/{gitlab,iflow}/exchange` |
| OAuth codex | `GET /api/oauth/codex/{authorize,start-proxy,poll-status}`, `POST /api/oauth/codex/exchange` + callback proxy lokal port 1455 |
| OAuth native | `GET/POST /api/oauth/{xai,trae,windsurf,zed}/{authorize,start-proxy,poll-status,stop-proxy,ide-status,register-session,exchange}`, `POST /api/oauth/xai/manual-code` |
| OAuth web | `POST /api/oauth/{chatgpt-web,gemini-web,antigravity}/import` |
| OAuth mimo | `GET/POST /api/oauth/xiaomi-mimo/{authorize,ecdh,callback,poll-status,token,exchange}` |
| OAuth social/lease | `GET/POST /api/oauth/kiro/{social-authorize,social-exchange}`, `GET/POST /api/oauth/{minimax-code,minimax-code-global}/{lease-connect,lease-status}` |
| OIDC | `GET /api/auth/oidc/{providers,start,callback,test}` |
| SAML | `GET/POST /api/auth/saml/{metadata,start,acs,test}` |
| Deploy | `POST /api/proxy-pools/{id}/deploy/{vercel,netlify,deno,cloudflare}`, `POST /api/proxy-pools/{vercel,netlify,deno,cloudflare}-deploy`, `POST /api/version/update` |
| Media | `POST /v1/embeddings`, `/v1/images/generations`, `/v1/audio/speech`, `/v1/audio/transcriptions`, `GET /v1/audio/voices` |
| Video | `POST /v1/videos/{generations,edits,extensions}`, `GET /v1/videos/{id}` |
| Chat | `POST /v1/chat/completions`, `/v1/messages`, `/v1/messages/count_tokens` (lokal), `/v1/responses`, `/v1/responses/compact` |
| Util | `POST /v1/search`, `/v1/systemone`, `GET|POST /v1/web/fetch`, `GET /v1/models/info` |
| Proxy pools | `GET/POST /api/proxy-pools`, `GET/PUT/DELETE /api/proxy-pools/{id}`, `POST /api/proxy-pools/{id}/test` |
| CLI tools | `GET /api/cli-tools/all-statuses`, `GET/PUT /api/cli-tools/{tool}/settings`, `POST /api/cli-tools/{tool}/apply` |
| Headroom | `GET /api/headroom/{status,extras}`, `POST /api/headroom/{start,stop,restart}` |
| Tunnel | `GET /api/tunnel/{status,tailscale-check}`, `POST /api/tunnel/{enable,disable}` |
| Translator | `GET /api/translator/{load,console-logs}`, `POST|PUT /api/translator/save`, `POST /api/translator/{translate,send}`, `GET /api/translator/console-logs/stream` |
| MCP | `GET /api/mcp/{plugin}`, `GET /api/mcp/{plugin}/sse`, `POST /api/mcp/{plugin}/message` |
| pxlpipe | `GET /api/pxpipe/{health,status,stats,logs}`, `POST /api/pxpipe/{start,stop,restart,install}` |
| Legacy bridge | `GET/PUT/PATCH /api/connections`, `PUT /api/settings`, `GET/POST /api/import/9router` (GET = pratinjau) |

Sumber data: `ambis-router.sqlite` (skema `crates/db`). Impor SQLite 9router juga membaca `proxyPools`, `usageHistory`, `requestDetails` (tanpa isi percakapan), `customModels`, `disabledModels`, `mitmAlias`, dan `apiKeys.accessRestricted/accessAllow`.

Data engine dibuat dari salinan 9router: `node scripts/gen-registry.mjs` (provider dan model) dan `node scripts/gen-capabilities.mjs` (kemampuan model). Tes golden membandingkan hasil terjemahan dengan 9router asli.

Sengaja berbeda dari 9router di jalur chat:

- Klien OpenAI selalu menerima `[DONE]`, juga saat provider-nya Gemini.
- Stream yang kosong atau putus di tengah menjadi error yang terlihat klien, bukan jawaban kosong.
- Pool proxy dengan `strictProxy` yang mati menolak request, tidak pernah keluar lewat IP asli.

## Belum di-port

- Chat: provider yang butuh protokol khusus (Antigravity, Kiro, Cursor, Zed, Qoder, OpenCode gratis, MiMo gratis, Bedrock xAI, dan semua `*-web`) menjawab 501. Vertex dengan service account JSON butuh pertukaran token (Tahap 4). Gambar untuk model tanpa penglihatan belum dibuang otomatis.
- Proxy pool dipasang ke koneksi lewat `PUT /api/providers/{id}` dengan `providerSpecificData.proxyPoolId`; halamannya di dashboard menyusul di Tahap 5.
- OAuth masih belum: beberapa provider langka. Kiro social dan minimax lease sudah ada (network hanya via env override).
- Xiaomi MiMo ECDH sudah memakai X25519 + AES-256-GCM sesuai 9router: `publicKey` = base64 SPKI 44-byte, `u` = `[12 nonce][32 eph pub][ct][16 GCM tag]`, key = SHA256(ECDH). Mode jaringan masih stub tanpa `OAUTH_XIAOMI_MIMO_BASE_URL`.
- OIDC/SAML login.
- Media belum: polling task video async 9router dan provider-specific endpoint tersisa; video sekarang passthrough upstream.
- CLI tools `apply` masih stub; headroom start/stop hanya state in-memory (spawn proses jika `HEADROOM_BIN`); tunnel/tailscale hanya state (cek versi jika `TAILSCALE_BIN`).
- Translator SSE hanya snapshot event lalu tutup; MCP `tools/call` stub + SSE handshake event (tanpa plugin nyata); pxlpipe install stub, proses hanya spawn bila `PXL_PIPE_BIN` diset.
- `usage/stream` SSE mengirim satu snapshot event lalu tutup; bukan long-lived stream + keepalive 9router.
- PUT combo hanya menyimpan field typed `Combo` (`name`, `kind`, `models`); field tambahan digema di respons tetapi tidak dipersisten.
- Deploy dan update versi masih stub bila env `*_BIN`/`UPDATE_BIN` tidak diset; tidak ada fetch/shell/process exit tanpa env.
- OIDC `id_token` diverifikasi JWKS via `jsonwebtoken` (kid, alg, iss, aud, nonce, exp). SAML RSA-SHA256 signature diverifikasi dari `SAML_IDP_CERT` (atau `settings.extra.samlCert`), termasuk digest assertion + `InResponseTo`; AuthnRequest sudah DEFLATE RFC1951. XMLDSig masih subset: SignedInfo dipakai apa adanya tanpa C14N penuh — tambah binding xmlsec/libxml2 untuk IdP eksotis. `/api/auth/status` masih melaporkan `oidcConfigured:false`.

Urutan kerja berikutnya ada di [RENCANA-LOKAL.md](RENCANA-LOKAL.md).
