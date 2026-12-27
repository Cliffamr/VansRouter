// Stands in for every AI provider: an HTTP server, and an HTTP proxy that ends
// TLS itself for the hosts of built-in providers. What it answers depends on
// the API key: `sk-<script>[-anything]`; the format on the path.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import tls from "node:tls";
import zlib from "node:zlib";
import * as cloud from "./cloud.mjs";
import { media } from "./media.mjs";
import { linked } from "./linking.mjs";
import { amazon } from "./profiles.mjs";
import { renewed } from "./renewal.mjs";
import { openid } from "./sign-in.mjs";
import { checked } from "./checks.mjs";
import { relayed } from "./small.mjs";
import { planned } from "./plans.mjs";
import { voiced } from "./voices.mjs";
import { served } from "./tools.mjs";
import { catalog } from "./aside.mjs";
import { shortened } from "./headroom.mjs";

const TEXT = ["Halo", " dunia", " — ini ", "jawaban ", "tiruan ✓", "."];
const NOW = 1_760_000_000;

/** What a model says, before it is put in a provider's format. */
const SAYS = {
  ok: { text: TEXT, usage: { in: 21, out: 9 } },
  think: { think: ["Coba", " pikir", " dulu."], text: TEXT, usage: { in: 30, out: 25, reasoning: 11 } },
  tools: { text: ["Saya cek."], tools: [["get_weather", '{"city":"Kediri","unit":"c"}'], ["read_file", '{"path":"/a b.txt"}']], usage: { in: 50, out: 18 } },
  onlytool: { text: [], tools: [["get_weather", '{"city":"Solo"}']], usage: { in: 50, out: 18 } },
  nousage: { text: TEXT },
  cached: { text: TEXT, usage: { in: 2000, out: 12, cached: 1500, created: 200 } },
  long: { text: Array.from({ length: 80 }, (_, i) => `kata${i} `), usage: { in: 9, out: 160 } },
  cutoff: { text: TEXT, finish: "length", usage: { in: 21, out: 9 } },
  filter: { text: ["Maaf"], finish: "content_filter", usage: { in: 21, out: 2 } },
  empty: { text: [], usage: { in: 21, out: 0 } },
  blank: { text: ["", "\n"], usage: { in: 21, out: 1 } },
  fence: { text: ["```json\n", '{"a":', "1}\n```"], usage: { in: 21, out: 7 } },
};
const RATE = "Rate limit reached for requests. Please try again in 7s.";
const FAILS = {
  e400: [400, "Invalid value for parameter temperature", "invalid_request_error"],
  e400ctx: [400, "This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.", "invalid_request_error", "context_length_exceeded"],
  e401: [401, "Incorrect API key provided", "authentication_error", "invalid_api_key"],
  e402: [402, "Insufficient credits. Add more credits to continue.", "payment_required"],
  e403: [403, "You do not have access to this model", "permission_error"],
  e404: [404, "The model `m` does not exist", "not_found_error", "model_not_found"],
  e408: [408, "Request timeout", "timeout"],
  e413: [413, "Request too large", "request_too_large"],
  e422: [422, "Unprocessable input", "invalid_request_error"],
  e429: [429, RATE, "rate_limit_error", "rate_limit_exceeded"],
  e429ra: [429, RATE, "rate_limit_error", "rate_limit_exceeded", { "retry-after": "7", "x-ratelimit-remaining-requests": "0", "x-request-id": "req-mock" }],
  quota: [429, "You have exceeded your daily quota for this model. Quota resets daily.", "insufficient_quota", "daily_quota_exceeded"],
  billing: [429, "You exceeded your current quota, please check your plan and billing details.", "insufficient_quota", "insufficient_quota"],
  e500: [500, "The server had an error while processing your request", "server_error"],
  e502: [502, "Bad gateway", "server_error"],
  e503: [503, "The engine is currently overloaded, please try again later", "overloaded_error"],
  e529: [529, "Overloaded", "overloaded_error"],
  busy429: [429, "The model is overloaded right now", "rate_limit_error"],
  policy: [400, "Your request was rejected as a result of our safety system (content_policy_violation).", "invalid_request_error", "content_policy_violation"],
};

// ── formats ─────────────────────────────────────────────────────────────────

const data = (v) => `data: ${JSON.stringify(v)}\n\n`;
const named = (v) => `event: ${v.type}\ndata: ${JSON.stringify(v)}\n\n`;
const split = (s) => [s.slice(0, 5), s.slice(5, 13), s.slice(13)].filter(Boolean);
const sum = (u) => u.in + u.out;

const FORMATS = {
  openai: {
    usage: (u) => u && {
      prompt_tokens: u.in, completion_tokens: u.out, total_tokens: sum(u),
      ...(u.cached ? { prompt_tokens_details: { cached_tokens: u.cached } } : {}),
      ...(u.reasoning ? { completion_tokens_details: { reasoning_tokens: u.reasoning } } : {}),
    },
    finish: (s) => s.finish || (s.tools ? "tool_calls" : "stop"),
    full(s, model) {
      const message = { role: "assistant", content: s.text.join("") || (s.tools ? null : "") };
      if (s.think) message.reasoning_content = s.think.join("");
      if (s.tools) message.tool_calls = s.tools.map(([name, args], i) => ({ id: `call_mock_${i}`, type: "function", function: { name, arguments: args } }));
      return { id: "chatcmpl-mock1", object: "chat.completion", created: NOW, model, choices: [{ index: 0, message, finish_reason: this.finish(s) }], ...(s.usage ? { usage: this.usage(s.usage) } : {}) };
    },
    stream(s, model) {
      const chunk = (delta, finish_reason = null, more = {}) => data({ id: "chatcmpl-mock1", object: "chat.completion.chunk", created: NOW, model, choices: [{ index: 0, delta, finish_reason }], ...more });
      const out = [chunk({ role: "assistant", content: "" })];
      for (const t of s.think || []) out.push(chunk({ reasoning_content: t }));
      for (const t of s.text) out.push(chunk({ content: t }));
      (s.tools || []).forEach(([name, args], index) => {
        out.push(chunk({ tool_calls: [{ index, id: `call_mock_${index}`, type: "function", function: { name, arguments: "" } }] }));
        for (const part of split(args)) out.push(chunk({ tool_calls: [{ index, function: { arguments: part } }] }));
      });
      out.push(chunk({}, this.finish(s)));
      if (s.usage) out.push(data({ id: "chatcmpl-mock1", object: "chat.completion.chunk", created: NOW, model, choices: [], usage: this.usage(s.usage) }));
      return [...out, "data: [DONE]\n\n"];
    },
    error: ([, message, type, code]) => ({ error: { message, type, param: null, code: code ?? null } }),
  },
  claude: {
    usage: (u) => ({ input_tokens: u.in, output_tokens: u.out, ...(u.cached ? { cache_read_input_tokens: u.cached, cache_creation_input_tokens: u.created } : {}) }),
    finish: (s) => ({ length: "max_tokens", content_filter: "refusal" })[s.finish] || (s.tools ? "tool_use" : "end_turn"),
    full(s, model) {
      const content = [];
      if (s.think) content.push({ type: "thinking", thinking: s.think.join(""), signature: "sigmock" });
      if (s.text.length) content.push({ type: "text", text: s.text.join("") });
      (s.tools || []).forEach(([name, args], i) => content.push({ type: "tool_use", id: `toolu_mock_${i}`, name, input: JSON.parse(args) }));
      return { id: "msg_mock1", type: "message", role: "assistant", model, content, stop_reason: this.finish(s), stop_sequence: null, ...(s.usage ? { usage: this.usage(s.usage) } : {}) };
    },
    stream(s, model) {
      const out = [named({ type: "message_start", message: { id: "msg_mock1", type: "message", role: "assistant", model, content: [], stop_reason: null, stop_sequence: null, usage: s.usage ? { ...this.usage(s.usage), output_tokens: 1 } : { input_tokens: 0, output_tokens: 0 } } }), named({ type: "ping" })];
      let index = 0;
      const block = (start, deltas) => {
        out.push(named({ type: "content_block_start", index, content_block: start }));
        for (const delta of deltas) out.push(named({ type: "content_block_delta", index, delta }));
        out.push(named({ type: "content_block_stop", index }));
        index += 1;
      };
      if (s.think) block({ type: "thinking", thinking: "" }, [...s.think.map((thinking) => ({ type: "thinking_delta", thinking })), { type: "signature_delta", signature: "sigmock" }]);
      if (s.text.length) block({ type: "text", text: "" }, s.text.map((text) => ({ type: "text_delta", text })));
      (s.tools || []).forEach(([name, args], i) => block({ type: "tool_use", id: `toolu_mock_${i}`, name, input: {} }, split(args).map((partial_json) => ({ type: "input_json_delta", partial_json }))));
      out.push(named({ type: "message_delta", delta: { stop_reason: this.finish(s), stop_sequence: null }, ...(s.usage ? { usage: { output_tokens: s.usage.out } } : { usage: { output_tokens: 0 } }) }));
      return [...out, named({ type: "message_stop" })];
    },
    error: ([, message, type]) => ({ type: "error", error: { type, message } }),
  },
  responses: {
    usage: (u) => ({ input_tokens: u.in, output_tokens: u.out, total_tokens: sum(u), input_tokens_details: { cached_tokens: u.cached || 0 }, output_tokens_details: { reasoning_tokens: u.reasoning || 0 } }),
    items(s) {
      const out = [];
      if (s.think) out.push({ id: "rs_mock1", type: "reasoning", summary: [{ type: "summary_text", text: s.think.join("") }] });
      if (s.text.length) out.push({ id: "msg_mock1", type: "message", status: "completed", role: "assistant", content: [{ type: "output_text", text: s.text.join(""), annotations: [] }] });
      (s.tools || []).forEach(([name, args], i) => out.push({ id: `fc_mock_${i}`, type: "function_call", status: "completed", call_id: `call_mock_${i}`, name, arguments: args }));
      return out;
    },
    full(s, model) {
      const partial = s.finish === "length";
      return { id: "resp_mock1", object: "response", created_at: NOW, status: partial ? "incomplete" : "completed", incomplete_details: partial ? { reason: "max_output_tokens" } : null, error: null, model, output: this.items(s), ...(s.usage ? { usage: this.usage(s.usage) } : {}) };
    },
    stream(s, model) {
      let sequence_number = 0;
      const e = (type, more) => named({ type, sequence_number: sequence_number++, ...more });
      const start = { id: "resp_mock1", object: "response", created_at: NOW, status: "in_progress", model, output: [] };
      const out = [e("response.created", { response: start }), e("response.in_progress", { response: start })];
      this.items(s).forEach((item, output_index) => {
        const at = { item_id: item.id, output_index };
        if (item.type === "reasoning") {
          out.push(e("response.output_item.added", { output_index, item: { ...item, summary: [] } }), e("response.reasoning_summary_part.added", { ...at, summary_index: 0, part: { type: "summary_text", text: "" } }));
          for (const delta of s.think) out.push(e("response.reasoning_summary_text.delta", { ...at, summary_index: 0, delta }));
          out.push(e("response.reasoning_summary_text.done", { ...at, summary_index: 0, text: s.think.join("") }), e("response.reasoning_summary_part.done", { ...at, summary_index: 0, part: item.summary[0] }));
        } else if (item.type === "message") {
          out.push(e("response.output_item.added", { output_index, item: { ...item, status: "in_progress", content: [] } }), e("response.content_part.added", { ...at, content_index: 0, part: { type: "output_text", text: "", annotations: [] } }));
          for (const delta of s.text) out.push(e("response.output_text.delta", { ...at, content_index: 0, delta }));
          out.push(e("response.output_text.done", { ...at, content_index: 0, text: s.text.join("") }), e("response.content_part.done", { ...at, content_index: 0, part: item.content[0] }));
        } else {
          out.push(e("response.output_item.added", { output_index, item: { ...item, status: "in_progress", arguments: "" } }));
          for (const delta of split(item.arguments)) out.push(e("response.function_call_arguments.delta", { ...at, delta }));
          out.push(e("response.function_call_arguments.done", { ...at, arguments: item.arguments }));
        }
        out.push(e("response.output_item.done", { output_index, item }));
      });
      const response = this.full(s, model);
      return [...out, e(response.status === "incomplete" ? "response.incomplete" : "response.completed", { response })];
    },
    error: (f) => FORMATS.openai.error(f),
  },
  gemini: {
    usage: (u) => ({ promptTokenCount: u.in, candidatesTokenCount: u.out - (u.reasoning || 0), totalTokenCount: sum(u), ...(u.reasoning ? { thoughtsTokenCount: u.reasoning } : {}), ...(u.cached ? { cachedContentTokenCount: u.cached } : {}) }),
    finish: (s) => ({ length: "MAX_TOKENS", content_filter: "SAFETY" })[s.finish] || "STOP",
    parts: (s) => [...(s.think || []).map((text) => ({ text, thought: true })), ...s.text.map((text) => ({ text })), ...(s.tools || []).map(([name, args]) => ({ functionCall: { name, args: JSON.parse(args) } }))],
    full(s, modelVersion) {
      return { candidates: [{ content: { role: "model", parts: this.parts(s) }, finishReason: this.finish(s), index: 0 }], ...(s.usage ? { usageMetadata: this.usage(s.usage) } : {}), modelVersion, responseId: "gem-mock1" };
    },
    stream(s, modelVersion) {
      const parts = this.parts(s);
      const one = (p, last) => data({ candidates: [{ content: { role: "model", parts: p ? [p] : [] }, index: 0, ...(last ? { finishReason: this.finish(s) } : {}) }], ...(s.usage ? { usageMetadata: this.usage(s.usage) } : {}), modelVersion, responseId: "gem-mock1" });
      return parts.length ? parts.map((p, i) => one(p, i === parts.length - 1)) : [one(null, true)];
    },
    error: ([code, message]) => ({ error: { code, message, status: { 400: "INVALID_ARGUMENT", 429: "RESOURCE_EXHAUSTED", 503: "UNAVAILABLE" }[code] || "INTERNAL" } }),
  },
  ollama: {
    done: (s, model) => ({ model, created_at: "2025-10-09T08:53:20Z", done: true, done_reason: s.finish === "length" ? "length" : "stop", total_duration: 1000, ...(s.usage ? { prompt_eval_count: s.usage.in, eval_count: s.usage.out } : {}) }),
    calls: (s) => (s.tools ? { tool_calls: s.tools.map(([name, args]) => ({ function: { name, arguments: JSON.parse(args) } })) } : {}),
    full(s, model) {
      return { ...this.done(s, model), message: { role: "assistant", content: s.text.join(""), ...(s.think ? { thinking: s.think.join("") } : {}), ...this.calls(s) } };
    },
    stream(s, model) {
      const line = (message) => JSON.stringify({ model, created_at: "2025-10-09T08:53:20Z", message: { role: "assistant", ...message }, done: false }) + "\n";
      const out = [...(s.think || []).map((thinking) => line({ content: "", thinking })), ...s.text.map((content) => line({ content }))];
      if (s.tools) out.push(line({ content: "", ...this.calls(s) }));
      return [...out, JSON.stringify({ ...this.done(s, model), message: { role: "assistant", content: "" } }) + "\n"];
    },
    error: ([, message]) => ({ error: message }),
  },
};

function formatOf(url) {
  if (/:(stream)?generateContent/i.test(url)) return "gemini";
  if (/\/api\/(chat|generate)$/.test(url)) return "ollama";
  if (/\/messages$/.test(url)) return "claude";
  if (/\/(responses|agent)$/.test(url)) return "responses";
  return "openai";
}

// ── the servers ─────────────────────────────────────────────────────────────

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export async function startMock({ hosts = [], dir }) {
  let open = 0;
  let calls = [];
  let counts = new Map();

  async function answer(req, res, secure) {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks).toString();
    let body = null;
    try { body = JSON.parse(raw); } catch { body = raw || null; }
    const url = new URL(req.url, "http://x");
    const h = req.headers;
    const host = secure ? h.host : "mock";
    const call = { method: req.method, host, url: req.url, headers: { ...h }, body };
    const signed = cloud.amazon({ ...call, raw });
    const key = signed?.key || (h.authorization || "").replace(/^\S+ /, "") || ["x-api-key", "x-goog-api-key", "api-key", "x-key", "xi-api-key", "x-subscription-token"].map((n) => h[n]).find(Boolean) || url.searchParams.get("key") || url.searchParams.get("api_key") || "";
    const nth = (what) => { const n = counts.get(what) || 0; counts.set(what, n + 1); return n; };
    const token = checked({ ...call, key }) || planned({ ...call, key }) || voiced({ ...call, key }) || relayed(call, nth) || served(call, nth) || shortened(call) || catalog(call, nth) || cloud.google({ ...call, raw, body: call }) || openid({ method: req.method, host, path: url.pathname, raw }) || linked({ ...call, raw }, nth) || amazon({ ...call, raw }, nth) || renewed({ ...call, raw });
    if (token?.form || call.form) call.body = token.form || call.form;
    calls.push(call);
    open += 1;
    res.on("close", () => { open -= 1; });
    res.on("close", () => { if (!res.writableFinished) call.left = true; });
    if (token?.silent) return;
    if (token?.wait) await wait(token.wait);
    if (token) return token.gone ? req.socket.destroy() : send(res, token.status, token.json, token.headers);
    const path = url.pathname;
    let [script] = key.slice(3).split("-");
    // How often the same thing was asked for before, for providers that are asked again and again.
    const same = `${req.method} ${key} ${req.url}`;
    const before = counts.get(same) || 0;
    counts.set(same, before + 1);
    const special = cloud.vertex({ host, path, script }) || cloud.veo({ path, body, script }) || media({ method: req.method, host, path, query: url.searchParams, headers: h, body, raw, script, n: before, port: server.address().port });
    if (!special && (req.method === "GET" || !/^sk-/.test(key))) {
      const models = /\/models$/.test(path) && host === "mock";
      return send(res, models ? 200 : 404, models ? { data: [{ id: "listed-1" }, { id: "listed-2" }] } : { error: "not found" });
    }
    if (special && !/^sk-/.test(key)) script = "ok";
    const n = counts.get(key) || 0;
    counts.set(key, n + 1);
    const turns = { flaky: ["e500", "ok"], flaky2: ["e503", "e503", "ok"], ratelimited: ["e429", "ok"], early: ["cut0", "ok"], early2: ["cut0", "cut0", "ok"], expired: ["e401", "ok"], emptythenok: ["empty", "ok"], busy: ["busy429", "busy429", "ok"], hectic: ["ssebusy", "ok"] }[script];
    if (turns) script = turns[Math.min(n, turns.length - 1)];
    const name = signed?.format || formatOf(path);
    const format = FORMATS[name];
    const model = signed?.model || body?.model || decodeURIComponent(path.split("/").pop().split(":")[0]);
    const streamed = signed ? signed.streamed : name === "gemini" ? /streamGenerate/i.test(path) : name === "ollama" ? body?.stream !== false : body?.stream === true;
    const head = { "x-request-id": "req-mock", "x-ratelimit-remaining-requests": "41" };

    if (FAILS[script]) {
      const f = FAILS[script];
      return send(res, f[0], format.error(f), { ...head, ...(f[4] || {}) });
    }
    // What the backend of ChatGPT says when a plan is used up, and how it says inside an answer that it is busy.
    const plan = { usedup: { resets_at: Math.floor(Date.now() / 1000) + 600 }, usedupin: { resets_in_seconds: 90_000 }, usedupold: { resets_at: 5 } }[script];
    if (plan) return send(res, 429, { error: { type: "usage_limit_reached", message: "The usage limit has been reached", plan_type: "plus", ...plan } });
    if (/^sse(busy|full|fullcode)$/.test(script)) {
      const [code, message] = { ssebusy: ["server_is_overloaded", "Our servers are currently overloaded."], ssefull: ["x", "Selected model is at capacity. Please try a different model."], ssefullcode: ["model_at_capacity", ""] }[script];
      return stream(res, name, [...format.stream(SAYS.ok, model).slice(0, 2), named({ type: "response.failed", response: { id: "resp_mock", status: "failed", error: { code, message } } })], head);
    }
    if (script === "html") return send(res, 502, "<html><head><title>502 Bad Gateway</title></head><body><h1>502</h1></body></html>", { "content-type": "text/html" });
    if (script === "plain") return send(res, 500, "upstream exploded", { "content-type": "text/plain" });
    if (script === "nobody") return send(res, 503, "", {});
    if (script === "reset0") return req.socket.destroy();
    if (script === "moved" && !url.searchParams.has("moved")) return send(res, 307, "", { location: `${req.url}${url.search ? "&" : "?"}moved=1` });
    if (script === "slowhead") await wait(300);
    if (script === "silent") await wait(20_000);
    if (script === "badjson") return send(res, 200, '{"id":"x","choices":[{"mess', { "content-type": "application/json" });
    if (script === "sseerr" || script === "sseerrlate") {
      const all = format.stream(SAYS.ok, model);
      const e = name === "claude" ? named(format.error(FAILS.e503)) : name === "ollama" ? JSON.stringify(format.error(FAILS.e503)) + "\n" : name === "responses" ? named({ type: "error", ...format.error(FAILS.e503).error }) : data(format.error(FAILS.e503));
      const parts = script === "sseerr" ? [e] : [...all.slice(0, 5), e];
      return stream(res, signed ? "frames" : name, signed ? cloud.frames(parts) : parts, head);
    }
    if (special?.events) return stream(res, name, special.events, { ...head, "content-type": special.type || "text/event-stream" });
    if (special?.bytes && script === "reset") {
      res.writeHead(200, { "content-type": special.type, "content-length": special.bytes.length });
      res.write(special.bytes.subarray(0, special.bytes.length / 2));
      await wait(20);
      return req.socket.destroy();
    }
    if (special?.bytes) return send(res, special.status || 200, special.bytes, { ...head, "content-type": special.type });
    if (special?.headers) return send(res, special.status, special.json, { ...head, ...special.headers });
    const says = SAYS[script] || SAYS.ok;
    const asStream = special ? false : script === "jsonforstream" ? false : /^sseforjson/.test(script) ? true : streamed;
    if (!asStream) {
      const text = JSON.stringify(special ? special.json : format.full(says, model));
      if (script === "cut" || script === "reset") {
        res.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
        res.write(text.slice(0, 30));
        await wait(20);
        return req.socket.destroy();
      }
      if (script === "gz") return send(res, 200, zlib.gzipSync(text), { ...head, "content-type": "application/json", "content-encoding": "gzip" });
      return send(res, special?.status || 200, script === "cut0" ? "" : text, { ...head, "content-type": "application/json" });
    }
    let parts = format.stream(says, model);
    if (script === "cut0") parts = [];
    if (script === "comments") parts = parts.flatMap((p) => [": keep-alive\n\n", p]);
    if (script === "crlf") parts = parts.map((p) => p.replaceAll("\n", "\r\n"));
    if (script === "cut") parts = parts.slice(0, 5);
    if (script === "nodone") parts = parts.filter((p) => !p.includes("[DONE]"));
    if (signed) parts = cloud.frames(parts, script);
    if (script === "bytes") {
      const all = Buffer.concat(parts.map((p) => Buffer.from(p)));
      parts = Array.from({ length: Math.ceil(all.length / 7) }, (_, i) => all.subarray(i * 7, i * 7 + 7));
    }
    const kind = signed ? "frames" : name;
    if (script === "hang") return stream(res, kind, parts.slice(0, 5), head, { hang: true });
    if (script === "reset" || script === "sseforjsonreset") return stream(res, kind, parts.slice(0, 5), head, { reset: req.socket });
    return stream(res, kind, parts, head, { pause: script === "slow" ? 25 : 0 });
  }
  function send(res, status, body, headers = { "content-type": "application/json" }) {
    const out = Buffer.isBuffer(body) ? body : Buffer.from(typeof body === "string" ? body : JSON.stringify(body));
    res.writeHead(status, { "content-type": "application/json", ...headers, "content-length": out.length });
    res.end(out);
  }
  async function stream(res, format, parts, head, { pause = 0, hang, reset } = {}) {
    res.writeHead(200, { "content-type": { ollama: "application/x-ndjson", frames: "application/vnd.amazon.eventstream" }[format] || "text/event-stream", "cache-control": "no-cache", ...head });
    res.flushHeaders();
    for (const p of parts) {
      if (res.destroyed) return;
      res.write(p);
      if (pause) await wait(pause);
    }
    if (reset) { await wait(20); return reset.destroy(); }
    if (!hang) res.end();
  }

  const server = http.createServer((q, r) => answer(q, r, false).catch((e) => console.error("mock:", e)));
  // Built-in providers: `CONNECT host:443`, then TLS ends here.
  const cert = certificate(dir, hosts);
  const inner = http.createServer((q, r) => answer(q, r, true).catch((e) => console.error("mock:", e)));
  server.on("connect", (req, socket, head) => {
    const host = req.url.replace(/:\d+$/, "");
    socket.on("error", () => {});
    if (!hosts.includes(host)) return socket.end("HTTP/1.1 502 Unknown host\r\n\r\n");
    socket.write("HTTP/1.1 200 OK\r\n\r\n");
    if (head.length) socket.unshift(head);
    const secure = new tls.TLSSocket(socket, { isServer: true, ...cert.pair });
    secure.on("error", () => {});
    inner.emit("connection", secure);
  });
  // Without a network, the mock also stands in for servers on the internet.
  await new Promise((r) => server.listen(0, process.env.ALONE ? "0.0.0.0" : "127.0.0.1", r));
  return {
    port: server.address().port,
    ca: cert.ca,
    reset() { calls = []; counts = new Map(); },
    calls: () => calls,
    /** Answers that are still being given. */
    open: () => open,
    close: () => { server.closeAllConnections(); server.close(); },
  };
}

/** A throw-away authority and one certificate for all hosts. */
function certificate(dir, hosts) {
  const f = (n) => path.join(dir, n);
  const run = (...a) => execFileSync("openssl", a, { stdio: "ignore" });
  if (!fs.existsSync(f("leaf.pem"))) {
    fs.mkdirSync(dir, { recursive: true });
    run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3650", "-subj", "/CN=Mock CA", "-keyout", f("ca.key"), "-out", f("ca.pem"), "-addext", "basicConstraints=critical,CA:TRUE");
    run("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=mock", "-keyout", f("leaf.key"), "-out", f("leaf.csr"));
    fs.writeFileSync(f("ext"), `basicConstraints=CA:FALSE\nsubjectAltName=${["mock.invalid", ...hosts].map((h) => `DNS:${h}`).join(",")}\n`);
    run("x509", "-req", "-in", f("leaf.csr"), "-CA", f("ca.pem"), "-CAkey", f("ca.key"), "-CAcreateserial", "-days", "3650", "-extfile", f("ext"), "-out", f("leaf.pem"));
  }
  return { ca: f("ca.pem"), pair: { key: fs.readFileSync(f("leaf.key")), cert: fs.readFileSync(f("leaf.pem")) } };
}
export const SCRIPTS = { says: Object.keys(SAYS), fails: Object.keys(FAILS).filter((name) => name !== "busy429") };
void net;
