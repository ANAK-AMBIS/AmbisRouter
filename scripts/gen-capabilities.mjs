// Generates crates/engine/assets/capabilities.json from the reference model tables:
// what each model can do (vision, reasoning, limits) and which thinking levels it accepts.
//
//   node scripts/gen-capabilities.mjs [--root <path to 9router checkout>]
//
// Only fields the Rust loader reads are kept, see crates/engine/src/capabilities.rs. Also writes what
// the reference answers for every catalog model, which crates/engine/tests/golden_capabilities.rs
// compares with the Rust answers.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const args = process.argv.slice(2);
const rootArg = args.indexOf("--root");
const REFERENCE_ROOT = rootArg >= 0
  ? path.resolve(args[rootArg + 1])
  : process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router";
const providersDir = path.join(REFERENCE_ROOT, "open-sse/providers");
const outFile = path.resolve("crates/engine/assets/capabilities.json");

const FIELDS = [
  "vision", "pdf", "reasoning", "thinkingFormat", "thinkingCanDisable", "thinkingRange",
  "thinkingEffortSupported", "thinkingLevels", "thinkingOffType", "forcedToolChoice", "contextWindow", "maxOutput",
];

const pick = (caps) => Object.fromEntries(FIELDS.filter((k) => caps[k] !== undefined).map((k) => [k, caps[k]]));
const pickAll = (table) => Object.fromEntries(Object.entries(table).map(([id, caps]) => [id, pick(caps)]));

const load = (file) => import(pathToFileURL(path.join(providersDir, file)).href);
const caps = await load("capabilities.js");
const codebuddy = await load("codebuddyCatalog.js");
const { AG_HELIUM_LEVELS } = await load("../config/models.js");
const { getThinkingLevels } = await load("thinkingLevels.js");

// The level tables are not exported, so evaluate a copy that does export them.
async function loadLevelTables() {
  const source = fs.readFileSync(path.join(providersDir, "thinkingLevels.js"), "utf8")
    .replace(/^import [^;]*;$/gm, "");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ambis-caps-"));
  const file = path.join(dir, "levels.mjs");
  fs.writeFileSync(file, `const AG_HELIUM_LEVELS = ${JSON.stringify(AG_HELIUM_LEVELS)};\n${source}\nexport { PATTERN_THINKING, FORMAT_LEVELS, CODEX_GPT_5_6_LEVELS };\n`);
  try {
    return await import(pathToFileURL(file).href);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
const levels = await loadLevelTables();

// CodeBuddy publishes its thinking levels per model, next to the capabilities.
function providerRows(provider, table) {
  const rows = pickAll(table);
  for (const [id, row] of Object.entries(rows)) {
    const own = codebuddy.getStaticCodeBuddyThinkingLevels(provider, id);
    if (own) row.thinkingLevels = own;
  }
  return rows;
}

const document = {
  models: pickAll(caps.MODEL_CAPABILITIES),
  providers: Object.fromEntries(
    Object.entries(caps.PROVIDER_CAPABILITIES).map(([id, table]) => [id, providerRows(id, table)]),
  ),
  patterns: caps.PATTERN_CAPABILITIES.map(({ pattern, caps: c }) => ({ pattern, caps: pick(c) })),
  levelPatterns: levels.PATTERN_THINKING.map(({ provider, pattern, levels: l }) => ({ provider, pattern, levels: l })),
  levelsByFormat: levels.FORMAT_LEVELS,
  maxEffortLevels: levels.CODEX_GPT_5_6_LEVELS,
};

// provider → model → [context, output, thinking format, flags, levels]
const { default: registry } = await load("registry/index.js");
const answer = (provider, model) => {
  const c = caps.getCapabilitiesForModel(provider, model);
  const flags = [c.vision && "v", c.pdf && "p", c.reasoning && "r", c.thinkingCanDisable && "d",
    c.thinkingEffortSupported && "e", c.forcedToolChoice !== false && "f"].filter(Boolean).join("");
  const levels = provider === "kiro" ? null : getThinkingLevels(provider, model);
  return [c.contextWindow, c.maxOutput, c.thinkingFormat || "", flags, levels ? levels.join(" ") : null];
};
const expected = Object.fromEntries([...registry].sort((a, b) => (a.id < b.id ? -1 : 1))
  .map((p) => [p.id, Object.fromEntries((p.models || []).map((m) => [m.id, answer(p.id, m.id)]))])
  .filter(([, models]) => Object.keys(models).length));
const lines = Object.entries(expected).map(([id, models]) => `${JSON.stringify(id)}: {\n${
  Object.entries(models).map(([m, row]) => `  ${JSON.stringify(m)}: ${JSON.stringify(row)}`).join(",\n")}\n}`);
fs.writeFileSync(path.resolve("crates/engine/tests/golden/capabilities.json"), `{\n${lines.join(",\n")}\n}\n`);

fs.writeFileSync(outFile, `${JSON.stringify(document, null, 1)}\n`);
console.log(`models ${Object.keys(document.models).length}, patterns ${document.patterns.length}, providers ${Object.keys(document.providers).length}, level patterns ${document.levelPatterns.length}`);
