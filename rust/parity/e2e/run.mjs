// Sends the same requests to the Node server and to the gateway, and compares
// answers, provider calls, database rows and log lines.
//   node run.mjs --node <.next/standalone> --gateway <vansrouter> --work <dir>
//                [--only <regex>] [--part i/n] [--show n]
// KEEP=1 writes equal results to sides.json too.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { cases, HOSTS } from "./cases.mjs";
import { differences, firstDifference } from "./compare.mjs";
import { startMock } from "./mock.mjs";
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

const fill = (v) => JSON.parse(JSON.stringify(v, (k, x) => (x && typeof x === "object" && "$later" in x ? new Date(Date.now() + x.$later * 1000).toISOString() : x)).replaceAll(":MOCK", `:${mock.port}`));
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
  db.exec("COMMIT");
}
function clean(db) {
  db.exec("BEGIN IMMEDIATE");
  for (const t of ["providerNodes", "providerConnections", "combos", "apiKeys", "requestDetails", "usageHistory", "usageDaily", "cachedProviderModels"]) db.exec(`DELETE FROM ${t}`);
  db.exec("DELETE FROM kv WHERE scope IN ('customModels','disabledModels','modelAliases')");
  db.exec("COMMIT");
}

// ── one side ────────────────────────────────────────────────────────────────

const NOISE = /^\[Gateway\]|▲ Next|^- (Local|Network)|✓ (Ready|Starting)|^\[DB\]|ModelCatalog|modelCatalog|models\.dev|InitApp|\[ProxyFetch\] Proxy failed, falling back to direct|^\s*$/;
async function play(side, port) {
  const s = await start(side, path.join(work, side), port, mock);
  const db = new DatabaseSync(path.join(s.dir, "db/data.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  const results = new Map();
  let last = JSON.stringify(BASE);
  await wait(300);
  for (const c of chosen) {
    clean(db);
    insert(db, c.rows);
    const settings = { ...BASE, ...fill(c.settings || {}) };
    if (JSON.stringify(settings) !== last || c.name.startsWith("combo/")) {
      const r = await api(port, "PATCH", "/api/settings", settings);
      if (r.status !== 200) throw new Error(`settings: ${r.status} ${JSON.stringify(r.json)}`);
      last = JSON.stringify(settings);
    }
    if (c.rows.combos.length || /^(models|key|refused)\//.test(c.name)) await api(port, "POST", "/api/combos/presets", { source: "claude" }).then(() => db.exec("DELETE FROM combos WHERE id NOT LIKE '00000000-%'"));
    mock.reset();
    const from = s.log.length;
    const answers = [];
    const begun = Date.now();
    for (const step of c.steps) answers.push(await call(port, fill(step)));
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
      accounts: rows("SELECT id,isActive,data,updatedAt FROM providerConnections ORDER BY id").map((r) => ({ ...r, data: JSON.parse(r.data) })),
      usage: rows("SELECT timestamp,provider,model,connectionId,apiKey,apiKeyName,endpoint,promptTokens,completionTokens,cost,status,tokens,meta FROM usageHistory ORDER BY id"),
      details: rows("SELECT provider,model,connectionId,apiKey,apiKeyName,status,data FROM requestDetails ORDER BY rowid").map((r) => ({ ...r, data: JSON.parse(r.data) })),
      log: s.log.slice(from).filter((l) => !NOISE.test(l.line)),
    });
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
