#!/usr/bin/env node
// Runs recorded calls through the original JS under a fixed clock and fixed
// randomness and writes what it returned. `replay` runs the same calls in Rust.
//   node golden.mjs --in <rec dir> --ids <file with one function id per line> --out golden.jsonl [--fuzz 3] [--max 1500]
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { syncBuiltinESMExports } from "node:module";
import { encode, decode } from "./codec.mjs";
import { drivers, inputs } from "./drivers.mjs";
import { extra } from "./extra.mjs";

const arg = (n, d) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : d; };
const NOW = 1_700_000_000_123, UUID = "11111111-2222-4333-8444-555555555555";
const RealDate = Date;
let shift = 0;
globalThis.__shiftClock = (ms) => { shift = ms ? shift + ms : 0; };
globalThis.Date = class extends RealDate {
  constructor(...a) { if (a.length) super(...a); else super(NOW + shift); }
  static now() { return NOW + shift; }
};
Math.random = () => 0.5;
crypto.randomUUID = () => UUID;
crypto.randomBytes = (n) => Buffer.alloc(n);
Object.defineProperty(globalThis.crypto, "randomUUID", { value: () => UUID });
Object.defineProperty(globalThis.crypto, "getRandomValues", { value: (a) => a.fill(0) });
syncBuiltinESMExports();
const quiet = () => {};
for (const k of ["log", "info", "warn", "error", "debug"]) console[k] = quiet;
// Stand-in for the compression proxy of rtk/headroom.js: keeps 3/5 of every text.
const cut = (t) => (typeof t === "string" ? t.slice(0, Math.ceil((t.length * 3) / 5)) : t);
const fakeFetch = async (_url, init) => {
  const { messages, config = null } = JSON.parse(init.body);
  for (const m of messages) {
    if (Array.isArray(m?.content)) m.content.forEach((p) => { if (p && typeof p === "object" && "text" in p) p.text = cut(p.text); });
    else if (m && typeof m === "object" && "content" in m) m.content = cut(m.content);
  }
  return new Response(JSON.stringify({ messages, tokens_before: 100, tokens_after: 60, tokens_saved: 40, config }));
};
const { exposePrivate, load, STUBS } = await import("../scripts/js-hooks.mjs");
STUBS.set("@/lib/usageDb.js", path.join(import.meta.dirname, "usage-stub.mjs"));

const ids = new Set(fs.readFileSync(arg("ids"), "utf8").split("\n").filter(Boolean));
const MAX = Number(arg("max", 1500)), FUZZ = Number(arg("fuzz", 0)), dir = arg("in");
// Private helpers are reachable as `file#name` once exposed.
const byFile = new Map();
for (const id of ids) { const [f, n] = id.split("#"); (byFile.get(f) ?? byFile.set(f, []).get(f)).push(n); }
for (const [f, names] of byFile) {
  const src = fs.readFileSync(path.resolve(import.meta.dirname, "../..", f), "utf8");
  const hidden = names.filter((n) => !new RegExp(`^export (async )?(function|const|class) ${n}\\b|^export \\{[^}]*\\b${n}\\b`, "m").test(src));
  if (hidden.length) exposePrivate(f, hidden);
}

// Entry points are also run on every format pair with bodies and chunks taken
// from all translator recordings, because the suite covers only some pairs.
const REQUEST = "open-sse/translator/index.js#translateRequest", RESPONSE = "open-sse/translator/index.js#translateResponse";
const REQUEST_SOURCES = {
  "open-sse/translator/request/claude-to-openai.js#claudeToOpenAIRequest": "claude",
  "open-sse/translator/request/openai-to-claude.js#openaiToClaudeRequest": "openai",
  "open-sse/translator/request/openai-to-gemini.js#openaiToGeminiRequest": "openai",
  "open-sse/translator/request/openai-to-commandcode.js#openaiToCommandCodeRequest": "openai",
  "open-sse/translator/request/openai-to-ollama.js#openaiToOllamaRequest": "openai",
  "open-sse/translator/request/openai-responses.js#openaiResponsesToOpenAIRequest": "openai-responses",
  "open-sse/translator/request/gemini-to-openai.js#geminiToOpenAIRequest": "gemini",
};
const RESPONSE_SOURCES = {
  "open-sse/translator/response/claude-to-openai.js#claudeToOpenAIResponse": "claude",
  "open-sse/translator/response/openai-to-claude.js#openaiToClaudeResponse": "openai",
  "open-sse/translator/response/openai-responses.js#openaiToOpenAIResponsesResponse": "openai",
  "open-sse/translator/response/openai-responses.js#openaiResponsesToOpenAIResponse": "openai-responses",
  "open-sse/translator/response/gemini-to-openai.js#geminiToOpenAIResponse": "gemini",
  "open-sse/translator/response/ollama-to-openai.js#ollamaToOpenAIResponse": "ollama",
  "open-sse/translator/response/commandcode-to-openai.js#commandCodeToOpenAIResponse": "commandcode",
};
const wanted = new Set(ids);
if (ids.has(REQUEST)) Object.keys(REQUEST_SOURCES).forEach((k) => wanted.add(k));
if (ids.has(RESPONSE)) Object.keys(RESPONSE_SOURCES).forEach((k) => wanted.add(k));
if ([...ids].some((id) => id.includes("/utils/") || id.includes("/handlers/") || id.includes("/transformer/"))) [REQUEST, RESPONSE, ...Object.keys(REQUEST_SOURCES), ...Object.keys(RESPONSE_SOURCES)].forEach((k) => wanted.add(k));
const calls = new Map(), seen = new Set();
for (const f of fs.readdirSync(dir).filter((x) => x.endsWith(".jsonl")).sort()) {
  for (const line of fs.readFileSync(path.join(dir, f), "utf8").split("\n")) {
    if (!line) continue;
    const id = line.slice(6, line.indexOf('"', 6));
    if (!wanted.has(id)) continue;
    const h = crypto.createHash("sha1").update(line).digest("base64");
    if (seen.has(h)) continue;
    seen.add(h);
    (calls.get(id) ?? calls.set(id, []).get(id)).push(line);
  }
}

let seed = 12345;
const rnd = (n) => { seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff; return (seed >>> 8) % n; };
const POOL = ["user", "assistant", "tool", "system", "developer", "model", "text", "image", "image_url", "tool_use", "tool_result", "thinking", "function", "function_call", "function_call_output", "message", "reasoning", "", " ", "x", "héé 😀 long ".repeat(12), "claude-sonnet-4-5", "gpt-5", "{\"a\":1}", "none", "high", "auto"];
const VALUES = [null, "", 0, 1, -1, 2.5, false, true, [], {}, "x", ["x"], { type: "text", text: "hi" }, 70000];
function paths(v, at = [], out = []) {
  if (v && typeof v === "object") for (const k of Object.keys(v)) {
    if (/^\$(u|fn|num|bytes|map|set)$/.test(k)) continue; // keep Map/Set markers well-formed
    out.push([...at, k]);
    if (out.length < 400) paths(v[k], [...at, k], out);
  }
  return out;
}
// Arguments that only ever come from our own code, never from a client.
const NO_FUZZ = { "open-sse/translator/concerns/thinkingUnified.js#applyThinking": [4] };
const ownArgs = (id) => NO_FUZZ[id] || (id.includes("/translator/response/") ? [1] : id.endsWith("#translateResponse") ? [0, 1, 3] : id.endsWith("#translateRequest") ? [0, 1, 5, 6, 8, 9] : []);
/** Line level changes for command output. */
function mutateText(text) {
  const l = text.split("\n");
  for (let i = 1 + rnd(4); i > 0; i--) {
    const k = rnd(l.length), op = rnd(6);
    if (op === 0) l.splice(k, 1 + rnd(5));
    else if (op === 1) l.splice(k, 0, ...Array(1 + rnd(3)).fill(l[rnd(l.length)]));
    else if (op === 2) l.splice(k, 0, ["", "  ", "\t", "é😀", "a:1:b", "error: x", "@@ -1 +1 @@", "diff --git a/y b/y", "commit 0123456789", "\r"][rnd(10)]);
    else if (op === 3 && l[k]) l[k] = l[k].slice(rnd(l[k].length));
    else if (op === 4 && l[k]) l[k] = `${l[k].slice(0, rnd(l[k].length))}${[":", "\\", " ", "/", "\u2028"][rnd(5)]}${l[k]}`;
    else l.splice(k, l.length - k, ...l.slice(k).reverse());
    if (!l.length) l.push("");
  }
  return l.join("\n");
}
function mutate(args, id) {
  const v = structuredClone(args);
  if (id.includes("/rtk/filters/") || id.endsWith("#autoDetectFilter")) return v.map((x, i) => (i === 0 && typeof x === "string" ? mutateText(x) : x));
  if (id.endsWith("#compressMessages") && rnd(2)) {
    const walk = (o) => { for (const k in o) if (typeof o[k] === "string" && o[k].includes("\n")) o[k] = mutateText(o[k]); else if (o[k] && typeof o[k] === "object") walk(o[k]); };
    walk(v[0]);
    return v;
  }
  for (let i = 1 + rnd(2); i > 0; i--) {
    const all = paths(v).filter((p) => p.length > 1 && !ownArgs(id).includes(Number(p[0])));
    if (!all.length) return v;
    const p = all[rnd(all.length)], k = p[p.length - 1];
    let o = v; for (const x of p.slice(0, -1)) o = o[x];
    const op = rnd(8);
    if (op <= 1) { if (Array.isArray(o)) o.splice(Number(k), 1); else delete o[k]; }
    else if (op === 2) o[k] = structuredClone(VALUES[rnd(VALUES.length)]);
    else if (op <= 5 && typeof o[k] === "string") o[k] = POOL[rnd(POOL.length)];
    else if (op === 6 && Array.isArray(o)) o.splice(Number(k), 0, structuredClone(o[rnd(o.length)]));
    else if (Array.isArray(o) && o.length > 1) { const j = rnd(o.length); [o[k], o[j]] = [o[j], o[k]]; }
    else o[k] = structuredClone(VALUES[rnd(VALUES.length)]);
  }
  return v;
}

// Functions whose result is only ever used as a condition.
const TRUTHY = new Set(["open-sse/utils/streamHelpers.js#hasValuableContent", "open-sse/rtk/autodetect.js#autoDetectFilter"]);
const out = fs.openSync(arg("out"), "w");
const stats = { calls: 0, threw: 0, skipped: 0 };
async function run(id, fn, a, fuzzed) {
  let args, before;
  try { args = a.map(decode); before = a.map((x) => JSON.stringify(encode(decode(x)))); } catch { return; }
  const rec = { f: id, a };
  try {
    const r = await fn(...args);
    rec.r = encode(TRUTHY.has(id) ? !!r : r);
  } catch (e) {
    // Malformed input that crashes the JS is not a behaviour to reproduce.
    if (fuzzed || e instanceof TypeError || e instanceof ReferenceError || e instanceof RangeError) { stats.threw++; return; }
    rec.e = { name: e.name, message: e.message };
  }
  try {
    const m = [];
    args.forEach((x, i) => { const s = JSON.stringify(encode(x)); if (s !== before[i]) m.push([i, JSON.parse(s)]); });
    if (m.length) rec.m = m;
    fs.writeSync(out, `${JSON.stringify(rec)}\n`);
    stats.calls++;
  } catch { stats.skipped++; }
  return args;
}
const recorded = (id) => (calls.get(id) ?? []).map((l) => JSON.parse(l).a);
const pick = (a) => a[rnd(a.length)];
const TARGETS = {
  openai: ["openai", "groq", "mistral", "nvidia", "openrouter", "deepseek", "kimchi", "volcengine-ark", "github", "cerebras", "cloudflare-ai", "opencode-go", "tokenrouter", "nous-research", "openai-compatible-chat-1"],
  claude: ["anthropic", "glm", "minimax", "kimi", "deepseek", "opencode-go", "anthropic-compatible-1", "zai"],
  gemini: ["gemini"], vertex: ["vertex"], ollama: ["ollama", "ollama-local"], commandcode: ["commandcode"],
  "openai-responses": ["openai", "openai-compatible-responses-1", "opencode-go", "muse"],
};
const MODELS = ["gpt-5", "gpt-5.4", "gpt-4o-mini", "o3", "claude-sonnet-4-5", "claude-opus-5-5", "claude-opus-4.6", "claude-haiku-4-5", "gemini-3-pro", "gemini-3-flash", "gemini-2.5-flash", "gemini-4-pro", "deepseek-chat", "deepseek-v4", "deepseek-reasoner", "glm-5", "glm-4.6", "kimi-k2.5", "kimi-k3", "MiniMax-M2", "qwen3-max", "grok-4", "muse-spark-1.3", "step-3", "hunyuan-t1", "gpt-5(high)", "claude-sonnet-4-5(8192)", "gemini-3-pro(low)", "glm-5(none)", "unknown-model"];
function clientBodies() {
  const bodies = {};
  for (const [id, f] of Object.entries(REQUEST_SOURCES)) for (const a of recorded(id)) (bodies[f] ??= []).push(a[1]);
  for (const a of recorded(REQUEST)) (bodies[a[0]] ??= []).push(a[3]);
  bodies.antigravity = (bodies.gemini ?? []).map((b) => ({ project: "p", model: "m", request: b }));
  return bodies;
}
function providerChunks() {
  const chunks = {};
  for (const [id, f] of Object.entries(RESPONSE_SOURCES)) for (const a of recorded(id)) (chunks[f] ??= []).push(a[0]);
  for (const a of recorded(RESPONSE)) (chunks[a[0]] ??= []).push(a[2]);
  chunks.vertex = chunks.gemini;
  return chunks;
}
async function crossRequests(fn) {
  const bodies = clientBodies();
  for (const source of ["openai", "claude", "openai-responses", "gemini", "antigravity"]) for (const target of Object.keys(TARGETS)) {
    for (let i = 0; bodies[source]?.length && i < 150; i++) {
      const a = [source, target, pick(MODELS), pick(bodies[source]), rnd(3) > 0, { apiKey: "sk-test", rawHeaders: {} }, pick(TARGETS[target]), null, pick([[], [], ["image"], ["audio"]]), "conn-1"];
      await run(REQUEST, fn, i % 3 ? mutate(a, REQUEST) : a, true);
    }
  }
}
async function crossResponses(fn, initState) {
  const chunks = providerChunks();
  for (const target of Object.keys(TARGETS)) for (const source of ["openai", "claude", "openai-responses", "antigravity", "gemini"]) {
    const list = chunks[target] ?? [];
    let state;
    for (let i = 0; i < Math.min(list.length, 260); i++) {
      if (!state || rnd(14) === 0) {
        state = encode({ ...initState(source), toolNameMap: rnd(2) ? new Map([["read", "read_a_very_long_original_tool_name"], ["get_weather", "mcp__weather__get"]]) : undefined, targetFormat: target, sessionId: "s1", model: pick(["m1", null]) });
      }
      const chunk = rnd(4) ? list[i] : pick(list);
      for (const c of rnd(9) ? [chunk] : [chunk, null]) {
        const after = await run(RESPONSE, fn, [target, source, c, state], true);
        if (after) state = encode(after[3]);
      }
    }
  }
}
for (const [file, names] of byFile) {
  const mod = await load(file);
  globalThis.fetch = fakeFetch; // modules patch the global while loading
  for (const n of names) {
    const id = `${file}#${n}`, own = mod[n] ?? mod[`__rs_${n}`];
    if (typeof own !== "function") { process.stderr.write(`not a function: ${id}\n`); continue; }
    const fn = drivers[id] ? (...a) => drivers[id](mod, ...a) : own;
    const list = drivers[id] ? [] : calls.get(id) ?? [];
    for (const a of inputs(id, { chunks: providerChunks(), bodies: clientBodies(), targets: TARGETS, models: MODELS, rnd, pick, mutate })) await run(id, fn, a.map((x) => encode(x)), true);
    for (const a of extra[id]?.() ?? []) list.push(JSON.stringify({ f: id, a: a.map((x) => encode(x)) }));
    const step = Math.max(1, list.length / MAX);
    for (let i = 0; i < list.length; i += step) {
      const a = JSON.parse(list[Math.floor(i)]).a;
      await run(id, fn, a, false);
      for (let k = 0; k < FUZZ; k++) await run(id, fn, mutate(a, id), true);
    }
    if (id === REQUEST) await crossRequests(fn);
    if (id === RESPONSE) await crossResponses(fn, mod.initState);
    if (!list.length && !stats.calls) process.stderr.write(`no recorded calls: ${id}\n`);
  }
}
fs.closeSync(out);
process.stderr.write(`done ${JSON.stringify(stats)}\n`);
process.exit(0);
