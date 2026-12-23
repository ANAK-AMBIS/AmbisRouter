// Generates crates/engine/assets/capabilities.json from the reference model tables:
// what each model can do (vision, reasoning, limits) and which thinking levels it accepts.
//
//   node scripts/gen-capabilities.mjs [--root <path to 9router checkout>]
//
// Only fields the Rust loader reads are kept, see crates/engine/src/capabilities.rs.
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
  "thinkingEffortSupported", "thinkingOffType", "forcedToolChoice", "contextWindow", "maxOutput",
];

const pick = (caps) => Object.fromEntries(FIELDS.filter((k) => caps[k] !== undefined).map((k) => [k, caps[k]]));
const pickAll = (table) => Object.fromEntries(Object.entries(table).map(([id, caps]) => [id, pick(caps)]));

const caps = await import(pathToFileURL(path.join(providersDir, "capabilities.js")).href);

// The level tables are not exported, so evaluate a copy that does export them.
async function loadLevelTables() {
  const source = fs.readFileSync(path.join(providersDir, "thinkingLevels.js"), "utf8")
    .replace(/^import .*$/gm, "");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ambis-caps-"));
  const file = path.join(dir, "levels.mjs");
  fs.writeFileSync(file, `${source}\nexport { PATTERN_THINKING, FORMAT_LEVELS, CODEX_GPT_5_6_LEVELS };\n`);
  try {
    return await import(pathToFileURL(file).href);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
const levels = await loadLevelTables();

const document = {
  models: pickAll(caps.MODEL_CAPABILITIES),
  providers: Object.fromEntries(
    Object.entries(caps.PROVIDER_CAPABILITIES).map(([id, table]) => [id, pickAll(table)]),
  ),
  patterns: caps.PATTERN_CAPABILITIES.map(({ pattern, caps: c }) => ({ pattern, caps: pick(c) })),
  levelPatterns: levels.PATTERN_THINKING.map(({ provider, pattern, levels: l }) => ({ provider, pattern, levels: l })),
  levelsByFormat: levels.FORMAT_LEVELS,
  maxEffortLevels: levels.CODEX_GPT_5_6_LEVELS,
};

fs.writeFileSync(outFile, `${JSON.stringify(document, null, 1)}\n`);
console.log(`models ${Object.keys(document.models).length}, patterns ${document.patterns.length}, providers ${Object.keys(document.providers).length}, level patterns ${document.levelPatterns.length}`);
