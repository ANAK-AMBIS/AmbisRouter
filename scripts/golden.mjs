// Generator fixture golden dari referensi.
//
// Vitest di repo referensi tidak bisa dijalankan murni offline (paket belum ter-install),
// jadi fixture diambil langsung dari modul ESM open-sse dengan Node — jalur import yang
// sama, tanpa transformasi. Setiap fixture menyimpan input, panggilan translator, dan
// output final; test Rust di `crates/engine/tests/golden.rs` membandingkan output kita
// dengan `expected` yang sama.
//
//   node --import ./scripts/lib/register-aliases.mjs scripts/golden.mjs [opsi]
//     --only <substring>   hanya case yang id-nya memuat substring
//     --root <path>        lokasi checkout 9router
//     --dry                tampilkan hasil tanpa menulis file
//     --list               tampilkan id case yang dikenal lalu keluar
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const args = process.argv.slice(2);
const flag = (name) => {
  const at = args.indexOf(name);
  return at >= 0 ? args[at + 1] : undefined;
};
const REFERENCE_ROOT = path.resolve(
  flag("--root") || process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router",
);
const ONLY = flag("--only");
const DRY = args.includes("--dry");
const LIST = args.includes("--list");
const CASES_DIR = path.resolve("crates/engine/tests/golden/cases");
const EXPECTED_DIR = path.resolve("crates/engine/tests/golden/expected");

// ---------- body contoh per format ----------

// Body OpenAI yang menutup text, image base64, tool_call, tool_result, dan system.
function openaiBody() {
  return {
    messages: [
      { role: "system", content: "You are helpful." },
      {
        role: "user",
        content: [
          { type: "text", text: "What's in this image?" },
          { type: "image_url", image_url: { url: "data:image/png;base64,IMGDATA", detail: "high" } },
        ],
      },
      {
        role: "assistant",
        content: "",
        tool_calls: [
          { id: "call_1", type: "function", function: { name: "get_weather", arguments: '{"city":"NYC"}' } },
        ],
      },
      { role: "tool", tool_call_id: "call_1", content: "sunny" },
    ],
    tools: [
      {
        type: "function",
        function: {
          name: "get_weather",
          description: "Get weather",
          parameters: {
            type: "object",
            properties: { city: { type: "string" } },
            required: ["city"],
          },
        },
      },
    ],
    temperature: 0.7,
  };
}

function claudeBody() {
  return {
    system: [{ type: "text", text: "You are helpful." }],
    messages: [
      {
        role: "user",
        content: [
          { type: "text", text: "What's in this image?" },
          { type: "image", source: { type: "base64", media_type: "image/png", data: "IMGDATA" } },
        ],
      },
      {
        role: "assistant",
        content: [{ type: "tool_use", id: "call_1", name: "get_weather", input: { city: "NYC" } }],
      },
      {
        role: "user",
        content: [{ type: "tool_result", tool_use_id: "call_1", content: "sunny" }],
      },
    ],
    tools: [
      {
        name: "get_weather",
        description: "Get weather",
        input_schema: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
      },
    ],
    temperature: 0.7,
    max_tokens: 1024,
  };
}

function geminiBody() {
  return {
    contents: [
      {
        role: "user",
        parts: [
          { text: "What's in this image?" },
          { inlineData: { mime_type: "image/png", data: "IMGDATA" } },
        ],
      },
      { role: "model", parts: [{ functionCall: { name: "get_weather", args: { city: "NYC" } } }] },
      { role: "user", parts: [{ functionResponse: { name: "get_weather", response: { result: "sunny" } } }] },
    ],
    systemInstruction: { parts: [{ text: "You are helpful." }] },
    tools: [
      {
        functionDeclarations: [
          {
            name: "get_weather",
            description: "Get weather",
            parameters: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
          },
        ],
      },
    ],
    generationConfig: { temperature: 0.7 },
  };
}

function responsesBody() {
  return {
    instructions: "You are helpful.",
    input: [
      {
        type: "message",
        role: "user",
        content: [{ type: "input_text", text: "What's in this image?" }],
      },
      {
        type: "function_call",
        call_id: "call_1",
        name: "get_weather",
        arguments: '{"city":"NYC"}',
      },
      { type: "function_call_output", call_id: "call_1", output: "sunny" },
    ],
    tools: [
      {
        type: "function",
        name: "get_weather",
        description: "Get weather",
        parameters: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
      },
    ],
    temperature: 0.7,
  };
}

function antigravityBody() {
  return {
    request: {
      model: "claude-sonnet-4.5",
      systemInstruction: { parts: [{ text: "You are helpful." }] },
      contents: [
        { role: "user", parts: [{ text: "What's in this image?" }] },
        { role: "model", parts: [{ text: "It is sunny." }] },
        { role: "user", parts: [{ text: "Thanks" }] },
      ],
      generationConfig: { temperature: 0.7 },
    },
  };
}

// ---------- definisi case ----------

const REQUEST_CASES = [
  // Kelima case ini adalah port langsung dari tests/translator/golden-request.test.js.
  {
    id: "request-openai-to-claude-full-body",
    from: "openai",
    to: "claude",
    model: "claude-opus-4-6",
    provider: "claude",
    credentials: { apiKey: "sk-x" },
    body: openaiBody,
  },
  {
    id: "request-openai-to-claude-reasoning-effort",
    from: "openai",
    to: "claude",
    model: "claude-opus-4-6",
    provider: "anthropic",
    credentials: { apiKey: "sk-x" },
    body: () => ({ messages: [{ role: "user", content: "hi" }], reasoning_effort: "high" }),
  },
  {
    id: "request-openai-to-gemini-full-body",
    from: "openai",
    to: "gemini",
    model: "gemini-3-pro",
    provider: "gemini",
    credentials: { apiKey: "k" },
    body: openaiBody,
  },
  {
    id: "request-openai-to-gemini-cli-tool-config",
    from: "openai",
    to: "gemini-cli",
    model: "gemini-3.1-pro-preview",
    provider: "gemini-cli",
    credentials: { accessToken: "t", projectId: "p" },
    body: () => ({
      messages: [{ role: "user", content: "Call add with 7 and 35." }],
      tools: [
        {
          type: "function",
          function: {
            name: "add",
            description: "Add two numbers",
            parameters: {
              type: "object",
              properties: { a: { type: "number" }, b: { type: "number" } },
              required: ["a", "b"],
            },
          },
        },
      ],
      reasoning_effort: "high",
      max_tokens: 128,
    }),
  },
  {
    id: "request-openai-to-kiro-full-body",
    from: "openai",
    to: "kiro",
    model: "claude-sonnet-4.5",
    provider: "kiro",
    credentials: { accessToken: "t" },
    body: openaiBody,
  },

  // Pasangan arah balik dan format native lain. Body disesuaikan dengan format asal supaya
  // translator benar-benar dipanggil (bukan dianggap body OpenAI yang salah format).
  {
    id: "request-claude-to-openai-full-body",
    from: "claude",
    to: "openai",
    model: "gpt-4o",
    provider: "openai",
    credentials: { apiKey: "sk-x" },
    body: claudeBody,
  },
  {
    id: "request-gemini-to-openai-full-body",
    from: "gemini",
    to: "openai",
    model: "gpt-4o",
    provider: "openai",
    credentials: { apiKey: "sk-x" },
    body: geminiBody,
  },
  {
    id: "request-openai-responses-to-openai-full-body",
    from: "openai-responses",
    to: "openai",
    model: "gpt-4o",
    provider: "openai",
    credentials: { apiKey: "sk-x" },
    body: responsesBody,
  },
  {
    id: "request-openai-to-openai-responses-full-body",
    from: "openai",
    to: "openai-responses",
    model: "gpt-5-codex",
    provider: "codex",
    credentials: { accessToken: "t" },
    body: openaiBody,
  },
  {
    id: "request-antigravity-to-openai-full-body",
    from: "antigravity",
    to: "openai",
    model: "gpt-4o",
    provider: "openai",
    credentials: { apiKey: "sk-x" },
    body: antigravityBody,
  },
  {
    id: "request-openai-to-ollama-full-body",
    from: "openai",
    to: "ollama",
    model: "llama3.1",
    provider: "ollama",
    credentials: {},
    body: openaiBody,
  },
  {
    id: "request-openai-to-commandcode-full-body",
    from: "openai",
    to: "commandcode",
    model: "commandcode",
    provider: "commandcode",
    credentials: { apiKey: "sk-x" },
    body: openaiBody,
  },
  {
    id: "request-openai-to-cursor-full-body",
    from: "openai",
    to: "cursor",
    model: "cursor",
    provider: "cursor",
    credentials: { accessToken: "t" },
    body: openaiBody,
  },
];

// ---------- eksekusi ----------

// Sama dengan `clean()` di tests/translator/golden-request.test.js: buang field dinamis.
function clean(body) {
  const serialized = JSON.stringify(body, (key, value) => {
    if (key === "_toolNameMap" || key === "conversationId" || key === "_clientSessionId") return undefined;
    // Folder kerja mesin yang menjalankan skrip ini, bukan bagian dari kontrak.
    if (key === "workingDir") return "/workspace";
    return value;
  }).replace(/Current time is [^"\\]+/g, "Current time is <TS>");
  return JSON.parse(serialized);
}

function describeError(error) {
  return `${error?.name || "Error"}: ${error?.message || String(error)}`;
}

const pairKey = (from, to) => `${from}:${to}`;

async function loadReference() {
  const { translateRequest } = await import(
    pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/index.js")).href
  );
  const { FORMATS } = await import(
    pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/formats.js")).href
  );

  // index.js memakai require() sehingga register() side-effect tidak jalan di ESM;
  // sama seperti tests/translator/registerAll.js, kita import modulnya langsung.
  const registered = new Set();
  for (const sub of ["request", "response"]) {
    const dir = path.join(REFERENCE_ROOT, "open-sse/translator", sub);
    if (!fs.existsSync(dir)) continue;
    for (const file of fs.readdirSync(dir).filter((f) => f.endsWith(".js"))) {
      await import(pathToFileURL(path.join(dir, file)).href);
    }
  }
  return { translateRequest, FORMATS, registered };
}

function resolvedFormats(reference, testCase) {
  const pick = (name) => {
    const key = name.toUpperCase().replace(/-/g, "_");
    return reference.FORMATS[key] ?? name;
  };
  return { from: pick(testCase.from), to: pick(testCase.to) };
}

async function runRequestCase(testCase, reference) {
  const body = testCase.body();
  const { from, to } = resolvedFormats(reference, testCase);
  const input = {
    from,
    to,
    model: testCase.model,
    provider: testCase.provider,
    stream: testCase.stream !== false,
    credentials: testCase.credentials ?? {},
    body,
  };
  let output;
  try {
    output = reference.translateRequest(
      from,
      to,
      input.model,
      JSON.parse(JSON.stringify(body)),
      input.stream,
      input.credentials,
      input.provider,
    );
  } catch (error) {
    return { input, expected: { error: describeError(error) } };
  }

  // Translator yang tidak mendaftarkan pasangan ini akan meneruskan body apa adanya
  // (`translator/index.js` mengembalikan body). Fixture seperti itu tidak mengunci apa pun
  // untuk Rust, jadi ditandai dan dilewati.
  const unchanged = JSON.stringify(clean(output).body ?? clean(output)) === JSON.stringify(clean(input.body));
  if (unchanged) {
    return { input, expected: { skipped: "pasangan tidak terdaftar di referensi (body diteruskan apa adanya)" } };
  }
  return { input, expected: { ok: clean(output) } };
}

function referenceVersion() {
  try {
    return JSON.parse(fs.readFileSync(path.join(REFERENCE_ROOT, "package.json"), "utf8")).version;
  } catch {
    return "unknown";
  }
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

if (LIST) {
  for (const testCase of REQUEST_CASES) console.log(testCase.id);
  process.exit(0);
}

const reference = await loadReference();
const results = [];

for (const testCase of REQUEST_CASES) {
  if (ONLY && !testCase.id.includes(ONLY)) continue;
  const { input, expected } = await runRequestCase(testCase, reference);
  results.push({ testCase, input, expected });
}

if (DRY) {
  for (const { testCase, expected } of results) {
    const verdict = expected.ok ? "ok" : expected.skipped ? `skipped: ${expected.skipped}` : `error: ${expected.error}`;
    console.log(`${testCase.id}: ${verdict}`);
  }
  process.exit(0);
}

let ok = 0;
let skipped = 0;
let errored = 0;
for (const { testCase, input, expected } of results) {
  const payload = {
    id: testCase.id,
    kind: "request",
    generatedBy: "scripts/golden.mjs",
    source: { referenceVersion: referenceVersion() },
    input,
    expected,
  };
  writeJson(path.join(CASES_DIR, `${testCase.id}.json`), payload);
  writeJson(path.join(EXPECTED_DIR, `${testCase.id}.json`), expected);
  if (expected.ok) ok += 1;
  else if (expected.skipped) skipped += 1;
  else errored += 1;
}

console.log(`cases: ${results.length} (ok=${ok}, skipped=${skipped}, error=${errored})`);
console.log(`wrote ${path.relative(process.cwd(), CASES_DIR)} and ${path.relative(process.cwd(), EXPECTED_DIR)}`);
for (const { testCase, expected } of results) {
  if (!expected.ok) console.log(`  ${expected.skipped ? "SKIP" : "ERR "} ${testCase.id}: ${expected.skipped ?? expected.error}`);
}
console.log(`pair keys: ${results.map((r) => pairKey(r.input.from, r.input.to)).join(", ")}`);
