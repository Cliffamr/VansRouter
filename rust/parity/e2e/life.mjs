// What cannot be compared case by case: starting, stopping, crashes, clients
// that leave, and dashboard answers put together from both programs.
//   node life.mjs --node <.next/standalone> --gateway <vansrouter> --work <dir>
import { execFile } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";
import { HOSTS } from "./cases.mjs";
import { session } from "./dashboard.mjs";
import { startMock } from "./mock.mjs";
import { api, arg, call, start, wait } from "./servers.mjs";

const work = path.resolve(arg("work", "/tmp/e2e-life"));
fs.rmSync(work, { recursive: true, force: true });
fs.mkdirSync(work, { recursive: true });
const mock = await startMock({ hosts: HOSTS, dir: path.join(work, "cert") });
let failed = 0;
const check = (name, ok, seen) => { failed += ok ? 0 : 1; console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `: ${JSON.stringify(seen)?.slice(0, 600)}`}`); };
const until = async (what, limit = 5000) => { for (const end = Date.now() + limit; Date.now() < end; await wait(20)) { const v = await what(); if (v) return v; } return null; };
const alive = (pid) => { try { process.kill(pid, 0); return !/^State:\s+Z/m.test(fs.readFileSync(`/proc/${pid}/status`, "utf8")); } catch { return false; } };
/** Any of its threads can have started it. */
const child = (pid) => Number(fs.readdirSync(`/proc/${pid}/task`).map((t) => { try { return fs.readFileSync(`/proc/${pid}/task/${t}/children`, "utf8"); } catch { return ""; } }).join(" ").trim().split(/\s+/)[0]);
const ID = "openai-compatible-chat-00000000-0000-4000-8000-00000000000a";

/** Events of a stream as they come. */
function listen(port, p) {
  const events = [];
  const req = http.get({ host: "127.0.0.1", port, path: p, agent: false }, (res) => {
    let rest = "";
    res.setEncoding("utf8").on("data", (d) => {
      const parts = (rest + d).split("\n\n");
      rest = parts.pop();
      events.push(...parts.filter((e) => e.startsWith("data: ")).map((e) => JSON.parse(e.slice(6))));
    }).on("error", () => {});
  }).on("error", () => {});
  return { events, close: () => req.destroy() };
}
function provider(dir) {
  const db = new DatabaseSync(path.join(dir, "db/data.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  const now = new Date().toISOString();
  db.prepare("INSERT INTO providerNodes VALUES (?,?,?,?,?,?)").run(ID, "openai-compatible", "Uji", JSON.stringify({ prefix: "uji", apiType: "chat", baseUrl: `http://127.0.0.1:${mock.port}/v1` }), now, now);
  for (const [n, key] of ["ok", "slow", "hang"].entries()) {
    const data = { apiKey: `sk-${key}`, testStatus: "active", providerSpecificData: { prefix: "uji", apiType: "chat", baseUrl: `http://127.0.0.1:${mock.port}/v1`, nodeName: "Uji" } };
    db.prepare("INSERT INTO providerConnections (id,provider,authType,name,email,priority,isActive,data,createdAt,updatedAt) VALUES (?,?,?,?,?,?,?,?,?,?)").run(`conn-${key}`, ID, "apikey", key, null, n + 1, key === "ok" ? 1 : 0, JSON.stringify(data), now, now);
  }
  return db;
}
const switchTo = (db, key) => { for (const k of ["ok", "slow", "hang"]) db.prepare("UPDATE providerConnections SET isActive=? WHERE id=?").run(k === key ? 1 : 0, `conn-${k}`); };
const chat = (stream, more = {}) => ({ method: "POST", path: "/v1/chat/completions", headers: {}, body: { model: "uji/m-1", stream, messages: [{ role: "user", content: "halo" }] }, ...more });

// ── first start ─────────────────────────────────────────────────────────────
const [nodeDir, dir] = [path.join(work, "node"), path.join(work, "rust")];
const OWN = { INITIAL_PASSWORD: "Rahasia-uji-2026!" };
const node = await start("node", nodeDir, 23900, mock, OWN);
let rust = await start("rust", dir, 23910, mock, OWN);
for (const p of ["/", "/login", "/dashboard", "/dashboard/providers", "/api/health", "/favicon.svg", "/nothing-here", "/v1/nothing", "/api/settings"]) {
  const [a, b] = [await call(23900, { method: "GET", path: p, headers: {} }), await call(23910, { method: "GET", path: p, headers: {} })];
  check(`GET ${p} as from Node (${a.status})`, a.status === b.status && a.headers["content-type"] === b.headers["content-type"] && a.headers.location?.replace("23900", "") === b.headers.location?.replace("23910", ""), [a.status, b.status, a.headers, b.headers]);
}
for (const method of ["HEAD", "OPTIONS"]) {
  const [a, b] = [await call(23900, { method, path: "/v1/models", headers: {} }), await call(23910, { method, path: "/v1/models", headers: {} })];
  check(`${method} /v1/models as from Node (${a.status})`, a.status === b.status && a.headers["access-control-allow-origin"] === b.headers["access-control-allow-origin"], [a.status, b.status]);
}
const chunks = path.join(arg("node"), ".next/static/chunks");
const asset = `/_next/static/chunks/${fs.readdirSync(chunks).find((f) => f.endsWith(".js"))}`;
const [a1, b1] = [await call(23900, { method: "GET", path: asset, headers: {} }), await call(23910, { method: "GET", path: asset, headers: {} })];
check("a script of the dashboard is the same", asset && a1.status === 200 && a1.body === b1.body, [asset, a1.status, b1.status]);
const far = { "x-forwarded-for": "8.8.8.8" };
check("a stranger does not see usage", (await call(23910, { method: "GET", path: "/api/usage/stats", headers: far })).status === 401);
check("a stranger does not see the console", (await call(23910, { method: "GET", path: "/api/translator/console-logs/stream", headers: far })).status === 401);
const forged = await call(23910, { method: "GET", path: "/api/usage/stats", headers: { ...far, "x-9r-real-ip": "127.0.0.1", "x-9r-front-token": "x" } });
check("nor with forged headers", forged.status === 401, forged.status);
await node.stop();
const login = (password, headers = {}) => call(23910, { method: "POST", path: "/api/auth/login", headers, body: { password } });
let tries = 0;
while (tries < 12 && (await login("salah", far)).status !== 429) tries += 1;
check("guessing passwords is stopped", tries < 12, tries);
const own = await login(OWN.INITIAL_PASSWORD);
const cookie = own.headers["set-cookie"]?.map((c) => c.split(";")[0]).join("; ");
check("for the one who guesses, not for the owner", cookie, own);
const changed = await call(23910, { method: "PATCH", path: "/api/settings", headers: { cookie: cookie || "" }, body: { requireLogin: false, observabilityBatchSize: 1, requireApiKey: false } });
check("the owner can change settings", changed.status === 200, changed);

// ── one chat ────────────────────────────────────────────────────────────────
const db = provider(dir);
let r = await call(23910, chat(false));
check("a chat works after the first start", r.status === 200 && JSON.parse(r.body).choices, r);
check("and is sent by the gateway", /^VansRouter\//.test(mock.calls().find((c) => c.method === "POST").headers["user-agent"]), mock.calls());
try {
  const big = path.join(work, "big.json");
  fs.writeFileSync(big, JSON.stringify({ ...chat(false).body, messages: [{ role: "user", content: "x".repeat(300_000) }] }));
  const { stdout: out } = await promisify(execFile)("curl", ["-s", "--http2", "-H", "content-type: application/json", "--data-binary", `@${big}`, "-w", " %{http_code}", "http://127.0.0.1:23910/v1/chat/completions"]);
  check("an offer of HTTP/2 does no harm", out.endsWith(" 200") && out.includes("choices"), out);
} catch (e) { check("an offer of HTTP/2 does no harm", false, e.message); }

// ── dashboard ───────────────────────────────────────────────────────────────
switchTo(db, "slow");
const usage = listen(23910, "/api/usage/stream");
await until(() => usage.events.length);
const active = (e) => e.activeRequests?.find((x) => x.model === "m-1");
const running = call(23910, chat(true));
const seen = await until(() => usage.events.find(active));
check("a running request shows on the usage page", seen && active(seen).account === "slow" && active(seen).count === 1, usage.events.at(-1));
check("and in its totals", (await api(23910, "GET", "/api/usage/stats")).json.activeRequests?.length === 1);
r = await running;
check("its stream is whole", r.status === 200 && r.body.endsWith("data: [DONE]\n\n"), r.body.slice(-200));
check("it goes from the page afterwards", await until(() => { const e = usage.events.at(-1); return e?.activeRequests && !active(e) && e.recentRequests?.length; }), usage.events.at(-1));
const total = async () => (await api(23910, "GET", "/api/usage/stats")).json;
check("all three requests are counted", (await until(async () => (await total()).totalRequests === 3)) === true, await total());
usage.close();

const logs = listen(23910, "/api/translator/console-logs/stream");
await until(() => logs.events.length);
await call(23910, chat(false));
await call(23910, { method: "GET", path: "/api/nothing", headers: {} });
check("the console shows a new request", await until(() => logs.events.some((e) => JSON.stringify(e).includes("POST uji/m-1"))), logs.events.slice(-3));
let lines = (await api(23910, "GET", "/api/translator/console-logs")).json.logs;
check("the console has lines of both programs", lines.some((l) => l.includes("[Gateway]")) && lines.some((l) => l.includes("Next.js") || l.includes("[DB]")), lines);
await api(23910, "DELETE", "/api/translator/console-logs");
lines = (await api(23910, "GET", "/api/translator/console-logs")).json.logs;
check("and can be cleared", lines.length < 3, lines);
logs.close();

// ── clients that leave ──────────────────────────────────────────────────────
switchTo(db, "hang");
r = await call(23910, chat(true, { leave: 300 }));
check("a client can leave a stream", r.how === "left" && r.body.includes("data: "), r);
check("the provider is told", await until(() => mock.open() === 0), mock.open());
check("nothing stays running", await until(async () => (await total()).activeRequests.length === 0), (await total()).activeRequests);
check("the account is not blamed", !Object.keys(JSON.parse(db.prepare("SELECT data FROM providerConnections WHERE id='conn-hang'").get().data)).some((k) => k.startsWith("modelLock_")));

// ── accounts with a token to renew ──────────────────────────────────────────
const person = (id, how) => {
  const data = { accessToken: "sk-ok-lama", refreshToken: `rt-${how}-ok-${id}`, expiresAt: new Date(Date.now() - 1000).toISOString(), testStatus: "active" };
  db.prepare("DELETE FROM providerConnections WHERE provider='kimi'").run();
  db.prepare("INSERT INTO providerConnections (id,provider,authType,name,email,priority,isActive,data,createdAt,updatedAt) VALUES (?,'kimi','oauth','saya',NULL,1,1,?,?,?)").run(`conn-${id}`, JSON.stringify(data), new Date().toISOString(), new Date().toISOString());
};
const kept = (id) => JSON.parse(db.prepare("SELECT data FROM providerConnections WHERE id=?").get(`conn-${id}`).data).refreshToken;
const kimi = (more) => call(23910, { ...chat(false, more), body: { ...chat(false).body, model: "kimi/kimi-k2.5" } });
const renewals = () => mock.calls().filter((c) => c.host === "auth.kimi.com").length;
person("banyak", "slow");
mock.reset();
const together = await Promise.all(Array.from({ length: 8 }, () => kimi()));
check("requests at the same time share one new token", together.every((a) => a.status === 200) && renewals() === 1 && kept("banyak") === "rt-ok-ok-banyak-baru", [together.map((a) => a.status), renewals(), kept("banyak")]);
person("pergi", "slow");
mock.reset();
r = await kimi({ leave: 100 });
check("a new token is kept though the client left", await until(() => kept("pergi") === "rt-ok-ok-pergi-baru") && renewals() === 1, [r.how, kept("pergi"), renewals()]);

// ── Node ends ───────────────────────────────────────────────────────────────
switchTo(db, "ok");
const old = child(rust.pid);
process.kill(old, "SIGKILL");
await until(() => !alive(old));
r = await call(23910, chat(false));
check("chats go on while Node is down", r.status === 200, r);
r = await call(23910, { method: "GET", path: "/api/tunnel/status", headers: { cookie: `auth_token=${session()}` } });
check("what Node answers waits for Node to come back", r.status === 200 && child(rust.pid) !== old, r);

// ── the end ─────────────────────────────────────────────────────────────────
const second = child(rust.pid);
switchTo(db, "slow");
const last = call(23910, chat(true));
await wait(150);
let t = Date.now();
await rust.stop();
check("SIGTERM ends both", !alive(rust.pid) && !alive(second) && Date.now() - t < 9000, Date.now() - t);
await last;
switchTo(db, "ok");
rust = await start("rust", dir, 23910, mock, OWN);
r = await call(23910, chat(false));
check("it starts again on the same data", r.status === 200, r);
const third = child(rust.pid);
await wait(300);
process.kill(rust.pid, "SIGKILL");
check("Node does not outlive the gateway", await until(() => !alive(third), 8000));

// ── no secret given for signing in ──────────────────────────────────────────
const bare = path.join(work, "bare");
rust = await start("rust", bare, 23910, mock, { ...OWN, JWT_SECRET: undefined });
const mine = await login(OWN.INITIAL_PASSWORD);
const pass = { cookie: mine.headers["set-cookie"]?.map((c) => c.split(";")[0]).join("; ") || "" };
const file = path.join(bare, "jwt-secret");
check("a secret is made and kept for the owner alone", mine.status === 200 && fs.existsSync(file) && (fs.statSync(file).mode & 0o77) === 0, [mine, fs.readdirSync(bare)]);
const [open, shut] = [await call(23910, { method: "GET", path: "/dashboard", headers: pass }), await call(23910, { method: "GET", path: "/dashboard", headers: {} })];
check("Node knows it too", open.status === 200 && shut.status >= 300, [open.status, shut.status]);
await rust.stop();
rust = await start("rust", bare, 23910, mock, { ...OWN, JWT_SECRET: undefined });
check("and it stays after a new start", (await call(23910, { method: "GET", path: "/api/settings", headers: pass })).status === 200);
await rust.stop();

// ── settings only an .env file has ──────────────────────────────────────────
const [app, hidden] = [path.join(work, "app"), path.join(work, "named-by-env-file")];
for (const d of [app, hidden]) fs.rmSync(d, { recursive: true, force: true });
fs.mkdirSync(app, { recursive: true });
for (const f of fs.readdirSync(arg("node"))) {
  if (/\.(c?js|json)$/.test(f)) fs.copyFileSync(path.join(arg("node"), f), path.join(app, f));
  else fs.symlinkSync(path.resolve(arg("node"), f), path.join(app, f));
}
fs.writeFileSync(path.join(app, ".env"), `# made up\nWHERE=${work}\nDATA_DIR="$WHERE/named-by-env-file"\nJWT_SECRET=not-for-the-log\n`);
const home = path.join(work, "home");
fs.mkdirSync(home, { recursive: true });
rust = await start("rust", hidden, 23910, mock, { ...OWN, HOME: home, DATA_DIR: undefined, VANSROUTER_NODE_SERVER: path.join(app, "custom-server.js") });
const db2 = provider(hidden);
await wait(400); // the gateway looks for a new database now and then
switchTo(db2, "ok");
mock.reset();
r = await call(23910, chat(false));
const by = mock.calls().find((c) => c.method === "POST")?.headers["user-agent"];
check("both use the data folder an .env file names", r.status === 200 && /^VansRouter\//.test(by), { r, by });
check("and nothing of the file is printed", !rust.log.some((l) => /not-for-the-log|WHERE/.test(l.line)), rust.log.filter((l) => /not-for-the-log|WHERE/.test(l.line)));
await rust.stop();
rust = await start("whole", hidden, 23910, mock, { ...OWN, HOME: home, DATA_DIR: undefined, VANSROUTER_NODE_SERVER: path.join(app, "custom-server.js") });
mock.reset();
r = await call(23910, chat(false));
check("the same when Node has not started", r.status === 200 && !child(rust.pid) && mock.calls().length === 1, [r, child(rust.pid)]);
check("and nothing of it is printed either", !rust.log.some((l) => /not-for-the-log|WHERE/.test(l.line)), rust.log.map((l) => l.line));
await rust.stop();
db2.close();

// ── Node only when it is needed ─────────────────────────────────────────────
const NAP = { ...OWN, VANSROUTER_NODE_IDLE: "0.02" };
const NEEDS_NODE = { method: "GET", path: "/api/cli-tools/antigravity-mitm/alias", headers: { cookie: `auth_token=${session()}` } };
rust = await start("whole", dir, 23910, mock, NAP);
switchTo(db, "slow");
const live = listen(23910, "/api/usage/stream");
await until(() => live.events.length);
r = await call(23910, chat(true));
const seenPage = await call(23910, { method: "GET", path: "/dashboard/providers", headers: {} });
check("chats, pages and usage need no Node", r.status === 200 && seenPage.status === 200 && (await total()).totalRequests > 0 && !child(rust.pid), [r.status, seenPage.status, child(rust.pid)]);
check("the usage page shows the request", live.events.some(active), live.events.length);
t = Date.now();
r = await call(23910, NEEDS_NODE);
const woken = child(rust.pid);
check(`it starts when it is asked (${Date.now() - t} ms)`, r.status === 200 && woken, r);
check("its lines are on the console", (await api(23910, "GET", "/api/translator/console-logs")).json.logs.some((l) => l.includes("Next.js")));
check("it ends when nobody needs it", await until(() => !alive(woken), 6000), woken);
let count = live.events.length;
await call(23910, chat(true));
check("the usage page goes on", await until(() => live.events.slice(count).some(active)), live.events.length - count);
check("and Node still sleeps", !child(rust.pid), child(rust.pid));
const several = await Promise.all(Array.from({ length: 6 }, () => call(23910, NEEDS_NODE)));
check("requests at the same time start one", several.every((a) => a.status === 200) && rust.log.filter((l) => l.line.includes("Next.js")).length === 2, several.map((a) => a.status));
await until(() => !child(rust.pid), 6000);
const ping = (on) => api(23910, "PATCH", "/api/settings", { claudeAutoPing: { connections: { "tidak-ada": on } } });
await ping(true);
const kept2 = await until(() => child(rust.pid), 8000);
await wait(2500);
check("a setting that needs it keeps it running", kept2 && alive(kept2), kept2);
await ping(false);
check("until it is switched off", await until(() => !alive(kept2), 6000), kept2);
live.close();
await rust.stop();
rust = await start("whole", dir, 23910, mock, { ...NAP, VANSROUTER_NODE_IDLE: "0" });
check("it can always run", await until(() => child(rust.pid)) && rust.log.some((l) => l.line.includes("Next.js")), rust.log);
await rust.stop();
rust = await start("rust", dir, 23910, mock, { ...NAP, VANSROUTER_ENV_FILES: "{}", VANSROUTER_NODE: "/bin/false" });
switchTo(db, "ok");
r = await call(23910, NEEDS_NODE);
const without = await call(23910, chat(false));
check("a Node that does not start does not end the gateway", r.status === 503 && /Node/.test(r.body) && without.status === 200 && alive(rust.pid), [r, without.status]);
await rust.stop();
const fresh = path.join(work, "fresh");
rust = await start("whole", fresh, 23910, mock, NAP);
check("the first start needs it for the database", rust.log.some((l) => l.line.includes("[DB][migrate]")), rust.log);
await until(() => !child(rust.pid), 8000);
check("and no longer", !child(rust.pid) && (await api(23910, "GET", "/api/settings")).status === 200, child(rust.pid));
await rust.stop();
const older = new DatabaseSync(path.join(fresh, "db/data.sqlite"));
older.exec("DROP TABLE proxyPoolFitness; UPDATE _meta SET value='7' WHERE key IN ('schemaVersion','backupSchemaVersion')");
older.close();
rust = await start("whole", fresh, 23910, mock, NAP);
check("nor does a database of an older version go without it", rust.log.some((l) => l.line.includes("[DB][migrate] applied #8")) && !rust.log.some((l) => l.line.includes("Node starts when it is needed")), rust.log);
await rust.stop();

// ── what a start has to do ──────────────────────────────────────────────────
// No page is opened here: they are files, and nothing may depend on them.
let passed = 0;
const door = net.createServer((from) => {
  passed += 1;
  const to = net.connect(mock.port, "127.0.0.1");
  for (const [a, b] of [[from, to], [to, from]]) a.on("error", () => b.destroy()).pipe(b);
}).listen(0, "127.0.0.1");
await until(() => door.address());
const saved = JSON.parse(db.prepare("SELECT data FROM settings WHERE id=1").get().data);
const keep = (settings) => db.prepare("UPDATE settings SET data=? WHERE id=1").run(JSON.stringify(settings));
const begun = new Date().toISOString();
db.prepare("INSERT INTO providerConnections (id,provider,authType,name,priority,isActive,data,createdAt,updatedAt) VALUES (?,?,?,?,?,?,?,?,?)").run("conn-jauh", "deepseek", "apikey", "jauh", 1, 1, JSON.stringify({ apiKey: "sk-ok", testStatus: "active" }), begun, begun);
const away = chat(false, { body: { model: "deepseek/deepseek-chat", messages: [{ role: "user", content: "halo" }] } });
for (const [how, side, more] of [["Node behind the gateway", "whole", { ...NAP, VANSROUTER_NODE_PROVIDERS: "deepseek" }], ["Node alone", "node", OWN], ["the gateway", "whole", NAP]]) {
  keep({ ...saved, outboundProxyEnabled: true, outboundProxyUrl: `http://127.0.0.1:${door.address().port}`, outboundNoProxy: "" });
  rust = await start(side, dir, 23910, mock, more);
  if (side === "node") await wait(1500);
  passed = 0;
  r = await call(23910, away);
  check(`${how} uses the saved outbound proxy after a start`, r.status === 200 && passed > 0, [r.status, r.body, passed]);
  await rust.stop();
}
keep(saved);
db.prepare("DELETE FROM providerConnections WHERE id='conn-jauh'").run();
door.close();

// ── a log nobody reads ──────────────────────────────────────────────────────
rust = await start("rust", dir, 23910, mock, OWN);
rust.reading(false);
const many = [];
for (let i = 0; i < 60; i++) many.push(...await Promise.race([Promise.all(Array.from({ length: 5 }, () => call(23910, chat(false)))), wait(5000).then(() => [{ status: "no answer" }])]));
check("a log nobody reads does not stop it", many.length === 300 && many.every((a) => a.status === 200), many.find((a) => a.status !== 200));
rust.reading(true);
check("and it goes on when somebody does", await until(async () => { await call(23910, chat(false)); return rust.log.length > 1000; }), rust.log.length);
await rust.stop();

const rows = db.prepare("SELECT COUNT(*) AS n FROM usageHistory").get().n;
check("every finished request was counted", rows >= 6, rows);
db.close();
mock.close();
console.log(failed ? `${failed} failed` : "all fine");
process.exit(failed ? 1 : 0);
