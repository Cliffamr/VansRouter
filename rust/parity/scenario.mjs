#!/usr/bin/env node
// Runs a long random sequence of database operations through the original JS and
// writes every step with its result. `replay --scenario` repeats the steps in Rust
// on a copy of the same empty database and compares results and table contents.
//   DATA_DIR=<empty dir> node scenario.mjs --out steps.jsonl --base base.sqlite [--steps 800] [--seed 1]
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { syncBuiltinESMExports } from "node:module";
import { encode } from "./codec.mjs";

const arg = (n, d) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : d; };
const NOW = 1_700_000_000_123, RealDate = Date;
let shift = 0, ids = 0, seed = Number(arg("seed", 1)) * 7919 + 12345;
globalThis.Date = class extends RealDate {
  constructor(...a) { if (a.length) super(...a); else super(NOW + shift); }
  static now() { return NOW + shift; }
};
Math.random = () => 0.5;
crypto.randomUUID = () => `00000000-0000-4000-8000-${String(++ids).padStart(12, "0")}`;
syncBuiltinESMExports();
const say = console.error.bind(console);
for (const k of ["log", "info", "warn", "error", "debug"]) console[k] = () => {};

const { load } = await import("../scripts/js-hooks.mjs");
const db = await load("src/lib/db/index.js");
const { getAdapter } = await load("src/lib/db/driver.js");
const details = await load("src/lib/db/repos/requestDetailsRepo.js");
const usage = await load("src/lib/db/repos/usageRepo.js");
const { TABLES } = await load("src/lib/db/schema.js");
const adapter = await getAdapter();
adapter.checkpoint();
fs.copyFileSync(path.join(process.env.DATA_DIR, "db/data.sqlite"), arg("base"));

const rnd = (n) => { seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff; return (seed >>> 8) % n; };
const pick = (a) => a[rnd(a.length)];
const maybe = (v, p = 2) => (rnd(p) ? undefined : v);
const strip = (o) => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined));
const known = { conn: [], node: [], pool: [], key: [], combo: [], keyText: [] };
const id = (kind) => (known[kind].length && rnd(12) ? pick(known[kind]) : "missing-id");
const PROVIDERS = ["openai", "github", "codex", "cursor", "deepseek", "openai-compatible-chat-abc", "glm"];
const MODELS = ["gpt-5", "deepseek-chat", "kr/claude-sonnet-4.5", "a|b", "claude-sonnet-4-5-20250929", "héé/😀"];
const odd = () => pick([null, "", 0, 1, 7, 2.5, true, false, "x\0y", "😀", ["a"], { a: { b: 1 } }]);

const connection = () => strip({
  provider: pick(PROVIDERS), authType: pick(["oauth", "apikey", "access_token", undefined, "cookie"]),
  name: maybe(pick(["main", "second", "", "akun 😀"])), email: maybe(pick(["a@x.io", "b@x.io", null])),
  apiKey: maybe(`sk-${rnd(5)}`), accessToken: maybe("tok"), refreshToken: maybe("ref", 3), priority: maybe(rnd(6), 3),
  isActive: maybe(!!rnd(3), 3), testStatus: maybe(pick(["active", "unavailable"])), expiresIn: maybe(3600, 3), lastError: maybe(null, 4),
  displayName: maybe("Disp", 4),
  providerSpecificData: maybe(strip({ chatgptAccountId: maybe(pick(["w1", "w2"])), username: maybe(pick(["u1", "u2"]), 3), machineId: maybe(pick(["m1", "m2"]), 3), githubLogin: maybe("octo", 3), maxConcurrency: maybe(rnd(4), 4) })),
});
const patch = () => strip({
  testStatus: maybe(pick(["active", "unavailable", "expired"])), lastError: maybe(pick([null, "boom", 5]), 3), errorCode: maybe(pick([429, "x", null]), 3),
  backoffLevel: maybe(rnd(5), 3), [`modelLock_${pick(MODELS)}`]: maybe(pick([null, "2023-11-14T23:00:00.000Z"])), priority: maybe(rnd(5), 4),
  isActive: maybe(!!rnd(2), 4), name: maybe(pick(["renamed", null]), 5), rateLimitedUntil: maybe("2023-11-15T00:00:00.000Z", 4), [pick(["extra", "a.b"])]: maybe(odd(), 4), lastUsedAt: maybe("2023-11-14T22:13:20.123Z", 4),
});
const tokens = () => pick([
  {}, { prompt_tokens: rnd(3000), completion_tokens: rnd(900) }, { input_tokens: rnd(3000), output_tokens: rnd(900), cache_read_input_tokens: rnd(500), cache_creation_input_tokens: rnd(90) },
  { prompt_tokens: 10 + rnd(5000), completion_tokens: rnd(5), cached_tokens: rnd(10), reasoning_tokens: rnd(70) },
]);
const record = () => strip({
  timestamp: maybe(new RealDate(NOW + shift - rnd(3) * 43_200_000 - rnd(900_000)).toISOString(), 3), provider: maybe(pick(PROVIDERS), 1) ?? pick([null, undefined]), model: pick([...MODELS, null]),
  connectionId: pick([id("conn"), null, undefined]), apiKey: pick([undefined, null, id("keyText"), "short", "sk-0123456789abcdef"]),
  endpoint: pick(["/v1/chat/completions", "/v1/messages", null, undefined]), status: pick(["ok", "success", undefined]), tokens: pick([tokens(), tokens(), tokens(), undefined]),
});
const detail = () => strip({
  id: maybe(`d-${rnd(25)}`), provider: pick(PROVIDERS), model: pick(MODELS), connectionId: maybe(id("conn")), timestamp: maybe(new RealDate(NOW + shift).toISOString()), status: pick(["success", "error", "pending"]),
  latency: maybe({ ttft: rnd(900), total: rnd(9000) }), tokens: maybe(tokens()), apiKeyName: maybe("k", 4),
  request: pick([undefined, { headers: { Authorization: "Bearer x", "X-Api-Key": "k", cookie: "c", accept: "*/*", "x-refresh-token": "z" }, body: { a: 1 } }, { messages: [{ role: "user", content: "é😀 ".repeat(rnd(4000)) }] }]),
  providerRequest: maybe({ big: "x".repeat(rnd(12000)) }), response: pick([null, { content: "hi" }, "text"]), providerResponse: maybe(pick([{ ok: true }, "[Streaming - raw response not captured]"])),
});
const keep = (kind, r) => { if (r?.id && !known[kind].includes(r.id)) known[kind].push(r.id); return r; };
/** name → [make arguments, run] */
const OPS = {
  "conn.create": [() => [connection()], async (d) => keep("conn", await db.createProviderConnection(d))],
  "conn.update": [() => [id("conn"), patch()], (i, d) => db.updateProviderConnection(i, d)],
  "conn.list": [() => [strip({ provider: maybe(pick(PROVIDERS)), isActive: maybe(!!rnd(2)) })], (f) => db.getProviderConnections(f)],
  "conn.get": [() => [id("conn")], (i) => db.getProviderConnectionById(i)],
  "conn.delete": [() => [id("conn")], (i) => db.deleteProviderConnection(i)],
  "conn.bulk": [() => [Array.from({ length: 1 + rnd(3) }, () => ({ ...connection(), ...(rnd(5) ? { apiKey: "k", name: pick(["b1", "b2", "main"]) } : {}) }))], (l) => db.createProviderConnectionsBulk(l)],
  "node.create": [() => [strip({ id: maybe(`openai-compatible-${rnd(4)}`), type: pick(["openai-compatible", "anthropic-compatible"]), name: pick(["N1", null]), prefix: pick(["ds", "my"]), apiType: maybe("chat"), baseUrl: "https://x.io/v1" })], async (d) => keep("node", await db.createProviderNode(d))],
  "node.update": [() => [id("node"), strip({ name: maybe("N2"), prefix: maybe("zz"), baseUrl: maybe(null, 3) })], (i, d) => db.updateProviderNode(i, d)],
  "node.list": [() => [strip({ type: maybe("openai-compatible") })], (f) => db.getProviderNodes(f)],
  "node.delete": [() => [id("node")], (i) => db.deleteProviderNode(i)],
  "pool.create": [() => [strip({ name: "p", proxyUrl: pick(["http://p:1", ""]), type: maybe(pick(["http", "vercel"])), strictProxy: maybe(true), isActive: maybe(false, 4), noProxy: maybe("x.io", 3) })], async (d) => keep("pool", await db.createProxyPool(d))],
  "pool.update": [() => [id("pool"), strip({ testStatus: maybe(pick(["active", "error"])), lastError: maybe("bad"), isActive: maybe(!!rnd(2)) })], (i, d) => db.updateProxyPool(i, d)],
  "pool.list": [() => [strip({ isActive: maybe(!!rnd(2)), testStatus: maybe("active") })], (f) => db.getProxyPools(f)],
  "pool.delete": [() => [id("pool")], (i) => db.deleteProxyPool(i)],
  "fit.put": [() => [id("pool"), pick(["glm::m1", "glm::*", "a_b::x", "axb::x"]), NOW + shift + pick([-5000, 60000, 1.5]), pick(["r", ""])], async (...a) => { await db.upsertProxyPoolFitness(...a); return null; }],
  "fit.list": [() => [pick([null, id("pool")])], (p) => db.listProxyPoolFitness(p)],
  "fit.expire": [() => [NOW + shift], async (t) => { await db.deleteExpiredProxyPoolFitness(t); return null; }],
  "fit.clear": [() => [pick(["glm", "a_b", null])], async (p) => { await db.clearProxyPoolFitness(p); return null; }],
  "key.add": [() => [pick(["laptop", null]), `sk-test-${ids}-${rnd(1e6)}`, "machine"], async (name, key, m) => {
    // createApiKey derives the key text from the machine; only the storage is compared here.
    const k = { id: crypto.randomUUID(), name, key, machineId: m, isActive: true, createdAt: new Date().toISOString(), allowedProviders: null, allowedCombos: null, allowedKinds: null };
    adapter.run(`INSERT INTO apiKeys(id, key, name, machineId, isActive, createdAt, allowedProviders, allowedCombos, allowedKinds) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)`, [k.id, key, name, m, 1, k.createdAt, null, null, null]);
    known.keyText.push(key);
    return keep("key", k);
  }],
  "key.update": [() => [id("key"), strip({ isActive: maybe(!!rnd(3)), name: maybe("n"), allowedProviders: maybe(pick([null, [], ["openai"], "x"])), allowedCombos: maybe(pick([null, ["c"]])), allowedKinds: maybe(pick([null, ["llm"]])) })], (i, d) => db.updateApiKey(i, d)],
  "key.validate": [() => [id("keyText")], (k) => db.validateApiKey(k)],
  "key.list": [() => [], () => db.getApiKeys()],
  "key.delete": [() => [id("key")], (i) => db.deleteApiKey(i)],
  "combo.create": [() => [strip({ name: `combo-${ids}`, kind: maybe("webSearch", 4), models: maybe(["openai/gpt-5", "glm/glm-5"], 1), context_length: maybe(rnd(9) * 1000, 3) })], async (d) => keep("combo", await db.createCombo(d))],
  "combo.update": [() => [id("combo"), strip({ models: maybe(pick([[], ["a/b"], null])), context_length: maybe(pick([null, 5]), 3), kind: maybe(null, 3) })], (i, d) => db.updateCombo(i, d)],
  "combo.byName": [() => [`combo-${rnd(40)}`], (n) => db.getComboByName(n)],
  "combo.list": [() => [], () => db.getCombos()],
  "combo.delete": [() => [id("combo")], (i) => db.deleteCombo(i)],
  "alias.set": [() => [pick(["fast", "a b", "1"]), pick(["openai/gpt-5", null, { x: 1 }])], async (a, m) => { await db.setModelAlias(a, m); return null; }],
  "alias.delete": [() => [pick(["fast", "none"])], async (a) => { await db.deleteModelAlias(a); return null; }],
  "alias.all": [() => [], () => db.getModelAliases()],
  "custom.add": [() => [strip({ providerAlias: pick(["ds", "gh"]), id: pick(MODELS), type: maybe(pick(["image", "llm"])), name: maybe("Nm"), caps: maybe({ vision: true }, 3), transport: maybe({ baseUrl: "u" }, 4) })], (m) => db.addCustomModel(m)],
  "custom.bulk": [() => [[{ providerAlias: "ds", id: pick(MODELS), name: maybe("B") }, { id: "x" }, { providerAlias: "gh", id: pick(MODELS) }].map(strip)], (l) => db.addCustomModelsBulk(l)],
  "custom.delete": [() => [{ providerAlias: "ds", id: pick(MODELS) }], async (m) => { await db.deleteCustomModel(m); return null; }],
  "custom.all": [() => [], () => db.getCustomModels()],
  "disabled.add": [() => [pick(["ds", "gh"]), [pick(MODELS), pick(MODELS)]], async (p, l) => { await db.disableModels(p, l); return null; }],
  "disabled.remove": [() => [pick(["ds", "gh"]), pick([[], [pick(MODELS)]])], async (p, l) => { await db.enableModels(p, l); return null; }],
  "disabled.all": [() => [], () => db.getDisabledModels()],
  "settings.update": [() => [strip({ rtkEnabled: maybe(!!rnd(2)), comboStrategies: maybe({ a: { fallbackStrategy: "smart" } }, 3), customPrompt: maybe("hé"), observabilityMaxRecords: maybe(pick([0, 8, 15]), 3), observabilityMaxJsonSize: maybe(pick([1, 2, 999, "3", null]), 3), [pick(["x", "y"])]: maybe(odd(), 3) })], (d) => db.updateSettings(d)],
  "settings.get": [() => [], () => db.getSettings()],
  "price.update": [() => [{ [pick(["gh", "openai", "glm"])]: { [pick(["gpt-5", "gpt-5.3-codex"])]: { input: rnd(9), output: rnd(30) / 4 } } }], (d) => db.updatePricing(d)],
  "price.reset": [() => [pick(["gh", "openai"]), pick(["gpt-5", "", "zz"])], (p, m) => db.resetPricing(p, m || undefined)],
  "price.get": [() => [pick(["gh", "openai", "glm", ""]), pick([...MODELS, "gpt-5.3-codex", "unknown-model", ""])], (p, m) => db.getPricingForModel(p, m)],
  "usage.save": [() => [record()], async (e) => { await usage.saveRequestUsage(e); return e; }],
  "usage.history": [() => [strip({ provider: maybe(pick(PROVIDERS)), model: maybe("gpt-5"), startDate: maybe("2023-11-14T00:00:00Z") })], (f) => usage.getUsageHistory(f)],
  "usage.stats": [() => [pick(["all", "7d", "30d", "60d", "24h", "today"])], (p) => usage.getUsageStats(p)],
  "usage.chart": [() => [pick(["all", "7d", "30d", "60d", "24h", "today"])], (p) => usage.getChartData(p)],
  "usage.logs": [() => [1 + rnd(30)], (n) => usage.getRecentLogs(n)],
  "detail.write": [() => [Array.from({ length: 1 + rnd(4) }, detail)], async (l) => {
    for (const d of l) await details.saveRequestDetail(structuredClone(d));
    await flush();
    return null;
  }],
  "detail.list": [() => [strip({ provider: maybe(pick(PROVIDERS)), status: maybe("error"), startDate: maybe(pick(["2023-11-14", "bad"])), page: maybe(1 + rnd(3)), pageSize: maybe(5) })], (f) => details.getRequestDetails(f)],
  "detail.get": [() => [`d-${rnd(25)}`], (i) => details.getRequestDetailById(i)],
  "detail.providers": [() => [], () => details.getDistinctProviders()],
  "cached.save": [() => [[{ id: "ds/m1", owned_by: "ds", capabilities: { vision: true } }, { id: pick(["combo-x", "gh/z"]), kind: maybe("image") }, {}].map(strip)], async (l) => { await db.saveCachedProviderModels(l); return null; }],
  "cached.all": [() => [], () => db.getCachedProviderModels()],
};
const RARE = new Set(["conn.delete", "node.delete", "pool.delete", "key.delete", "combo.delete", "fit.clear", "disabled.remove"]);
const FREQUENT = ["conn.create", "conn.update", "conn.update", "usage.save", "usage.save", "usage.save", "detail.write"];
const names = [...Object.keys(OPS).filter((n) => !RARE.has(n)), ...Object.keys(OPS), ...FREQUENT, ...FREQUENT];
/** The repository flushes on a timer; wait for that timer with real time cut short. */
async function flush() {
  while (timers.length) timers.shift()();
  await new Promise((r) => setImmediate(r));
}
const timers = [], realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, ms, ...a) => { if (ms >= 100) { timers.push(() => fn(...a)); return { unref() {} }; } return realSetTimeout(fn, ms, ...a); };

function dump() {
  const out = {};
  for (const t of Object.keys(TABLES)) out[t] = adapter.all(`SELECT * FROM ${t} ORDER BY rowid`);
  return out;
}
const out = fs.openSync(arg("out"), "w"), STEPS = Number(arg("steps", 800));
for (let i = 0; i < STEPS; i++) {
  const name = pick(names);
  // The inspector caches its settings for five seconds; stay clear of that.
  shift += name === "detail.write" ? 5001 : pick([0, 1, 250, 7000, 61_000, 3_600_000]);
  const args = OPS[name][0](), step = { op: name, now: NOW + shift, ids, args: encode(args) };
  let result;
  try { result = await OPS[name][1](...structuredClone(args)); } catch (e) { step.error = String(e?.message || e); }
  if (!("error" in step)) step.result = encode(result === undefined ? null : result);
  if (i % 40 === 39 || i === STEPS - 1) step.dump = encode(dump());
  fs.writeSync(out, `${JSON.stringify(step)}\n`);
}
say(`done ${STEPS}`);
process.exit(0);
