// Regenerate daftar provider dari source 9router lokal.
// Usage: node scripts/gen-provider-catalog.mjs [path/ke/9router]
// Outputs: crates/shared/src/providers.rs + web/src/lib/catalog.generated.ts
import fs from "node:fs";
import path from "node:path";

const root = process.argv[2] || "C:/Users/Jeremi/Documents/9router/9router";
const dir = path.join(root, "open-sse/providers/registry");
const rustFile = path.resolve("crates/shared/src/providers.rs");
const tsFile = path.resolve("web/src/lib/catalog.generated.ts");

// Provider yang tidak ada di registry 9router tapi ditambahkan manual di sini.
// Dicocokkan lewat `id`; entri registry dengan id yang sama selalu menang.
const CUSTOM_PRESETS = [
  {
    id: "workbuddy",
    name: "WorkBuddy",
    alias: "wbai",
    category: "oauth",
    authType: "apikey",
    authModes: ["oauth", "apikey"],
    // Sama seperti codebuddy-intl, hanya domain gateway-nya beda.
    baseUrl: "https://www.workbuddy.ai/v2/chat/completions",
    serviceKinds: [],
    hidden: false,
    hasFree: false,
    priority: 90,
    models: [
      { id: "glm-5.2", name: "GLM-5.2", kind: "" },
      { id: "glm-5.1", name: "GLM-5.1", kind: "" },
      { id: "glm-5.0", name: "GLM-5.0", kind: "" },
      { id: "glm-5.0-turbo", name: "GLM-5.0-Turbo", kind: "" },
      { id: "glm-5v-turbo", name: "GLM-5v-Turbo", kind: "" },
      { id: "glm-4.7", name: "GLM-4.7", kind: "" },
      { id: "minimax-m3", name: "MiniMax-M3", kind: "" },
      { id: "minimax-m2.7", name: "MiniMax-M2.7", kind: "" },
      { id: "kimi-k2.7", name: "Kimi-K2.7-Code", kind: "" },
      { id: "kimi-k2.6", name: "Kimi-K2.6", kind: "" },
      { id: "kimi-k2.5", name: "Kimi-K2.5", kind: "" },
      { id: "hy3-preview", name: "Hy3 Preview", kind: "" },
      { id: "deepseek-v4-pro", name: "DeepSeek-V4-Pro", kind: "" },
      { id: "deepseek-v4.1-flash", name: "DeepSeek-V4.1-Flash", kind: "" },
      { id: "deepseek-v3-2-volc", name: "DeepSeek-V3.2", kind: "" },
    ],
  },
];

function mergeCustom(entries) {
  const seen = new Set(entries.map((e) => e.id));
  for (const preset of CUSTOM_PRESETS) {
    if (seen.has(preset.id)) continue;
    entries.push({ ...preset, authModes: [...preset.authModes], serviceKinds: [...preset.serviceKinds], models: preset.models.map((m) => ({ ...m })) });
  }
  return entries;
}

const one = (re, text) => text.match(re)?.[1] ?? "";
const quoted = (raw) => [...raw.matchAll(/["']([^"']+)["']/g)].map((m) => m[1]);
const list = (re, text) => quoted(one(re, text));
const unesc = (s) => s.replace(/\\(["\\])/g, "$1");
const str = (s) => JSON.stringify(s);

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

function staticSection(text, marker) {
  const at = text.indexOf(marker);
  if (at < 0) return "";
  const end = text.indexOf("];", at + marker.length);
  return end < 0 ? text.slice(at) : text.slice(at, end);
}

function fromRegistry() {
  const index = fs.readFileSync(path.join(dir, "index.js"), "utf8");
  const files = [...new Set(
    [...index.matchAll(/^import\s+\w+\s+from\s+"\.\/([\w-]+\.js)";/gm)].map((m) => m[1])
  )];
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
  return entries;
}

function fromRust() {
  if (!fs.existsSync(rustFile)) return [];
  const text = fs.readFileSync(rustFile, "utf8");
  const entries = objects(staticSection(text, "pub static PRESETS")).map((o) => {
    const id = unesc(one(/\bid:\s*"((?:[^"\\]|\\.)*)"/, o));
    if (!id) return null;
    return {
      id,
      name: unesc(one(/\bname:\s*"((?:[^"\\]|\\.)*)"/, o)) || id,
      alias: unesc(one(/\balias:\s*"((?:[^"\\]|\\.)*)"/, o)) || id,
      category: unesc(one(/\bcategory:\s*"((?:[^"\\]|\\.)*)"/, o)) || "apikey",
      authType: unesc(one(/\bauth_type:\s*"((?:[^"\\]|\\.)*)"/, o)) || "apikey",
      authModes: list(/\bauth_modes:\s*&?\[([^\]]*)\]/, o),
      baseUrl: unesc(one(/\bbase_url:\s*"((?:[^"\\]|\\.)*)"/, o)),
      serviceKinds: list(/\bservice_kinds:\s*&?\[([^\]]*)\]/, o),
      hidden: /\bhidden:\s*true\b/.test(o),
      hasFree: /\bhas_free:\s*true\b/.test(o),
      priority: Number(one(/\bpriority:\s*(\d+)/, o) || 999),
      models: [],
    };
  }).filter(Boolean);

  const modelMap = new Map();
  const modelsText = staticSection(text, "pub static PROVIDER_MODELS");
  for (const m of modelsText.matchAll(/\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*&\[([\s\S]*?)\]\)/g)) {
    const key = unesc(m[1]);
    const cur = modelMap.get(key) || [];
    for (const b of m[2].matchAll(/ModelPreset\s*\{([^}]*)\}/g)) {
      const mid = unesc(one(/\bid:\s*"((?:[^"\\]|\\.)*)"/, b[1]));
      if (!mid || cur.some((x) => x.id === mid)) continue;
      cur.push({
        id: mid,
        name: unesc(one(/\bname:\s*"((?:[^"\\]|\\.)*)"/, b[1])) || mid,
        kind: unesc(one(/\bkind:\s*"((?:[^"\\]|\\.)*)"/, b[1])),
      });
    }
    modelMap.set(key, cur);
  }
  for (const e of entries) e.models = modelMap.get(e.alias) || [];
  return entries;
}

let source = "9router registry";
let entries = [];
try {
  entries = fromRegistry();
} catch (e) {
  console.warn(`registry unavailable (${e.message}); falling back to ${rustFile}`);
}
if (!entries.length) {
  entries = fromRust();
  source = "generated rust catalog";
}
mergeCustom(entries);
if (!entries.length) throw new Error("no provider presets found in registry or rust catalog");

const esc = (s) => s.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
const arr = (xs) => `&[${xs.map((x) => `"${esc(x)}"`).join(", ")}]`;

const body = entries.map((e) => `${e.id === "workbuddy" ? `    // Hand-added, bukan dari 9router registry: backend sama dengan codebuddy-intl,
    // hanya domain gateway-nya beda (workbuddy.ai). Dipertahankan saat regenerate
    // lewat CUSTOM_PRESETS di scripts/gen-provider-catalog.mjs.
` : ""}    ProviderPreset {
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
  const mlist = modelMap.get(key) || [];
  for (const m of e.models) {
    if (!mlist.some((x) => x.id === m.id)) mlist.push(m);
  }
  modelMap.set(key, mlist);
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

const tsPresets = entries.map((e) => `  {
    id: ${str(e.id)},
    name: ${str(e.name)},
    alias: ${str(e.alias)},
    category: ${str(e.category)},
    auth_type: ${str(e.authType)},
    auth_modes: [${e.authModes.map(str).join(", ")}],
    base_url: ${str(e.baseUrl)},
    service_kinds: [${e.serviceKinds.map(str).join(", ")}],
    hidden: ${e.hidden},
    has_free: ${e.hasFree},
    priority: ${e.priority},
  },`).join("\n");

const tsModels = [...modelMap].map(([key, ms]) => `  ${str(key)}: [
${ms.map((m) => `    { id: ${str(m.id)}, name: ${str(m.name)}, kind: ${str(m.kind)} },`).join("\n")}
  ],`).join("\n");

const ts = `// Auto-generated dari 9router registry. JANGAN edit manual.
// Regenerate: node scripts/gen-provider-catalog.mjs

export type ProviderPreset = {
  id: string;
  name: string;
  alias: string;
  category: string;
  auth_type: string;
  auth_modes: string[];
  base_url: string;
  service_kinds: string[];
  hidden: boolean;
  has_free: boolean;
  priority: number;
};

export type ModelPreset = { id: string; name: string; kind: string };

export const PRESETS: ProviderPreset[] = [
${tsPresets}
];

export const PROVIDER_MODELS: Record<string, ModelPreset[]> = {
${tsModels}
};

const hasModels = (key: string): boolean =>
  Object.prototype.hasOwnProperty.call(PROVIDER_MODELS, key);

/** Semua provider yang ditampilkan 9router di halaman Add provider. */
export function visiblePresets(): ProviderPreset[] {
  return PRESETS.filter((p) => !p.hidden);
}

/** Katalog model, keyed by alias with id lookup like Rust models_for. */
export function modelsFor(provider: string): ModelPreset[] {
  if (hasModels(provider)) return PROVIDER_MODELS[provider];
  const preset = PRESETS.find((p) => p.id === provider || p.alias === provider);
  if (preset && hasModels(preset.alias)) return PROVIDER_MODELS[preset.alias];
  return [];
}
`;

// ponytail: skip identical rewrite so an unchanged catalog does not churn the out-of-scope rust file.
if (!fs.existsSync(rustFile) || fs.readFileSync(rustFile, "utf8") !== rust) {
  fs.writeFileSync(rustFile, rust);
}
fs.mkdirSync(path.dirname(tsFile), { recursive: true });
fs.writeFileSync(tsFile, ts);
console.log(`source: ${source}`);
console.log(`wrote ${entries.length} presets, ${modelCount} models across ${modelMap.size} providers`);
console.log(`  rust -> ${rustFile}`);
console.log(`  ts   -> ${tsFile}`);
