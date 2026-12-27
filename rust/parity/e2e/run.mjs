// Sends the same requests to the Node server and to the gateway, and compares
// answers, provider calls, database rows and log lines. Of the dashboard's calls
// it also checks who answered them.
//   node run.mjs --node <.next/standalone> --gateway <vansrouter> --work <dir>
//                [--only <regex>] [--part i/n] [--show n]
// KEEP=1 writes equal results to sides.json too.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { cases, HOSTS } from "./cases.mjs";
import { differences, firstDifference } from "./compare.mjs";
import { CLI } from "./dashboard.mjs";
import { install } from "./devin.mjs";
import * as tools from "./tools.mjs";
import { speak } from "./voices.mjs";
import { startMock } from "./mock.mjs";
import { furnish, kept } from "./profiles.mjs";
import { api, arg, call, start, wait } from "./servers.mjs";

const work = path.resolve(arg("work", "/tmp/e2e"));
const only = new RegExp(arg("only", "."));
const [part, parts] = arg("part", "0/1").split("/").map(Number);
const show = Number(arg("show", 3));
const chosen = cases.filter((c) => only.test(c.name)).filter((_, i) => i % parts === part);

const mock = await startMock({ hosts: HOSTS, dir: path.join(work, "cert") });
const BASE = {
  requireLogin: false, observabilityBatchSize: 1, enableObservability2: true, rtkEnabled: false,
  circuitBreakerEnabled: true, requireApiKey: false, allowRemoteNoApiKey: false, fallbackStrategy: "fill-first", stickyRoundRobinLimit: 3, providerStrategies: {},
  comboStrategy: "fallback", comboStickyRoundRobinLimit: 1, comboStrategies: {}, cavemanEnabled: false, ponytailEnabled: false,
};

// ── rows ────────────────────────────────────────────────────────────────────

/** `$later`: seconds from now; `$since`: from the start, the same for both sides. */
const BEGUN = Date.now();
const time = (x) => ("$later" in x ? Date.now() + x.$later * 1000 : "$since" in x ? BEGUN + x.$since * 1000 : null);
const text = (v) => JSON.stringify(v, (k, x) => (x && typeof x === "object" && time(x) !== null ? new Date(time(x)).toISOString() : x)).replaceAll(":MOCK", `:${mock.port}`);
const fill = (v) => JSON.parse(text(v));
/** What `getConsistentMachineId("9r-cli-auth")` gives for the data in `dir`. */
function cliToken(dir) {
  const read = (file) => fs.readFileSync(path.join(dir, file), "utf8").trim();
  return crypto.createHash("sha256").update(`${read("machine-id")}9r-cli-auth${read("auth/cli-secret")}`).digest("hex").slice(0, 16);
}
const DATE = "2026-01-01T00:00:00.000Z";
function insert(db, rows) {
  const r = fill(rows);
  db.exec("BEGIN IMMEDIATE");
  for (const n of r.nodes) db.prepare("INSERT INTO providerNodes VALUES (?,?,?,?,?,?)").run(n.id, n.type, n.name, JSON.stringify(n.data), DATE, DATE);
  for (const c of r.connections) db.prepare("INSERT INTO providerConnections (id,provider,authType,name,email,priority,isActive,data,createdAt,updatedAt) VALUES (?,?,?,?,?,?,?,?,?,?)").run(c.id, c.provider, c.authType, c.name, c.email, c.priority, c.isActive, JSON.stringify(c.data), DATE, DATE);
  for (const c of r.combos) db.prepare("INSERT INTO combos (id,name,kind,models,context_length,createdAt,updatedAt) VALUES (?,?,?,?,?,?,?)").run(c.id, c.name, c.kind, JSON.stringify(c.models), c.context_length, DATE, DATE);
  for (const k of r.keys) {
    const list = (v) => (v === null ? null : JSON.stringify(v));
    db.prepare("INSERT INTO apiKeys (id,key,name,machineId,isActive,createdAt,allowedProviders,allowedCombos,allowedKinds) VALUES (?,?,?,?,?,?,?,?,?)").run(k.id, k.key, k.name, k.machineId, k.isActive, DATE, list(k.allowedProviders), list(k.allowedCombos), list(k.allowedKinds));
  }
  for (const [scope, key, value] of r.kv) db.prepare("INSERT OR REPLACE INTO kv VALUES (?,?,?)").run(scope, key, JSON.stringify(value));
  for (const p of r.pools) db.prepare("INSERT INTO proxyPools VALUES (?,?,?,?,?,?)").run(p.id, p.isActive, p.testStatus, JSON.stringify(p.data), DATE, p.updatedAt || DATE);
  for (const f of r.unfit || []) db.prepare("INSERT INTO proxyPoolFitness (poolId,scope,until,reason,createdAt,updatedAt) VALUES (?,?,?,?,?,?)").run(...f, DATE, DATE);
  for (const u of r.usage) db.prepare("INSERT INTO usageHistory (timestamp,provider,model,connectionId,apiKey,endpoint,promptTokens,completionTokens,cost,status,tokens) VALUES (?,?,?,?,?,?,?,?,?,?,?)").run(u.timestamp, u.provider, u.model, u.connectionId, u.apiKey, u.endpoint, u.promptTokens, u.completionTokens, u.cost, u.status, typeof u.tokens === "string" || u.tokens === null ? u.tokens : JSON.stringify(u.tokens));
  for (const { ago, data } of r.days) {
    // The servers run in Jakarta's time, which has no summer.
    const date = new Date(BEGUN + 7 * 3600e3 - ago * 86400e3).toISOString().slice(0, 10);
    db.prepare("INSERT INTO usageDaily VALUES (?,?)").run(date, JSON.stringify(data));
  }
  for (const { text, ...d } of r.details) db.prepare("INSERT INTO requestDetails (id,timestamp,provider,model,connectionId,status,data) VALUES (?,?,?,?,?,?,?)").run(d.id, d.timestamp, d.provider, d.model, d.connectionId, d.status, text ?? JSON.stringify(d));
  db.exec("COMMIT");
}
function clean(db) {
  db.exec("BEGIN IMMEDIATE");
  for (const t of ["providerNodes", "providerConnections", "combos", "apiKeys", "requestDetails", "usageHistory", "usageDaily", "cachedProviderModels", "proxyPools", "proxyPoolFitness"]) db.exec(`DELETE FROM ${t}`);
  db.exec("DELETE FROM kv WHERE scope IN ('customModels','disabledModels','modelAliases','pricing')");
  db.exec("COMMIT");
}

/** Settings that are these and no others. */
function store(db, settings) {
  db.exec("BEGIN IMMEDIATE");
  // A restored backup can leave no settings at all.
  db.prepare("INSERT OR REPLACE INTO settings (id,data) VALUES (1,?)").run(JSON.stringify(settings));
  db.exec("INSERT INTO _meta(key, value) VALUES('settings_revision', '1') ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1");
  db.exec("COMMIT");
}

// ── one side ────────────────────────────────────────────────────────────────

/** What the check of who may come in says; the gateway says it for Node. */
const REFUSAL = /^\{"error":"(Unauthorized|Local only: CLI token required|API key required for remote API access)"\}$/;
const NOISE = /^\[Gateway\]|▲ Next|^- (Local|Network)|✓ (Ready|Starting)|^\[DB\]|ModelCatalog|modelCatalog|models\.dev|InitApp|\[ProxyFetch\] Proxy failed, falling back to direct|^\s*$/;
async function play(side, port) {
  const mark = { VANSROUTER_NODE_ARGS: JSON.stringify(["--import", new URL("mark.mjs", import.meta.url).href]) };
  const s = await start(side, path.join(work, side), port, mock, side === "rust" ? mark : {});
  const cli = cliToken(s.dir);
  const db = new DatabaseSync(path.join(s.dir, "db/data.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  const results = new Map();
  let last = JSON.stringify(BASE);
  // Both tidy up all accounts three seconds after their start.
  await wait(3500);
  for (const c of chosen) {
    clean(db);
    insert(db, c.rows);
    const settings = { ...BASE, ...fill(c.settings || {}) };
    if (c.fresh) store(db, settings);
    else if (JSON.stringify(settings) !== last || c.name.startsWith("combo/")) {
      const r = await api(port, "PATCH", "/api/settings", settings);
      if (r.status !== 200) throw new Error(`settings: ${r.status} ${JSON.stringify(r.json)}`);
      last = JSON.stringify(settings);
    }
    if (c.rows.combos.length || /^(models|key|refused)\//.test(c.name)) await api(port, "POST", "/api/combos/presets", { source: "claude" }).then(() => db.exec("DELETE FROM combos WHERE id NOT LIKE '00000000-%'"));
    if (c.files) tools.furnish(s.dir, c.files);
    const homes = [];
    mock.reset();
    const from = s.log.length;
    const answers = [];
    const begun = Date.now();
    const jar = new Map();
    for (const step of c.steps) {
      const given = (name) => JSON.stringify(jar.get(name) ?? "").slice(1, -1);
      const cookies = () => [...jar].filter(([name]) => !name.startsWith("id ")).map((c) => c.join("=")).join("; ");
      if (step.late) await wait(step.late);
      const answer = await call(step.port || port, JSON.parse(text(step).replaceAll(CLI, cli).replace(/<cookie (\w+)>/g, (_, name) => given(name)).replace(/<(id \d+)>/g, (_, id) => given(id)).replace("<cookies>", cookies)));
      // What a browser keeps, and the names of new records.
      for (const [, name, value, more] of (answer.headers["set-cookie"] || []).map((x) => /^([^=]+)=([^;]*)(.*)/.exec(x))) value && !/=Thu, 01 Jan 1970/.test(more) ? jar.set(name, value) : jar.delete(name);
      const made = answer.status === 201 && /^\{"id":"([^"]+)"/.exec(answer.body)?.[1];
      if (made) jar.set(`id ${[...jar.keys()].filter((k) => k.startsWith("id ")).length}`, made);
      const by = answer.headers?.["x-answered-by"] || "gateway";
      // Only the gateway's side says who answered, and only these cases tell who should.
      if (c.name.startsWith("dashboard/")) Object.assign(answer, { by: step.any ? "any" : side === "node" ? (step.node && !REFUSAL.test(answer.body) ? "node" : "gateway") : by, at: Date.now() });
      // Those of earlier cases are listed as well.
      if (step.path === "/api/providers/circuit-breakers" && step.method === "GET" && answer.status === 200) answer.body = JSON.stringify({ statuses: JSON.parse(answer.body).statuses.filter((b) => b.state !== "CLOSED" || b.failureCount) });
      answers.push(answer);
      if (c.files) {
        answer.body = answer.body.replaceAll(s.dir, "<home>").replace(/"(pid|managedPid)":\d+/, '"$1":<pid>').replace(/"logs":\[.*?\],"pm2/, '"logs":[],"pm2');
        homes.push(tools.found(s.dir));
      }
      // Accounts of one millisecond have no order.
      if (c.name.startsWith("dashboard/")) await wait(2);
    }
    const ms = Date.now() - begun;
    // Usage and details are written a moment later.
    const size = () => `${s.log.length} ${db.prepare("SELECT (SELECT COUNT(*) FROM usageHistory) + (SELECT COUNT(*) FROM requestDetails) AS n").get().n}`;
    for (let before = "", same = 0, i = 0; same < 5 && i < 100; i++) {
      await wait(20);
      const now = size();
      same = now === before ? same + 1 : 0;
      before = now;
    }
    const rows = (sql) => db.prepare(sql).all().map((r) => ({ ...r }));
    results.set(c.name, {
      ms,
      answers,
      calls: structuredClone(mock.calls()),
      accounts: rows("SELECT id,isActive,data,updatedAt FROM providerConnections ORDER BY rowid").map((r) => ({ ...r, data: JSON.parse(r.data) })),
      usage: rows("SELECT timestamp,provider,model,connectionId,apiKey,apiKeyName,endpoint,promptTokens,completionTokens,cost,status,tokens,meta FROM usageHistory ORDER BY id"),
      details: rows("SELECT provider,model,connectionId,apiKey,apiKeyName,status,data FROM requestDetails ORDER BY rowid").map((r) => ({ ...r, data: c.rows.details.length ? r.data : JSON.parse(r.data) })),
      records: Object.fromEntries(["apiKeys", "combos", "providerNodes", "proxyPools", "proxyPoolFitness", "kv", "usageDaily", "settings"].filter((t) => (t !== "usageDaily" || c.name.startsWith("dashboard/")) && (t !== "settings" || c.fresh)).map((t) => [t, rows(`SELECT * FROM ${t} ORDER BY rowid`)])),
      ...(c.name.startsWith("bedrock/profile/") ? { files: kept(s.dir) } : c.files ? { files: homes } : {}),
      log: s.log.slice(from).filter((l) => !NOISE.test(l.line)).map((l) => (c.files ? { ...l, line: l.line.replaceAll(s.dir, "<home>") } : l)),
    });
    if (c.files) tools.furnish(s.dir, {});
    if (c.fresh) store(db, BASE), last = JSON.stringify(BASE);
    const { json } = await api(port, "GET", "/api/providers/circuit-breakers");
    for (const b of json?.statuses || []) if (b.state !== "CLOSED" || b.failureCount || b.failures) await api(port, "POST", `/api/providers/circuit-breakers/${encodeURIComponent(b.name)}/reset`);
  }
  db.close();
  await s.stop();
  fs.writeFileSync(path.join(work, `${side}.log`), s.log.map((l) => l.line).join("\n"));
  return results;
}

fs.mkdirSync(work, { recursive: true });
const port = 24000 + part * 10;
if (!fs.existsSync(path.join(work, "base/db/data.sqlite"))) {
  const s = await start("base", path.join(work, "base"), port, mock);
  await wait(1500);
  await s.stop();
  const db = new DatabaseSync(path.join(work, "base/db/data.sqlite"));
  const { data } = db.prepare("SELECT data FROM settings WHERE id=1").get() || { data: "{}" };
  db.prepare("INSERT OR REPLACE INTO settings (id,data) VALUES (1,?)").run(JSON.stringify({ ...JSON.parse(data), ...BASE }));
  clean(db);
  db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
  db.close();
  furnish(path.join(work, "base"));
  install(path.join(work, "base"));
  speak(path.join(work, "base"));
}
const sides = {};
for (const side of ["node", "rust"]) {
  fs.rmSync(path.join(work, side), { recursive: true, force: true });
  fs.cpSync(path.join(work, "base"), path.join(work, side), { recursive: true });
  const started = Date.now();
  sides[side] = await play(side, port);
  console.log(`${side}: ${chosen.length} cases in ${((Date.now() - started) / 1000).toFixed(1)} s`);
}
const bad = new Map();
let [here, all] = [0, 0];
for (const c of chosen) {
  const [n, r] = [sides.node.get(c.name), sides.rust.get(c.name)];
  for (const x of r.calls) { all += 1; here += /^VansRouter\//.test(x.headers["user-agent"] || "") ? 1 : 0; }
  for (const [k, x, y] of differences(c.name, n, r)) bad.set(k, [...(bad.get(k) || []), [c.name, firstDifference(x, y)]]);
}
const names = new Set([...bad.values()].flat().map(([n]) => n));
console.log(`${chosen.length - names.size} equal, ${names.size} different; ${here} of ${all} provider calls made by the gateway itself`);
for (const [k, list] of bad) {
  console.log(`\n${k}: ${list.length} different`);
  for (const [name, text] of list.slice(0, show)) console.log(`  ${name}\n${text}`);
}
const slow = chosen.map((c) => [c.name, sides.node.get(c.name).ms, sides.rust.get(c.name).ms]).filter(([, a, b]) => a > 500 || b > 500);
if (slow.length) console.log(`\nslow: ${slow.map(([n, a, b]) => `${n} ${a}/${b} ms`).join(", ")}`);
fs.writeFileSync(path.join(work, "different.json"), JSON.stringify(Object.fromEntries([...bad].map(([k, l]) => [k, l.map(([n]) => n)])), null, 1));
fs.writeFileSync(path.join(work, "sides.json"), JSON.stringify(Object.fromEntries(Object.entries(sides).map(([k, m]) => [k, Object.fromEntries([...m].filter(([n]) => names.has(n) || process.env.KEEP))]))));
mock.close();
process.exit(names.size ? 1 : 0);
