// Kumpulkan lisensi 9router, pustaka Rust di dalam exe, dan pustaka dashboard ke satu berkas yang
// ikut tertanam di exe (`/licenses.txt`). Jalankan setelah dependensi berubah.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const root = path.join(import.meta.dirname, '..');
const out = path.join(root, 'web', 'static', 'licenses.txt');
const isLicense = (name) => /^(licen[cs]e|copying|notice|unlicense|copyright)/i.test(name);

function texts(dir, declared) {
  const files = fs.readdirSync(dir).filter((name) => isLicense(name) && fs.statSync(path.join(dir, name)).isFile());
  if (declared) files.push(path.relative(dir, path.resolve(dir, declared)));
  return [...new Set(files)].sort().map((name) => fs.readFileSync(path.join(dir, name), 'utf8').replaceAll('\r\n', '\n').trim());
}

// Semua target rilis, supaya hasilnya sama di komputer mana pun dibuat.
const targets = ['x86_64-pc-windows-gnu', 'x86_64-unknown-linux-gnu', 'aarch64-apple-darwin', 'x86_64-apple-darwin'];
const metadata = JSON.parse(
  execFileSync(
    'cargo',
    ['metadata', '--format-version', '1', '--locked', '--features', 'desktop,vendored-tls', ...targets.flatMap((t) => ['--filter-platform', t])],
    { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 },
  ),
);
const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
const used = new Set();
const visit = (id) => {
  if (used.has(id)) return;
  used.add(id);
  for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((kind) => kind.kind === null)) visit(dep.pkg);
};
visit(metadata.packages.find((pkg) => pkg.name === 'ambis-router').id);

const packages = metadata.packages
  .filter((pkg) => used.has(pkg.id) && pkg.source)
  .map((pkg) => ({
    title: `${pkg.name} ${pkg.version} (${pkg.license ?? 'lihat teks'})`,
    url: pkg.repository,
    texts: texts(path.dirname(pkg.manifest_path), pkg.license_file),
  }));
// Kode C OpenSSL ikut di exe Linux (fitur vendored-tls), padahal paketnya dependensi build.
const openssl = metadata.packages.find((pkg) => pkg.name === 'openssl-src');
packages.push({
  title: `OpenSSL ${openssl.version.split('+')[1]} (Apache-2.0), hanya di exe Linux`,
  url: 'https://github.com/openssl/openssl',
  texts: texts(path.join(path.dirname(openssl.manifest_path), 'openssl')),
});
const svelte = path.join(root, 'web', 'node_modules', 'svelte');
const { version } = JSON.parse(fs.readFileSync(path.join(svelte, 'package.json'), 'utf8'));
packages.push({ title: `svelte ${version} (MIT)`, url: 'https://github.com/sveltejs/svelte', texts: texts(svelte) });

// Banyak pustaka memakai teks yang persis sama; cukup ditulis sekali.
const groups = new Map();
const bare = [];
for (const pkg of packages) {
  if (!pkg.texts.length) bare.push(pkg);
  for (const text of pkg.texts) groups.set(text, [...(groups.get(text) ?? []), pkg.title]);
}
const line = '='.repeat(80);
const sections = [
  'AmbisRouter memuat kode dari proyek-proyek di bawah ini.\nKode sumber setiap pustaka Rust ada di https://crates.io/crates/<nama>/<versi>.',
  `${line}\n9router (https://github.com/decolua/9router)\nKatalog provider, terjemahan format, dan perilaku router diterjemahkan dari sini.\n${line}\n\n` +
    fs.readFileSync(path.join(root, 'docs', '9router-LICENSE.txt'), 'utf8').replaceAll('\r\n', '\n').trim(),
  ...[...groups].map(([text, titles]) => `${line}\n${[...new Set(titles)].sort().join('\n')}\n${line}\n\n${text}`),
  `${line}\nPaketnya tidak menyertakan teks lisensi\n${line}\n\n` + bare.map((pkg) => `${pkg.title} ${pkg.url ?? ''}`).sort().join('\n'),
];
fs.writeFileSync(out, `${sections.join('\n\n')}\n`);
console.log(`${packages.length} pustaka, ${groups.size} teks, ${bare.length} tanpa teks → ${path.relative(root, out)} (${Math.round(fs.statSync(out).size / 1024)} KB)`);
