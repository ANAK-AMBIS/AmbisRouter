// Generates crates/engine/assets/registry.json from the reference provider registry.
//
//   node scripts/gen-registry.mjs [--root <path to 9router checkout>]
//
// The reference keeps one JS module per provider under open-sse/providers/registry/.
// We import them with a throwaway ESM loader (their own node_modules are not needed:
// every registry module only imports from ../shared.js and ../capabilities.js) and
// serialize the resulting plain objects. Rust never parses JS.
//
// Determinism: the JSON is written with sorted provider ids and stable key order so a
// regeneration without source changes produces a byte-identical file.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { SKIPPED } from "./lib/skipped-providers.mjs";

const args = process.argv.slice(2);
const rootArg = args.indexOf("--root");
const REFERENCE_ROOT = rootArg >= 0
  ? path.resolve(args[rootArg + 1])
  : process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router";

const registryDir = path.join(REFERENCE_ROOT, "open-sse/providers/registry");
const outFile = path.resolve("crates/engine/assets/registry.json");
const modelsOutFile = path.resolve("crates/engine/assets/provider-models.json");

// Fields the Rust loader understands. Anything else would be dead weight in the binary.
// Keep this list in sync with crates/engine/src/registry.rs.
const PROVIDER_FIELDS = [
  "id", "priority", "alias", "aliases", "uiAlias", "display", "category",
  "transport", "transports", "models", "features", "serviceKinds", "oauth",
  "noAuth", "passthroughModels", "stallTimeoutMs", "quirks", "hidden", "hasFree",
  "authType", "authModes", "forceStreaming", "requiresStreaming",
];

// Display is only used by the Svelte dashboard; keep the keys it actually renders.
const DISPLAY_FIELDS = ["name", "icon", "color", "textIcon", "website", "notice", "description", "category"];

// Transport carries the routing contract: base url, wire format, static headers, quirks.
const TRANSPORT_FIELDS = [
  "baseUrl", "format", "headers", "urlSuffix", "validateUrl", "quirks",
  "reasoningInject", "auth", "timeoutMs", "proxy", "forceStream", "thinkingFormat", "retry",
];

function pick(source, fields) {
  const out = {};
  if (!source || typeof source !== "object") return out;
  for (const key of fields) {
    if (source[key] !== undefined) out[key] = source[key];
  }
  return out;
}

// Drop functions and other non-serializable values; registry entries are data-only but a
// future provider may attach a helper, and JSON.stringify would silently drop it anyway.
function plain(value) {
  return JSON.parse(JSON.stringify(value, (_k, v) => (typeof v === "function" ? undefined : v)));
}

function normalizeTransport(transport) {
  const t = pick(plain(transport), TRANSPORT_FIELDS);
  if (t.quirks) t.quirks = plain(t.quirks);
  return t;
}

function normalizeModel(model) {
  const m = pick(plain(model), [
    "id", "name", "upstreamModelId", "kind", "type", "capabilities", "contextWindow",
    "maxOutput", "maxTokens", "isDefault", "deprecated", "tags", "modality",
    "targetFormat", "supportedFormats", "thinkingLevels",
  ]);
  return m;
}

function normalizeProvider(entry) {
  const p = pick(plain(entry), PROVIDER_FIELDS);
  if (p.display) p.display = pick(p.display, DISPLAY_FIELDS);
  if (p.transport) p.transport = normalizeTransport(p.transport);
  if (Array.isArray(p.transports)) p.transports = p.transports.map(normalizeTransport);
  if (Array.isArray(p.models)) p.models = p.models.map(normalizeModel);
  return p;
}

function readRegistryFiles() {
  const index = fs.readFileSync(path.join(registryDir, "index.js"), "utf8");
  const files = [...new Set(
    [...index.matchAll(/^import\s+\w+\s+from\s+"\.\/([\w.-]+\.js)";/gm)].map((m) => m[1]),
  )];
  if (!files.length) throw new Error(`no registry imports found in ${registryDir}/index.js`);
  return files;
}

async function loadProviders(files) {
  const providers = [];
  const failures = [];
  for (const file of files) {
    const url = pathToFileURL(path.join(registryDir, file)).href;
    try {
      const mod = await import(url);
      const entry = mod.default;
      if (!entry?.id) throw new Error("module has no default export with an id");
      if (SKIPPED.has(entry.id)) continue;
      providers.push(normalizeProvider(entry));
    } catch (error) {
      failures.push({ file, error: error.message });
    }
  }
  return { providers, failures };
}

// The reference also exposes a derived model catalog (open-sse/config/providerModels.js).
// We mirror only its shape: { providerIdOrAlias: [modelId, ...] } is rebuilt from registry
// entries so aliases resolve identically without importing providerModels.js (which pulls
// in the whole config tree).
function buildModelIndex(providers) {
  const byAlias = {};
  for (const provider of [...providers].sort((a, b) => a.id.localeCompare(b.id))) {
    const models = (provider.models || []).map((m) => m.id).filter(Boolean);
    if (!models.length) continue;
    const key = provider.uiAlias || provider.alias || provider.id;
    byAlias[key] = modes(models);
    for (const alias of provider.aliases || []) {
      if (!byAlias[alias]) byAlias[alias] = modes(models);
    }
  }
  return byAlias;
}

function modes(list) {
  return [...new Set(list)];
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const text = `${JSON.stringify(value, null, 2)}\n`;
  if (fs.existsSync(file) && fs.readFileSync(file, "utf8") === text) return false;
  fs.writeFileSync(file, text);
  return true;
}

const files = readRegistryFiles();
const { providers, failures } = await loadProviders(files);
if (!providers.length) throw new Error("imported 0 providers; check --root");

providers.sort((a, b) => a.id.localeCompare(b.id));

const referenceVersion = (() => {
  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(REFERENCE_ROOT, "package.json"), "utf8"));
    return pkg.version || "unknown";
  } catch {
    return "unknown";
  }
})();

const document = {
  generatedFrom: {
    referenceVersion,
    registryFiles: files.length,
  },
  providers,
};

// Aset ini masuk repo publik; rahasia klien OAuth tidak boleh ikut.
if (/GOCSPX-/.test(JSON.stringify(document))) throw new Error("registry memuat client secret Google");

const wrote = writeJson(outFile, document);
const wroteModels = writeJson(modelsOutFile, buildModelIndex(providers));

if (failures.length) {
  console.warn(`skipped ${failures.length} registry module(s):`);
  for (const failure of failures) console.warn(`  ${failure.file}: ${failure.error}`);
}

console.log(`providers: ${providers.length} (from ${files.length} registry files)`);
console.log(`models:    ${providers.reduce((n, p) => n + (p.models?.length || 0), 0)}`);
console.log(`${wrote ? "wrote" : "unchanged"} ${path.relative(process.cwd(), outFile)}`);
console.log(`${wroteModels ? "wrote" : "unchanged"} ${path.relative(process.cwd(), modelsOutFile)}`);
