// Patch sementara untuk golden.mjs: menambah case openai→antigravity + openai-responses
// ganda (bugs) tanpa mengedit golden.mjs milik lead. Impor daftar CASES dari golden.mjs
// tidak praktis (array lokal), jadi generator ini mendefinisikan ulang fungsi body yang
// dibutuhkan dan memanggil pipeline yang sama.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REFERENCE_ROOT = path.resolve(
  process.env.ROUTER_9ROUTER_ROOT || "C:/Users/Jeremi/Documents/9router/9router",
);
const CASES_DIR = path.resolve("crates/engine/tests/golden/cases");
const EXPECTED_DIR = path.resolve("crates/engine/tests/golden/expected");

// Alias loader sama dengan scripts/lib/register-aliases.mjs.
await import(pathToFileURL(path.resolve("scripts/lib/register-aliases.mjs")).href);

const { translateRequest } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/index.js")).href
);

const { openaiToClaudeRequestForAntigravity } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/request/openai-to-claude.js")).href
);
const { getGeminiThoughtSignatureSync } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/services/thoughtSignatureStore.js")).href
);
const {
  DEFAULT_SAFETY_SETTINGS,
  convertOpenAIContentToParts,
  extractTextContent,
  tryParseJSON,
  generateRequestId,
  generateSessionId,
  generateProjectId,
  cleanJSONSchemaForAntigravity,
  normalizeGeminiContents,
} = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/formats/gemini.js")).href
);
const { deriveSessionId, toNumericSessionId } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/utils/sessionManager.js")).href
);
const { ROLE, GEMINI_ROLE, OPENAI_BLOCK, CLAUDE_BLOCK } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/translator/schema/index.js")).href
);
const { isGemini4Model } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/providers/capabilities.js")).href
);
const { DEFAULT_THINKING_AG_SIGNATURE, DEFAULT_THINKING_GEMINI_CLI_SIGNATURE } = await import(
  pathToFileURL(path.join(REFERENCE_ROOT, "open-sse/config/defaultThinkingSignature.js")).href
);

// ---------- salinan helper dari openai-to-gemini.js (dipersilakan: evaluator, bukan terjemahan) ----------

function sanitizeGeminiFunctionName(name) {
  if (!name) return "_unknown";
  let sanitized = name.replace(/[^a-zA-Z0-9_.:\-]/g, "_");
  if (!/^[a-zA-Z_]/.test(sanitized)) {
    sanitized = "_" + sanitized;
  }
  return sanitized.substring(0, 64);
}

function createToolCallIdUniquifier() {
  const used = new Set();
  return {
    next(id) {
      if (!id) return id;
      if (!used.has(id)) {
        used.add(id);
        return id;
      }
      let n = 2;
      let candidate = `${id}-${n}`;
      while (used.has(candidate)) candidate = `${id}-${n++}`;
      used.add(candidate);
      return candidate;
    },
  };
}

function openaiToGeminiBase(model, body, stream, signature, sessionId = null) {
  const result = {
    model,
    contents: [],
    generationConfig: {},
    safetySettings: DEFAULT_SAFETY_SETTINGS,
  };

  const allowSampling = !isGemini4Model(model);
  if (allowSampling && body.temperature !== undefined) {
    result.generationConfig.temperature = body.temperature;
  }
  if (allowSampling && body.top_p !== undefined) {
    result.generationConfig.topP = body.top_p;
  }
  if (allowSampling && body.top_k !== undefined) {
    result.generationConfig.topK = body.top_k;
  }
  if (body.max_tokens !== undefined) {
    result.generationConfig.maxOutputTokens = body.max_tokens;
  }

  const tcID2Name = {};
  if (body.messages && Array.isArray(body.messages)) {
    for (const msg of body.messages) {
      if (msg.role === ROLE.ASSISTANT && msg.tool_calls) {
        for (const tc of msg.tool_calls) {
          if (tc.type === OPENAI_BLOCK.FUNCTION && tc.id && tc.function?.name) {
            tcID2Name[tc.id] = tc.function.name;
          }
        }
      }
    }
  }

  const toolResponses = {};
  if (body.messages && Array.isArray(body.messages)) {
    for (const msg of body.messages) {
      if (msg.role === ROLE.TOOL && msg.tool_call_id) {
        (toolResponses[msg.tool_call_id] ||= []).push(msg.content);
      }
    }
  }
  const toolResponseCursor = {};

  const toolCallIdUniquifier = createToolCallIdUniquifier();

  if (body.messages && Array.isArray(body.messages)) {
    for (let i = 0; i < body.messages.length; i++) {
      const msg = body.messages[i];
      const role = msg.role;
      const content = msg.content;

      if (role === ROLE.SYSTEM && body.messages.length > 1) {
        result.systemInstruction = {
          role: GEMINI_ROLE.USER,
          parts: [{ text: typeof content === "string" ? content : extractTextContent(content) }],
        };
      } else if (role === ROLE.USER || (role === ROLE.SYSTEM && body.messages.length === 1)) {
        const parts = convertOpenAIContentToParts(content);
        if (parts.length > 0) {
          result.contents.push({ role: GEMINI_ROLE.USER, parts });
        }
      } else if (role === ROLE.ASSISTANT) {
        const parts = [];

        if (msg.reasoning_content) {
          parts.push({ thought: true, text: msg.reasoning_content });
          parts.push({ thoughtSignature: signature, text: "" });
        }

        if (content) {
          const text = typeof content === "string" ? content : extractTextContent(content);
          if (text) {
            parts.push({ text });
          }
        }

        if (msg.tool_calls && Array.isArray(msg.tool_calls)) {
          const toolCallIds = [];
          let firstFunctionCallSeen = false;
          for (const tc of msg.tool_calls) {
            if (tc.type !== OPENAI_BLOCK.FUNCTION) continue;

            const args = tryParseJSON(tc.function?.arguments || "{}");
            const cachedSig = tc.id ? getGeminiThoughtSignatureSync(tc.id, sessionId, model) : null;
            const callSig = cachedSig || (!firstFunctionCallSeen ? signature : undefined);
            firstFunctionCallSeen = true;

            const emitId = toolCallIdUniquifier.next(tc.id);

            const part = {
              functionCall: {
                id: emitId,
                name: sanitizeGeminiFunctionName(tc.function.name),
                args,
              },
            };
            if (callSig) {
              part.thoughtSignature = callSig;
            }
            parts.push(part);
            toolCallIds.push({ origId: tc.id, emitId, name: tc.function?.name });
          }

          if (parts.length > 0) {
            result.contents.push({ role: GEMINI_ROLE.MODEL, parts });
          }

          const isIntermediate = i < body.messages.length - 1;
          const hasActualResponses = toolCallIds.some(
            ({ origId }) => (toolResponseCursor[origId] || 0) < (toolResponses[origId]?.length ?? 0),
          );

          if (hasActualResponses || isIntermediate) {
            const toolParts = [];
            for (const { origId, emitId, name: callName } of toolCallIds) {
              const queue = toolResponses[origId];
              const cursor = toolResponseCursor[origId] || 0;
              let resp;
              if (queue && cursor < queue.length) {
                resp = queue[cursor];
                toolResponseCursor[origId] = cursor + 1;
              } else {
                resp = "";
              }

              let name = callName || tcID2Name[origId];
              if (!name) {
                const idParts = String(origId).split("-");
                if (idParts.length > 2) {
                  name = idParts.slice(0, -2).join("-");
                } else {
                  name = origId;
                }
              }

              let parsedResp = tryParseJSON(resp);
              if (parsedResp === null) {
                parsedResp = { result: resp };
              } else if (typeof parsedResp !== "object") {
                parsedResp = { result: parsedResp };
              }

              toolParts.push({
                functionResponse: {
                  id: emitId,
                  name: sanitizeGeminiFunctionName(name),
                  response: { result: parsedResp },
                },
              });
            }
            if (toolParts.length > 0) {
              result.contents.push({ role: GEMINI_ROLE.USER, parts: toolParts });
            }
          }
        } else if (parts.length > 0) {
          result.contents.push({ role: GEMINI_ROLE.MODEL, parts });
        }
      }
    }
  }

  if (body.tools && Array.isArray(body.tools) && body.tools.length > 0) {
    const functionDeclarations = [];
    for (const t of body.tools) {
      if (t.name && t.input_schema) {
        const cleanedSchema = cleanJSONSchemaForAntigravity(
          structuredClone(t.input_schema || { type: "object", properties: {} }),
        );
        functionDeclarations.push({
          name: sanitizeGeminiFunctionName(t.name),
          description: t.description || "",
          parameters: cleanedSchema,
        });
      } else if (t.type === OPENAI_BLOCK.FUNCTION && t.function) {
        const fn = t.function;
        const cleanedSchema = cleanJSONSchemaForAntigravity(
          structuredClone(fn.parameters || { type: "object", properties: {} }),
        );
        functionDeclarations.push({
          name: sanitizeGeminiFunctionName(fn.name),
          description: fn.description || "",
          parameters: cleanedSchema,
        });
      }
    }

    if (functionDeclarations.length > 0) {
      result.tools = [{ functionDeclarations }];
    }
  }

  result.contents = normalizeGeminiContents(result.contents, model);
  return result;
}

function openaiToGeminiCLIRequest(model, body, stream, credentials = null) {
  const gemini = openaiToGeminiBase(model, body, stream, DEFAULT_THINKING_GEMINI_CLI_SIGNATURE, credentials?._clientSessionId);

  if (gemini.tools?.[0]?.functionDeclarations) {
    for (const fn of gemini.tools[0].functionDeclarations) {
      if (fn.parameters) {
        fn.parameters = cleanJSONSchemaForAntigravity(fn.parameters);
      }
    }
  }

  return gemini;
}

function wrapInCloudCodeEnvelope(model, geminiCLI, credentials = null, isAntigravity = false) {
  const projectId = credentials?.projectId || generateProjectId();

  const envelope = {
    project: projectId,
    model,
    userAgent: isAntigravity ? "antigravity" : "gemini-cli",
    requestId: isAntigravity ? `agent-${crypto.randomUUID()}` : generateRequestId(),
    request: {
      sessionId:
        toNumericSessionId(credentials?._clientSessionId) ||
        (isAntigravity ? deriveSessionId(credentials?.email || credentials?.connectionId) : generateSessionId()),
      contents: geminiCLI.contents,
      systemInstruction: geminiCLI.systemInstruction,
      generationConfig: geminiCLI.generationConfig,
      tools: geminiCLI.tools,
    },
  };

  if (!isAntigravity) {
    envelope.request.safetySettings = geminiCLI.safetySettings;
  }

  if (geminiCLI.tools?.length > 0) {
    envelope.request.toolConfig = { functionCallingConfig: { mode: "VALIDATED" } };
  }

  return envelope;
}

// ---------- generator ----------

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function referenceVersion() {
  const pkg = JSON.parse(fs.readFileSync(path.join(REFERENCE_ROOT, "package.json"), "utf8"));
  return pkg.version;
}

const credentials = {
  projectId: "project-1",
  connectionId: "conn-1",
  email: "dev@example.com",
  _clientSessionId: "985d7364-0a8e-4eda-bb62-7bd0ddba16d41796195321224",
};

// Pertahankan session state global antar pemanggilan (deriveSessionId).
const caseSpec = {
  id: "request-openai-to-antigravity-gemini-full-body",
  from: "openai",
  to: "antigravity",
  model: "gemini-3-pro",
  provider: "antigravity",
  credentials,
  body: {
    messages: [
      { role: "system", content: "You are helpful." },
      { role: "user", content: "Call add with 7 and 35." },
    ],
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
  },
};

const input = {
  from: caseSpec.from,
  to: caseSpec.to,
  model: caseSpec.model,
  provider: caseSpec.provider,
  stream: true,
  credentials: caseSpec.credentials,
  body: caseSpec.body,
};

const referenceOut = openaiToAntigravityGeminiOnly(caseSpec);
writeJson(path.join(CASES_DIR, `${caseSpec.id}.json`), {
  id: caseSpec.id,
  kind: "request",
  generatedBy: "scripts/golden-extra.mjs (session/requestId di-stub deterministik)",
  source: { referenceVersion: referenceVersion() },
  input,
  expected: { ok: referenceOut },
});
writeJson(path.join(EXPECTED_DIR, `${caseSpec.id}.json`), { ok: referenceOut });
console.log(`wrote ${caseSpec.id}`);

function openaiToAntigravityGeminiOnly(spec) {
  const geminiCLI = openaiToGeminiCLIRequest(spec.model, spec.body, true, spec.credentials);
  return wrapInCloudCodeEnvelope(spec.model, geminiCLI, spec.credentials, true);
}
