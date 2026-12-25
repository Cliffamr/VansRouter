// Functions that take streams, `Response`s or keep module state are called
// through these small drivers with plain arguments. `inputs` builds arguments
// from the recorded translator calls.
import { decode } from "./codec.mjs";

const reply = (text, contentType) => new Response(text, { headers: contentType ? { "content-type": contentType } : {} });
/** What the code under test sent to usageDb since the last call. */
const taken = () => globalThis.__usage.splice(0);
const last = (calls, kind) => calls.filter(([k]) => k === kind).pop()?.[1];
function result(r, calls) {
  if (r === null) return Promise.resolve(null);
  if (!r.success) return Promise.resolve({ status: r.status, error: r.error });
  const detail = last(calls, "detail")?.[0];
  return r.response.json().then((json) => ({
    json, usage: calls.find(([k, a]) => k === "log" && a[0].status === "200 OK")?.[1][0].tokens ?? null,
    summary: detail?.response, provider: detail?.providerResponse ?? null,
  }));
}
const shared = (c) => ({
  ...c, stream: false, translatedBody: { sent: 1 }, finalBody: { sent: 1 }, requestStartTime: Date.now(), connectionId: "conn-1", apiKey: "k", clientRawRequest: { endpoint: "/v1/x" },
  trackDone: () => {}, appendLog: (x) => globalThis.__usage.push(["log", [structuredClone(x)]]),
  reqLogger: new Proxy({}, { get: () => () => {} }),
});

export const drivers = {
  "open-sse/handlers/chatCore/streamingHandler.js#handleStreamingResponse": async (mod, c, text, cuts) => {
    const { createStreamController } = await import("../../open-sse/utils/streamHandler.js");
    const bytes = new TextEncoder().encode(text);
    const at = [0, ...cuts.map((x) => Math.min(x, bytes.length)).sort((a, b) => a - b), bytes.length];
    let i = 0, failed = null, done = null;
    const upstream = new ReadableStream({ pull(ctl) { do i++; while (i < at.length && at[i] === at[i - 1]); if (i >= at.length) ctl.close(); else ctl.enqueue(bytes.slice(at[i - 1], at[i])); } });
    const streamController = createStreamController({ onError: (e) => { failed = e; }, provider: c.provider, model: c.model });
    taken();
    const r = await mod.handleStreamingResponse({
      ...shared(c), providerResponse: reply(upstream, "text/event-stream"), streamController,
      onStreamComplete: (content, usage, ttft) => { done = structuredClone({ content: content.content, thinking: content.thinking, usage, ttft }); },
    });
    if (!r.success) return { status: r.status, error: r.error };
    const out = await r.response.text();
    if (failed instanceof TypeError || failed instanceof RangeError) throw failed;
    if (failed) return { failed: failed.message, tail: out.slice(out.lastIndexOf(c.sourceFormat === "claude" ? "event: error" : "data: {\"error\"")) };
    return { out, done };
  },
  "open-sse/handlers/chatCore/nonStreamingHandler.js#handleNonStreamingResponse": async (mod, c, contentType, text) => {
    taken();
    return result(await mod.handleNonStreamingResponse({ ...shared(c), providerResponse: reply(text, contentType) }), taken());
  },
  "open-sse/handlers/chatCore/sseToJsonHandler.js#handleForcedSSEToJson": async (mod, c, contentType, text) => {
    taken();
    const response = new Response(new TextEncoder().encode(text), { headers: contentType ? { "content-type": contentType } : {} });
    return result(await mod.handleForcedSSEToJson({ ...shared(c), providerResponse: response }), taken());
  },
  "open-sse/transformer/streamToJsonConverter.js#convertResponsesStreamToJson": (mod, text) => mod.convertResponsesStreamToJson(new Response(text).body),
  "open-sse/handlers/chatCore/coercedSseHandler.js#buildCoercedSSEResponse": (mod, json) => mod.buildCoercedSSEResponse(json).text(),
  "open-sse/utils/bypassHandler.js#handleBypassRequest": async (mod, ...a) => {
    const r = mod.handleBypassRequest(...a);
    return r && { stream: r.response.headers.get("content-type") === "text/event-stream", body: await r.response.text() };
  },
  "open-sse/utils/streamHelpers.js#buildStreamErrorBytes": (mod, ...a) => new TextDecoder().decode(mod.buildStreamErrorBytes(...a)),
  // A breaker is driven by a list of events; the clock is moved by hand.
  "open-sse/utils/circuitBreaker.js#CircuitBreaker": (mod, options, steps) => {
    const b = new mod.CircuitBreaker("p:direct", { ...options, resetTimeout: options.resetTimeout }), seen = [];
    for (const s of steps) {
      if (s === "fail") b._onFailure({});
      else if (s === "reset") b.reset();
      else if (typeof s === "number") globalThis.__shiftClock(s);
      seen.push([b.state, s === "can" ? b.canExecute() : null, b.getRetryAfterMs(), b.failureCount]);
    }
    globalThis.__shiftClock(0);
    return seen;
  },
  "open-sse/config/runtimeConfig.js#resolveRetryEntry": (mod, own, status, accounts) =>
    mod.resolveRetryEntry(mod.capRetryAttemptsByAccountCount({ ...mod.DEFAULT_RETRY_CONFIG, ...own }, accounts)[status]),
};

const named = (c) => (c?.type ? `event: ${c.type}\ndata: ${JSON.stringify(c)}\n\n` : `data: ${JSON.stringify(c)}\n\n`);
const WIRE = { claude: named, "openai-responses": named, ollama: (c) => `${JSON.stringify(c)}\n`, commandcode: (c) => `${JSON.stringify(c)}\n` };
const NOISE = [": ping\n\n", "\n", "data: not json\n\n", "event: ping\ndata: {\"type\":\"ping\"}\n\n", "data:{\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"é😀\"},\"finish_reason\":null}]}\n\n", "data: [DONE]\n\n", "id: 5\r\n", "data: null\n\n",
  "data: {\"id\":\"chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\\ud83d half\",\"tool_calls\":[]},\"content_filter_results\":{},\"finish_reason\":null}],\"prompt_filter_results\":[]}\n\n",
  "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"functions.read:0{\\\"path\\\":\\\"a\\\"}\"},\"finish_reason\":null}]}\n\n",
  "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":0,\"total_tokens\":12}}\n\n",
  "data: {\"error\":{\"message\":\"boom\",\"status\":429}}\n\n"];
const AGENTS = ["", "claude-cli/2.0", "droid/1", "codex-cli/0.9", "curl/8"];

/** `ctx`: { chunks, bodies, targets, models, rnd, pick, mutate } */
export function inputs(id, ctx) {
  const { chunks, bodies, targets, models, rnd, pick, mutate } = ctx, out = [];
  const SOURCES = ["openai", "claude", "openai-responses", "gemini", "antigravity", "gemini-cli"];
  const names = () => (rnd(3) ? undefined : new Map([["read", "read_a_very_long_original_tool_name"], ["get_weather", "mcp__weather__get"]]));
  const model = () => pick([...models, "kimi-k2.5", "kimi-k2.6"]);
  const context = (source, target) => ({ provider: pick(targets[target]), model: model(), sourceFormat: source, targetFormat: target, toolNameMap: names(), clientModelId: pick([undefined, null, "my-alias"]), body: decode(pick(bodies[source === "gemini-cli" ? "gemini" : source])) });
  const text = (target, noise = 5) => {
    const list = chunks[target], from = rnd(list.length), n = 1 + rnd(14);
    let s = "";
    for (let i = from; i < from + n; i++) {
      let c = decode(list[i % list.length]);
      if (c === null || typeof c === "string") continue;
      if (rnd(8) === 0) c = mutate([c], "")[0];
      if (rnd(noise) === 0) s += pick(NOISE);
      s += (WIRE[target] ?? ((x) => `data: ${JSON.stringify(x)}\n\n`))(c);
    }
    if (rnd(4)) s += target === "openai" || target === "openai-responses" ? "data: [DONE]\n\n" : "";
    if (rnd(6) === 0) s = s.trimEnd();
    if (rnd(9) === 0) s = s.replaceAll("\n", "\r\n");
    return s;
  };
  if (id.endsWith("#handleStreamingResponse")) {
    for (const source of SOURCES) for (const target of Object.keys(targets)) for (let i = 0; i < 90; i++) {
      out.push([{ ...context(source, target), userAgent: pick(AGENTS) }, text(target), Array.from({ length: rnd(9) }, () => rnd(3000))]);
    }
  } else if (id.endsWith("#handleNonStreamingResponse")) {
    for (const source of SOURCES) for (const target of Object.keys(targets)) {
      for (let i = 0; i < 40; i++) out.push([context(source, target), "text/event-stream; charset=utf-8", text(target)]);
      for (let i = 0; i < 60; i++) out.push([context(source, target), "application/json", JSON.stringify(rnd(3) ? answer(target, ctx) : mutate([answer(target, ctx)], "")[0])]);
    }
    out.push([context("openai", "openai"), "application/json", "<html>"], [{ ...context("openai", "openai"), provider: "clinepass" }, "application/json", "{\"success\":false,\"error\":{\"message\":\"empty content\"},\"statusCode\":500}"],
      [{ ...context("openai", "openai"), provider: "clinepass" }, "application/json", JSON.stringify({ success: true, data: answer("openai", ctx) })]);
  } else if (id.endsWith("#handleForcedSSEToJson")) {
    for (const source of SOURCES) for (const target of ["openai", "openai-responses", "gemini"]) for (let i = 0; i < 70; i++) out.push([context(source, target), pick(["text/event-stream", "text/event-stream", "", "application/json"]), text(target)]);
  } else if (id.endsWith("#convertResponsesStreamToJson")) {
    for (let i = 0; i < 300; i++) out.push([text("openai-responses")]);
  } else if (id.endsWith("#parseSSEToOpenAIResponse")) {
    for (let i = 0; i < 500; i++) out.push([text(pick(["openai", "openai", "gemini"])), pick([null, "m"]), pick([null, ["get_weather", "read_file"]])]);
  } else if (id.endsWith("#buildCoercedSSEResponse")) {
    for (let i = 0; i < 200; i++) out.push([mutate([answer("openai", ctx)], "")[0]]);
  } else if (id.endsWith("#handleBypassRequest")) {
    const T = ["Warmup", "count", "hello", "Please write a 5-10 word title for the following conversation: x", "  one two  three four "];
    for (let i = 0; i < 400; i++) {
      const c = (t) => (rnd(2) ? t : [{ type: "text", text: t }, { type: "image" }, { type: "text", text: "b" }].slice(0, 1 + rnd(3)));
      const messages = Array.from({ length: 1 + rnd(3) }, () => ({ role: pick(["user", "assistant", "system"]), content: c(pick(T)) }));
      if (rnd(5) === 0) messages.push({ role: "assistant", content: [{ type: "text", text: "{" }] });
      const system = pick([undefined, "Analyze isNewTopic please", [{ type: "text", text: "isNewTopic" }]]);
      out.push([{ model: "m", messages, stream: pick([true, false, undefined]), system, ...(rnd(2) ? { max_tokens: 5, anthropic_version: "x" } : {}) }, "claude-sonnet-4-5", pick(["claude-cli/2.1", "claude-cli", "curl"]), rnd(2) === 0]);
    }
  } else if (id.endsWith("#buildStreamErrorBytes")) {
    for (const s of [400, 401, 429, 500, 504, 418, 599]) for (const f of ["openai", "claude", "openai-responses", "gemini"]) out.push([s, pick(["x", "", "é \"q\""]), f]);
  } else if (id.endsWith("#CircuitBreaker")) {
    for (let i = 0; i < 300; i++) {
      const options = { failureThreshold: pick([1, 2, 5, 10]), failureWindowMs: pick([1000, 30000, 900000]), resetTimeout: pick([500, 3000, 30000]) };
      out.push([options, Array.from({ length: 40 }, () => pick(["fail", "fail", "fail", "can", "can", "reset", pick([10, 600, 4000, 31000, 200000])])).filter((s) => s !== "reset" || rnd(4) === 0)]);
    }
  } else if (id.endsWith("#resolveRetryEntry")) {
    for (const own of [{}, { 429: 2 }, { 502: { attempts: 5 } }, { 503: null }, { 504: { attempts: 1, delayMs: 10 }, 429: { attempts: 3, delayMs: 0 } }]) for (const s of [200, 400, 429, 500, 502, 503, 504]) for (const n of [0, 1, 3, 4, 5, 9]) out.push([own, s, n]);
  }
  return out;
}

const pickText = (ctx) => ctx.pick(["hello", "", "```json\n{\"a\":1}\n```", "functions.read:0{\"path\":\"a\"}", "é😀 text"]);
/** A complete provider answer in the given format. */
function answer(target, ctx) {
  const { rnd, pick } = ctx, t = () => pickText(ctx), call = { name: pick(["read", "get_weather", "x_ide"]), args: { a: 1 } };
  const u = [rnd(50), rnd(3) ? rnd(90) : 0];
  switch (target) {
    case "claude": return { id: "msg_1", type: "message", role: "assistant", model: "c", content: [{ type: "thinking", thinking: "hm" }, { type: "text", text: t() }, { type: "tool_use", id: "tu_1", name: call.name, input: call.args }].filter(() => rnd(3)), stop_reason: pick(["end_turn", "tool_use", "max_tokens", null]), usage: { input_tokens: u[0], output_tokens: u[1], cache_read_input_tokens: pick([undefined, 5]) } };
    case "gemini": case "vertex": {
      const r = { responseId: "r1", modelVersion: pick([undefined, "gemini-3"]), createTime: pick([undefined, "2026-01-02T03:04:05Z"]), candidates: [{ content: { role: "model", parts: [{ text: "hm", thought: true }, { text: t() }, { functionCall: call }, { inlineData: { mimeType: "image/png", data: "AAAA" } }].filter(() => rnd(3)) }, finishReason: pick(["STOP", "MAX_TOKENS", undefined]) }], usageMetadata: { promptTokenCount: u[0], candidatesTokenCount: u[1], totalTokenCount: u[0] + u[1] + 9, thoughtsTokenCount: pick([undefined, 7]) } };
      return rnd(4) ? r : { response: r };
    }
    case "ollama": return { model: "l", created_at: "2026-01-01T00:00:00Z", message: { role: "assistant", content: t(), thinking: pick([undefined, "hm"]), tool_calls: rnd(2) ? [{ function: { name: call.name, arguments: call.args } }] : undefined }, done: true, done_reason: "stop", prompt_eval_count: u[0], eval_count: u[1] };
    case "openai-responses": return { id: "resp_1", object: "response", status: "completed", model: "m", output: [{ type: "message", role: "assistant", content: [{ type: "output_text", text: t() }] }, { type: "function_call", call_id: "c1", name: call.name, arguments: "{}" }].filter(() => rnd(3)), usage: { input_tokens: u[0], output_tokens: u[1], total_tokens: u[0] + u[1], input_tokens_details: { cached_tokens: 3 } } };
    default: return { id: "chatcmpl-1", object: pick([undefined, "chat.completion"]), created: pick([undefined, 1700000000]), model: "m", choices: [{ index: 0, message: { role: "assistant", content: t(), reasoning_content: pick([undefined, "hm"]), provider_specific_fields: pick([undefined, { reasoning: "r", reasoning_content: "hm" }]), tool_calls: rnd(3) ? undefined : [{ id: "call_1", type: "function", function: { name: call.name, arguments: "{\"a\":1}" } }] }, finish_reason: pick(["stop", "length", "tool_calls"]), content_filter_results: pick([undefined, {}]) }], prompt_filter_results: pick([undefined, []]), usage: pick([undefined, { prompt_tokens: u[0], completion_tokens: u[1], total_tokens: u[0] + u[1], prompt_tokens_details: { cached_tokens: 2 } }]) };
  }
}
