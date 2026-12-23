// Node ESM loader hooks: meniru `resolve.alias` di tests/vitest.config.js referensi
// (`@/` → src/, `open-sse/` → open-sse/) plus resolusi ekstensi tanpa suffix dan
// bare import tanpa ekstensi, supaya scripts/golden.mjs bisa meng-import modul open-sse
// apa adanya tanpa bundler.
//
// Dipakai lewat `node --import ./scripts/lib/register-aliases.mjs`.
import { pathToFileURL } from "node:url";
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(
  process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router",
);

const ALIASES = [
  { find: /^@\/(.*)$/, replacement: (_match, rest) => path.join(ROOT, "src", rest) },
  { find: /^open-sse\/(.*)$/, replacement: (_match, rest) => path.join(ROOT, "open-sse", rest) },
  { find: /^open-sse$/, replacement: () => path.join(ROOT, "open-sse") },
];

// Referensi meng-import beberapa paket npm (undici, ajv, uuid). Repo referensi tidak punya
// node_modules di sini, jadi paket dicari di node_modules milik proyek ini (devDependency
// scripts/package.json). Jangan pernah menulis ke node_modules referensi.
const LOCAL_NODE_MODULES = path.resolve("scripts/node_modules");

const CANDIDATE_SUFFIXES = ["", ".js", ".mjs", "/index.js"];

function firstExisting(base) {
  for (const suffix of CANDIDATE_SUFFIXES) {
    const candidate = `${base}${suffix}`;
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
  }
  return null;
}

function fromUrl(url) {
  return url.startsWith("file:") ? new URL(url).pathname : null;
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

// Resolve `pkg` atau `pkg/subpath` terhadap LOCAL_NODE_MODULES.
function resolvePackage(specifier) {
  const segments = specifier.split("/");
  const nameLength = specifier.startsWith("@") ? 2 : 1;
  const packageName = segments.slice(0, nameLength).join("/");
  const subpath = segments.slice(nameLength).join("/");
  const packageDir = path.join(LOCAL_NODE_MODULES, packageName);
  const manifestPath = path.join(packageDir, "package.json");
  if (!fs.existsSync(manifestPath)) return null;

  if (subpath) {
    return firstExisting(path.join(packageDir, subpath));
  }

  const manifest = readJson(manifestPath);
  const exported = manifest.exports;
  if (typeof exported === "string") {
    return firstExisting(path.join(packageDir, exported));
  }
  if (exported && typeof exported === "object") {
    const root = exported["."] ?? exported;
    const branch = root?.node?.import ?? root?.import ?? (typeof root === "string" ? root : null);
    if (branch) return firstExisting(path.join(packageDir, branch));
  }
  for (const field of ["module", "main"]) {
    if (typeof manifest[field] === "string") {
      const resolved = firstExisting(path.join(packageDir, manifest[field]));
      if (resolved) return resolved;
    }
  }
  return firstExisting(path.join(packageDir, "index"));
}

export async function resolve(specifier, context, nextResolve) {
  for (const alias of ALIASES) {
    if (alias.find.test(specifier)) {
      const mapped = specifier.replace(alias.find, alias.replacement);
      const resolved = firstExisting(mapped);
      if (resolved) return { url: pathToFileURL(resolved).href, shortCircuit: true };
      throw new Error(`alias ${specifier} tidak menemukan file (${mapped})`);
    }
  }

  // Referensi menulis import relatif tanpa ekstensi; Node butuh ekstensi eksplisit.
  if ((specifier.startsWith("./") || specifier.startsWith("../")) && !path.extname(specifier)) {
    const parentPath = fromUrl(context.parentURL || "");
    if (parentPath) {
      const resolved = firstExisting(path.resolve(path.dirname(parentPath), specifier));
      if (resolved) return { url: pathToFileURL(resolved).href, shortCircuit: true };
    }
  }

  // Bare import pihak ketiga (undici/ajv/uuid): cari di node_modules proyek ini, termasuk
  // subpath seperti `ajv/dist/2020.js`. Resolusi mengikuti field `exports` lalu `module`
  // lalu `main`, karena banyak paket modern tidak menaruh entry di root folder.
  if (!specifier.startsWith("node:") && !specifier.startsWith("file:") && !specifier.startsWith(".")) {
    const resolved = resolvePackage(specifier);
    if (resolved) return { url: pathToFileURL(resolved).href, shortCircuit: true };
  }

  return nextResolve(specifier, context);
}

export async function load(url, context, nextLoad) {
  return nextLoad(url, context);
}
