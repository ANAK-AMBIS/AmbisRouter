// Katalog dashboard: daftar provider, modelnya, dan alamat daftar model langsung, dari source 9router.
// Usage: node scripts/gen-provider-catalog.mjs [path/ke/9router]
// Output: crates/shared/assets/catalog.json
import fs from "node:fs";
import path from "node:path";
import { SKIPPED } from "./lib/skipped-providers.mjs";

const root = process.argv[2] || "C:/Users/Jeremi/Documents/9router/9router";
const dir = path.join(root, "open-sse/providers/registry");
const outFile = path.resolve("crates/shared/assets/catalog.json");

// Alamat daftar model yang dijawab dengan API key biasa (`src/lib/modelCatalog/discovery.js`).
// Provider yang `validateUrl`-nya sudah berupa daftar model tidak perlu ditulis di sini.
const MODELS_URLS = {
  "alicode": "https://coding.dashscope.aliyuncs.com/v1/models",
  "alicode-intl": "https://coding-intl.dashscope.aliyuncs.com/v1/models",
  "alims-intl": "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/models",
  "alitp-intl": "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1/models",
  "anthropic": "https://api.anthropic.com/v1/models?limit=1000",
  "ariaseta-router": "https://router.ariaseta.com/v1/models",
  "blackbox": "https://api.blackbox.ai/v1/models",
  "byteplus": "https://ark.ap-southeast.bytepluses.com/api/coding/v3/models",
  "gemini": "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000",
  "glm": "https://api.z.ai/api/paas/v4/models",
  "glm-cn": "https://open.bigmodel.cn/api/coding/paas/v4/models",
  "nibierouter": "https://router.nibie.app/v1/models",
  "openai": "https://api.openai.com/v1/models",
  "openrouter": "https://openrouter.ai/api/v1/models",
  "sumopod": "https://ai.sumopod.com/v1/models",
  "synthetic": "https://api.synthetic.new/openai/v1/models",
  "vercel-ai-gateway": "https://ai-gateway.vercel.sh/v1/models",
  "volcengine-ark": "https://ark.cn-beijing.volces.com/api/coding/v3/models",
  "wusrouter": "https://wusrouter.com/v1/models",
};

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
  {
    id: "sumopod",
    name: "SumoPod",
    alias: "sumopod",
    category: "apikey",
    authType: "apikey",
    authModes: ["apikey"],
    // Gateway OpenAI-compatible. Daftar model tidak diambil otomatis karena /v1/models butuh API key.
    baseUrl: "https://ai.sumopod.com/v1/chat/completions",
    serviceKinds: ["llm"],
    hidden: false,
    hasFree: false,
    priority: 50,
    models: [],
  },
  {
    id: "wusrouter",
    name: "WusRouter",
    alias: "wusrouter",
    category: "apikey",
    authType: "apikey",
    authModes: ["apikey"],
    // Gateway OpenAI-compatible (https://wusrouter.com/v1/models menjawab daftar model format OpenAI).
    // Daftar model sengaja dikosongkan: ambil lewat tombol ambil model di detail provider.
    baseUrl: "https://wusrouter.com/v1/chat/completions",
    serviceKinds: ["llm"],
    hidden: false,
    hasFree: true,
    priority: 50,
    models: [],
  },
  {
    id: "nibierouter",
    name: "NibieRouter",
    alias: "nibierouter",
    category: "apikey",
    authType: "apikey",
    authModes: ["apikey"],
    // Gateway OpenAI-compatible (https://router.nibie.app/v1/models menjawab daftar model tanpa API key).
    // Daftar model sengaja dikosongkan: ambil lewat tombol ambil model di detail provider.
    baseUrl: "https://router.nibie.app/v1/chat/completions",
    serviceKinds: ["llm", "embedding"],
    hidden: false,
    hasFree: true,
    priority: 50,
    models: [],
  },
  {
    id: "ariaseta-router",
    name: "Ariaseta Router",
    alias: "ariaseta",
    category: "apikey",
    authType: "apikey",
    authModes: ["apikey"],
    baseUrl: "https://router.ariaseta.com/v1/chat/completions",
    serviceKinds: ["llm", "embedding"],
    hidden: false,
    hasFree: false,
    priority: 50,
    models: [
      { id: "qwen3.7-plus", name: "qwen3.7-plus", kind: "" },
      { id: "qwen3.8-flash", name: "qwen3.8-flash", kind: "" },
      { id: "qwen3.8-max", name: "qwen3.8-max", kind: "" },
      { id: "qwen4-max", name: "qwen4-max", kind: "" },
      { id: "claude-haiku-4-5", name: "claude-haiku-4-5", kind: "" },
      { id: "claude-haiku-5-5", name: "claude-haiku-5-5", kind: "" },
      { id: "claude-sonnet-5", name: "claude-sonnet-5", kind: "" },
      { id: "claude-sonnet-5-5", name: "claude-sonnet-5-5", kind: "" },
      { id: "seed-2-0-code", name: "seed-2-0-code", kind: "" },
      { id: "seed-2-0-lite", name: "seed-2-0-lite", kind: "" },
      { id: "seed-2-0-mini", name: "seed-2-0-mini", kind: "" },
      { id: "seed-2-0-pro", name: "seed-2-0-pro", kind: "" },
      { id: "deepseek-flash", name: "deepseek-flash", kind: "" },
      { id: "deepseek-v4.1-flash-1017", name: "deepseek-v4.1-flash-1017", kind: "" },
      { id: "deepseek-v4.1-flash:fast", name: "deepseek-v4.1-flash:fast", kind: "" },
      { id: "deepseek-v4-flash", name: "deepseek-v4-flash", kind: "" },
      { id: "deepseek-v4-pro", name: "deepseek-v4-pro", kind: "" },
      { id: "gemini/gemini-3.1-flash-lite", name: "gemini/gemini-3.1-flash-lite", kind: "" },
      { id: "gemini/gemini-3.1-pro-preview", name: "gemini/gemini-3.1-pro-preview", kind: "" },
      { id: "gemini/gemini-3.5-flash", name: "gemini/gemini-3.5-flash", kind: "" },
      { id: "gemini/gemini-3.5-flash-lite", name: "gemini/gemini-3.5-flash-lite", kind: "" },
      { id: "gemini/gemini-3.7-flash", name: "gemini/gemini-3.7-flash", kind: "" },
      { id: "gemini/gemini-3.8-flash", name: "gemini/gemini-3.8-flash", kind: "" },
      { id: "gemini/gemini-3-flash-preview", name: "gemini/gemini-3-flash-preview", kind: "" },
      { id: "gemini/gemini-embedding-001", name: "gemini/gemini-embedding-001", kind: "embedding" },
      { id: "mimo-v2.6-flash", name: "mimo-v2.6-flash", kind: "" },
      { id: "mimo-v2.6-pro", name: "mimo-v2.6-pro", kind: "" },
      { id: "kimi-k3", name: "kimi-k3", kind: "" },
      { id: "deepseek-v4.1-flash:netra", name: "deepseek-v4.1-flash:netra", kind: "" },
      { id: "gpt-4.1", name: "gpt-4.1", kind: "" },
      { id: "gpt-4.1-mini", name: "gpt-4.1-mini", kind: "" },
      { id: "gpt-4o", name: "gpt-4o", kind: "" },
      { id: "gpt-4o-mini", name: "gpt-4o-mini", kind: "" },
      { id: "gpt-5", name: "gpt-5", kind: "" },
      { id: "gpt-5.4", name: "gpt-5.4", kind: "" },
      { id: "gpt-5.4-mini", name: "gpt-5.4-mini", kind: "" },
      { id: "gpt-5.4-nano", name: "gpt-5.4-nano", kind: "" },
      { id: "gpt-5.6-luna", name: "gpt-5.6-luna", kind: "" },
      { id: "gpt-5.6-sol", name: "gpt-5.6-sol", kind: "" },
      { id: "gpt-5.6-terra", name: "gpt-5.6-terra", kind: "" },
      { id: "gpt-5-mini", name: "gpt-5-mini", kind: "" },
      { id: "gpt-5-nano", name: "gpt-5-nano", kind: "" },
      { id: "gpt-6-luna", name: "gpt-6-luna", kind: "" },
      { id: "text-embedding-3-large", name: "text-embedding-3-large", kind: "embedding" },
      { id: "text-embedding-3-small", name: "text-embedding-3-small", kind: "embedding" },
      { id: "deepseek-v4.1-flash:night", name: "deepseek-v4.1-flash:night", kind: "" },
      { id: "deepseek-v4.1-flash-1017:tencent", name: "deepseek-v4.1-flash-1017:tencent", kind: "" },
      { id: "hy4-flash", name: "hy4-flash", kind: "" },
      { id: "jev-1.13.0", name: "jev-1.13.0", kind: "" },
      { id: "jev-1.14.0", name: "jev-1.14.0", kind: "" },
      { id: "grok-4.7", name: "grok-4.7", kind: "" },
      { id: "glm-5.2", name: "glm-5.2", kind: "" },
      { id: "glm-5.3", name: "glm-5.3", kind: "" },
      { id: "glm-5.3-flash", name: "glm-5.3-flash", kind: "" },
      { id: "glm-5.3-flash:fast", name: "glm-5.3-flash:fast", kind: "" },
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

function fromRegistry() {
  const index = fs.readFileSync(path.join(dir, "index.js"), "utf8");
  const files = [...new Set(
    [...index.matchAll(/^import\s+\w+\s+from\s+"\.\/([\w-]+\.js)";/gm)].map((m) => m[1])
  )];
  const entries = [];
  for (const file of files) {
    const text = fs.readFileSync(path.join(dir, file), "utf8");
    const id = one(/\bid:\s*["']([^"']+)["']/, text);
    if (!id || SKIPPED.has(id)) continue;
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
      validateUrl: one(/\bvalidateUrl:\s*["']([^"']+)["']/, transport),
      serviceKinds: list(/\bserviceKinds:\s*\[([^\]]*)\]/, text),
      hidden: /\bhidden:\s*true\b/.test(text),
      hasFree: /\bhasFree:\s*true\b/.test(text),
      priority: Number(one(/\bpriority:\s*(\d+)/, text) || 999),
      models,
    });
  }
  return entries;
}

const entries = fromRegistry();
if (entries.length < 100) throw new Error(`hanya ${entries.length} provider di ${dir}`);
mergeCustom(entries);

const models = {};
for (const { alias, id, models: list } of entries) {
  if (!list.length) continue;
  const own = (models[alias || id] ||= []);
  for (const { id, name, kind } of list) {
    if (!own.some((m) => m.id === id)) own.push(kind ? { id, name, kind } : { id, name });
  }
}
const presets = entries.map((e) => ({
  id: e.id,
  name: e.name,
  alias: e.alias,
  category: e.category,
  auth_type: e.authType,
  auth_modes: e.authModes,
  base_url: e.baseUrl,
  models_url: MODELS_URLS[e.id] || (/\/(models|tags)$/.test(e.validateUrl) ? e.validateUrl : ""),
  service_kinds: e.serviceKinds,
  hidden: e.hidden,
  has_free: e.hasFree,
  priority: e.priority,
}));
for (const id of Object.keys(MODELS_URLS)) {
  if (!presets.some((p) => p.id === id)) throw new Error(`MODELS_URLS: provider ${id} tidak ada`);
}

// Satu provider atau model per baris, supaya perubahan data mudah dibaca di git.
const lines = (rows) => rows.map((row) => JSON.stringify(row)).join(",\n");
const byProvider = Object.entries(models).map(([key, list]) => `${JSON.stringify(key)}: [\n${lines(list)}\n]`);
fs.mkdirSync(path.dirname(outFile), { recursive: true });
fs.writeFileSync(outFile, `{\n"presets": [\n${lines(presets)}\n],\n"models": {\n${byProvider.join(",\n")}\n}\n}\n`);
const count = Object.values(models).reduce((n, list) => n + list.length, 0);
console.log(`${presets.length} provider, ${count} model, ${presets.filter((p) => p.models_url).length} dengan daftar langsung`);
