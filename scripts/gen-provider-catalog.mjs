// Regenerate daftar provider dari source 9router lokal.
// Usage: node scripts/gen-provider-catalog.mjs [path/ke/9router]
import fs from "node:fs";
import path from "node:path";

const root = process.argv[2] || "C:/Users/Jeremi/Documents/9router/9router";
const dir = path.join(root, "open-sse/providers/registry");
const outFile = path.resolve("crates/shared/src/providers.rs");

const index = fs.readFileSync(path.join(dir, "index.js"), "utf8");
const files = [...new Set(
  [...index.matchAll(/^import\s+\w+\s+from\s+"\.\/([\w-]+\.js)";/gm)].map((m) => m[1])
)];

const one = (re, text) => text.match(re)?.[1] ?? "";
const quoted = (raw) => [...raw.matchAll(/["']([^"']+)["']/g)].map((m) => m[1]);
const list = (re, text) => quoted(one(re, text));

function block(text, key) {
  const at = text.indexOf(`${key}:`);
  if (at < 0) return "";
  const open = text.indexOf("{", at);
  if (open < 0) return "";
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}") {
      depth--;
      if (depth === 0) return text.slice(open, i + 1);
    }
  }
  return "";
}

function arrayBlock(text, key) {
  const at = text.indexOf(`${key}:`);
  if (at < 0) return "";
  const open = text.indexOf("[", at);
  if (open < 0) return "";
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    if (text[i] === "[") depth++;
    else if (text[i] === "]") {
      depth--;
      if (depth === 0) return text.slice(open, i + 1);
    }
  }
  return "";
}

function objects(raw) {
  const out = [];
  let depth = 0;
  let start = -1;
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] === "{") {
      if (depth === 0) start = i;
      depth++;
    } else if (raw[i] === "}") {
      depth--;
      if (depth === 0 && start >= 0) {
        out.push(raw.slice(start, i + 1));
        start = -1;
      }
    }
  }
  return out;
}

const esc = (s) => s.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
const arr = (xs) => `&[${xs.map((x) => `"${esc(x)}"`).join(", ")}]`;

const entries = [];
for (const file of files) {
  const text = fs.readFileSync(path.join(dir, file), "utf8");
  const id = one(/\bid:\s*["']([^"']+)["']/, text);
  if (!id) continue;
  const display = block(text, "display");
  const name = one(/\bname:\s*["']([^"']+)["']/, display) || id;
  const alias = one(/\buiAlias:\s*["']([^"']+)["']/, text) ||
    one(/\balias:\s*["']([^"']+)["']/, text) || id;
  const transport = block(text, "transport");
  const models = objects(arrayBlock(text, "models")).map((o) => {
    const mid = one(/\bid:\s*["']([^"']+)["']/, o);
    if (!mid) return null;
    return {
      id: mid,
      name: one(/\bname:\s*["']([^"']+)["']/, o) || mid,
      kind: one(/\b(?:kind|type):\s*["']([^"']+)["']/, o),
    };
  }).filter(Boolean);
  entries.push({
    id,
    name,
    alias,
    category: one(/\bcategory:\s*["']([^"']+)["']/, text) || "apikey",
    authType: one(/\bauthType:\s*["']([^"']+)["']/, text) || "apikey",
    authModes: list(/\bauthModes:\s*\[([^\]]*)\]/, text),
    baseUrl: one(/\bbaseUrl:\s*["']([^"']+)["']/, transport) ||
      one(/\bbaseUrl:\s*["']([^"']+)["']/, text),
    serviceKinds: list(/\bserviceKinds:\s*\[([^\]]*)\]/, text),
    hidden: /\bhidden:\s*true\b/.test(text),
    hasFree: /\bhasFree:\s*true\b/.test(text),
    priority: Number(one(/\bpriority:\s*(\d+)/, text) || 999),
    models,
  });
}

const body = entries.map((e) => `    ProviderPreset {
        id: "${esc(e.id)}",
        name: "${esc(e.name)}",
        alias: "${esc(e.alias)}",
        category: "${esc(e.category)}",
        auth_type: "${esc(e.authType)}",
        auth_modes: ${arr(e.authModes)},
        base_url: "${esc(e.baseUrl)}",
        service_kinds: ${arr(e.serviceKinds)},
        hidden: ${e.hidden},
        has_free: ${e.hasFree},
        priority: ${e.priority},
    },`).join("\n");

const modelMap = new Map();
for (const e of entries) {
  if (!e.models.length) continue;
  const key = e.alias || e.id;
  const list = modelMap.get(key) || [];
  for (const m of e.models) {
    if (!list.some((x) => x.id === m.id)) list.push(m);
  }
  modelMap.set(key, list);
}
const modelsBody = [...modelMap].map(([key, ms]) => `    ("${esc(key)}", &[
${ms.map((m) => `        ModelPreset { id: "${esc(m.id)}", name: "${esc(m.name)}", kind: "${esc(m.kind)}" },`).join("\n")}
    ]),`).join("\n");
const modelCount = [...modelMap.values()].reduce((n, ms) => n + ms.length, 0);

const rust = `// Auto-generated dari 9router registry. JANGAN edit manual.
// Regenerate: node scripts/gen-provider-catalog.mjs

#[derive(Clone, Copy, Debug)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub alias: &'static str,
    pub category: &'static str,
    pub auth_type: &'static str,
    pub auth_modes: &'static [&'static str],
    pub base_url: &'static str,
    pub service_kinds: &'static [&'static str],
    pub hidden: bool,
    pub has_free: bool,
    pub priority: u32,
}

pub static PRESETS: &[ProviderPreset] = &[
${body}
];

/// Semua provider yang ditampilkan 9router di halaman Add provider.
pub fn visible() -> impl Iterator<Item = &'static ProviderPreset> {
    PRESETS.iter().filter(|p| !p.hidden)
}

pub fn get(id_or_alias: &str) -> Option<&'static ProviderPreset> {
    PRESETS.iter().find(|p| p.id == id_or_alias || p.alias == id_or_alias)
}

#[derive(Clone, Copy, Debug)]
pub struct ModelPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: &'static str,
}

/// Katalog model dari registry 9router, keyed by provider alias.
pub static PROVIDER_MODELS: &[(&'static str, &'static [ModelPreset])] = &[
${modelsBody}
];

pub fn models_for(provider: &str) -> &'static [ModelPreset] {
    if let Some((_, ms)) = PROVIDER_MODELS.iter().find(|(k, _)| *k == provider) {
        return ms;
    }
    if let Some(p) = get(provider) {
        if let Some((_, ms)) = PROVIDER_MODELS.iter().find(|(k, _)| *k == p.alias) {
            return ms;
        }
    }
    &[]
}
`;

fs.writeFileSync(outFile, rust);
console.log(`wrote ${entries.length} presets, ${modelCount} models across ${modelMap.size} providers -> ${outFile}`);
