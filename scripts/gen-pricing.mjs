// Generates crates/engine/assets/pricing.json (USD per 1M tokens) from the reference price tables.
//
//   node scripts/gen-pricing.mjs [--root <path to 9router checkout>]
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const args = process.argv.slice(2);
const rootArg = args.indexOf("--root");
const REFERENCE_ROOT = rootArg >= 0
  ? path.resolve(args[rootArg + 1])
  : process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router";
const table = await import(pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/providers/pricing.js")).href);

// [input, output, cache read, cache write]
const row = (r) => [r.input, r.output, r.cached || r.input, r.cache_creation || r.input];
const rows = (prices) => Object.fromEntries(Object.entries(prices).map(([id, r]) => [id, row(r)]));
const lines = (prices) => Object.entries(prices).map(([k, v]) => `    ${JSON.stringify(k)}: ${JSON.stringify(v)}`).join(",\n");

const providers = Object.fromEntries(Object.entries(table.PROVIDER_PRICING).map(([id, p]) => [id, rows(p)]));
const patterns = table.PATTERN_PRICING.map((p) => `    ${JSON.stringify([p.pattern, row(p.pricing)])}`).join(",\n");
const out = `{
  "providers": {\n${lines(providers)}\n  },
  "free": ${JSON.stringify(table.FREE_MODEL_NAMESPACES)},
  "models": {\n${lines(rows(table.MODEL_PRICING))}\n  },
  "patterns": [\n${patterns}\n  ]
}\n`;
JSON.parse(out);
fs.writeFileSync(path.resolve("crates/engine/assets/pricing.json"), out);
