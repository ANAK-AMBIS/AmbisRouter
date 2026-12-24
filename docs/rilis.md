# Membuat rilis

## Sekali saja: kunci pembaruan

Setiap rilis ditandatangani. Aplikasi yang sudah terpasang hanya menerima versi baru yang tanda tangannya cocok dengan `release/update-key.pub`, yang tertanam di exe. Selama file itu kosong, alur rilis berhenti dengan pesan.

1. Buat pasangan kuncinya. Kunci rahasia ditulis di luar repo:

   ```powershell
   cargo run -p ambis-release -- keygen "$HOME\ambis-kunci-rilis.txt" release\update-key.pub
   ```

2. Di GitHub, buat environment `rilis` (Settings → Environments). Batasi ke tag `v*`, dan tambahkan diri sendiri sebagai reviewer kalau mau menyetujui setiap rilis.

3. Simpan kunci rahasia di environment itu:

   ```powershell
   Get-Content "$HOME\ambis-kunci-rilis.txt" | gh secret set UPDATE_SIGNING_KEY --env rilis
   ```

4. Simpan salinan `ambis-kunci-rilis.txt` di tempat aman seperti password manager, lalu hapus filenya. **Kalau kunci ini hilang, aplikasi yang sudah terpasang tidak bisa diperbarui dari dashboard lagi.** Kalau bocor, orang lain yang juga bisa mengubah halaman rilis dapat mengirim program ke semua pengguna.

5. Commit `release/update-key.pub`.

Opsional: secret `GEMINI_OAUTH_CLIENT_ID` dan `GEMINI_OAUTH_CLIENT_SECRET` untuk login Gemini CLI.

## Setiap rilis

1. Naikkan `version` di `Cargo.toml` paling atas, dan tambahkan bagian `## X.Y.Z` di `CHANGELOG.md`.
2. Kalau dependensi berubah, jalankan `node scripts/licenses.mjs`.
3. Commit, lalu dorong tag `vX.Y.Z`. GitHub membangun semua file, menandatanganinya, dan membuat **draf** rilis.
4. Coba installer dari draf itu, lalu terbitkan. Pengguna baru melihatnya setelah diterbitkan.

## Isi rilis

| File | Untuk |
|---|---|
| `AmbisRouter-Setup-X.Y.Z.exe` | Installer Windows, tanpa hak admin |
| `AmbisRouter-X.Y.Z-portable.zip` | Windows tanpa dipasang; datanya di folder yang sama |
| `AmbisRouter-X.Y.Z-linux-x86_64.tar.gz`, `…-macos-*.tar.gz` | Linux dan macOS, dijalankan dari terminal |
| `ambis-router-<target>` | Diunduh oleh pembaruan dari dashboard |
| `update.json`, `update.json.sig` | Versi, sidik jari file, dan tanda tangannya |

Exe-nya belum memakai sertifikat Authenticode, jadi Windows SmartScreen menampilkan peringatan pada unduhan pertama. Menghilangkannya butuh sertifikat berbayar.

## Mencoba di komputer sendiri

`.\scripts\package.ps1` membuat ketiga file Windows di folder `rilis\`. Butuh Node, Rust, dan Inno Setup 6.
