// Hand-made inputs for functions the test suite never calls directly, and line
// based mutations for the text filters. `golden.mjs` adds them to the recorded
// calls.
import { readFileSync } from "node:fs";

const hash = (i) => (i * 2654435761 >>> 0).toString(16).padStart(8, "0").repeat(5);
const gitLog = (n, graph = "") => Array.from({ length: n }, (_, i) => [
  `${graph}commit ${hash(i + 1)}${i % 7 ? "" : " (HEAD -> main, origin/main)"}`, `${graph}Author: Dev ${i % 3} <dev${i % 3}@example.com>`,
  `${graph}Date:   Mon Jan ${1 + (i % 28)} 10:00:00 2026 +0700`, graph.trimEnd(), `${graph}    feat: change number ${i} é😀`, graph.trimEnd(),
  ...(i % 2 ? [`${graph}    longer body line`, graph.trimEnd()] : []), ...(i % 5 ? [] : [` src/a${i}.js | 3 ++-`, ` ${i} files changed, 2 insertions(+), 1 deletion(-)`]),
  ...(i % 11 ? [] : ["diff --git a/x b/x", "@@ -1 +1 @@", "-a", "+b"]),
].join("\n")).join("\n");
const TEXTS = [
  gitLog(3), gitLog(40), gitLog(120), gitLog(12, "* "), gitLog(12, "| * "),
  Array.from({ length: 260 }, (_, i) => `${i % 4 ? "* " : "| * "}${hash(i).slice(0, 8)} fix: subject ${i}`).join("\n"),
  Array.from({ length: 30 }, (_, i) => `${hash(i).slice(0, 7)} subject ${i}`).join("\n") + "\n|\\\n| |\n|/\n",
  "On branch main\nYour branch is up to date.\n\nChanges to be committed:\n  (use \"git restore\")\n\tnew file:   a.txt\n\trenamed:    b.txt -> c.txt\n\nChanges not staged for commit:\n\tmodified:   d.txt\n\tdeleted:    e.txt\n\tboth modified:   f.txt\n\nUntracked files:\n\tg.txt\n",
  "## main...origin/main\nM  a.js\n M b.js\nMM c.js\nUU d.js\n?? e.js\nR  f.js -> g.js\n",
  "total 48\ndrwxr-xr-x  5 u g  4096 Jan 10 10:00 src\n-rw-r--r--  1 u g 12345 Jan 10 2025 a.js\n-rw-r--r--  1 u g 2345678 Jan 10 10:00 b.tar.gz\nlrwxrwxrwx  1 u g 7 Jan 10 10:00 link -> a.js\n-rw-r--r--  1 u g 12 Jan 10 10:00 .env\ndrwxr-xr-x  5 u g  4096 Jan 10 10:00 node_modules\n",
  ".\n├── a\n│   └── b.js\n└── c.js\n\n2 directories, 2 files\n",
  "Result of search in '/x' (total 12 files):\n" + Array.from({ length: 40 }, (_, i) => `- src/d${i % 23}/f${i}.js`).join("\n"),
  Array.from({ length: 300 }, (_, i) => `${String(i + 1).padStart(6)}|const v${i} = ${i};`).join("\n"),
  Array.from({ length: 300 }, (_, i) => `line ${i % 3 ? i : "same"}`).join("\n"),
  Array.from({ length: 90 }, (_, i) => `src/d${i % 25}/f${i}.js:${i + 1}:  const x = ${i}; // é`).join("\n"),
  Array.from({ length: 60 }, (_, i) => `./d${i % 25}/f${i}.js`).join("\n"),
  "npm warn deprecated a@1: x\nnpm warn deprecated b@1: x\nnpm warn deprecated c@1: x\nnpm warn deprecated d@1: x\nnpm ERR! code E1\nadded 12 packages in 3s\n4 vulnerabilities (1 low)\n",
  "   Compiling a v1.0\n   Compiling b v1.0\nerror[E0308]: mismatched types\n  --> src/a.rs:1:2\n   |\n1  | let x = 1;\n   |     ^\n\nwarning: unused\n  --> src/b.rs:2:2\n   = note: x\n\n    Finished dev in 2s\n",
  "diff --git a/x.js b/x.js\n--- a/x.js\n+++ b/x.js\n@@ -1,3 +1,9 @@\n ctx\n+a\n-b\n ctx\n\\ No newline at end of file\n" + Array.from({ length: 150 }, (_, i) => `+new ${i}`).join("\n"),
];
// A list the way models.dev has it, made of the models known here with other
// limits and spellings.
const { entries: ENTRIES, names: UPSTREAM } = JSON.parse(readFileSync(new URL("../crates/core/data/catalog.json", import.meta.url), "utf8"));
const CATALOGS = [0, 1, 2].map((turn) => {
  const all = {};
  ENTRIES.forEach(({ provider, model, current }, i) => {
    const id = (i + turn) % 3 ? UPSTREAM[provider] || provider : provider;
    const name = [model, `Org/${model.toUpperCase()}`, `${model}:free`, `a/b/${model}:1:2`][(i + turn) % 4];
    const input = [["text"], ["text", "image"], ["pdf", "audio"], ["video", "x", "text"], [], undefined][(i * 7 + turn) % 6];
    const factor = [1, 1.05, 1.2, 0.5, 0, 1.1][(i * 5 + turn) % 6];
    const limit = i % 13 ? { context: current.contextWindow * factor, output: i % 5 ? current.maxOutput * factor : undefined } : undefined;
    ((all[id] ??= { id, name: "X", models: {} }).models)[name] = { id: name, modalities: input && { input, output: ["text"] }, limit, reasoning: [true, false, undefined][i % 3] };
  });
  return { ...all, fremd: { models: { "auto": { modalities: { input: ["image"] } } } }, leer: { models: {} }, ohne: {} };
});
const URLS = ["http://localhost:8787", "http://localhost:8787/", "https://u:p@h.example/base/?k=1&t=secret#frag", "not a url?x=1#y", "//u:p@host/a?b", "", "http://h/a/b//", "https://h.example:443/x y?z=ü"];
const MODELS = ["deepseek-v3", "DeepSeek-R1", "deepseek/deepseek-chat", "muse-spark-1.3", "MUSE-SPARK", "gpt-5", "", "models/x"];
const OAI = { model: "m", stream: true, max_tokens: 100, temperature: 0.5, messages: [
  { role: "system", content: "sys" }, { role: "user", content: [{ type: "text", text: "hi" }, { type: "image_url", image_url: { url: "data:image/png;base64,AAAA" } }] },
  { role: "assistant", content: "ok", reasoning_content: "think", tool_calls: [{ id: "call_1", type: "function", function: { name: "get_weather", arguments: "{\"city\":\"x\"}" } }] },
  { role: "tool", tool_call_id: "call_1", content: "{\"t\":1}" }, { role: "user", content: "go on" },
], tools: [{ type: "function", function: { name: "get_weather", description: "d", parameters: { type: "object", properties: { city: { type: ["string", "null"] } }, required: ["city"] } } }], reasoning_effort: "high" };
const GEMINI = { contents: [
  { role: "user", parts: [{ text: "hi" }, { inlineData: { mimeType: "image/png", data: "AAAA" } }] },
  { role: "model", parts: [{ text: "hmm", thought: true }, { functionCall: { id: "c1", name: "f", args: { a: 1 } }, thoughtSignature: "s" }] },
  { role: "user", parts: [{ functionResponse: { id: "c1", name: "f", response: { result: { ok: true } } } }] },
], systemInstruction: { parts: [{ text: "sys" }] }, tools: [{ functionDeclarations: [{ name: "f", description: "d", parameters: { type: "OBJECT", properties: { a: { type: "INTEGER" } } } }] }], generationConfig: { maxOutputTokens: 10, temperature: 1, thinkingConfig: { thinkingBudget: 1000, includeThoughts: true } } };
const RESPONSES = { model: "m", instructions: "be brief", input: [
  { type: "message", role: "user", content: [{ type: "input_text", text: "hi" }, { type: "input_image", image_url: "https://x/y.png" }] },
  { type: "reasoning", summary: [{ type: "summary_text", text: "t" }] }, { type: "function_call", call_id: "c1", name: "f", arguments: "{}" },
  { type: "function_call_output", call_id: "c1", output: "done" }, { type: "message", role: "assistant", content: [{ type: "output_text", text: "ok" }] },
], tools: [{ type: "function", name: "f", parameters: { type: "object" } }, { type: "web_search" }], tool_choice: { type: "function", name: "f" } };
const TOOL_IMAGES = [
  { role: "user", content: [{ type: "tool_result", tool_use_id: "a", content: [{ type: "text", text: "x" }, { type: "image", source: { type: "base64", media_type: "image/png", data: "AAAA" } }] }] },
  { role: "assistant", content: "ok" }, { role: "user", content: "plain" },
  { role: "user", content: [{ type: "tool_result", tool_use_id: "b", content: [{ type: "image", source: { type: "url", url: "https://x/y.png" } }] }, { type: "text", text: "see" }] },
];

export const extra = {
  "open-sse/rtk/filters/gitLog.js#gitLog": () => TEXTS.map((t) => [t]),
  ...Object.fromEntries(["buildOutput", "dedupLog", "find", "gitDiff", "gitStatus", "grep", "ls", "readNumbered", "searchList", "smartTruncate", "tree"].map((n) => [`open-sse/rtk/filters/${n}.js#${n}`, () => TEXTS.map((t) => [t])])),
  "src/lib/modelCatalog/sync.js#build": () => CATALOGS.map((c) => [c, ENTRIES]),
  "src/lib/modelCatalog/sync.js#slim": () => CATALOGS.map((c) => [c]),
  "open-sse/rtk/autodetect.js#autoDetectFilter": () => TEXTS.map((t) => [t]),
  "open-sse/rtk/index.js#compressMessages": () => TEXTS.flatMap((t) => [
    [{ messages: [{ role: "tool", content: t }, { role: "user", content: [{ type: "tool_result", content: [{ type: "text", text: t }] }] }] }, true],
    [{ input: [{ type: "function_call_output", output: t }] }, true, 100],
  ]),
  "open-sse/rtk/headroom.js#buildCompressEndpoint": () => URLS.map((u) => [u]),
  "open-sse/rtk/headroom.js#maskEndpoint": () => URLS.map((u) => [u]),
  "open-sse/rtk/headroom.js#scrubSensitiveUrlText": () => [...URLS, "connect https://a:b@h.example/x?y=1) failed //q@z and http://k/?a#b"].map((u) => [u]),
  "open-sse/config/providerModels.js#findModelName": () => ["openai", "anthropic", "gc", "glm", "nope"].flatMap((p) => ["gpt-5", "claude-sonnet-4-5", "glm-4.6", "x"].map((m) => [p, m])),
  "open-sse/translator/concerns/toolCall.js#defaultClaudeToolType": () => [{}, { type: "function" }, { type: "custom", name: "a" }, { type: "web_search_20250305" }, { name: "x", input_schema: {} }, null].map((t) => [t]),
  "open-sse/translator/concerns/toolCall.js#generateToolCallId": () => [[], [1], [1, 2], [1, 2, "read"], [0, 0, "a b:c"], [3, 1, ""]],
  "open-sse/translator/concerns/toolCall.js#getToolCallIds": () => [[{ role: "assistant", tool_calls: [{ id: "a" }, { id: "" }, {}] }], [{ role: "assistant", content: [{ type: "tool_use", id: "b" }, { type: "text" }] }], [{ role: "user" }], [{}]],
  "open-sse/translator/concerns/toolCall.js#hasToolResults": () => [[{ role: "tool", tool_call_id: "a" }, ["a", "b"]], [{ role: "user", content: [{ type: "tool_result", tool_use_id: "b" }] }, ["b"]], [{ role: "user", content: "x" }, ["a"]], [null, ["a"]], [{ role: "tool" }, []]],
  "open-sse/translator/response/ollama-to-openai.js#ollamaBodyToOpenAI": () => [
    [{ model: "l", created_at: "2026-01-01T00:00:00Z", message: { role: "assistant", content: "hi", thinking: "t" }, done: true, done_reason: "stop", prompt_eval_count: 3, eval_count: 5 }],
    [{ model: "l", message: { content: "", tool_calls: [{ function: { name: "f", arguments: { a: 1 } } }, { id: "x", function: { name: "g", arguments: "{}" } }] }, done_reason: "length" }], [{}],
  ],
  "open-sse/translator/response/ollama-to-openai.js#ollamaToOpenAIResponse": () => [
    [{ model: "l", message: { role: "assistant", content: "hi" }, done: false }, {}], [{ model: "l", message: { thinking: "t" }, done: false }, {}],
    [{ model: "l", message: { content: "", tool_calls: [{ function: { name: "f", arguments: { a: 1 } } }] }, done: false }, {}],
    [{ model: "l", message: { content: "" }, done: true, done_reason: "stop", prompt_eval_count: 3, eval_count: 5 }, { ollama: {} }], [null, {}], ["{\"message\":{\"content\":\"x\"}}", {}],
  ],
  "open-sse/providers/models/helpers.js#isDeepSeekModel": () => MODELS.map((m) => [m]),
  "open-sse/providers/models/helpers.js#isMuseSparkModel": () => MODELS.map((m) => [m]),
  "open-sse/services/model.js#resolveModelAliasFromMap": () => [["fast", { fast: "openai/gpt-5" }], ["fast", { fast: { provider: "glm", model: "glm-5" } }], ["x", { fast: "a/b" }], ["fast", null], ["fast", { fast: "noslash" }], ["fast", { fast: "gc/a/b" }]],
  "open-sse/translator/formats/claude.js#hoistToolResultImages": () => [[TOOL_IMAGES], [[]], [[{ role: "user", content: [] }]]],
  "open-sse/translator/formats/responsesApi.js#convertResponsesApiFormat": () => [[RESPONSES], [{ input: "hi", model: "m" }], [{ messages: [] }], [{ input: [] }]],
  "open-sse/translator/request/antigravity-to-openai.js#antigravityToOpenAIRequest": () => [["m", { project: "p", request: GEMINI }, true], ["m", { request: { ...GEMINI, sessionId: "s" } }, false], ["m", GEMINI, true]],
  "open-sse/translator/request/openai-to-vertex.js#openaiToVertexRequest": () => [["gemini-3-pro", OAI, true, null], ["gemini-2.5-flash", { ...OAI, reasoning_effort: undefined, tool_choice: "auto" }, false, {}]],
};
