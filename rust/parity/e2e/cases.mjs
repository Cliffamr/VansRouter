// The requests that are sent to both servers. Each case brings its own rows
// (nodes, accounts, combos, keys), which are removed again afterwards.
import fs from "node:fs";
import { PIXEL } from "./media.mjs";
import { SCRIPTS } from "./mock.mjs";

const read = (name) => JSON.parse(fs.readFileSync(new URL(`../../crates/core/data/${name}.json`, import.meta.url)));

// ── client requests ─────────────────────────────────────────────────────────

const PATHS = { openai: "/v1/chat/completions", claude: "/v1/messages", responses: "/v1/responses" };
const WEATHER = { type: "object", properties: { city: { type: "string" }, unit: { type: "string", enum: ["c", "f"] } }, required: ["city"], additionalProperties: false };
const FILE = { type: "object", properties: { path: { type: "string" } }, required: ["path"] };

/** A short request, and one with most of what clients send. */
const BODIES = {
  openai: {
    small: () => ({ messages: [{ role: "user", content: "Halo" }] }),
    rich: () => ({
      messages: [
        { role: "system", content: "Jawab singkat." },
        { role: "user", content: [{ type: "text", text: "Apa ini?" }, { type: "image_url", image_url: { url: `data:image/png;base64,${PIXEL}` } }] },
        { role: "assistant", content: "Titik.", tool_calls: [{ id: "call_abc123", type: "function", function: { name: "get_weather", arguments: '{"city":"Kediri"}' } }] },
        { role: "tool", tool_call_id: "call_abc123", content: '{"temp":31}' },
        { role: "user", content: "Lanjut" },
      ],
      tools: [
        { type: "function", function: { name: "get_weather", description: "Cuaca", parameters: WEATHER } },
        { type: "function", function: { name: "read_file", description: "Baca", parameters: FILE } },
      ],
      tool_choice: "auto", temperature: 0.4, top_p: 0.9, max_tokens: 700, stop: ["END"], user: "tester", reasoning_effort: "high",
    }),
  },
  claude: {
    small: () => ({ max_tokens: 300, messages: [{ role: "user", content: "Halo" }] }),
    rich: () => ({
      max_tokens: 9000,
      system: [{ type: "text", text: "Jawab singkat.", cache_control: { type: "ephemeral" } }],
      messages: [
        { role: "user", content: [{ type: "text", text: "Apa ini?" }, { type: "image", source: { type: "base64", media_type: "image/png", data: PIXEL } }] },
        { role: "assistant", content: [{ type: "text", text: "Titik." }, { type: "tool_use", id: "toolu_abc123", name: "get_weather", input: { city: "Kediri" } }] },
        { role: "user", content: [{ type: "tool_result", tool_use_id: "toolu_abc123", content: [{ type: "text", text: '{"temp":31}' }] }, { type: "text", text: "Lanjut" }] },
      ],
      tools: [{ name: "get_weather", description: "Cuaca", input_schema: WEATHER }, { name: "read_file", description: "Baca", input_schema: FILE }],
      tool_choice: { type: "auto" }, temperature: 1, thinking: { type: "enabled", budget_tokens: 4000 }, metadata: { user_id: "user_x_account__session_11111111-2222-4333-8444-555555555555" },
    }),
  },
  responses: {
    small: () => ({ input: "Halo" }),
    rich: () => ({
      instructions: "Jawab singkat.",
      input: [
        { type: "message", role: "user", content: [{ type: "input_text", text: "Apa ini?" }, { type: "input_image", image_url: `data:image/png;base64,${PIXEL}` }] },
        { type: "message", role: "assistant", content: [{ type: "output_text", text: "Titik." }] },
        { type: "function_call", call_id: "call_abc123", name: "get_weather", arguments: '{"city":"Kediri"}' },
        { type: "function_call_output", call_id: "call_abc123", output: '{"temp":31}' },
        { type: "message", role: "user", content: [{ type: "input_text", text: "Lanjut" }] },
      ],
      tools: [{ type: "function", name: "get_weather", description: "Cuaca", parameters: WEATHER, strict: false }, { type: "function", name: "read_file", parameters: FILE }],
      tool_choice: "auto", parallel_tool_calls: true, reasoning: { effort: "medium", summary: "auto" }, max_output_tokens: 900, store: false, include: ["reasoning.encrypted_content"], prompt_cache_key: "cache-1",
    }),
  },
};
const HEADERS = {
  openai: {},
  claude: { "anthropic-version": "2023-06-01", "user-agent": "tester/1.0" },
  responses: { accept: "text/event-stream" },
};
/** One request of a client. `stream: undefined` leaves the field out. */
export function ask(client, model, { stream, size = "small", headers = {}, ...more } = {}) {
  return { method: "POST", path: PATHS[client], headers: { ...HEADERS[client], ...headers }, body: { model, ...BODIES[client][size](), ...(stream === undefined ? {} : { stream }), ...more } };
}

// ── rows ────────────────────────────────────────────────────────────────────

let serial = 0;
const uuid = () => { serial += 1; return `00000000-0000-4000-8000-${String(serial).padStart(12, "0")}`; };
const DATE = "2026-01-01T00:00:00.000Z";

const KINDS = {
  chat: ["openai-compatible", "openai-compatible-chat", { apiType: "chat" }],
  responses: ["openai-compatible", "openai-compatible-responses", { apiType: "responses" }],
  claude: ["anthropic-compatible", "anthropic-compatible", {}],
};
export function account(provider, script, more = {}) {
  const { name, priority = 1, isActive = 1, authType = "apikey", email = null, ...data } = more;
  const id = uuid();
  return { id, provider, authType, name: name ?? `akun-${id.slice(-3)}`, email, priority, isActive, data: { apiKey: `sk-${script}`, testStatus: "active", ...data } };
}
/** A compatible provider with one account per script. Returns its prefix. */
function compatible(rows, kind, scripts, more = {}) {
  const [type, stem, extra] = KINDS[kind];
  const id = `${stem}-${uuid()}`;
  const prefix = `p${serial}`;
  const psd = { prefix, ...extra, baseUrl: "http://127.0.0.1:MOCK/v1", nodeName: `Uji ${prefix}` };
  rows.nodes.push({ id, type, name: `Uji ${prefix}`, data: { prefix, ...extra, baseUrl: psd.baseUrl } });
  scripts.forEach((s, i) => {
    const [script, own] = Array.isArray(s) ? s : [s, {}];
    rows.connections.push(account(id, script, { priority: i + 1, ...more, ...own, providerSpecificData: { ...psd, ...(own.providerSpecificData || {}) } }));
  });
  return { prefix, id };
}
export const empty = () => ({ nodes: [], connections: [], combos: [], keys: [], kv: [] });
const combo = (rows, name, models, more = {}) => rows.combos.push({ id: uuid(), name, kind: null, models, context_length: null, ...more });
const key = (rows, value, more = {}) => rows.keys.push({ id: uuid(), key: value, name: `Kunci ${serial}`, machineId: "m", isActive: 1, allowedProviders: null, allowedCombos: null, allowedKinds: null, ...more });

// ── cases ───────────────────────────────────────────────────────────────────

export const cases = [];
function add(name, build) {
  const rows = empty();
  const made = build(rows);
  cases.push({ name, rows, ...(Array.isArray(made) ? { steps: made } : made) });
}

const SHAPES = ["comments", "crlf", "cut", "cut0", "nodone", "bytes", "reset", "reset0", "gz", "jsonforstream", "sseforjson", "sseforjsonreset", "badjson", "html", "plain", "nobody", "sseerr", "sseerrlate", "flaky", "flaky2", "ratelimited", "early", "early2", "expired", "emptythenok", "slow"];
const CLIENTS = Object.keys(PATHS);

// These wait between their retries, up to nine seconds. Unless FULL=1, they are
// not sent in every combination of formats.
const SLOW = ["e401", "e403", "e502", "e503", "expired", "flaky2", "html", "nobody", "reset0"];
const skip = (script, client, kind, stream) => process.env.FULL !== "1" && SLOW.includes(script) && !(kind === "chat" && client === "openai") && !(stream && kind === client);

// Every answer a provider can give, in each format, for each client.
for (const kind of Object.keys(KINDS)) {
  for (const client of CLIENTS) {
    for (const script of [...SCRIPTS.says, ...SCRIPTS.fails, ...SHAPES]) {
      for (const stream of [true, false]) {
        if (skip(script, client, kind, stream)) continue;
        const size = ["ok", "tools", "think"].includes(script) ? "rich" : "small";
        add(`format/${kind}/${client}/${script}/${stream ? "stream" : "json"}`, (rows) => {
          const { prefix } = compatible(rows, kind, [script]);
          return [ask(client, `${prefix}/m-1`, { stream, size })];
        });
      }
    }
  }
}

// Built-in providers: address, headers and body of each.
const models = read("models");
const aliases = read("aliases");
const PROVIDERS = read("providers");
const PSD = {
  "azure": { azureEndpoint: "https://api.openai.com", deployment: "dep-1", apiVersion: "2024-10-01-preview", organization: "org-1" },
  "cloudflare-ai": { accountId: "acc-1" },
  "ollama-local": { baseUrl: "http://127.0.0.1:MOCK" },
};
function firstModel(id) {
  const alias = aliases.idToAlias?.[id] || id;
  const list = models[alias] || models[id] || [];
  const llm = list.find((m) => !m.type && !m.kind) || list[0];
  return llm?.id || "m-1";
}
for (const id of Object.keys(PROVIDERS)) {
  for (const [client, stream, script] of [["openai", true, "tools"], ["openai", false, "ok"], ["claude", true, "think"], ["responses", false, "tools"], ["openai", true, "e400"], ["openai", true, "e429ra"]]) {
    add(`provider/${id}/${client}/${script}/${stream ? "stream" : "json"}`, (rows) => {
      rows.connections.push(account(id, script, { providerSpecificData: PSD[id] || {} }));
      return [ask(client, `${id}/${firstModel(id)}`, { stream, size: script === "e400" || script === "e429ra" ? "small" : "rich" })];
    });
  }
}
for (const id of ["gemini", "ollama", "perplexity-agent", "deepseek", "glm"]) {
  for (const client of CLIENTS) {
    for (const script of [...SCRIPTS.says, ...SHAPES, "e401", "e500", "e503", "e400ctx"]) {
      for (const stream of [true, false]) {
        if (skip(script, client, "", stream)) continue;
        add(`builtin/${id}/${client}/${script}/${stream ? "stream" : "json"}`, (rows) => {
          rows.connections.push(account(id, script, { providerSpecificData: PSD[id] || {} }));
          return [ask(client, `${id}/${firstModel(id)}`, { stream })];
        });
      }
    }
  }
}

// Several accounts.
const later = (s) => ({ $later: s });
const times = (n, step) => Array.from({ length: n }, () => structuredClone(step));
function accounts(name, scripts, steps, more = {}) {
  for (const stream of [true, false]) {
    add(`accounts/${name}/${stream ? "stream" : "json"}`, (rows) => {
      const { prefix, id } = compatible(rows, "chat", scripts);
      const made = steps(prefix, stream, rows, id);
      return { steps: made, ...(typeof more === "function" ? more(prefix, id) : more) };
    });
  }
}
const one = (p, stream) => [ask("openai", `${p}/m-1`, { stream })];
const three = (p, stream) => times(3, ask("openai", `${p}/m-1`, { stream }));
accounts("limit-then-ok", ["e429", "ok"], three);
accounts("limit-after-then-ok", ["e429ra", "ok"], three);
accounts("server-error-then-ok", ["e500", "e503", "ok"], three);
accounts("login-then-ok", ["e401", "ok"], three);
accounts("all-limited", ["e429", "e429ra"], one);
accounts("all-limited-asked-twice", ["e429ra", "e429ra"], (p, s) => times(2, ask("openai", `${p}/m-1`, { stream: s })));
accounts("eight-broken", Array(8).fill("e500"), one);
accounts("quota-locks-model", ["quota", "ok"], (p, s) => [...three(p, s), ask("openai", `${p}/m-2`, { stream: s })]);
accounts("bad-request-is-final", ["e400", "ok"], one);
accounts("too-long-is-final", ["e400ctx", "ok"], one);
accounts("policy", ["policy", "ok"], one);
accounts("missing-model", ["e404", "ok"], one);
accounts("payment", ["e402", "billing", "ok"], one);
accounts("off", [["e500", { isActive: 0 }], "ok"], one);
accounts("only-off", [["ok", { isActive: 0 }]], one);
accounts("none", [], one);
accounts("waiting", [["ok", { rateLimitedUntil: later(90), testStatus: "unavailable" }], "ok"], one);
accounts("only-waiting", [["ok", { rateLimitedUntil: later(90), testStatus: "unavailable", lastError: "Too fast", errorCode: 429 }]], one);
accounts("only-waiting-short", [["ok", { rateLimitedUntil: later(1.2), testStatus: "unavailable", lastError: "Too fast", errorCode: 429 }]], one);
accounts("waited", [["ok", { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }]], one);
accounts("model-locked", [["ok", { "modelLock_m-1": later(90) }], "ok"], (p, s) => [...one(p, s), ask("openai", `${p}/m-2`, { stream: s })]);
accounts("chosen", ["ok", ["ok", {}], "ok"], (p, s, rows) => [ask("openai", `${p}/m-1`, { stream: s, headers: { "x-connection-id": rows.connections[1].id } })]);
accounts("chosen-broken", ["ok", "e500", "ok"], (p, s, rows) => [ask("openai", `${p}/m-1`, { stream: s, headers: { "x-connection-id": rows.connections[1].id } })]);
accounts("chosen-unknown", ["ok", "ok"], (p, s) => [ask("openai", `${p}/m-1`, { stream: s, headers: { "x-connection-id": "nobody" } })]);
accounts("round-robin", ["ok", "ok", "ok"], (p, s) => times(7, ask("openai", `${p}/m-1`, { stream: s })), { settings: { fallbackStrategy: "round-robin", stickyRoundRobinLimit: 2 } });
accounts("round-robin-one-provider", ["ok", "ok", "ok"], (p, s) => times(5, ask("openai", `${p}/m-1`, { stream: s })), (p, id) => ({ settings: { providerStrategies: { [id]: { fallbackStrategy: "round-robin", stickyRoundRobinLimit: 1 } } } }));
accounts("random", ["ok"], one, { settings: { fallbackStrategy: "random" } });
accounts("breaker", Array(8).fill("e500"), three);
// Enough accounts for both requests: whose lock ends first after a wait is chance.
accounts("breaker-off", Array(12).fill("e500"), (p, s) => times(2, ask("openai", `${p}/m-1`, { stream: s })), { settings: { circuitBreakerEnabled: false } });
accounts("locked-then-asked", ["e500"], (p, s) => times(2, ask("openai", `${p}/m-1`, { stream: s })));
accounts("network", ["reset0", "ok"], one);
accounts("early-end", ["early", "ok"], one);
accounts("early-end-twice", ["early2", "ok"], one);
accounts("own-model-name", ["ok"], (p, s, rows, id) => [ask("openai", `${id}/m-1`, { stream: s }), ask("openai", `${p}/a/b:free`, { stream: s }), ask("openai", ` ${p}/m-1 `, { stream: s }), ask("openai", `${p}/m-1[1m]`, { stream: s })]);
accounts("one-at-a-time", [["ok", { maxConcurrent: 1 }], "ok"], one);
accounts("disconnect-before", ["slowhead", "ok"], (p, s) => [{ ...ask("openai", `${p}/m-1`, { stream: s }), leave: 0 }]);
accounts("disconnect-during", ["hang", "ok"], (p) => [{ ...ask("openai", `${p}/m-1`, { stream: true }), leave: 300 }]);

// Combos.
function combos(name, build) {
  for (const stream of [true, false]) add(`combo/${name}/${stream ? "stream" : "json"}`, (rows) => build(rows, stream));
}
/** One provider per script; returns the models. */
const members = (rows, ...scripts) => scripts.map((s) => `${compatible(rows, "chat", [].concat(s)).prefix}/m-1`);
const asks = (name, stream, n = 1, more = {}) => times(n, ask("openai", name, { stream, ...more }));
for (const [name, scripts] of Object.entries({
  first: ["ok", "ok"], limited: ["e429", "ok"], broken: ["e500", "e503", "ok"], "all-broken": ["e500", "e503"], "all-limited": ["e429ra", "e429"], refused: ["e400", "ok"], "too-long": ["e400ctx", "ok"],
  login: ["e401", "ok"], missing: ["e404", "ok"], empty: ["empty", "ok"], "empty-all": ["empty", "blank"], network: ["reset0", "ok"], html: ["html", "ok"], early: ["cut0", "ok"], error: ["sseerr", "ok"], single: ["e500"], policy: ["policy", "ok"],
})) {
  combos(`fallback/${name}`, (rows, s) => { combo(rows, "gabung", members(rows, ...scripts)); return asks("gabung", s); });
}
combos("prefix", (rows, s) => { combo(rows, "gabung", members(rows, "ok")); return [...asks("combo/gabung", s), ...asks("combo/tidak-ada", s), ...asks("tidak-ada", s)]; });
combos("round-robin", (rows, s) => { combo(rows, "gabung", members(rows, "ok", "ok", "ok")); return { steps: asks("gabung", s, 5), settings: { comboStrategy: "round-robin" } }; });
combos("round-robin-sticky", (rows, s) => { combo(rows, "gabung", members(rows, "ok", "ok")); return { steps: asks("gabung", s, 5), settings: { comboStrategy: "round-robin", comboStickyRoundRobinLimit: 2 } }; });
combos("round-robin-own", (rows, s) => { combo(rows, "gabung", members(rows, "ok", "e500", "ok")); return { steps: asks("gabung", s, 4), settings: { comboStrategies: { gabung: { fallbackStrategy: "round-robin" } } } }; });
combos("fusion", (rows, s) => { combo(rows, "gabung", members(rows, "ok", "think", "ok")); return { steps: asks("gabung", s), settings: { comboStrategies: { gabung: { fallbackStrategy: "fusion" } } } }; });
combos("fusion-one-broken", (rows, s) => { combo(rows, "gabung", members(rows, "ok", "e500", "ok")); return { steps: asks("gabung", s), settings: { comboStrategies: { gabung: { fallbackStrategy: "fusion" } } } }; });
combos("fusion-all-broken", (rows, s) => { combo(rows, "gabung", members(rows, "e500", "e500")); return { steps: asks("gabung", s), settings: { comboStrategies: { gabung: { fallbackStrategy: "fusion" } } } }; });
combos("nested", (rows, s) => { combo(rows, "dalam", members(rows, "e500", "ok")); combo(rows, "gabung", [...members(rows, "e429"), "dalam"]); return asks("gabung", s); });
combos("nested-prefix", (rows, s) => { combo(rows, "dalam", members(rows, "ok")); combo(rows, "gabung", [...members(rows, "e429"), "combo/dalam"]); return asks("gabung", s); });
combos("unknown-member", (rows, s) => { combo(rows, "gabung", ["nowhere/m", ...members(rows, "ok")]); return asks("gabung", s); });
combos("timeout", (rows, s) => { combo(rows, "gabung", members(rows, "slowhead", "ok")); return { steps: asks("gabung", s), settings: { comboStrategies: { gabung: { targetTimeoutMs: 100 } } } }; });
combos("image", (rows, s) => { combo(rows, "gabung", [...members(rows, "ok"), "gemini/gemini-2.5-flash"]); rows.connections.push(account("gemini", "ok")); return asks("gabung", s, 1, { size: "rich" }); });
combos("clients", (rows, s) => { combo(rows, "gabung", members(rows, "e429", "tools")); return ["claude", "responses"].map((c) => ask(c, "gabung", { stream: s, size: "rich" })); });
combos("node-member", (rows, s) => { combo(rows, "gabung", ["opencode/x", ...members(rows, "ok")]); return asks("gabung", s); });

// API keys.
const LOCKED = { requireApiKey: true };
const bearer = (k) => ({ authorization: `Bearer ${k}` });
function keys(name, build, settings = LOCKED) {
  add(`key/${name}`, (rows) => ({ steps: build(rows, compatible(rows, "chat", ["ok"])), settings }));
}
keys("missing", (rows, { prefix }) => [ask("openai", `${prefix}/m-1`), ask("claude", `${prefix}/m-1`), { method: "GET", path: "/v1/models" }]);
keys("wrong", (rows, { prefix }) => [ask("openai", `${prefix}/m-1`, { headers: bearer("nope") }), ask("claude", `${prefix}/m-1`, { headers: { "x-api-key": "nope" } }), { method: "GET", path: "/v1/models", headers: bearer("nope") }]);
keys("right", (rows, { prefix }) => { key(rows, "sk-right"); return [ask("openai", `${prefix}/m-1`, { headers: bearer("sk-right") }), ask("claude", `${prefix}/m-1`, { headers: { "x-api-key": "sk-right" } }), { method: "GET", path: "/v1/models", headers: bearer("sk-right") }]; });
keys("listed", (rows, { prefix }) => { key(rows, "sk-right"); rows.connections[0].data.providerSpecificData.enabledModels = ["m-1", "m-3"]; return ["m-1", "m-2", "m-3"].map((m) => ask("openai", `${prefix}/${m}`, { headers: bearer("sk-right") })).concat({ method: "GET", path: "/v1/models", headers: bearer("sk-right") }); });
keys("switched-off", (rows, { prefix }) => { key(rows, "sk-off", { isActive: 0 }); return [ask("openai", `${prefix}/m-1`, { headers: bearer("sk-off") })]; });
keys("providers", (rows, { prefix, id }) => { key(rows, "sk-a", { allowedProviders: [id] }); key(rows, "sk-b", { allowedProviders: ["openai"] }); key(rows, "sk-c", { allowedProviders: [] }); rows.connections[0].data.providerSpecificData.enabledModels = ["m-1"]; return ["sk-a", "sk-b", "sk-c"].flatMap((k) => [ask("openai", `${prefix}/m-1`, { headers: bearer(k) }), { method: "GET", path: "/v1/models", headers: bearer(k) }]); });
keys("combos", (rows, { prefix }) => { combo(rows, "satu", [`${prefix}/m-1`]); combo(rows, "dua", [`${prefix}/m-1`]); key(rows, "sk-a", { allowedCombos: ["satu"] }); key(rows, "sk-c", { allowedCombos: [] }); rows.connections[0].data.providerSpecificData.enabledModels = ["m-1"]; return ["sk-a", "sk-c"].flatMap((k) => [...["satu", "dua", "combo/satu"].map((m) => ask("openai", m, { headers: bearer(k) })), { method: "GET", path: "/v1/models", headers: bearer(k) }]); });
keys("kinds", (rows, { prefix }) => { key(rows, "sk-a", { allowedKinds: ["llm"] }); key(rows, "sk-b", { allowedKinds: ["embedding"] }); rows.connections[0].data.providerSpecificData.enabledModels = ["m-1"]; return ["sk-a", "sk-b"].flatMap((k) => [ask("openai", `${prefix}/m-1`, { headers: bearer(k) }), ...["", "/image", "/embedding"].map((x) => ({ method: "GET", path: `/v1/models${x}`, headers: bearer(k) }))]); });
const FAR = { "x-forwarded-for": "203.0.113.9" };
keys("remote", (rows, { prefix }) => { key(rows, "sk-right"); return [ask("openai", `${prefix}/m-1`, { headers: FAR }), ask("openai", `${prefix}/m-1`, { headers: { ...FAR, ...bearer("nope") } }), ask("openai", `${prefix}/m-1`, { headers: { ...FAR, ...bearer("sk-right") } }), { ...ask("openai", `${prefix}/m-1`, { headers: FAR }), path: "/v1/chat/completions?key=sk-right" }, { method: "GET", path: "/v1/models", headers: FAR }, { method: "GET", path: "/v1/models", headers: { ...FAR, "x-api-key": "sk-right" } }, ask("openai", `${prefix}/m-1`, { headers: { origin: "https://evil.example" } })]; }, {});
keys("remote-open", (rows, { prefix }) => [ask("openai", `${prefix}/m-1`, { headers: FAR }), ask("openai", `${prefix}/m-1`, { headers: { ...FAR, ...bearer("nope") } })], { allowRemoteNoApiKey: true });
keys("remote-locked", (rows, { prefix }) => { key(rows, "sk-right"); return [ask("openai", `${prefix}/m-1`, { headers: { ...FAR, ...bearer("sk-right") } }), ask("openai", `${prefix}/m-1`, { headers: { ...FAR, "x-9r-real-ip": "127.0.0.1" } })]; });

// Lists of models.
const get = (path, headers = {}) => ({ method: "GET", path, headers });
add("models/nothing", () => [get("/v1/models")]);
add("models/kinds", (rows) => { rows.connections.push(account("openai", "ok"), account("gemini", "ok"), account("elevenlabs", "ok"), account("deepgram", "ok")); return ["", "/image", "/tts", "/stt", "/embedding", "/video", "/image-to-text", "/web", "/none", "/info"].map((k) => get(`/v1/models${k}`)); });
add("models/chosen", (rows) => { compatible(rows, "chat", [["ok", { providerSpecificData: { enabledModels: ["x-1", "gpt-image-9", "x-1", " "] } }]]); rows.connections.push(account("deepseek", "ok")); combo(rows, "gabung", ["deepseek/deepseek-chat"], { context_length: 1234 }); combo(rows, "cari", ["deepseek/deepseek-chat"], { kind: "webSearch" }); return [get("/v1/models"), get("/v1/models/web"), get("/v1/v1/models"), get("/api/v1/models")]; });
add("models/custom-and-off", (rows) => { rows.connections.push(account("deepseek", "ok")); rows.kv.push(["customModels", "ds|baru|llm", { providerAlias: "ds", id: "baru", type: "llm", name: "Baru" }], ["disabledModels", "ds", ["deepseek-chat"]], ["modelAliases", "cepat", "deepseek/deepseek-reasoner"]); return [get("/v1/models"), ask("openai", "cepat")]; });

// What never reaches a provider.
add("refused/body", () => [
  { method: "POST", path: "/v1/chat/completions", raw: "{not json" }, { method: "POST", path: "/v1/messages", raw: "" }, { method: "POST", path: "/v1/responses", raw: "nope" },
  { method: "POST", path: "/v1/chat/completions", body: { messages: [] } }, { method: "POST", path: "/v1/chat/completions", body: { model: "", messages: [] } }, { method: "POST", path: "/v1/chat/completions", body: { model: 5, messages: [] } },
  { method: "POST", path: "/v1/chat/completions", raw: "[1]" }, { method: "POST", path: "/v1/chat/completions", raw: "null" }, { method: "POST", path: "/v1/responses", raw: "null" },
  { method: "POST", path: "/v1/chat/completions", body: { model: "a/b", messages: [], x: "y".repeat(9 * 1024 * 1024) } }, { method: "POST", path: "/v1/responses", body: { model: "a/b", x: "y".repeat(9 * 1024 * 1024) } },
]);
add("refused/names", () => ["nowhere/m", "openai/gpt-5", "gpt-5", "claude-sonnet-4-5", "just-a-name", "/x", "x/", "combo/none"].map((m) => ask("openai", m)));
add("refused/methods", () => [get("/v1/chat/completions"), { method: "OPTIONS", path: "/v1/chat/completions" }, { method: "OPTIONS", path: "/v1/models" }, { method: "HEAD", path: "/v1/models" }, { method: "DELETE", path: "/v1/messages" }, get("/v1"), get("/v1/nothing")]);
add("bypass/claude-cli", (rows) => {
  const { prefix } = compatible(rows, "claude", ["ok"]);
  const cli = { "user-agent": "claude-cli/2.0.0 (external, cli)" };
  return [
    ask("claude", `${prefix}/m-1`, { headers: cli, messages: [{ role: "user", content: "Warmup" }] }),
    ask("claude", `${prefix}/m-1`, { headers: cli, stream: true, messages: [{ role: "user", content: "Warmup" }] }),
    ask("claude", `${prefix}/m-1`, { headers: cli, messages: [{ role: "user", content: "count" }] }),
    ask("claude", `${prefix}/m-1`, { headers: cli, system: [{ type: "text", text: "Analyze if this message indicates a new conversation topic. isNewTopic" }], messages: [{ role: "user", content: "Buat situs" }] }),
    ask("claude", `${prefix}/m-1`, { headers: cli, messages: [{ role: "user", content: "Tulis" }, { role: "assistant", content: "{" }] }),
  ];
});
add("count/tokens", () => [{ method: "POST", path: "/v1/messages/count_tokens", body: BODIES.claude.rich() }, { method: "POST", path: "/v1/messages/count_tokens", raw: "x" }]);
add("paths/rewrites", (rows) => { const { prefix } = compatible(rows, "chat", ["ok"]); return ["/v1/v1/chat/completions", "/api/v1/chat/completions", "/api/v1/messages", "/codex/responses", "/codex/anything", "/responses", "/v1/chat/completions/"].map((path) => ({ ...ask(path.includes("messages") ? "claude" : /codex|\/responses/.test(path) ? "responses" : "openai", `${prefix}/m-1`), path })); });
add("stream/accept", (rows) => { const { prefix } = compatible(rows, "chat", ["ok"]); return [ask("openai", `${prefix}/m-1`, { headers: { accept: "text/event-stream" } }), ask("openai", `${prefix}/m-1`, { headers: { accept: "application/json" } }), ask("openai", `${prefix}/m-1`, { stream: true, headers: { accept: "application/json" } }), ask("claude", `${prefix}/m-1`), ask("responses", `${prefix}/m-1`)]; });

// Token savers.
const LONG = Array.from({ length: 400 }, (_, i) => `src/file${i % 7}.js:${i}: const nilai${i} = hitung(${i}); // baris`).join("\n");
const TOOLY = { messages: [{ role: "user", content: "Cari" }, { role: "assistant", content: null, tool_calls: [{ id: "call_grep1", type: "function", function: { name: "Bash", arguments: '{"command":"grep -rn nilai src"}' } }] }, { role: "tool", tool_call_id: "call_grep1", content: LONG }, { role: "user", content: "Ringkas" }] };
for (const [name, settings] of Object.entries({ off: { rtkEnabled: false }, on: { rtkEnabled: true }, caveman: { rtkEnabled: false, cavemanEnabled: true, cavemanLevel: "full" }, ponytail: { rtkEnabled: false, ponytailEnabled: true, ponytailLevel: "full" }, all: { rtkEnabled: true, cavemanEnabled: true, cavemanLevel: "lite", ponytailEnabled: true, ponytailLevel: "ultra" } })) {
  add(`saver/${name}`, (rows) => { const { prefix } = compatible(rows, "chat", ["ok"]); const c = compatible(rows, "claude", ["ok"]); return { settings, steps: [ask("openai", `${prefix}/m-1`, TOOLY), ask("openai", `${prefix}/m-1`, { ...TOOLY, headers: { "x-9router-token-saver": "off" } }), ask("openai", `${c.prefix}/m-1`, { ...TOOLY, stream: true })] }; });
}
// ── the endpoints besides chat ──────────────────────────────────────────────

const MEDIA = read("media");
/** Accounts of a built-in provider, one per script. */
function builtin(rows, id, scripts, more = {}) {
  scripts.forEach((s, i) => rows.connections.push(account(id, s, { priority: i + 1, ...more, providerSpecificData: { ...(PSD[id] || {}), ...(more.providerSpecificData || {}) } })));
}
const post = (path, body, headers = {}) => ({ method: "POST", path, headers, body });
const BROKEN = ["badjson", "plain", "nobody", "html", "reset", "reset0", "gz", "e400", "e401", "e403", "e404", "e429", "e429ra", "quota", "e500", "e503"];

// Embeddings.
const embed = (model, more = {}, headers) => post("/v1/embeddings", { model, input: "Halo dunia", ...more }, headers);
const EMBEDDERS = Object.keys(MEDIA).filter((id) => MEDIA[id].embeddingConfig);
const embedder = (id) => (models[aliases.idToAlias?.[id] || id] || models[id] || []).find((m) => (m.type || m.kind) === "embedding")?.id || MEDIA[id]?.embeddingConfig?.models?.[0]?.id || "emb-1";
for (const id of [...EMBEDDERS, "google_ai_studio", "deepseek", "opencode"]) {
  add(`embeddings/provider/${id}`, (rows) => {
    builtin(rows, id, ["ok"]);
    const m = `${id}/${embedder(id)}`;
    return [embed(m), embed(m, { input: ["satu", "dua"], encoding_format: "base64", dimensions: 256, user: "u" }), embed(m, { dimensions: "12" }), embed(m, { dimensions: -1, encoding_format: "" })];
  });
}
for (const script of [...BROKEN, "nousage", "estimated", "odd", "other", "ratelimited"]) {
  for (const id of ["openai", "gemini"]) add(`embeddings/answer/${id}/${script}`, (rows) => { builtin(rows, id, [script]); return [embed(`${id}/${embedder(id)}`), embed(`${id}/${embedder(id)}`, { input: ["satu", "dua"] })]; });
}
/** A compatible provider that also offers other models than the chat ones. */
const custom = (rows, scripts, enabledModels = ["emb-1"], more = {}) => compatible(rows, "chat", scripts.map((s) => [s, { providerSpecificData: { enabledModels }, ...more }]));
add("embeddings/accounts/next", (rows) => { const { prefix } = custom(rows, ["e429", "e500", "ok"]); return times(3, embed(`${prefix}/emb-1`)); });
add("embeddings/accounts/none-left", (rows) => { const { prefix } = custom(rows, ["e429", "e500"]); return times(3, embed(`${prefix}/emb-1`)); });
add("embeddings/accounts/breaker", (rows) => { const { prefix } = custom(rows, Array(7).fill("e500")); return times(3, embed(`${prefix}/emb-1`)); });
add("embeddings/accounts/breaker-off", (rows) => { const { prefix } = custom(rows, ["e500", "e429", "ok"]); return { steps: times(2, embed(`${prefix}/emb-1`)), settings: { circuitBreakerEnabled: false } }; });
add("embeddings/accounts/breaker-off-all-broken", (rows) => { const { prefix } = custom(rows, ["e500", "e429"]); return { steps: times(2, embed(`${prefix}/emb-1`)), settings: { circuitBreakerEnabled: false } }; });
add("embeddings/accounts/none", (rows) => { const { prefix } = compatible(rows, "chat", []); return [embed(`${prefix}/emb-1`), embed("openai/text-embedding-3-small")]; });
add("embeddings/accounts/off", (rows) => { const { prefix } = custom(rows, ["ok"], ["emb-1"], { isActive: 0 }); return [embed(`${prefix}/emb-1`)]; });
add("embeddings/accounts/waited", (rows) => { const { prefix } = custom(rows, ["ok"], ["emb-1"], { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }); return [embed(`${prefix}/emb-1`)]; });
add("embeddings/base-urls", (rows) => ["/v1/", "/v1/embeddings", "/v1/embeddings/", "", "/v1//"].flatMap((tail) => {
  const { prefix } = compatible(rows, "chat", [["ok", { providerSpecificData: { enabledModels: ["emb-1"], baseUrl: `http://127.0.0.1:MOCK${tail}` } }]]);
  return [embed(`${prefix}/emb-1`)];
}));
add("embeddings/custom-node", (rows) => {
  const id = `custom-embedding-${uuid()}`;
  const data = { prefix: "emb", baseUrl: "http://127.0.0.1:MOCK/v1" };
  rows.nodes.push({ id, type: "custom-embedding", name: "Embedding sendiri", data });
  rows.connections.push(account(id, "ok", { providerSpecificData: { ...data, enabledModels: ["emb-1"], nodeName: "Embedding sendiri" } }));
  return [embed("emb/emb-1"), embed("emb/lain"), embed(`${id}/emb-1`)];
});
add("embeddings/ollama-hosts", (rows) => {
  builtin(rows, "ollama-local", ["ok"], { providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/v1/embeddings/", enabledModels: ["emb-1"] } });
  return [embed("ollama-local/emb-1")];
});
/** Requests every one of these endpoints refuses. */
const REFUSED = (path, good, model) => [
  { method: "POST", path, raw: "{not json" }, { method: "POST", path, raw: "" }, { method: "POST", path, raw: "null" }, { method: "POST", path, raw: "[]" }, { method: "POST", path, raw: "5" },
  post(path, {}), post(path, { ...good, model: undefined }), post(path, { ...good, model: "" }), post(path, { ...good, model: 7 }), post(path, { model }), post(path, { ...good, model: "tidak-ada" }), post(path, { ...good, model: "nowhere/m" }), post(path, { ...good, model: "combo/none" }), post(path, { ...good, model: "x/" }), post(path, { ...good, model: "/x" }),
  { method: "POST", path, body: { ...good, model, x: "y".repeat(9 * 1024 * 1024) } }, get(path), { method: "OPTIONS", path }, { method: "DELETE", path },
];
add("embeddings/refused", (rows) => { const { prefix } = custom(rows, ["ok"]); return [...REFUSED("/v1/embeddings", { input: "Halo" }, `${prefix}/emb-1`), embed(`${prefix}/emb-1`, { input: "" }), embed(`${prefix}/emb-1`, { input: { a: 1 } }), embed(`${prefix}/emb-1`, { input: 5 }), embed(`${prefix}/emb-1`, { input: [] }), embed(`${prefix}/lain`)]; });
add("embeddings/combo", (rows) => { const { prefix } = custom(rows, ["ok"]); combo(rows, "gabung", [`${prefix}/emb-1`]); return [embed("gabung"), embed("combo/gabung")]; });
/** Keys that may do some things only. */
function limitedKeys(path, right, step, id, m) {
  return (rows) => {
    builtin(rows, id, ["ok"]);
    combo(rows, "gabung", [`${id}/${m}`]);
    key(rows, "sk-all"); key(rows, "sk-kind", { allowedKinds: [right] }); key(rows, "sk-other", { allowedKinds: ["llm"] }); key(rows, "sk-provider", { allowedProviders: ["deepseek"] }); key(rows, "sk-combos", { allowedCombos: [] });
    return { settings: LOCKED, steps: [step(`${id}/${m}`), ...["nope", "sk-all", "sk-kind", "sk-other", "sk-provider", "sk-combos"].flatMap((k) => [step(`${id}/${m}`, {}, bearer(k)), step("gabung", {}, bearer(k))]), step(`${id}/${m}`, {}, { ...FAR, "x-api-key": "sk-all" })] };
  };
}
add("embeddings/keys", limitedKeys("/v1/embeddings", "embedding", embed, "openai", "text-embedding-3-small"));

// System One.
const decide = (model, more = {}, headers) => post("/v1/systemone", { model, state: { suhu: 31 }, questions: { panas: "Apakah panas?" }, ...more }, headers);
const DECIDERS = Object.keys(MEDIA).filter((id) => MEDIA[id].systemoneConfig);
const decider = (id) => (models[aliases.idToAlias?.[id] || id] || models[id] || []).find((m) => (m.type || m.kind) === "systemone")?.id || "systemone-1";
for (const id of [...DECIDERS, "openai"]) {
  add(`systemone/provider/${id}`, (rows) => { builtin(rows, id, ["ok"]); const m = `${id}/${decider(id)}`; return [decide(m), decide(m, { state: false, extra: [1, 2] }), decide(m, { state: "", questions: {} })]; });
}
for (const script of [...BROKEN, "nousage", "other", "slowhead"]) add(`systemone/answer/${script}`, (rows) => { builtin(rows, "openrouter", [script]); return [decide(`openrouter/${decider("openrouter")}`)]; });
add("systemone/base-urls", (rows) => ["", "/", "/v1", "/v1/", "/v1/systemone", "/x"].map((tail, i) => { builtin(rows, "nace", ["ok"], { priority: 1, name: `n${i}`, providerSpecificData: { baseUrl: ` http://127.0.0.1:MOCK${tail} ` } }); return decide(`nace/${decider("nace")}`, {}, { "x-connection-id": rows.connections.at(-1).id }); }).concat(times(3, decide(`nace/${decider("nace")}`))));
add("systemone/cloudflare-without-account", (rows) => { rows.connections.push(account("cloudflare-ai", "ok")); return [decide(`cloudflare-ai/${decider("cloudflare-ai")}`)]; });
add("systemone/refused", (rows) => { builtin(rows, "nace", ["ok"]); const m = `nace/${decider("nace")}`; return [...REFUSED("/v1/systemone", { state: 1, questions: { a: "b" } }, m), decide(m, { state: null }), decide(m, { questions: [] }), decide(m, { questions: "x" }), { ...decide(m), path: "/systemone" }]; });
add("systemone/keys", limitedKeys("/v1/systemone", "systemone", decide, "nace", decider("nace")));

// Images.
const draw = (model, more = {}, headers, query = "") => post(`/v1/images/generations${query}`, { model, prompt: "Kucing oren", ...more }, headers);
const PAINTERS = Object.keys(MEDIA).filter((id) => MEDIA[id].imageConfig);
const painter = (id) => (models[aliases.idToAlias?.[id] || id] || models[id] || []).find((m) => (m.type || m.kind) === "image")?.id || "img-1";
const INLINE = `data:image/png;base64,${PIXEL}`;
const WISHES = { n: 2, size: "1792x1024", quality: "hd", style: "vivid", response_format: "b64_json", output_format: "WebP", watermark: false, prompt_extend: true, image: INLINE, seed: 7, guidance: "", steps: 4, width: "640", user: "u" };
for (const id of [...PAINTERS, "deepseek"]) {
  add(`images/provider/${id}`, (rows) => {
    builtin(rows, id, ["ok"]);
    const m = `${id}/${painter(id)}`;
    return [draw(m), draw(m, WISHES), draw(m, { images: [INLINE, "https://x.example/b.png"], size: "5x", n: 0, mask: INLINE }), draw(m, { output_format: "jpeg" }, {}, "?response_format=binary")];
  });
}
for (const m of ["stable-image-ultra", "sd3.5-large"]) add(`images/stability/${m}`, (rows) => { builtin(rows, "stability-ai", ["ok"]); return [draw(`stability-ai/${m}`, { size: "1024x1536", style: "anime" })]; });
for (const m of ["gen4_turbo"]) add(`images/runway/${m}`, (rows) => { builtin(rows, "runwayml", ["ok"], { providerSpecificData: { enabledModels: [m] } }); return [draw(`runwayml/${m}`), draw(`runwayml/${m}`, { image: INLINE, size: "1024x1792" })]; });
for (const m of ["@cf/black-forest-labs/flux-2-dev", "@cf/black-forest-labs/flux-1-schnell"]) {
  add(`images/cloudflare/${m.split("/")[2]}`, (rows) => { builtin(rows, "cloudflare-ai", ["ok"], { providerSpecificData: { enabledModels: [m] } }); return [draw(`cloudflare-ai/${m}`, { ...WISHES, prompt: "dua\nbaris\r\n\"kutip\"" }), draw(`cloudflare-ai/${m}`, { size: "x", width: null, height: "tinggi", image: [1, 2, 300], maskImage: " ", mask: "http://127.0.0.1:MOCK/files/pixel.png" }), draw(`cloudflare-ai/${m}`, { image: "http://127.0.0.1:MOCK/files/gone.png" })]; });
}
add("images/cloudflare/no-account", (rows) => { rows.connections.push(account("cloudflare-ai", "ok")); return [draw(`cloudflare-ai/${painter("cloudflare-ai")}`)]; });
add("images/huggingface/models", (rows) => {
  const m = "huggingface/black-forest-labs/FLUX.1-Kontext-dev";
  builtin(rows, "huggingface", ["ok"]);
  return [draw(m), draw(m, { image: INLINE }), draw(m, { images: [`  ${PIXEL} `] }), draw(m, { image: "http://127.0.0.1:MOCK/files/pixel.png" }), draw(m, { image: "http://127.0.0.1:MOCK/files/gone.png" }), draw("huggingface/tidak/ada")];
});
add("images/huggingface/own-address", (rows) => { builtin(rows, "huggingface", ["ok"], { providerSpecificData: { baseUrl: " http://127.0.0.1:MOCK/hf-own// ", enabledModels: ["a/b", "a/../b"] } }); return [draw("huggingface/a/b"), draw("huggingface/a/../b")]; });
for (const script of [...BROKEN, "odd", "url", "gone", "inline", "cut0"]) add(`images/answer/openai/${script}`, (rows) => { builtin(rows, "openai", [script]); return [draw(`openai/${painter("openai")}`), draw(`openai/${painter("openai")}`, {}, {}, "?response_format=binary")]; });
for (const script of ["odd", "badjson", "e429", "e401"]) for (const id of ["gemini", "stability-ai", "huggingface"]) add(`images/answer/${id}/${script}`, (rows) => { builtin(rows, id, [script]); return [draw(`${id}/${painter(id)}`)]; });
for (const script of ["odd", "text", "url", "inline", "data", "queued", "bytes", "badjson", "e400"]) add(`images/answer/cloudflare-ai/${script}`, (rows) => { builtin(rows, "cloudflare-ai", [script]); return [draw(`cloudflare-ai/${painter("cloudflare-ai")}`)]; });
for (const id of ["fal-ai", "black-forest-labs", "runwayml", "nanobanana"]) for (const script of ["odd", "badurl", "refused", "refused2", "pollfail", "failed", "failed2", "none", "single", "plainlist", "twice", "e500", "badjson"]) add(`images/polled/${id}/${script}`, (rows) => { builtin(rows, id, [script]); return [draw(`${id}/${painter(id)}`)]; });
add("images/accounts/next", (rows) => { const m = `openai/${painter("openai")}`; builtin(rows, "openai", ["e429", "e500", "ok"]); return [...times(2, draw(m)), draw(m, {}, { "x-connection-id": rows.connections[2].id })]; });
add("images/accounts/none-left", (rows) => { builtin(rows, "openai", ["e429", "e500"]); return times(3, draw(`openai/${painter("openai")}`)); });
add("images/accounts/final", (rows) => { builtin(rows, "openai", ["e400", "ok"]); return [draw(`openai/${painter("openai")}`)]; });
add("images/accounts/none", () => [draw(`openai/${painter("openai")}`), draw(`sdwebui/${painter("sdwebui")}`)]);
add("images/accounts/waited", (rows) => { builtin(rows, "openai", ["ok"], { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }); return [draw(`openai/${painter("openai")}`)]; });
add("images/combos", (rows) => { builtin(rows, "openai", ["e500"]); builtin(rows, "xai", ["ok"]); combo(rows, "gambar", [`openai/${painter("openai")}`, `xai/${painter("xai")}`]); combo(rows, "luar", ["gambar", "nowhere/x"]); return [draw("gambar"), draw("combo/gambar", {}, {}, "?response_format=binary"), draw("luar"), draw("combo/tidak")]; });
add("images/combos-round-robin", (rows) => { builtin(rows, "openai", ["ok"]); builtin(rows, "xai", ["ok"]); combo(rows, "gambar", [`openai/${painter("openai")}`, `xai/${painter("xai")}`]); return { steps: times(4, draw("gambar")), settings: { comboStrategy: "round-robin" } }; });
add("images/refused", (rows) => { const m = `openai/${painter("openai")}`; builtin(rows, "openai", ["ok"]); return [...REFUSED("/v1/images/generations", { prompt: "x" }, m), draw(m, { prompt: "" }), draw("openai/gpt-5"), draw(`${aliases.idToAlias?.openai || "openai"}/${painter("openai")}`)]; });
add("images/keys", limitedKeys("/v1/images/generations", "image", draw, "openai", painter("openai")));

// Speech.
const say = (model, more = {}, headers, query = "") => post(`/v1/audio/speech${query}`, { model, input: " Halo dunia ", ...more }, headers);
const SPEAKERS = Object.keys(MEDIA).filter((id) => MEDIA[id].ttsConfig);
const ofType = (id, kind) => ([...(models[aliases.idToAlias?.[id] || id] || []), ...(models[id] || [])].find((m) => (m.type || m.kind) === kind) || MEDIA[id]?.[`${kind}Config`]?.models?.[0])?.id;
const LOCAL = { "ollama-local": { baseUrl: "http://127.0.0.1:MOCK/v1/" } };
/** An account for every way to write model and voice. */
function speaker(rows, id, scripts, more = {}) {
  const m = ofType(id, "tts") || MEDIA[id]?.ttsConfig?.defaultModel || "bicara-1";
  const all = [m, `${m}/suara`, "suara", `${m}/a/b`, "x/y/z"];
  builtin(rows, id, scripts, { ...more, providerSpecificData: { ...LOCAL[id], enabledModels: all, ...more.providerSpecificData } });
  return all.map((x) => `${id}/${x}`);
}
for (const id of [...SPEAKERS, "deepseek", "deepgram"].filter((x) => !["edge-tts", "google-tts", "local-device"].includes(x))) {
  add(`speech/provider/${id}`, (rows) => {
    const all = speaker(rows, id, ["ok"]);
    return [...all.map((m) => say(m)), say(all[0], { response_format: "json", language: "Indonesia", style: "Ramah" }), say(all[1], { response_format: "pcm", style: 5, input: "Ucapkan: halo" }), say(all[0], { response_format: "wav", language: "id" }, {}, "?response_format=json")];
  });
}
for (const [id, scripts] of Object.entries({
  openai: ["short"], elevenlabs: ["small"], openrouter: ["odd", "open", "split"], gemini: ["odd", "blocked", "none"], "xiaomi-mimo": ["odd", "refused", "mp3"], minimax: ["odd", "refused", "refused2", "refused3", "badhex", "wav"], inworld: ["odd"],
  cartesia: ["short", "wav", "ogg", "pcm", "raw"], "fish-audio": [], playht: [], "ollama-local": ["novoice", "oldmodel", "newmodel", "nomodel", "short", "wav", "raw"],
})) for (const script of [...scripts, ...BROKEN]) add(`speech/answer/${id}/${script}`, (rows) => { const all = speaker(rows, id, [script]); return [say(all[0]), say(all[1], { response_format: "json" })]; });
add("speech/accounts/next", (rows) => { const [m] = speaker(rows, "openai", ["e429", "e500", "ok"]); return times(3, say(m)); });
add("speech/accounts/none-left", (rows) => { const [m] = speaker(rows, "openai", ["e429", "e500"]); return times(3, say(m)); });
add("speech/accounts/none", () => [say(`openai/${ofType("openai", "tts") || "tts-1"}`), say("ollama-local/phonon"), say("coqui/x")]);
add("speech/accounts/ollama", (rows) => { const all = speaker(rows, "ollama-local", ["e401"]); return times(2, say(all[1])); });
add("speech/accounts/waited", (rows) => { const [m] = speaker(rows, "openai", ["ok"], { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }); return [say(m)]; });
add("speech/key-without-colon", (rows) => { const [m] = speaker(rows, "playht", ["ok"], { apiKey: "pengguna:sk-ok" }); return [say(m)]; });
add("speech/combos", (rows) => { const [a] = speaker(rows, "openai", ["e500"]); const [, b] = speaker(rows, "cartesia", ["ok"]); combo(rows, "suara", [a, b]); return [say("suara"), say("combo/suara", { response_format: "json" })]; });
add("speech/refused", (rows) => { const [m] = speaker(rows, "openai", ["ok"]); return [...REFUSED("/v1/audio/speech", { input: "x" }, m), say(m, { input: "" }), say(m, { input: "  " }), say(m, { input: 5 }), say(m, { input: ["a"] }), say(m, { response_format: 5, language: {} }), say("openai/gpt-5")]; });
add("speech/keys", limitedKeys("/v1/audio/speech", "tts", say, "openai", ofType("openai", "tts") || "tts-1"));

// Transcription.
const RECORDING = "RIFF\u0001\u0002suara ✓ --\r\n-- WAVE";
const hear = (model, fields = {}, headers = {}, file = { name: "rekaman.wav", type: "audio/wav" }) => ({ method: "POST", path: "/v1/audio/transcriptions", headers, form: [["model", model], ["file", RECORDING, file], ...Object.entries(fields)] });
const LISTENERS = Object.keys(MEDIA).filter((id) => MEDIA[id].sttConfig);
const listener = (id) => `${id}/${ofType(id, "stt") || "dengar-1"}`;
const ALL_FIELDS = { language: " id ", prompt: "Rapat\r\nmingguan\n\"x\"", response_format: "verbose_json", temperature: "0.2", timestamps_granularity: "word", tag_audio_events: "true", num_speakers: " 3 ", lain: "x" };
const HOME = { "selfhosted-stt": { baseUrl: "http://127.0.0.1:MOCK/v1/audio/transcriptions/" } };
const ears = (rows, id, scripts, more = {}) => { builtin(rows, id, scripts, { ...more, providerSpecificData: { ...HOME[id], ...more.providerSpecificData } }); return listener(id); };
for (const id of [...LISTENERS, "deepseek", "xiaomi-tokenplan"]) {
  add(`transcription/provider/${id}`, (rows) => { const m = ears(rows, id, ["ok"]); return [hear(m), hear(m, ALL_FIELDS), hear(m, { response_format: "text", language: "", diarize: "true" }, {}, { name: "Lagu \"baru\".MP3" }), hear(m, { response_format: "SRT" }, {}, { name: "", type: "video/mp4" })]; });
}
for (const id of ["openai", "deepgram", "assemblyai", "gemini", "elevenlabs", "huggingface"]) {
  for (const script of [...BROKEN, "odd", ...(id === "assemblyai" ? ["pollfail", "failed", "failed2", "none", "twice"] : [])]) add(`transcription/answer/${id}/${script}`, (rows) => { const m = ears(rows, id, [script]); return [hear(m), ...(id === "elevenlabs" ? ["srt", "vtt", "verbose_json"].map((f) => hear(m, { response_format: f })) : [])]; });
}
add("transcription/own-address", (rows) => { const m = ears(rows, "deepgram", ["ok"], { providerSpecificData: { baseUrl: " http://127.0.0.1:MOCK/v1/listen?tier=x&model=y&model=z// " } }); return [hear(m), hear(m, { language: "id ID&x" })]; });
add("transcription/bad-address", (rows) => ["deepgram", "openai"].map((id) => hear(ears(rows, id, ["ok"], { providerSpecificData: { baseUrl: "bukan alamat" } }))));
add("transcription/files", (rows) => { const m = ears(rows, "deepgram", ["ok"]); return ["a.mp3", "b.M4A", "c.ogg", "d.flac", "e.webm", "f.aac", "g.opus", "h.mp4", "tanpa-akhiran", "x.y.txt"].map((name) => hear(m, {}, {}, { name, type: "application/octet-stream" })).concat(hear(m, {}, {}, { name: "x.wav", type: "Audio/X-Wav; Codecs=1" }), hear(m, {}, {}, { name: "x.wav", type: "" })); });
for (const kind of ["usual", "broken", "unusual", "text"]) add(`transcription/forms/${kind}`, (rows) => {
  const m = ears(rows, "openai", ["ok"]);
  const send = (raw, type = "multipart/form-data; boundary=batas") => ({ method: "POST", path: "/v1/audio/transcriptions", headers: { "content-type": type }, raw });
  const part = (head, body) => `--batas\r\n${head}\r\n\r\n${body}\r\n`;
  const [model, file, end] = [part('Content-Disposition: form-data; name="model"', m), part('Content-Disposition: form-data; name="file"; filename="a.wav"\r\nContent-Type: audio/wav', "suara"), "--batas--\r\n"];
  return {
    usual: [send(model + file + end), send(model + file + "--batas--"), send(model + file + end, 'Multipart/Form-Data; boundary="batas"'), send(model + file + end, "multipart/form-data; charset=utf-8; boundary=batas")],
    broken: [send(model + file), send(model + file + "--batas"), send(model), send(end), send(""), send("x"),
    send(model + file + end, "multipart/form-data"), send(model + file + end, "multipart/form-data; boundary=lain"), send(`awal\r\n${model}${file}${end}`), send(`${model}${file}${end}akhir`), send((model + file + end).replaceAll("\r\n", "\n")), send("{}", "application/json"), send("model")],
    unusual: [send(model + model.replace(m, "lain/lain") + file + file.replace("suara", "lain") + end), send(model + part("Content-Disposition: form-data; name=file; filename=a.wav", "suara") + end), send(model + part("Content-Disposition: form-data; name=\"file\"; filename*=utf-8''r%C3%A9.wav", "suara") + end),
    send(model + part('Content-Disposition: form-data; name="file"; filename="a.wav"\r\nContent-Transfer-Encoding: base64\r\nContent-Type: audio/wav', "c3VhcmE=") + end), send(model + part('Content-Disposition: form-data; name="file"; filename="a%22b%0D%0A.wav"', "") + end), send(part('content-disposition:form-data;name="model"', m) + file + end),
    send(model + file + part('Content-Disposition: form-data; name="prompt"; filename="p.txt"', "dari berkas") + end), send(model + part('Content-Disposition: form-data; name="file"; filename="a.wav"', "ada batas di dalam") + end), send(file + part('Content-Disposition: form-data; name="model"', "") + end)],
    text: [send(model + part('Content-Disposition: form-data; name="file"', "suara") + end), send(`model=${encodeURIComponent(m)}&file=x`, "application/x-www-form-urlencoded")],
  }[kind];
});
add("transcription/custom-model", (rows) => {
  rows.kv.push(["customModels", "deepgram|sendiri|stt", { providerAlias: "deepgram", id: "sendiri", type: "stt", name: "Sendiri", transport: " openai " }], ["customModels", "openai|langsung|stt", { providerAlias: "openai", id: "langsung", type: "stt", name: "L", transport: "gemini-live" }]);
  ears(rows, "deepgram", ["ok"], { providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/v1/audio/transcriptions" } }); ears(rows, "openai", ["ok"]);
  return [hear("deepgram/sendiri"), hear("openai/langsung")];
});
add("transcription/live-model", (rows) => { ears(rows, "gemini", ["ok"]); return [hear("gemini/gemini-2.5-flash-native-audio-preview-09-17")]; });
add("transcription/huggingface-names", (rows) => { ears(rows, "huggingface", ["ok"], { providerSpecificData: { enabledModels: ["a/../b", "a//b"] } }); return [hear("huggingface/a/../b"), hear("huggingface/a//b")]; });
add("transcription/accounts/next", (rows) => { const m = ears(rows, "openai", ["e429", "e500", "ok"]); return times(3, hear(m)); });
add("transcription/accounts/none-left", (rows) => { const m = ears(rows, "openai", ["e429", "e500"]); return times(3, hear(m)); });
add("transcription/accounts/none", () => [hear(listener("openai")), hear(listener("deepgram"))]);
add("transcription/accounts/without-key", (rows) => { const m = ears(rows, "openai", ["ok"], { apiKey: "" }); return [hear(m)]; });
add("transcription/combo", (rows) => { const m = ears(rows, "openai", ["ok"]); combo(rows, "dengar", [m]); return [hear("dengar"), hear("combo/dengar")]; });
add("transcription/refused", (rows) => { const m = ears(rows, "openai", ["ok"]); return [hear(""), hear("tidak-ada"), hear("nowhere/m"), hear("/x"), hear("x/"), hear("openai/gpt-5"), { ...hear(m), form: [["model", m]] }, { ...hear(m), form: [["file", "x", { name: "x" }]] }, { ...hear(m), form: [["model", m], ["file", ""]] }, { ...hear(m), form: [["model", m], ["file", "", { name: "x.wav", type: "audio/wav" }]] }, get("/v1/audio/transcriptions"), { method: "OPTIONS", path: "/v1/audio/transcriptions" }]; });
add("transcription/keys", limitedKeys("/v1/audio/transcriptions", "stt", (m, _, headers) => hear(m, {}, headers), "openai", listener("openai").slice(7)));

export const HOSTS = [...new Set([...JSON.stringify([PROVIDERS, MEDIA]).matchAll(/https:\/\/([a-zA-Z0-9.-]+[a-zA-Z0-9])/g)].map((m) => m[1]))];
