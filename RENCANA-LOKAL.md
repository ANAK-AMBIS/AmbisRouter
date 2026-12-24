# Rencana: AmbisRouter sebagai 9router versi Rust yang diinstal per orang

Status: disetujui 2026-12-23. Tahap 0 dan 1 selesai (branch `lokal/tahap-0-1`), Tahap 2 selesai 2026-12-24 (branch `lokal/tahap-2`), Tahap 3 selesai 2026-12-24 (branch `lokal/tahap-3`), Tahap 4 selesai 2026-12-24 (branch `lokal/tahap-4`), Tahap 5 selesai 2026-12-24 (branch `lokal/tahap-5`), Tahap 6 selesai di kode 2026-12-24 (branch `lokal/tahap-6`) dan menunggu rilis pertama. Butir pertama Tahap 7 selesai 2026-12-24 (branch `lokal/tahap-7`).
Dokumen ini menggantikan [`PLAN-REWRITE-9ROUTER.md`](docs/arsip/PLAN-REWRITE-9ROUTER.md) untuk urutan kerja. Detail kontrak di dokumen lama (cooldown, timeout, bentuk error) tetap berlaku.

## Tujuan

Satu orang mengunduh satu file, menjalankannya, lalu browser terbuka ke dashboard di `http://localhost:20128`. Provider, API key, dan riwayat pemakaian tersimpan di komputernya sendiri. Tidak ada akun, tenant, Postgres, atau server bersama.

## Keputusan dasar

| Hal | Keputusan | Alasan |
|---|---|---|
| Repo yang dikerjakan | `AmbisRouter` (repo ini) | Sudah satu proses, satu port, dashboard Svelte, login OAuth, dan API pengelolaan. AmbisRouterWeb sudah membuang tiga hal terakhir. |
| AmbisRouterWeb | Tidak diubah, hanya jadi sumber kode | Tetap jalan sebagai versi hosting. |
| Framework | **Laravel Rust 0.5** (`laravel-rust`) sebagai aplikasi utama | Memegang siklus hidup server, middleware, dan rute. Dibangun di atas axum, jadi handler yang sudah ada tetap terpakai dan bisa dipindah bertahap. `crates/engine` dan `crates/db` tetap bebas framework. |
| Penyimpanan | SQLite lewat `crates/db` | Skemanya sudah kompatibel dengan 9router. Sebelumnya seluruh file JSON ditulis ulang di setiap perubahan. |
| Folder data | Folder sendiri, data 9router **diimpor** (disalin) | Dua aplikasi menulis database yang sama berisiko merusak data, apalagi skema 9router terus berubah. |
| Alamat | `127.0.0.1`, akses LAN harus dinyalakan sendiri | Versi pribadi tidak boleh terbuka ke jaringan secara default. |

## Kondisi sekarang

**Sudah ada dan bisa dipakai lagi**

- `crates/engine`: registry provider, translator, executor, pemroses stream, dan tes golden terhadap 9router.
- `crates/db`: skema, migrasi, backup, dan repo SQLite.
- Login OAuth nyata untuk Codex, Grok CLI, Kiro (device code), CodeBuddy, dan WorkBuddy.
- Dashboard: Endpoint & Keys, Providers, Combos, Usage, Console Log, Settings, Playground.

**Masalah utama**

1. `crates/engine` dan `crates/db` **tidak dipakai** oleh binary, dan belum di-commit.
2. Server terbuka ke semua jaringan (`src/main.rs`, `0.0.0.0`), login mati, dan `/api/connections` mengirim kredensial tanpa disensor.
3. Status 429/5xx dari provider tidak memicu pindah akun. Urutan prioritas akun juga terbalik dari 9router.
4. Token OAuth tidak pernah diperbarui, jadi login berhenti bekerja saat token kedaluwarsa.
5. Preset Anthropic menghasilkan URL dobel (`/messages/messages`), dan stream Claude asli tidak diterjemahkan.
6. Token pemakaian chat selalu tercatat 0.
7. CLI Tools, tunnel, headroom, MCP, pxpipe, updater, dan shutdown masih tiruan.
8. Dashboard dibaca dari folder di komputer pembuat, jadi exe yang disalin ke komputer lain tidak punya tampilan.

**Jarak dengan 9router asli (saat rencana ditulis):** salinan referensi kita v0.5.112, sedangkan versi terbaru v0.6.5 (22 Desember 2026), selisih 256 commit. Ditutup di Tahap 7.

### Hasil tes dasar

Dijalankan 2026-12-23 pada kode yang belum di-commit, dengan folder data sementara.

- Rust: **544 lulus, 4 gagal**. Dashboard: 9 tes lulus, pemeriksaan tipe 0 error.
- Keempat kegagalan sudah dibereskan di AmbisRouterWeb:
  - `streaming_openai_compatible_upstream_passthrough`: penutup stream `[DONE]` hilang.
  - `canonicalize_openai_passes_through_cached_tokens` dan `canonicalize_claude_folds_cache_into_prompt`: jumlah token keluar sebagai `100.0`, bukan `100`.
  - `forwards_sse_and_requires_local_key`: harapan tes sudah usang karena daftar model bertambah.
- Tes `real_*` di `crates/db` melewati dirinya sendiri karena database 9router asli tidak diberikan.
- Tes hijau tidak membantah daftar masalah di atas. Sebagian besar hal itu memang belum punya tes.

## Yang diambil dari AmbisRouterWeb

| Ambil | Sesuaikan | Tinggalkan |
|---|---|---|
| Perbaikan di `crates/engine` (sekitar 340 baris beda) dan `crates/shared` | Loop pindah akun di `src/lib.rs` | `crates/runtime`, `migrations/`, semua `tenant_*` |
| `src/token_saver/`, `src/usage_count.rs` | `codebuddy_token.rs`: simpan ke SQLite | Rate limit, kuota, cache API key |
| Tes `api_failover`, `token_saver`, `proxy` | `upstream_guard.rs`: izinkan localhost/LAN untuk Ollama | Next.js, Caddy, deploy |

Gateway web tidak disalin utuh. Di sana `/v1/messages` dan `/v1/responses` memakai jalur terpisah tanpa pindah akun, dan `handle_chat_core` di engine tidak pernah dipanggil. Kita langsung memakai satu jalur.

## Tahapan

Setiap tahap berakhir dengan aplikasi yang tetap bisa dijalankan. Ukuran: K = kecil, S = sedang, B = besar.

### Tahap 0: Amankan fondasi (K)

- Buat branch, lalu commit pekerjaan yang masih menggantung.
- Gabungkan perbaikan engine, db, dan shared dari AmbisRouterWeb.
- Pindahkan rencana lama ke `docs/arsip/`.
- Pasang CI untuk Windows, Linux, dan macOS.

**Selesai jika:** semua tes lulus di CI.

### Tahap 1: Exe pribadi yang aman (S)

- Bind ke `127.0.0.1`, tambah pengaturan `HOST`, tolak `Host`/`Origin` asing.
- Wajib login dan wajib API key sejak awal. Password dibuat saat pertama dijalankan, bukan `123456`. API key pertama dibuat otomatis.
- Kredensial disensor di respons API. Secret JWT memakai generator acak yang aman.
- Dashboard ditanam ke dalam exe, browser terbuka otomatis.
- Satu instance saja, memakai lock file. Tidak mematikan proses lain seperti 9router.

**Selesai jika:** exe yang disalin ke folder lain tanpa repo tetap menampilkan dashboard, dan tidak bisa dibuka dari perangkat lain di jaringan.

### Tahap 2: Satu jalur chat lewat engine (B)

- `/v1/chat/completions`, `/v1/messages`, dan `/v1/responses` semuanya lewat `handle_chat_core` dan executor di engine. Translator dan executor lama dihapus.
- Format ditentukan dari alamat endpoint. API key diterima dari `Authorization` maupun `x-api-key`.
- Lengkapi terjemahan stream yang belum ada, mulai dari OpenAI ↔ Responses.
- `count_tokens` dihitung lokal. Token pemakaian dicatat sungguhan.
- Proxy pool benar-benar dipakai.

**Selesai jika:** Claude Code, Codex CLI, dan OpenCode bisa streaming dan memanggil tool lewat provider berformat OpenAI maupun Claude.

**Hasil:** Claude Code 2.1.72, Codex CLI 0.118.0, dan OpenCode 2.2.0 asli sudah streaming dan memanggil tool lewat provider **tiruan** berformat OpenAI dan Claude. Belum diuji dengan provider sungguhan. Ikut dikerjakan karena jalur chat tidak berguna tanpanya: pindah ke akun atau model berikutnya saat 401, 429, dan 5xx, dengan istirahat tetap 30 detik. Aturan lengkapnya tetap di Tahap 4. Provider yang belum didukung menjawab 501, daftarnya di [BACKEND-PARITY.md](BACKEND-PARITY.md).

### Tahap 3: Pindah ke SQLite (S)

- Nyalakan fitur `database-sqlite` Laravel Rust. `rusqlite` sudah dinaikkan ke 0.43 supaya keduanya memakai SQLite yang sama.
- Sambungkan `crates/db` lewat `WritableConfigStore`, supaya handler tidak perlu ditulis ulang sekaligus.
- Migrasi sekali dari `ambis-config.json` dan `usage.jsonl`, dengan backup otomatis.
- Impor dari 9router dengan pratinjau, bukan langsung menimpa.

**Selesai jika:** data lama berpindah utuh, dan impor kedua kali tidak membuat data ganda.

**Hasil:** diuji pada salinan data asli. Config lama sama persis setelah dipindah, dan impor kedua dari 9router (17 koneksi, 3.113 catatan pemakaian) menambah 0 baris. Isi percakapan di `requestDetails` 9router (632 MB pada data itu) sengaja tidak disalin. Model dengan prefix provider kustom 9router langsung bisa dipakai setelah impor.

### Tahap 4: Fitur inti 9router (B)

- Pindah akun otomatis: aturan error, backoff bertingkat, `Retry-After`, kunci per model.
- Combo: fallback dan round-robin dulu, lalu fusion dan smart.
- Pembaruan token OAuth, mulai dari Codex, Kiro, Grok CLI, dan CodeBuddy. Setelah itu GitHub Copilot dan Gemini CLI beserta login-nya.
- Executor Kiro, dan pertukaran token service account Vertex.
- Buang gambar otomatis untuk model yang tidak bisa membacanya.
- Token saver, kuota, dan biaya pemakaian.

**Selesai jika:** akun pertama yang terkena 429 pindah ke akun kedua tanpa error di klien, dan koneksi OAuth tetap jalan setelah token kedaluwarsa.

**Hasil:** kedua syarat terpenuhi terhadap provider **tiruan**; belum ada akun sungguhan yang dicoba. Semua butir di atas ada, dengan batas yang ditulis di [BACKEND-PARITY.md](BACKEND-PARITY.md). Kuota bisa dilihat untuk Claude, Codex, GitHub Copilot, Kiro, Gemini CLI, CodeBuddy CN, dan GLM; provider lain menyusul bersama halaman Quota di Tahap 5. Penghemat token mati secara bawaan (di 9router RTK menyala), karena ia memotong hasil alat yang panjang. Login Gemini CLI butuh client OAuth Google yang diisi saat membangun rilis (Tahap 6) atau lewat environment, karena tidak disimpan di repo publik ini.

### Tahap 5: Dashboard dan CLI Tools (S)

- CLI Tools: atur Claude Code, Codex, OpenCode, Cline, dan Copilot dengan satu klik. File lama dicadangkan dan bisa dikembalikan.
- Isi halaman yang masih kosong: Quota, Token Saver, Proxy Pools (termasuk memilih pool di halaman koneksi). Console Log dibuat langsung.
- Ambil perbaikan tampilan dan logo dari AmbisRouterWeb. Halaman tetap ditulis dalam Svelte.

**Selesai jika:** pengguna baru bisa memakai Claude Code lewat router tanpa mengedit file sendiri.

**Hasil:** syaratnya terpenuhi terhadap provider **tiruan**. Dengan folder pengguna kosong, Claude Code 2.1.72, Codex CLI 0.118.0, dan OpenCode 2.2.0 asli langsung bekerja setelah disambungkan dari halaman CLI Tools, tanpa environment tambahan. Cline CLI 2.7.0 sampai mengirim request ke router; percakapan penuhnya belum diuji. Copilot belum dicoba di VS Code: formatnya dicocokkan dengan kode ekstensi di VS Code 1.151.1. Resep Copilot milik 9router tidak dipakai, karena VS Code versi itu tidak lagi menerima `apiKey` yang ditulis langsung. Kuota bertambah untuk DeepSeek, Kimi, MiniMax, OpenCode Go, dan Command Code. Halaman Skills, Translator, dan Media masih kosong.

### Tahap 6: Installer dan pembaruan (S)

- Rilis lewat GitHub: installer dan versi portable Windows, lalu Linux dan macOS.
- Ikon tray (buka dashboard, jalan saat login, keluar), dengan autostart yang mati secara default.
- Pembaruan hanya dari rilis yang tanda tangannya cocok, setelah pengguna setuju.
- Sertakan lisensi MIT 9router, karena sebagian kode diterjemahkan dari sana.

**Selesai jika:** Windows bersih tanpa Node dan Rust bisa menginstal, memakai, memperbarui, dan menghapus aplikasi.

**Hasil:** installer, versi portable, ikon tray, dan pembaruan bertanda tangan (Ed25519) sudah ada, dan alur rilis GitHub ditulis. Diuji di Windows 11 dengan folder pengguna kosong dan PATH berisi Windows saja: pasang tanpa hak admin, pakai, sambungkan Claude Code, perbarui, pasang ulang, lalu hapus. Versi baru yang sengaja dibuat rusak diganti lagi dengan yang lama. Tempat rilisnya **tiruan** di komputer sendiri.

Yang belum:

- Rilis sungguhan. Kunci tanda tangan harus dibuat pemilik repo dulu; langkahnya di [docs/rilis.md](docs/rilis.md). Alur rilis di GitHub, termasuk build Linux dan macOS, belum pernah dijalankan.
- Uji di komputer Windows yang benar-benar baru dipasang.
- Ikon tray dan jalan saat login di Linux dan macOS.
- Sertifikat Authenticode, jadi SmartScreen memperingatkan pada unduhan pertama.
- Lisensi untuk repo ini sendiri. Lisensi MIT 9router dan lisensi semua pustaka sudah ikut di exe (`/licenses.txt`).

### Tahap 7: Menyusul

- [x] Kejar 9router v0.6.5: katalog model, batas per API key, provider baru. Data provider dibuat bisa diperbarui tanpa build ulang.
- [ ] Provider tambahan (Cursor, Antigravity), media, tunnel, MCP.

**Hasil butir pertama:** katalog, harga, kemampuan model, dan terjemahan format mengikuti v0.6.5 (154 provider, 1.582 model), dicocokkan dengan tes golden dari 9router asli. API key bisa diberi batas dolar atau token, masa berlaku, dan daftar model; sebelumnya daftar model tersimpan tetapi tidak pernah diterapkan. Data provider berupa satu file bertanda tangan yang diterbitkan terpisah dari aplikasi dan dipakai tanpa restart. Daftar model diambil langsung dari provider tiap enam jam untuk akun ber-API key. Semua diuji dengan provider dan tempat rilis **tiruan**.

Yang belum:

- Pembaruan data baru hidup setelah kunci tanda tangan dibuat, sama seperti pembaruan aplikasi. Alur GitHub-nya (`provider-data.yml`) belum pernah dijalankan.
- Login ChatGPT dan Google AI Ultra, dan beberapa perubahan v0.6.5 lain. Daftarnya di [BACKEND-PARITY.md](BACKEND-PARITY.md).
- Penyamaran identitas Claude Code yang ditambahkan 9router sengaja tidak ikut, dengan alasan yang sama seperti di "Tidak dikerjakan".

## Tidak dikerjakan

- **Peniruan sidik jari TLS Claude Code**, yang ditambahkan 9router di v0.5.131. Tujuannya menyamarkan klien, dan akun pengguna berisiko diblokir. Claude didukung lewat API key.
- **MITM**: butuh hak admin dan memasang sertifikat root di komputer pengguna.
- Cloud sync, pxpipe, SAML/OIDC baru, dan semua fitur tenant.

## Risiko

| Risiko | Penanganan |
|---|---|
| 9router berubah hampir setiap hari | Kunci ke satu versi referensi, naikkan sengaja dengan tes golden. |
| Provider langganan bisa melarang pemakaian lewat router | Tampilkan peringatan sebelum login OAuth. |
| Migrasi merusak data | Selalu backup, uji pada salinan dulu. |
| Tes hijau tapi aplikasi nyata gagal | Setiap tahap diuji dengan klien asli, bukan hanya tes otomatis. |
| Laravel Rust masih pra-1.0, versi minor bisa mengubah API | Versi dikunci di 0.5 dan dinaikkan dengan sengaja. Pemakaiannya dikumpulkan di `src/app.rs`. |
| Nama "9router" milik orang lain | Pakai nama AmbisRouter, sebut 9router hanya sebagai asal. |
