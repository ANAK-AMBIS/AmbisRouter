// Provider 9router yang login-nya belum bisa dijalankan di versi Rust, jadi tidak ditawarkan:
// - google-ai-plan masuk lewat aplikasi OAuth milik OpenCode dan butuh token DPoP.
// - chatgpt ("Sign in with ChatGPT") mendaftarkan klien OAuth baru per perangkat.
export const SKIPPED = new Set(["google-ai-plan", "chatgpt"]);
