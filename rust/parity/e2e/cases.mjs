// The requests that are sent to both servers. Each case brings its own rows
// (nodes, accounts, combos, keys), which are removed again afterwards.
import fs from "node:fs";
import { checks } from "./checks.mjs";
import { small, PLACES as ELSEWHERE } from "./small.mjs";
import { plans, PLACES as PLANS } from "./plans.mjs";
import { voices, PLACES as VOICES } from "./voices.mjs";
import { tools, PLACES as SHOPS } from "./tools.mjs";
import { pages } from "./pages.mjs";
import { aside } from "./aside.mjs";
import { headroom, PLACES as SHORT } from "./headroom.mjs";
import { translator } from "./translator.mjs";
import { MODELS as DEVIN } from "./devin.mjs";
import { programs } from "./opencode.mjs";
import { FRAMED, PRIVATE, serviceAccount, userAccount } from "./cloud.mjs";
import { CLI, dashboard, session } from "./dashboard.mjs";
import { PIXEL } from "./media.mjs";
import { SCRIPTS } from "./mock.mjs";
import { link, PLACES } from "./linking.mjs";
import { AMAZON, profiles } from "./profiles.mjs";
import { PORTAL, renewals } from "./renewal.mjs";
import { SERVICE, signIn } from "./sign-in.mjs";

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
  // The made-up Amazon learns from this what to answer.
  if (/^bedrock/.test(provider)) data.providerSpecificData = { accessKeyId: `AKIAsk-${script}`, ...data.providerSpecificData };
  return { id, provider, authType, name: name ?? `akun-${id.slice(-3)}`, email, priority, isActive, data: { apiKey: `sk-${script}`, testStatus: "active", ...data } };
}
/** How somebody signs in at Google. A server remembers their tokens, so each case
 *  has its own accounts there. */
const signed = (script, more) => ({ apiKey: serviceAccount(`${script}-${uuid().slice(-6)}`, more) });
const person = (script, more) => ({ apiKey: userAccount(`${script}-${uuid().slice(-6)}`, more) });
const place = (projectId, location) => ({ providerSpecificData: { projectId, location } });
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
export const empty = () => ({ nodes: [], connections: [], combos: [], keys: [], kv: [], pools: [], usage: [], days: [], details: [] });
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
for (const id of ["gemini", "ollama", "perplexity-agent", "deepseek", "glm", "vertex", "bedrock", "bedrock-xai"]) {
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
for (const [name, end] of Object.entries({ "ends-in-a-line": "\n", "ends-in-spaces": " \t\r\n", "latin": "-\u00e9", "other-letters": "-\u2713", "two-lines": "-a\nb", "nothing-letter": "-\u0000", "tab": "-a\tb" })) accounts(`key/${name}`, [["ok", { apiKey: `sk-ok${end}` }]], one);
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
add("refused/methods", () => [get("/v1/chat/completions"), { method: "OPTIONS", path: "/v1/chat/completions" }, { method: "OPTIONS", path: "/v1/models" }, { method: "HEAD", path: "/v1/models" }, { method: "DELETE", path: "/v1/messages" }, get("/v1/nothing")]);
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
add("paths/rewrites", (rows) => { const { prefix } = compatible(rows, "chat", ["ok"]); return ["/v1/v1/chat/completions", "/api/v1/chat/completions", "/api/v1/messages", "/codex/responses", "/codex/anything", "/responses", "/v1/chat/completions/",
  // Upper and lower case are the same there, but not in the routes.
  "/V1/chat/completions", "/V1/v1/chat/completions", "/v1/V1/messages", "/V1/Chat/completions", "/api/V1/chat/completions", "/CODEX/a/b", "/codex", "/codex/", "/codex/a//b", "/Responses", "/responses/", "/responses/compact"].map((path) => ({ ...ask(path.includes("messages") ? "claude" : /codex|\/responses/i.test(path) ? "responses" : "openai", `${prefix}/m-1`), path })); });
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
  // AssemblyAI is asked again for two minutes when it gives no id.
  for (const script of [...BROKEN, ...(id === "assemblyai" && process.env.FULL !== "1" ? [] : ["odd"]), ...(id === "assemblyai" ? ["pollfail", "failed", "failed2", "none", "twice"] : [])]) add(`transcription/answer/${id}/${script}`, (rows) => { const m = ears(rows, id, [script]); return [hear(m), ...(id === "elevenlabs" ? ["srt", "vtt", "verbose_json"].map((f) => hear(m, { response_format: f })) : [])]; });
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

// Search. `PUBLIC` is the mock at an address that counts as one on the internet.
const PUBLIC = "http://93.184.216.34:MOCK";
const look = (provider, more = {}, headers) => post("/v1/search", { provider, query: "cari kopi ✓ Kediri", ...more }, headers);
const ENGINES = Object.keys(MEDIA).filter((id) => MEDIA[id].searchConfig);
const TALKERS = Object.keys(MEDIA).filter((id) => MEDIA[id].searchViaChat && id !== "antigravity");
const SETUP = { "google-pse": { cx: " cx-1 " } };
const engine = (rows, id, scripts, more = {}) => { builtin(rows, id, scripts, { ...more, providerSpecificData: { ...SETUP[id], ...more.providerSpecificData } }); return id; };
const ODD = ["odd", "null", "list", "nolist", "bare", "hole", "many", "one", "none", "text"];
const NEWS = { search_type: "news", max_results: 3, country: "ID", language: "id", time_range: "week", offset: 10, domain_filter: ["a.example", "-b.example", "-c.example"], content_options: { full_page: true, format: "markdown" } };
for (const id of ENGINES) {
  add(`search/provider/${id}`, (rows) => {
    if (id !== "searxng") engine(rows, id, ["ok"]);
    return [
      look(id), look(id, NEWS), look(id, { ...NEWS, search_type: "web", time_range: "any", content_options: { full_page: 1 }, offset: 2, max_results: 2 }), look(id, { max_results: 500, offset: 25.5, search_type: "" }), look(id, { max_results: 0, offset: -3, time_range: "month", country: "", domain_filter: [] }),
      look(id, { max_results: "4", offset: "5", time_range: "year", language: 5, provider_options: { cx: "cx-2", queryType: "Top", cursor: " c1 ", depth: "deep" } }), look(id, { max_results: 0.5, offset: 3, time_range: "day" }), look(id, { max_results: -2, search_type: "lain", time_range: "nanti", provider_options: { queryType: "Terbaru", depth: "x" } }),
      { ...look(id), body: { model: id, query: "  cari\tﬁlm\n\n  ①  " } }, look(id, { max_results: 8, offset: 1 }), look(id, { max_results: 1, offset: 115 }), look(id, { max_results: "banyak" }),
    ];
  });
}
for (const id of ENGINES.filter((x) => x !== "searxng")) for (const script of ODD) add(`search/answer/${id}/${script}`, (rows) => { engine(rows, id, [script]); return [look(id), look(id, { search_type: "news", max_results: 200, offset: 4 })]; });
for (const id of ["serper", "brave-search", "exa"]) for (const script of [...BROKEN, "slowhead", "cut0"]) add(`search/answer/${id}/${script}`, (rows) => { engine(rows, id, [script]); return [look(id), look(id)]; });
add("search/slow/engine", (rows) => { engine(rows, "serper", ["silent"]); return [look("serper")]; });
add("search/slow/chat", (rows) => { engine(rows, "perplexity", ["silent"]); return [look("perplexity")]; });
add("search/slow/stream", (rows) => { engine(rows, "exa", ["hang"]); return [look("exa", { stream: true, outputSchema: { type: "text" } })]; });
for (const id of TALKERS) for (const script of ["ok", ...ODD.slice(0, 3), "none", "other"]) add(`search/chat/${id}/${script}`, (rows) => { engine(rows, id, [script]); return [look(id), look(id, { max_results: 1 }), look(id, { max_results: 2.9 }), look(id, { max_results: "3" })]; });
add("search/chat/minimax/refused", (rows) => { engine(rows, "minimax", ["refused"]); return [look("minimax")]; });
for (const id of ["gemini", "perplexity"]) for (const script of BROKEN) add(`search/chat/${id}/${script}`, (rows) => { engine(rows, id, [script]); return [look(id)]; });
add("search/exa/options", (rows) => {
  engine(rows, "exa", ["ok"]);
  return [
    { numResults: 7, type: "deep", additionalQueries: ["a", "b"], systemPrompt: "Singkat", moderation: true, userLocation: "id", includeDomains: ["x.example"], startPublishedDate: "2026-01-02", endPublishedDate: "2026-02-03T04:05:06Z", startCrawlDate: "2026-01-02", endCrawlDate: "2026-01-02", context: { maxCharacters: 50 } },
    { category: "company", contents: { text: { maxCharacters: 9, includeHtmlTags: true, verbosity: "full", includeSections: ["body"], excludeSections: [] }, highlights: { query: "x", maxCharacters: 1, numSentences: 2, highlightsPerUrl: 3 }, summary: { query: "y", schema: { type: "object", properties: { a: { type: "object", properties: { b: { type: "string" } } } }, required: ["a"] } }, lain: 1 }, "contents.subpages": 2, "contents.subpageTarget": ["a"], "contents.extras": { links: 1, lain: "x" }, "contents.context": true },
    { type: "fast", compliance: "hipaa", contents: { maxAgeHours: -1 } }, { category: "apa saja", "contents.livecrawl": "always", "contents.livecrawlTimeout": 500, contents: { highlights: null } }, { category: "news", search_type: "news", context: null, userLocation: "ID", type: null, numResults: null },
    { domain_filter: ["a.example", "-b.example"], excludeDomains: [], includeDomains: null }, { search_type: "deep" }, { search_type: "news", exa_options: { numResults: 2, category: "people" } }, { exa: { type: "instant", numResults: 1 }, numResults: 50 }, { exa_options: 5, exa: "", numResults: 2 }, { exa: [1], numResults: 3 },
    { stream: true, outputSchema: { type: "text" } }, { stream: false, outputSchema: { type: "object", items: { type: "x" } } },
  ].map((o) => look("exa", o));
});
add("search/exa/refused", (rows) => {
  engine(rows, "exa", ["ok"]);
  const many = Object.fromEntries(Array.from({ length: 11 }, (_, i) => [`p${i}`, {}]));
  return [
    { type: "aneh" }, { type: "" }, { search_type: "aneh" }, { numResults: 0 }, { numResults: 1.5 }, { numResults: "5" }, { numResults: 101 }, { category: null }, { category: " " }, { category: "x".repeat(101) }, { category: 5 }, { userLocation: "IDN" }, { userLocation: null }, { userLocation: "é1" },
    { includeDomains: "x" }, { includeDomains: [""] }, { excludeDomains: Array(1201).fill("a.example") }, { domain_filter: [" "] }, { domain_filter: { a: 1 } }, { startPublishedDate: "" }, { endCrawlDate: 5 }, { context: "x" }, { context: { maxCharacters: 0 } }, { context: [] }, { moderation: "ya" }, { additionalQueries: [] }, { additionalQueries: ["a"] }, { additionalQueries: Array(11).fill("a"), type: "deep" },
    { systemPrompt: " " }, { compliance: "lain" }, { compliance: "hipaa" }, { outputSchema: null }, { outputSchema: [] }, { outputSchema: { type: "x" } }, { outputSchema: { type: "object", properties: many } }, { outputSchema: { type: "object", items: { items: { items: { a: 1 } } } } }, { outputSchema: { type: "text", required: "a" } }, { outputSchema: { type: "text", properties: { a: { required: [1] } } } },
    { stream: true }, { stream: 1 }, { "contents.text": "x" }, { "contents.text": { maxCharacters: 10001 } }, { "contents.text": { verbosity: "x" } }, { "contents.text": { includeHtmlTags: 1 } }, { "contents.text": { excludeSections: ["x"] } }, { "contents.highlights": 5 }, { "contents.highlights": { query: "" } }, { "contents.highlights": { numSentences: "1" } }, { "contents.summary": true }, { "contents.summary": { query: 5 } }, { "contents.summary": { schema: null } },
    { "contents.context": 1 }, { "contents.livecrawl": "x" }, { "contents.livecrawlTimeout": 0 }, { "contents.maxAgeHours": 721 }, { "contents.subpages": -1 }, { "contents.subpageTarget": "" }, { "contents.subpageTarget": "x".repeat(101) }, { "contents.subpageTarget": [] }, { "contents.subpageTarget": 5 }, { "contents.livecrawl": "never", "contents.maxAgeHours": 1 }, { "contents.extras": 5 }, { "contents.extras": { links: 1001 } }, { category: "people", excludeDomains: ["a.example"] }, { category: "company", startPublishedDate: "2026-01-02" },
    { contents: "abc" }, { contents: [1] }, { compliance: "hipaa", type: "fast", contents: { maxAgeHours: -1, summary: {} } },
  ].map((o) => look("exa", o));
});
add("search/own-address/asked", (rows) => {
  engine(rows, "serper", ["ok"]); engine(rows, "searchapi", ["ok"]);
  const own = (id, baseUrl, more = {}) => look(id, { ...more, provider_options: { baseUrl } });
  return [own("serper", `${PUBLIC}/own`), own("serper", ` ${PUBLIC}/own/// `, { search_type: "news" }), own("searchapi", `${PUBLIC}/own/a b/search`), own("searchapi", `${PUBLIC}/own/search`, { max_results: 1 }), own("serper", ""), own("serper", 5), ...[301, 302, 303, 307, 308].map((n) => own("serper", `${PUBLIC}/moved-${n}`)), own("searchapi", `${PUBLIC}/moved-302/search`)];
});
add("search/own-address/refused", (rows) => {
  engine(rows, "serper", ["ok"]);
  return ["bukan alamat", "ftp://a.example", "http://127.0.0.1:MOCK/own", "http://localhost/x", "http://x.internal", "http://10.1.2.3", "http://[::1]/", "http://[2606:4700::1111]/", "http://u:p@93.184.216.34/", "http://tidak-ada.example/", "http://0x7f.1/", "http://100.64.0.1/", "http://172.32.0.1:1/x", "file:///etc/passwd", "http://[::ffff:93.184.216.34]/"].map((baseUrl) => look("serper", { provider_options: { baseUrl } }));
});
add("search/own-address/saved", (rows) => { engine(rows, "serper", ["ok"], { providerSpecificData: { baseUrl: `${PUBLIC}/own` } }); return [look("serper"), look("serper", { provider_options: { baseUrl: " " } })]; });
add("search/own-address/saved-inside", (rows) => { engine(rows, "serper", ["ok"], { providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/own" } }); return [look("serper")]; });
for (const script of ["huge", "e500", "reset0", "badjson"]) add(`search/own-address/${script}`, (rows) => { engine(rows, "serper", [script]); return [look("serper", { provider_options: { baseUrl: `${PUBLIC}/own` } })]; });
add("search/own-address/moved-inside", (rows) => { engine(rows, "searchapi", ["ok"]); return [look("searchapi", { provider_options: { baseUrl: `${PUBLIC}/inside/search` } })]; });
add("search/google-without-cx", (rows) => { builtin(rows, "google-pse", ["ok"]); return [look("google-pse"), look("google-pse", { provider_options: { cx: "cx-3" } })]; });
add("search/accounts/next", (rows) => { engine(rows, "serper", ["e429", "e500", "ok"]); return times(3, look("serper")); });
add("search/accounts/none-left", (rows) => { engine(rows, "tavily", ["e429", "e500"]); return times(3, look("tavily")); });
add("search/accounts/refused-at-once", (rows) => { engine(rows, "serper", ["e400", "ok"]); return times(2, look("serper")); });
add("search/accounts/none", () => [look("serper"), look("gemini"), look("ollama-search")]);
add("search/accounts/without-key", (rows) => { engine(rows, "serper", ["ok"], { apiKey: "" }); engine(rows, "gemini", ["ok"], { apiKey: "" }); return [look("serper"), look("gemini")]; });
add("search/accounts/waited", (rows) => { engine(rows, "serper", ["ok"], { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }); return [look("serper")]; });
add("search/accounts/borrowed", (rows) => { builtin(rows, "ollama", ["e429", "ok"]); return times(2, look("ollama-search")); });
add("search/accounts/own-first", (rows) => { builtin(rows, "ollama", ["ok"]); engine(rows, "ollama-search", ["e401"]); return times(2, look("ollama-search")); });
add("search/accounts/locked-for-search-only", (rows) => { engine(rows, "exa", ["e429"]); return [look("exa"), post("/v1/web/fetch", { provider: "exa", url: "http://93.184.216.34/" })]; });
add("search/names", (rows) => { engine(rows, "brave-search", ["ok"]); const alias = aliases.idToAlias?.["brave-search"] || "brave"; return [look(alias), look("brave-search/search"), look("deepseek"), look("tidak-ada"), look("openai/gpt-5"), look("xai/x"), look("serper ")]; });
add("search/combos", (rows) => { engine(rows, "serper", ["e500"]); engine(rows, "tavily", ["ok"]); combo(rows, "cari", ["serper", "tavily"]); combo(rows, "luar", ["tidak-ada", "gemini"]); combo(rows, "bersarang", ["serper", "cari"]); return [look("cari"), look("combo/cari"), look("luar"), look("combo/tidak"), look("bersarang")]; });
add("search/combos-round-robin", (rows) => { engine(rows, "serper", ["ok"]); engine(rows, "tavily", ["ok"]); combo(rows, "cari", ["serper", "tavily"]); return { steps: times(4, look("cari")), settings: { comboStrategy: "round-robin" } }; });
const REFUSED_LOOKUP = (path, good) => REFUSED(path, good, "serper").concat(post(path, { ...good, provider: 7 }), post(path, { ...good, provider: "", model: "" }));
add("search/refused", (rows) => { engine(rows, "serper", ["ok"]); return [...REFUSED_LOOKUP("/v1/search", { query: "cari x" }), ...["", "  ", 5, null, ["a"], "\u0001x", "\u3000"].map((query) => look("serper", { query })), look("serper", { country: 5 }), look("serper", { domain_filter: "abc" }), look("tavily", { domain_filter: [5] })]; });
add("search/keys", (rows) => {
  engine(rows, "serper", ["ok"]);
  combo(rows, "gabung", ["serper"]);
  key(rows, "sk-all"); key(rows, "sk-kind", { allowedKinds: ["webSearch"] }); key(rows, "sk-other", { allowedKinds: ["webFetch"] }); key(rows, "sk-provider", { allowedProviders: ["tavily"] }); key(rows, "sk-combos", { allowedCombos: [] });
  return { settings: LOCKED, steps: [look("serper"), ...["nope", "sk-all", "sk-kind", "sk-other", "sk-provider", "sk-combos"].flatMap((k) => [look("serper", {}, bearer(k)), look("gabung", {}, bearer(k))]), look("serper", {}, { ...FAR, "x-api-key": "sk-all" })] };
});

// Web pages.
const read_ = (provider, more = {}, headers) => post("/v1/web/fetch", { provider, url: "http://93.184.216.34/hal?a=1", ...more }, headers);
const READERS = Object.keys(MEDIA).filter((id) => MEDIA[id].fetchConfig);
for (const id of READERS) {
  add(`fetch/provider/${id}`, (rows) => { builtin(rows, id, ["ok"]); return [read_(id), ...["markdown", "text", "html", "x", "", 5].map((format) => read_(id, { format })), ...[10, 0, -5, "7", "x", 1e9, 2.5, null].map((max_characters) => read_(id, { max_characters }))]; });
  for (const script of ["odd", "null", "other", "empty", "strange", "refused", "refused2", "failed", "failed2", "heading", "untitled", ...BROKEN]) {
    if (/^(failed|heading|untitled)/.test(script) && !{ tinyfish: /failed/, "jina-reader": /heading|untitled/ }[id]?.test(script)) continue;
    add(`fetch/answer/${id}/${script}`, (rows) => { builtin(rows, id, [script]); return [read_(id), read_(id, { max_characters: 12 })]; });
  }
}
add("fetch/pages", (rows) => {
  builtin(rows, "exa", ["ok"]);
  return ["", 5, "bukan alamat", "ftp://a.example", "http://127.0.0.1/", "http://localhost:8080", "http://nas.local/", "http://10.0.0.1", "http://192.168.1.1", "http://169.254.169.254/latest", "http://[::1]/", "http://[fd00::1]/", "http://[2606:4700::1]/", "http://u@93.184.216.34/", "http://:p@93.184.216.34/", "http://93.184.216.34:1/x y", "https://93.184.216.34", "http://tidak-ada.example/", "HTTP://93.184.216.34", "http://2130706433/", "http://1.1/", "http://224.0.0.1/", "http://ip6-loopback/"].map((url) => read_("exa", { url }));
});
add("fetch/accounts/next", (rows) => { builtin(rows, "firecrawl", ["e429", "e500", "ok"]); return times(3, read_("firecrawl")); });
add("fetch/accounts/none-left", (rows) => { builtin(rows, "jina-reader", ["e429", "e500"]); return times(3, read_("jina-reader")); });
add("fetch/accounts/none", () => [read_("firecrawl"), read_("jina-reader")]);
add("fetch/accounts/without-key", (rows) => { for (const id of READERS) builtin(rows, id, ["ok"], { apiKey: "", accessToken: "sk-ok" }); return READERS.map((id) => read_(id)); });
add("fetch/accounts/final", (rows) => { builtin(rows, "firecrawl", ["e400", "ok"]); return times(2, read_("firecrawl")); });
add("fetch/names", (rows) => { builtin(rows, "jina-reader", ["ok"]); return [read_(aliases.idToAlias?.["jina-reader"] || "jina"), { ...read_("x"), body: { model: "jina-reader", url: "http://93.184.216.34/" } }, read_("jina-reader/fetch"), read_("serper"), read_("tidak-ada")]; });
add("fetch/combos", (rows) => { builtin(rows, "firecrawl", ["e500"]); builtin(rows, "exa", ["ok"]); combo(rows, "baca", ["firecrawl", "exa"]); combo(rows, "luar", ["serper", "tidak-ada"]); return [read_("baca"), read_("combo/baca", { format: "html" }), read_("luar")]; });
add("fetch/refused", (rows) => { builtin(rows, "exa", ["ok"]); return REFUSED_LOOKUP("/v1/web/fetch", { url: "http://93.184.216.34/" }); });
add("fetch/keys", (rows) => {
  builtin(rows, "exa", ["ok"]);
  combo(rows, "gabung", ["exa"]);
  key(rows, "sk-all"); key(rows, "sk-kind", { allowedKinds: ["webFetch"] }); key(rows, "sk-other", { allowedKinds: ["webSearch"] }); key(rows, "sk-provider", { allowedProviders: ["tavily"] }); key(rows, "sk-combos", { allowedCombos: [] });
  return { settings: LOCKED, steps: [read_("exa"), ...["nope", "sk-all", "sk-kind", "sk-other", "sk-provider", "sk-combos"].flatMap((k) => [read_("exa", {}, bearer(k)), read_("gabung", {}, bearer(k))]), read_("exa", {}, { ...FAR, "x-api-key": "sk-all" })] };
});

// Videos.
const film = (model, more = {}, headers, action = "generations") => post(`/v1/videos/${action}`, { ...(model === undefined ? {} : { model }), prompt: "Kucing berlari ✓", duration: 5, ...more }, headers);
const poll = (id, connection, query = "", headers = {}) => get(`/v1/videos/${id}${query}`, { ...(connection ? { "x-connection-id": connection } : {}), ...headers });
const filmer = (id) => ofType(id, "video") || "film-1";
/** Accounts that may also make the videos of `filmer`. */
const studio = (rows, id, scripts, more = {}) => { builtin(rows, id, scripts, { ...more, providerSpecificData: { ...(ofType(id, "video") ? {} : { enabledModels: [filmer(id)] }), ...more.providerSpecificData } }); return `${id}/${filmer(id)}`; };
for (const id of ["xai", "openrouter"]) {
  add(`video/provider/${id}`, (rows) => {
    const m = studio(rows, id, ["ok"]);
    const own = rows.connections[0].id;
    return [film(m), film(m, { image: { url: INLINE }, n: 1.5 }, { "idempotency-key": "kunci-1" }), film(m, {}, {}, "edits"), film(m, {}, {}, "extensions"), film(m, {}, { "x-connection-id": own }), film(m, {}, { "x-connection-id": "lain" }), poll("vid-1", own), poll("vid%201%2Fx", own), poll("vid-1", own, `?provider=${id}`), poll("vid-1", own, "?provider=lain"), poll("vid-1"), poll("vid-1", "tidak-ada")];
  });
  for (const script of ["odd", "other", "leak-rahasia-panjang", ...BROKEN]) add(`video/answer/${id}/${script}`, (rows) => { const m = studio(rows, id, [script]); return [film(m), poll("vid-1", rows.connections[0].id), film(m)]; });
}
// Google's Veo.
const veo = "vertex/veo-3.1-generate-preview";
const operation = (script, more = {}) => Buffer.from(Object.entries({ projects: "proyek-uji", locations: "us-central1", publishers: "google", models: "veo-3.1-generate-preview", operations: `op-${script}`, ...more }).flat().join("/")).toString("base64url");
const google_ = (name, make, steps) => add(`video/google/${name}`, (rows) => { rows.connections.push(account("vertex", "ok", make())); return steps(rows.connections[0].id); });
const RENDER = { n: 2, duration: "8", aspect_ratio: "16:9", resolution: "1080p", seed: 0, negative_prompt: "kabur", storage_uri: "gs://x/y", generate_audio: 1, user: "u" };
google_("bodies", () => signed("ok"), () => [
  {}, RENDER, { duration: null, seed: null, generate_audio: null, aspect_ratio: "" }, { duration: "panjang", generate_audio: "" }, { image: INLINE }, { image_url: "gs://x/a.png" }, { image: "https://x.example/a.png" }, { image: { gcsUri: "gs://x/b.png" }, video: { gcsUri: "gs://x/c.mp4" } }, { image: ["a"], video: ["b"] }, { image: 5, video: "x" },
  { prompt: "" }, { prompt: undefined }, { prompt: "", image: INLINE }, { prompt: null, image: "", image_url: INLINE }, { prompt: { a: 1 } }, { image: "data:image/png;base64,a\nb" }, { image: "data:image/png,x" },
].map((more) => film(veo, more)));
google_("ways", () => signed("ok"), (own) => [film(veo, {}, {}, "edits"), film(veo, {}, {}, "extensions"), film("vertex/veo/../x"), film("vertex/a b"), film("vx/veo-2.0-generate-001", {}, { "idempotency-key": "k-1", "x-connection-id": own }), film("vertex/bukan-film"), film("vertex/"), film("veo-3.0-generate-001"), film("vertex"),
  { method: "POST", path: "/v1/videos/generations", headers: { "content-type": "application/json;x" }, raw: `{"model":"${veo}","prompt":"a","prompt":"b"}` }]);
for (const script of ["ok", "pending", "failed", "samples", "none", "hole", "notalist", "odd", ...BROKEN]) google_(`answer/${script}`, () => signed(script), (own) => [poll(operation(script), own), film(veo)]);
google_("ids", () => signed("ok"), (own) => ["vid-1", "%00", operation("a/b"), operation("a", { projects: "../x" }), operation("a", { models: "x y" }), `${operation("ok")}=`, `${operation("ok")}%20`, operation("ok".repeat(500)), Buffer.from("projects/a").toString("base64url"), operation("ok", { projects: "lain", locations: "eu" }), "é"].map((id) => poll(id, own)));
google_("polled", () => signed("ok"), (own) => [poll(operation("ok"), own, "?provider=vertex"), poll(operation("ok"), own, "?provider=xai"), poll(operation("ok"))]);
for (const [name, make] of Object.entries({
  key: () => place("proyek-ku"), "key-without-project": () => ({}), token: () => ({ apiKey: undefined, accessToken: "sk-ok-1", ...place("proyek-ku", "europe-west4") }), "token-own-project": () => ({ apiKey: undefined, accessToken: "sk-ok-1", projectId: "p-1", ...place("p-2") }),
  "token-to-renew": () => ({ apiKey: undefined, accessToken: "sk-ok-1", refreshToken: "sk-ok-2", ...place("p-2") }), person: () => person("ok", { quota_project_id: "p" }), "service-place": () => ({ ...signed("ok"), ...place("lain", "asia-southeast2") }), "service-bad": () => signed("tokenbad"),
  "service-rare": () => signed("ok", { private_key: PRIVATE.rare }), "project-odd": () => signed("ok", { project_id: "a/b" }), "place-odd": () => ({ ...signed("ok"), ...place(undefined, "x/../y") }), "place-number": () => ({ ...signed("ok"), ...place(undefined, 5) }), "again": () => signed("e401"),
})) google_(`account/${name}`, make, (own) => [film(veo), poll(operation("ok"), own)]);
add("video/unnamed", (rows) => { studio(rows, "xai", ["ok"]); return [film(undefined), film(""), film(null), film(filmer("xai")), film("tidak-dikenal"), film(0), { ...film("x"), raw: "null", body: undefined }, { ...film("x"), raw: "[1]", body: undefined }, { ...film("x"), raw: " { \"prompt\" : \"x\" , \"n\": 1.0 } ", body: undefined }]; });
add("video/forms", (rows) => {
  studio(rows, "xai", ["ok"]); studio(rows, "openrouter", ["ok"]);
  const form = { method: "POST", path: "/v1/videos/edits", form: [["model", "xai/film-1"], ["prompt", "x"], ["video", "ISI\u0001\r\nfilm", { name: "a.mp4", type: "video/mp4" }]] };
  return [form, { method: "POST", path: "/v1/videos/generations", headers: { "content-type": "text/plain" }, raw: "teks ✓" }, { method: "POST", path: "/v1/videos/generations", headers: { "content-type": "" }, raw: "{}" }, { method: "POST", path: "/v1/videos/generations", headers: { "content-type": "Application/JSON" }, raw: "{}" }, { method: "POST", path: "/v1/videos/generations", headers: { "content-type": "application/json; charset=utf-8" }, raw: "\uFEFF{\"prompt\":\"x\"}" }];
});
add("video/names", (rows) => { const m = studio(rows, "openrouter", ["ok"]); builtin(rows, "openai", ["ok"]); combo(rows, "gabung", [m]); return [film("gabung"), film("combo/gabung"), film("openai/sora"), film("deepseek/x"), film("nowhere/x"), film("/x"), film("x/"), film("openrouter/bukan-film"), film("openrouter/"), film(`${aliases.idToAlias?.openrouter || "openrouter"}/${filmer("openrouter")}`)]; });
add("video/accounts/next", (rows) => { const m = studio(rows, "openrouter", ["e429", "e401", "ok"]); return times(3, film(m)); });
add("video/accounts/not-after-a-start", (rows) => { const m = studio(rows, "openrouter", ["e500", "ok"]); return times(3, film(m)); });
add("video/accounts/none-left", (rows) => { const m = studio(rows, "openrouter", ["e429", "e403"]); return times(3, film(m)); });
add("video/accounts/none-left-unnamed", (rows) => { studio(rows, "xai", ["e429"]); return times(2, film(undefined)); });
add("video/accounts/none", () => [film(undefined), film("xai/x"), film(filmer("openrouter"))]);
add("video/accounts/polled-while-locked", (rows) => { const m = studio(rows, "openrouter", ["e429", "ok"]); const [a, b] = rows.connections.map((c) => c.id); return [film(m), poll("vid-1", a), poll("vid-1", b), poll("vid-1", a)]; });
add("video/accounts/polled-off", (rows) => { studio(rows, "xai", ["ok"], { isActive: 0 }); builtin(rows, "openai", ["ok"]); return rows.connections.map((c) => poll("vid-1", c.id)); });
add("video/accounts/polled-waited", (rows) => { studio(rows, "xai", ["ok"], { rateLimitedUntil: later(-5), testStatus: "unavailable", lastError: "Too fast", errorCode: 429, backoffLevel: 2 }); return [poll("vid-1", rows.connections[0].id)]; });
add("video/refused", (rows) => { const m = studio(rows, "openrouter", ["ok"]); return [...["{not json", "", "5", "\"x\""].map((raw) => ({ method: "POST", path: "/v1/videos/generations", raw })), film(7), film({ a: 1 }), film(["x"]), film(m, { x: "y".repeat(9 * 1024 * 1024) }), get("/v1/videos/generations"), get("/v1/videos"), get("/v1/videos/a/b"), { method: "DELETE", path: "/v1/videos/vid-1" }, { method: "OPTIONS", path: "/v1/videos/vid-1" }, { method: "OPTIONS", path: "/v1/videos/edits" }, { method: "POST", path: "/v1/videos/lain", body: {} }]; });
add("video/keys", (rows) => {
  const m = studio(rows, "openrouter", ["ok"]);
  const own = rows.connections[0].id;
  key(rows, "sk-all"); key(rows, "sk-kind", { allowedKinds: ["video"] }); key(rows, "sk-other", { allowedKinds: ["llm"] }); key(rows, "sk-provider", { allowedProviders: ["xai"] });
  return { settings: LOCKED, steps: [film(m), poll("vid-1", own), { ...film(m), body: undefined, raw: "{rusak" }, ...["nope", "sk-all", "sk-kind", "sk-other", "sk-provider"].flatMap((k) => [film(m, {}, bearer(k)), poll("vid-1", own, "", bearer(k))]), film(m, {}, { ...FAR, "x-api-key": "sk-all" })] };
});

renewals({ add, account, ask, later, times, combo, film, poll, embed, compatible });

// ── other ways to ask, and small questions ──────────────────────────────────

const PLAIN = ["ok", "think", "tools", "nousage", "cutoff", "filter", "empty", "comments", "crlf", "cut", "cut0", "nodone", "bytes", "reset", "gz", "jsonforstream", "sseforjson", "badjson", "sseerr", "sseerrlate", "e400", "e429ra", "e500", "policy"];

/** After a failure the account waits, so requests that fail get a case each. */
function apart(name, script, steps, build) {
  const parts = FAILING.test(script) ? steps.map((s) => [s]) : [steps];
  parts.forEach((part, i) => add(parts.length > 1 ? `${name}/${i}` : name, (rows) => part.map(build(rows))));
}
const FAILING = /^(e\d|quota|policy|billing|badjson|html|plain|nobody|reset0|cut0)/;

// Amazon: what is signed with, and what can be wrong with binary streams.
const CLAUDE = "bedrock/us.anthropic.claude-sonnet-4-5-20250929-v1:0";
const GROK = "bedrock-xai/us.xai.grok-4.6";
for (const [id, model] of [["bedrock", CLAUDE], ["bedrock-xai", GROK]]) {
  for (const client of CLIENTS) for (const script of FRAMED) add(`bedrock/frames/${id}/${client}/${script}`, (rows) => { builtin(rows, id, [script]); return [ask(client, model, { stream: true })]; });
  for (const [i, stream] of [true, false].entries()) add(`bedrock/moved/${id}/${i}`, (rows) => { builtin(rows, id, ["moved"]); return [ask("openai", model, { stream })]; });
  add(`bedrock/next/${id}`, (rows) => { builtin(rows, id, ["e429", "e401", "ok"]); return times(3, ask("openai", model, { stream: true })); });
  add(`bedrock/left/${id}`, (rows) => { builtin(rows, id, ["hang"]); return [{ ...ask("openai", model, { stream: true }), leave: 300 }]; });
}
for (const [name, more] of Object.entries({
  "no-id": { accessKeyId: undefined }, "temporary-bare": { accessKeyId: "ASIAsk-ok" }, temporary: { accessKeyId: "ASIAsk-ok", sessionToken: "  sesi  panjang/+=  " },
  region: { region: "eu-west-1" }, "region-spaces": { region: " eu-west-1\n" }, "region-upper": { region: "EU-WEST-1" }, "region-host": { region: "x.example/" }, "region-empty": { region: "" }, "region-number": { region: 5 }, "region-blank": { region: "  " },
  "profile-empty": { profile: "" },
})) for (const [i, stream] of [true, false].entries()) add(`bedrock/account/${name}/${i}`, (rows) => { builtin(rows, "bedrock", ["ok"], { providerSpecificData: more }); return [ask("openai", CLAUDE, { stream })]; });
add("bedrock/account/no-secret", (rows) => { builtin(rows, "bedrock", ["ok"], { apiKey: "" }); return [ask("openai", CLAUDE)]; });
profiles({ add, builtin, ask, model: CLAUDE, combo });
const ARN = "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-opus-4-8";
["br/us.anthropic.claude-opus-5", "aws-bedrock/anthropic.claude-x", "us.anthropic.claude-opus-5", "anthropic.claude-3-haiku-20240307-v1:0", "us.xai.grok-4.6", "global.xai.grok-4.6", "brx/xai.grok", "bedrock-grok/xai.grok", "bedrock/us.meta.llama4", "bedrock/us.xai.grok-4.6",
    "bedrock-xai/us.anthropic.claude-opus-5", "bedrock/claude-opus-5", `bedrock/${ARN}`, ARN, "bedrock/anthropic.claude a!'()*~é✓", `${CLAUDE}[1m]`].forEach((m, i) => add(`bedrock/names/${i}`, (rows) => { builtin(rows, "bedrock", ["ok"]); builtin(rows, "bedrock-xai", ["ok"]); return [ask("openai", m)]; }));
add("bedrock/combo", (rows) => { builtin(rows, "bedrock", ["e429"]); builtin(rows, "bedrock-xai", ["tools"]); combo(rows, "gabung", [CLAUDE, GROK]); return CLIENTS.flatMap((c) => [true, false].map((stream) => ask(c, "gabung", { stream, size: "rich" }))); });

// Google Vertex: how an account signs in, and where the request goes.
const FLASH = "vertex/gemini-2.5-flash";
const PARTNER = "vertex-partner/zai-org/glm-5-maas";
for (const [id, model] of [["vertex", FLASH], ["vertex-partner", PARTNER]]) {
  const as = (name, make, steps) => {
    const one = (steps, end = "") => add(`vertex/${id}/${name}${end}`, (rows) => { rows.connections.push(account(id, "ok", make())); return steps(model); });
    if (steps) one(steps);
    else for (const stream of [true, false]) one((m) => [ask("openai", m, { stream })], stream ? "/stream" : "/json");
  };
  as("key/bare", () => ({ apiKey: `sk-ok-${uuid()}` }));
  as("key/project", () => place("proyek-ku"));
  as("key/project-place", () => place("proyek-ku", "europe-west4"));
  as("key/place", () => ({ apiKey: `sk-ok-${uuid()}`, ...place(undefined, "europe-west4") }));
  as("key/no-project", () => ({ apiKey: `sk-noproject-${uuid()}` }));
  as("key/in-a-list", () => ({ apiKey: `sk-inalist-${uuid()}` }));
  as("key/odd-letters", () => ({ apiKey: "sk-ok-a b&c=d#e%20\u00e9", ...place("proyek-ku") }));
  as("service", () => signed("ok"));
  as("service/place", () => ({ ...signed("ok"), ...place("lain", "asia-southeast2") }));
  as("service/think", () => signed("think"), (m) => CLIENTS.flatMap((c) => [true, false].map((stream) => ask(c, m, { stream, size: "rich" }))));
  as("service/lines-as-text", () => signed("ok", { private_key: PRIVATE.usual.replaceAll("\n", "\\n") }));
  as("service/rare-key", () => signed("ok", { private_key: PRIVATE.rare }));
  as("service/old-key", () => signed("ok", { private_key: PRIVATE.old }));
  as("service/broken-key", () => signed("ok", { private_key: PRIVATE.usual.replace(/[A-Z]{2}/g, "*") }));
  as("service/no-key", () => signed("ok", { private_key: "" }));
  as("service/no-project", () => ({ ...signed("ok", { project_id: undefined }), ...place("proyek-ku") }));
  as("service/project-number", () => signed("ok", { project_id: 12345 }));
  for (const how of ["bad", "none", "text", "gone", "brief", "words", "endless"]) as(`service/token-${how}`, () => signed(`token${how}-ok`));
  // Refused once, or for good: the account gets a new token, and one more try.
  for (const script of ["expired", "e401", "e403", "reset"]) as(`service/again/${script}`, () => signed(script));
  as("person", () => person("ok", { quota_project_id: "proyek-ku" }));
  as("person/own-project", () => ({ ...person("ok"), ...place("proyek-lain") }));
  as("person/no-project", () => person("ok"));
  as("person/refused", () => person("e401", { quota_project_id: "p" }));
  as("person/odd", () => ({ apiKey: JSON.stringify({ type: "authorized_user", client_id: 7, client_secret: true, refresh_token: "sk-ok-1", quota_project_id: 5 }) }));
  for (const how of ["bad", "none", "text", "gone", "brief", "words", "endless"]) as(`person/token-${how}`, () => person(`token${how}-ok`, { quota_project_id: "p" }));
  as("token", () => ({ apiKey: undefined, accessToken: "sk-ok-1", ...place("proyek-ku") }));
  as("token/ends", () => ({ apiKey: undefined, accessToken: "sk-ok-1", expiresAt: later(90000), ...place("proyek-ku") }));
  as("service/twice", () => signed("ok"), (m) => times(2, ask("openai", m)));
  as("service/twice-brief", () => signed("tokenbrief-ok"), (m) => times(2, ask("openai", m)));
  as("person/twice", () => person("ok", { quota_project_id: "p" }), (m) => times(2, ask("openai", m)));
  as("token/no-project", () => ({ apiKey: undefined, accessToken: "sk-ok-1" }));
  as("token/to-renew", () => ({ apiKey: undefined, accessToken: "sk-ok-1", refreshToken: "sk-ok-2", expiresAt: later(90000), ...place("proyek-ku") }));
  as("json/broken", () => ({ apiKey: "{\"type\": \"service_account\", ", ...place("proyek-ku") }));
  as("moved", () => ({ apiKey: "sk-moved", ...place("proyek-ku") }));
  as("left", () => ({ apiKey: "sk-hang", ...place("proyek-ku") }), (m) => [{ ...ask("openai", m, { stream: true }), leave: 300 }]);
}
["vertex/gemini-4-argon", "vx/gemini-3.1-pro-preview", "vertex/tidak/ada", "vertex/a b?c#d", "vxp/deepseek-ai/deepseek-v3.2-maas"].forEach((m, i) => add(`vertex/models/${i}`, (rows) => { rows.connections.push(account(i === 4 ? "vertex-partner" : "vertex", "", signed("ok"))); return [ask("openai", m)]; }));
add("vertex/next", (rows) => { builtin(rows, "vertex", ["e429", "x", "ok"]); rows.connections[1].data.apiKey = serviceAccount("tokenbad-next"); return times(3, ask("openai", FLASH, { stream: true })); });
add("vertex/combo", (rows) => { rows.connections.push(account("vertex", "", signed("e429")), account("vertex-partner", "", signed("tools"))); combo(rows, "gabung", [FLASH, PARTNER]); return CLIENTS.flatMap((c) => [true, false].map((stream) => ask(c, "gabung", { stream, size: "rich" }))); });

// Google's format.
const google = (model, { stream = false, query = "", headers, raw, ...body } = {}) => ({ ...post(`/v1beta/models/${model}:${stream ? "streamGenerateContent" : "generateContent"}${query}`, { contents: [{ role: "user", parts: [{ text: "Halo" }] }], ...body }, headers), ...(raw === undefined ? {} : { body: undefined, raw }) });
const TALK = {
  systemInstruction: { parts: [{ text: "Jawab singkat." }, { text: "Pakai bahasa Indonesia." }] },
  contents: [{ role: "user", parts: [{ text: "Apa ini?" }, { inlineData: { mimeType: "image/png", data: PIXEL } }] }, { role: "model", parts: [{ text: "Titik." }] }, { parts: [{ text: "Lanjut" }, { text: 5 }, { text: null }] }],
  generationConfig: { maxOutputTokens: 700, temperature: 0.4, topP: 0.9 },
};
for (const kind of Object.keys(KINDS)) {
  for (const script of kind === "chat" ? PLAIN : ["ok", "think", "tools", "cutoff", "e400"]) {
    apart(`gemini/${kind}/${script}`, script, [true, false], (rows) => { const { prefix } = compatible(rows, kind, [script]); return (stream) => google(`${prefix}/m-1`, { stream, ...(script === "ok" ? TALK : {}) }); });
  }
}
add("gemini/names", (rows) => {
  const { prefix, id } = compatible(rows, "chat", ["ok"]);
  builtin(rows, "gemini", ["ok"]); builtin(rows, "deepseek", ["ok"]); combo(rows, "gabung", [`${prefix}/m-1`]);
  const path = (p) => ({ ...google("x"), path: p });
  return [...["gemini-2.5-flash", "gemini/gemini-2.5-flash", "models/gemini-2.5-flash", "deepseek/deepseek-chat", "deepseek-chat", "gabung", "combo/gabung", `${id}/m-1`, `${prefix}/a/b`, `${prefix}/m%20x`, "nowhere/m", "tak-ada"].flatMap((m) => [google(m), google(m, { stream: true })]),
    ...["", "/", `/${prefix}/m-1`, `/${prefix}/m-1:countTokens`, `/${prefix}/:generateContent`, `/${prefix}%2Fm-1:generateContent`, `/${prefix}/m-1%3AgenerateContent`, `/${prefix}/m-1:generateContent:streamGenerateContent`].map((p) => path(`/v1beta/models${p}`)), path(`/api/v1beta/models/${prefix}/m-1:generateContent`), path(`/v1beta/${prefix}/m-1:generateContent`), path("/v1beta"), path("/v1beta/openai/chat/completions")];
});
add("gemini/list", () => [get("/v1beta/models"), get("/api/v1beta/models"), get("/v1beta/models/"), get("/v1beta/models/gemini-2.5-flash"), get("/v1beta")]);
add("gemini/odd", (rows) => {
  const m = `${compatible(rows, "chat", ["ok"]).prefix}/m-1`;
  const odd = [{ contents: null }, { contents: undefined }, { contents: [] }, { contents: [{}] }, { contents: [5, "a"] }, { contents: [{ parts: null }, { parts: [] }] }, { contents: [{ parts: [{}, { text: { a: 1 } }, { text: ["x", null, "y"] }, 7] }] }, { systemInstruction: "teks" }, { systemInstruction: {} }, { systemInstruction: { parts: [{}] } }, { system_instruction: { parts: [{ text: "x" }] } }, { generationConfig: null }, { generationConfig: { maxOutputTokens: "9", temperature: null } }, { model: "lain", stream: true, max_tokens: 3 }, { safetySettings: [], tools: [{ functionDeclarations: [{ name: "a" }] }] }];
  return [...odd.map((b) => google(m, b)), ...["{not json", "", "[]", "5", "\"x\"", "false"].map((raw) => google(m, { raw })), google(m, { x: "y".repeat(9 * 1024 * 1024) }), google(m, { headers: { accept: "text/event-stream" } })];
});
// These stop Node in the middle, with a trace of its own code in the log.
for (const [name, body] of Object.entries({ null: { raw: "null" }, "null-content": { contents: [null] }, "null-part": { contents: [{ parts: [null] }] }, "text-for-parts": { contents: [{ parts: "x" }] }, "text-for-system": { systemInstruction: { parts: "x" } }, "one-content": { contents: { parts: [{ text: "a" }] } }, "number-for-contents": { contents: 5 } })) {
  add(`gemini/stumble/${name}`, (rows) => [google(`${compatible(rows, "chat", ["ok"]).prefix}/m-1`, body)]);
}
add("gemini/keys", (rows) => {
  const m = `${compatible(rows, "chat", ["ok"]).prefix}/m-1`;
  key(rows, "sk-right");
  return { settings: LOCKED, steps: [google(m), google(m, { headers: bearer("nope") }), google(m, { headers: bearer("sk-right") }), google(m, { headers: { "x-api-key": "sk-right" } }), google(m, { headers: { "x-goog-api-key": "sk-right" } }), google(m, { query: "?key=sk-right" }), google(m, { headers: { ...FAR, "x-goog-api-key": "sk-right" } }), google(m, { headers: FAR }), get("/v1beta/models"), get("/v1beta/models", FAR)] };
});
// Speech goes to Google as it is.
const AUDIO = { generationConfig: { responseModalities: ["AUDIO"], speechConfig: { voiceConfig: { prebuiltVoiceConfig: { voiceName: "Kore" } } } } };
const VOICE = "gemini-2.5-flash-preview-tts";
for (const script of ["ok", "gz", "nobody", "reset", "reset0", "silent", "e400", "e401", "e403", "e404", "e429", "e429ra", "quota", "e500", "e503"]) add(`gemini/speech/${script}`, (rows) => { builtin(rows, "gemini", [script, "ok"]); return [google(VOICE, AUDIO)]; });
add("gemini/speech/all-fail", (rows) => { builtin(rows, "gemini", ["e429ra", "reset0", "e500"]); return [google(VOICE, AUDIO), google(VOICE, AUDIO)]; });
add("gemini/speech/none", () => [google(VOICE, AUDIO)]);
add("gemini/speech/names", (rows) => { builtin(rows, "gemini", ["ok"], { name: "saya@contoh.id" }); return [google(VOICE), google(`gemini/${VOICE}`, AUDIO), google(`models/${VOICE}`, AUDIO), google(`models/gemini/${VOICE}`, AUDIO), google("gemini-2.5-flash", { generationConfig: { responseModalities: ["TEXT", "audio"] } }), google("gemini-2.5-flash", { generationConfig: { responseModalities: "AUDIO" } }), google(`openai/${VOICE}`, AUDIO), google("a%20b", AUDIO), google(VOICE, { ...AUDIO, stream: true, query: "?alt=sse&key=rahasia&x=a%20b&x=%C3%A9" }), google(VOICE, { ...AUDIO, query: "?key=rahasia" }), google(VOICE, { ...AUDIO, raw: "null" }), google(VOICE, { ...AUDIO, raw: "{" }), google(VOICE, { ...AUDIO, headers: { "content-type": "application/json; charset=utf-8", "x-connection-id": "lain" } })]; });
add("gemini/speech/token", (rows) => { builtin(rows, "gemini", ["ok"], { authType: "oauth", apiKey: undefined, accessToken: "sk-ok-token" }); builtin(rows, "gemini", ["ok"], { apiKey: undefined }); return [google(VOICE, AUDIO)]; });
add("gemini/speech/empty-account", (rows) => { builtin(rows, "gemini", ["ok"], { apiKey: "" }); return [google(VOICE, AUDIO)]; });
add("gemini/speech/locked", (rows) => { builtin(rows, "gemini", ["ok"], { [`modelLock_${VOICE}`]: later(90), testStatus: "unavailable", lastError: "Too fast", errorCode: 429 }); return [google(VOICE, AUDIO)]; });
add("gemini/speech/keys", (rows) => {
  builtin(rows, "gemini", ["ok"]); key(rows, "sk-right"); key(rows, "sk-off", { isActive: 0 });
  return { settings: LOCKED, steps: [{}, { headers: bearer("nope") }, { headers: bearer("sk-right") }, { headers: { "x-goog-api-key": "sk-right" } }, { headers: { "x-api-key": "sk-right" } }, { query: "?key=sk-right" }, { headers: bearer("") }, { headers: bearer("sk-off") }].map((more) => google(VOICE, { ...AUDIO, ...more })) };
});

// Ollama's format.
const ollama = (model, more = {}, headers) => post("/v1/api/chat", { model, messages: [{ role: "user", content: "Halo" }], ...more }, headers);
for (const kind of Object.keys(KINDS)) {
  for (const script of kind === "chat" ? [...PLAIN, "onlytool", "blank"] : ["ok", "think", "tools", "e400"]) {
    apart(`ollama/${kind}/${script}`, script, [undefined, true, false], (rows) => { const { prefix } = compatible(rows, kind, [script]); return (stream) => ollama(`${prefix}/m-1`, { stream }); });
  }
}
add("ollama/odd", (rows) => {
  const m = `${compatible(rows, "chat", ["ok"]).prefix}/m-1`;
  return [ollama(undefined), ollama(""), ollama(5), ollama("nowhere/m"), ollama("tak-ada"), ollama(m, {}, { accept: "text/event-stream" }), ollama(`${m}[1m]`, { stream: true }), ...["{not json", "", "[]", "5"].map((raw) => ({ method: "POST", path: "/v1/api/chat", raw })), ollama(m, { x: "y".repeat(9 * 1024 * 1024) }), get("/v1/api/chat"), { ...ollama(m), path: "/api/v1/api/chat" }];
});
add("ollama/keys", (rows) => { const m = `${compatible(rows, "chat", ["ok"]).prefix}/m-1`; key(rows, "sk-right"); return { settings: LOCKED, steps: [ollama(m), ollama(m, { stream: true }, bearer("sk-right"))] }; });

// The short form of the Responses endpoint.
for (const kind of Object.keys(KINDS)) {
  for (const script of ["ok", "tools", "think", "e400", "cut0"]) {
    apart(`compact/${kind}/${script}`, script, [undefined, true, false], (rows) => { const { prefix } = compatible(rows, kind, [script]); return (stream) => ({ ...ask("responses", `${prefix}/m-1`, { stream, size: script === "ok" ? "rich" : "small" }), path: "/v1/responses/compact" }); });
  }
}
add("compact/odd", (rows) => { const m = `${compatible(rows, "chat", ["ok"]).prefix}/m-1`; const at = { path: "/v1/responses/compact" }; return [{ ...ask("responses", m, { headers: { accept: "application/json" } }), ...at }, { ...ask("responses", "nowhere/m"), ...at }, ...["{not json", "", "[]", "\"x\""].map((raw) => ({ method: "POST", ...at, raw })), { ...ask("responses", m, { x: "y".repeat(9 * 1024 * 1024) }), ...at }, { ...ask("responses", m), path: "/v1/v1/responses/compact" }]; });

// The length of a prompt.
add("count/shapes", () => {
  const all = [{}, [], 5, "teks", true, { messages: "x" }, { messages: {} }, { messages: [null, 5, "a", [], {}] }, { system: "é😀", messages: [{ content: "é😀" }] }, { system: [{ type: "text", text: "abc" }, null], tools: [{ name: "x", input_schema: { type: "object", properties: { a: { type: "string" } } } }] }, { system: 12.5, tools: true }, { messages: [{ content: 1e21 }, { content: { a: [1, 2, { b: null }] } }, { content: false }] },
    { messages: [{ content: [null, "teks", 5, ["a", "b"], { type: "text" }, { type: "text", text: ["a", { b: "c" }] }, { type: "tool_use", id: "x", name: "ab", input: { k: "v" } }, { type: "tool_result", tool_use_id: "x", content: [{ type: "text", text: "isi" }] }, { type: "tool_result", content: "isi" }, { type: "thinking", thinking: "pikir", signature: "s" }, { type: "image", source: { type: "base64", data: "AAAA" } }, { type: 5, z: 1 }] }] }];
  const at = "/v1/messages/count_tokens";
  return [...all.map((b) => post(at, b)), ...["", "{", "null ", " {} ", "\ufeff{}", "nul"].map((raw) => ({ method: "POST", path: at, raw })), post(at, { messages: [{ content: "y".repeat(9 * 1024 * 1024) }] }), ...["/v1/v1/messages/count_tokens", "/api/v1/messages/count_tokens", `${at}?beta=true`].map((p) => post(p, { system: "abcde" })), get(at), post(at, {}, FAR)];
});
add("count/null", () => [{ method: "POST", path: "/v1/messages/count_tokens", raw: "null" }]);

// Facts about models.
const about = (id, more = "") => get(`/v1/models/info?id=${encodeURIComponent(id)}${more}`);
const REGISTRY = read("registry");
const NAMES = [...new Set([...Object.keys(models), ...REGISTRY.flatMap((e) => [e.id, e.alias, e.uiAlias, ...(e.aliases || [])]).filter(Boolean)])];
for (let part = 0; part < 6; part++) {
  add(`info/models/${part}`, () => NAMES.filter((_, i) => i % 6 === part).flatMap((alias) => {
    const own = models[alias] || models[aliases.idToAlias?.[alias]] || [];
    const kinds = [...new Set(own.map((m) => m.kind || m.type || "llm"))];
    return [...kinds.map((k) => about(`${alias}/${own.find((m) => (m.kind || m.type || "llm") === k).id}`)), about(`${alias}/search`), about(`${alias}/fetch`)];
  }));
}
add("info/kinds", () => ["", "&kind=llm", "&kind=tts", "&kind=image", "&kind=", "&kind=x", "&kind=embedding"].flatMap((k) => ["openai/gpt-image-1", "openai/gpt-4o-mini-tts", "gemini/gemini-2.5-flash", "openai/text-embedding-3-small"].map((id) => about(id, k))));
add("info/refused", () => [get("/v1/models/info"), get("/v1/models/info?id="), about("x"), about("/"), about("a/"), about("nowhere/m"), about("openai/tak-ada"), about("openai/é \"x\""), get("/v1/models/info?id=openai/gpt-5&id=x"), get("/v1/models/info?ID=openai/gpt-5"), { method: "POST", path: "/v1/models/info", body: {} }, get("/v1/models/info?id=openai/search", FAR), get("/v1/models/info/x"), get("/v1/v1/models/info?id=exa/search"), get("/api/v1/models/info?id=exa/search")]);

// What browsers ask before they send something from another website.
// Every way to a model is closed to strangers.
const WAYS_IN = ["/v1/responses", "/responses", "/Responses", "/V1/chat/completions", "/v1/V1/messages", "/systemone", "/SYSTEMONE", "/codex/x", "/CODEX/x", "/V1BETA/models/x:generateContent", "/responses/x", "/api/V1/responses"];
for (const [name, settings] of Object.entries({ "remote-ways": {}, "remote-ways-locked": LOCKED })) keys(name, (rows, { prefix }) => { key(rows, "sk-right"); rows.connections[0].data.providerSpecificData.enabledModels = ["m-1"]; const at = (path, headers) => ({ ...ask(/messages/.test(path) ? "claude" : /chat/.test(path) ? "openai" : "responses", `${prefix}/m-1`, { headers }), path }); return [...WAYS_IN.map((p) => at(p, FAR)), ...WAYS_IN.map((p) => at(p, { ...FAR, ...bearer("nope") })), ...WAYS_IN.slice(0, 5).map((p) => at(p, { ...FAR, ...bearer("sk-right") })), get("/V1/models", FAR), get("/responses", FAR), get("/responses", { ...FAR, ...bearer("sk-right") })]; }, settings);
keys("remote-ways-open", (rows, { prefix }) => WAYS_IN.slice(0, 4).map((path) => ({ ...ask(/chat/.test(path) ? "openai" : "responses", `${prefix}/m-1`, { headers: FAR }), path })), { allowRemoteNoApiKey: true });
add("paths/rewrites-of-others", (rows) => { builtin(rows, "nace", ["ok"]); const ask = decide(`nace/${decider("nace")}`); return [...["/systemone", "/SystemOne", "/systemone/", "/systemone/x", "/V1/systemone"].map((path) => ({ ...ask, path })), get("/v1beta/Models"), get("/responses"), get("/systemone")]; });
add("models/rewrites", (rows) => { rows.connections.push(account("deepseek", "ok")); return ["/V1/models", "/V1", "/V1/V1/models/llm", "/V1BETA/models", "/V1/models/info?id=deepseek/deepseek-chat"].map((p) => get(p)); });

const WAYS = ["chat/completions", "messages", "messages/count_tokens", "responses", "responses/compact", "api/chat", "models", "models/info", "models/image", "models/none", "models/a/b", "embeddings", "systemone", "images/generations", "audio/speech", "audio/transcriptions", "audio/voices", "search", "web/fetch", "videos/generations", "videos/vid-1", "videos", "nothing", ""];
const before = (path, headers = {}) => ({ method: "OPTIONS", path, headers: { origin: "http://localhost:3000", "access-control-request-method": "POST", ...headers } });
add("before/v1", () => [...WAYS.map((w) => before(`/v1/${w}`)), ...["/v1", "/v1/v1", "/api/v1", "/codex/x", "/responses", "/systemone", "/Responses", "/V1/messages", "/V1/v1", "/v1beta", "/v1beta/models", "/v1beta/models/", "/v1beta/models/x", "/v1beta/models/a/b:generateContent", "/v1/v1/messages", "/api/v1/search"].map((p) => before(p))]);
add("before/far", () => ["/v1/messages", "/v1beta/models"].flatMap((p) => [before(p, FAR), before(p, { origin: "https://situs.example" })]));
add("before/open", () => ({ settings: { allowRemoteNoApiKey: true }, steps: ["/v1/messages", "/v1beta/models/x"].map((p) => before(p, FAR)) }));
add("models/root", (rows) => { builtin(rows, "deepseek", ["ok"]); return [get("/v1"), get("/v1/v1"), get("/api/v1"), get("/v1/"), get("/v1?x=1"), { method: "POST", path: "/v1", body: {} }]; });

programs({ add, account, builtin, combo, ask, clients: CLIENTS, devin: DEVIN });
dashboard({ add, account, builtin, compatible, combo, key, get, post, later, FAR, models, REGISTRY });
signIn({ add, account, combo, key, get, post, FAR, CLI });
link({ add, account, get, post, later, FAR });
checks({ add, account, compatible, key, get, post, later, FAR, models, aliases, PSD, PROVIDERS, REGISTRY, serviceAccount });
small({ add, account, combo, get, post, FAR, REGISTRY, session, CLI });
plans({ add, account, get, post, later, FAR });
voices({ add, account, get, post, session, FAR });
headroom({ add, get, post, FAR, session, CLI });
aside({ add, builtin, get, post, FAR, session, CLI });
pages({ add, get, session, CLI });
tools({ add, account, key, get, post, FAR, REGISTRY, session, CLI });
translator({ add, account, builtin, compatible, combo, post, later, FAR, BODIES, PROVIDERS, models, aliases, WEATHER });

export const HOSTS = [...["us-east-1", "eu-west-1"].flatMap((r) => [`bedrock-runtime.${r}.amazonaws.com`, `bedrock.${r}.amazonaws.com`]), "oauth2.googleapis.com", "auth.x.ai", "api.fal.ai", "aiplatform.googleapis.com", "models.contoh.id", ...ELSEWHERE, ...PLANS, ...VOICES, ...SHOPS, ...SHORT, PORTAL, SERVICE, ...PLACES, ...AMAZON, ...new Set([...JSON.stringify([PROVIDERS, MEDIA, REGISTRY]).matchAll(/https:\/\/([a-zA-Z0-9.-]+[a-zA-Z0-9])/g)].map((m) => m[1]))];
