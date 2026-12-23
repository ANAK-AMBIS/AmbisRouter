// Salin metadata index crates.io ke cache cargo lokal.
//
// `cargo` tidak bisa TLS ke crates.io di mesin ini (schannel: SEC_E_NO_CREDENTIALS), tetapi
// Node bisa. Skrip ini mengambil baris index untuk tiap crate lalu menuliskannya dalam format
// cache index yang dibaca cargo, sehingga `cargo build --offline` bisa me-resolve versi.
//
// Tarball `.crate` yang belum ada di cache lokal tetap perlu diunduh (lihat `--verify`):
// cargo akan melaporkan crate mana yang kurang.
//
//   node scripts/sync-cargo-index.mjs <crate> [<crate>...] [--verify]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";

const args = process.argv.slice(2);
const VERIFY = args.includes("--verify");
const names = args.filter((arg) => !arg.startsWith("--"));
if (names.length === 0) {
  console.error("pakai: node scripts/sync-cargo-index.mjs <crate> [<crate>...] [--verify]");
  process.exit(2);
}

const CARGO_HOME = process.env.CARGO_HOME || path.join(os.homedir(), ".cargo");
const INDEX_ROOT = path.join(CARGO_HOME, "registry", "index", "index.crates.io-1949cf8c6b5b557f");
const CACHE_ROOT = path.join(CARGO_HOME, "registry", "cache", "index.crates.io-1949cf8c6b5b557f");

// Cargo memakai path "1/<name>" (1 huruf), "2/<name>" (2 huruf), "3/<huruf pertama>/<name>"
// (3 huruf), dan "<ab>/<cd>/<name>" untuk nama yang lebih panjang.
function indexPath(name) {
  const lower = name.toLowerCase();
  if (lower.length === 1) return path.join("1", lower);
  if (lower.length === 2) return path.join("2", lower);
  if (lower.length === 3) return path.join("3", lower[0], lower);
  return path.join(lower.slice(0, 2), lower.slice(2, 4), lower);
}

async function fetchIndex(name) {
  const response = await fetch(`https://index.crates.io/${indexPath(name)}`, {
    headers: { "user-agent": "ambis-router-dev (cargo index sync)" },
  });
  if (!response.ok) throw new Error(`${name}: HTTP ${response.status}`);
  const body = await response.text();
  const versions = body.trim().split("\n").map((line) => JSON.parse(line));
  return { body, versions, etag: response.headers.get("etag") ?? "" };
}

// Format .cache cargo: u8 version, u32 index_format_version (LE), etag, NUL, versi index
// per-konten, NUL, lalu isi index apa adanya.
function encodeCacheEntry(body, etag) {
  const version = Buffer.alloc(1);
  version.writeUInt8(3, 0);
  const formatVersion = Buffer.alloc(4);
  formatVersion.writeUInt32LE(2, 0);
  return Buffer.concat([
    version,
    formatVersion,
    Buffer.from(etag, "utf8"),
    Buffer.from([0]),
    Buffer.from("", "utf8"),
    Buffer.from([0]),
    Buffer.from(body, "utf8"),
  ]);
}

const summary = [];
for (const name of names) {
  const { body, versions, etag } = await fetchIndex(name);
  const relative = indexPath(name);
  const cacheFile = path.join(INDEX_ROOT, ".cache", relative);
  const rawFile = path.join(INDEX_ROOT, relative);
  fs.mkdirSync(path.dirname(cacheFile), { recursive: true });
  fs.mkdirSync(path.dirname(rawFile), { recursive: true });
  fs.writeFileSync(cacheFile, encodeCacheEntry(body, etag));
  fs.writeFileSync(rawFile, body);

  const latest = versions.at(-1);
  const required = latest.deps.filter((dep) => dep.kind === "normal" && !dep.optional);
  summary.push({ name, versions: versions.length, latest: latest.vers, required: required.length });

  if (VERIFY) {
    const missing = versions.filter((entry) => {
      const tarball = path.join(CACHE_ROOT, `${name}-${entry.vers}.crate`);
      return !fs.existsSync(tarball);
    });
    if (missing.length) {
      summary.at(-1).missingTarballs = `${missing.length}/${versions.length}`;
    }
  }
}

for (const row of summary) {
  const missing = row.missingTarballs ? ` tarball-missing=${row.missingTarballs}` : "";
  console.log(`${row.name}: versions=${row.versions} latest=${row.latest} direct-deps=${row.required}${missing}`);
}

// Sidik jari isi index, berguna untuk memastikan repo yang di-cache memang yang kita maksud.
const digest = crypto
  .createHash("sha256")
  .update(summary.map((row) => `${row.name}@${row.latest}`).join("\n"))
  .digest("hex")
  .slice(0, 12);
console.log(`index synced into ${INDEX_ROOT} (digest ${digest})`);
