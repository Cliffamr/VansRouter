// Opens the dashboard in a real browser and writes down what somebody sees there:
// the text of every page, where links lead, what the browser complains about.
//   node browser.mjs --node <.next/standalone> [--gateway <vansrouter>] --work <dir> [--port 23950]
// writes <dir>/seen.json. Needs Playwright. Two of these files compared:
//   node browser.mjs --compare <a/seen.json> <b/seen.json>
import { spawn } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { arg, wait } from "./servers.mjs";

const at = process.argv.indexOf("--compare");
if (at > 0) {
  const [a, b] = process.argv.slice(at + 1, at + 3).map((f) => JSON.parse(fs.readFileSync(f, "utf8")));
  let different = 0;
  for (const name of new Set([...Object.keys(a), ...Object.keys(b)])) {
    const [x, y] = [a, b].map((s) => JSON.stringify(s[name] ?? null, null, 1).split("\n"));
    if (x.join() === y.join()) continue;
    different++;
    console.log(`\n${name}`);
    for (const l of x.filter((l) => !y.includes(l)).slice(0, 8)) console.log(`  - ${l.trim().slice(0, 300)}`);
    for (const l of y.filter((l) => !x.includes(l)).slice(0, 8)) console.log(`  + ${l.trim().slice(0, 300)}`);
  }
  console.log(`${Object.keys(a).length - different} equal, ${different} different`);
  process.exit(different ? 1 : 0);
}

const { chromium } = createRequire(import.meta.url)("playwright");
const [node, gateway, port] = [path.resolve(arg("node")), arg("gateway", ""), arg("port", "23950")];
const work = path.resolve(arg("work", "/tmp/e2e-browser"));
const home = path.join(work, "home");
fs.rmSync(home, { recursive: true, force: true });
fs.mkdirSync(home, { recursive: true });
const env = { PATH: process.env.PATH, HOME: home, DATA_DIR: home, DATA_DIR_ALLOW_TEMP: "1", PORT: port, HOSTNAME: "127.0.0.1", TZ: "Asia/Jakarta", NODE_ENV: "production", JWT_SECRET: "x".repeat(40), LOG_LEVEL: process.env.E2E_LOG || "INFO", VANSROUTER_GATEWAY: gateway ? path.resolve(gateway) : "0" };
const log = fs.openSync(path.join(work, "server.log"), "w");
const server = spawn(process.execPath, [path.join(node, "custom-server.js")], { cwd: node, env, stdio: ["ignore", log, log] });
process.on("exit", () => server.kill("SIGKILL"));
const base = `http://127.0.0.1:${port}`;
const call = async (method, p, body, headers = {}) => {
  const r = await fetch(base + p, { method, headers: { ...(body ? { "content-type": "application/json" } : {}), ...headers }, body: body && JSON.stringify(body) });
  return { status: r.status, cookie: r.headers.getSetCookie().map((c) => c.split(";")[0]).join("; "), json: await r.json().catch(() => null) };
};
for (let i = 0; i < 200 && !(await call("GET", "/api/ready").catch(() => null))?.json; i++) await wait(100);

// ── something to see ────────────────────────────────────────────────────────
const { cookie } = await call("POST", "/api/auth/login", { password: "123456" });
const add = async (p, body) => (await call("POST", p, body, { cookie })).json;
await call("PATCH", "/api/settings", { requireLogin: false }, { cookie });
await add("/api/providers", { provider: "openai", apiKey: "sk-RAHASIA-1", name: "Punya Budi" });
await add("/api/providers", { provider: "elevenlabs", apiKey: "sk-RAHASIA-2", name: "Suara" });
const chat = await add("/api/provider-nodes", { name: "Server Rumah", prefix: "rumah", apiType: "chat", baseUrl: "http://127.0.0.1:20999/v1", type: "openai-compatible" });
const vectors = await add("/api/provider-nodes", { name: "Vektor Rumah", prefix: "vektor", baseUrl: "http://127.0.0.1:20999/v1", type: "custom-embedding" });
await add("/api/providers", { provider: chat.node.id, apiKey: "sk-RAHASIA-3", name: "Rumah" });
const combo = await add("/api/combos", { name: "cari", models: ["exa", "tavily"], kind: "webSearch" });
await add("/api/keys", { name: "Kunci" });

// ── the browser ─────────────────────────────────────────────────────────────
const browser = await chromium.launch();
const context = await browser.newContext({ locale: "en-US" });
const page = await context.newPage();
let said = [];
const seen = {};
const ANY_ID = /\b[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[\da-f]{4}-[\da-f]{12}\b/g;
const plain = (s) => [chat.node.id, vectors.node.id, combo.id].reduce((t, id, i) => t.replaceAll(id, `<id ${i}>`), s).replaceAll(base, "").replace(/\b\d+[smhd] ago|just now\b/g, "<ago>").replace(/sk-[\w-]{3,}•+\w+|sk-[\w-]{12,}/g, "sk-<key>").replace(ANY_ID, "<other id>").replace(/\b\d\d?:\d\d(:\d\d)?( [AP]M)?\b/g, "<time>");
page.on("console", (m) => m.type() === "error" && said.push(plain(m.text().slice(0, 300)) + (m.location().url ? ` (${plain(m.location().url).split("?")[0]})` : "")));
const under = new Set();
page.on("request", (r) => r.resourceType() !== "eventsource" && under.add(r));
for (const over of ["requestfinished", "requestfailed"]) page.on(over, (r) => under.delete(r));
page.on("framenavigated", (f) => f === page.mainFrame() && under.clear());
page.on("pageerror", (e) => said.push(`error ${plain(String(e)).slice(0, 300)}`));
/** The text once everything has arrived and it stays the same. */
async function look(name) {
  let [text, same] = ["", 0];
  for (let i = 0; i < 40 && same < 3; i++) {
    await page.waitForTimeout(150);
    const now = await page.evaluate(() => document.body.innerText).catch(() => "");
    same = now === text && now && !under.size ? same + 1 : 0;
    text = now;
  }
  const html = await page.content();
  let lines = plain(text).split("\n").map((l) => l.trim()).filter(Boolean);
  // Whether npm has answered by now, and what the server writes down, are other matters.
  const news = lines.findIndex((l) => l.startsWith("↑ New version"));
  if (news >= 0) lines.splice(news, lines.findIndex((l, i) => i > news && l.startsWith("npm i -g")) - news + 1);
  if (page.url().endsWith("/console-log")) lines = lines.filter((l) => !/^(\d+|\[.*|Error .*|▲.*|- (Local|Network).*|✓.*|at .*)$/.test(l));
  seen[name] = { url: plain(page.url()), secrets: (html.match(/sk-RAHASIA-\d/g) || []).length, said: [...new Set(said)].sort(), text: lines };
  said = [];
}
const open = async (p, name = p) => { await page.goto(base + p, { waitUntil: "load" }); await look(plain(name)); };
const MENU = ["", "/basic-chat", "/cli-tools", "/combos", "/console-log", "/endpoint", "/media-providers/web", "/mitm", "/profile", "/providers", "/providers/new", "/proxy-fitness", "/proxy-pools", "/pxpipe", "/quota", "/settings/pricing", "/skills", "/token-saver", "/translator", "/usage"];
for (const p of MENU) await open(`/dashboard${p}`);
const ONE = ["/providers/openai", "/providers/claude", "/providers/kiro", `/providers/${chat.node.id}`, "/providers/tak-ada", "/cli-tools/claude", "/cli-tools/codex", "/cli-tools/tak-ada", "/media-providers/tts", "/media-providers/embedding", "/media-providers/webSearch", "/media-providers/tak-ada", "/media-providers/tts/elevenlabs", "/media-providers/embedding/openai", `/media-providers/embedding/${vectors.node.id}`, "/media-providers/tts/tak-ada", "/media-providers/image/elevenlabs", `/media-providers/combo/${combo.id}`, "/media-providers/combo/tak-ada", "/tak-ada"];
for (const p of ONE) await open(`/dashboard${p}`);
for (const p of ["/", "/login", "/landing", "/callback?code=1&state=2", "/tak-ada", "/masuk"]) await open(p);

// On by links, the way Next loads only a part of the page.
await open("/dashboard/usage", "links: start");
const follow = async (href) => {
  const link = page.locator(`a[href="${href}"]`).first();
  if (!(await link.count())) return void (seen[plain(`links: ${href}`)] = "no such link");
  await link.click();
  await page.waitForURL(`**${href}`, { timeout: 8000 }).catch(() => said.push("the address stays"));
  await look(plain(`links: ${href}`));
};
for (const p of ["/providers", "/providers/openai", "/providers", `/providers/${chat.node.id}`, "/combos", "/cli-tools", "/cli-tools/claude", "/console-log", "/quota", "/media-providers/tts", "/media-providers/tts/elevenlabs", "/media-providers/embedding", `/media-providers/embedding/${vectors.node.id}`, "/media-providers/web", `/media-providers/combo/${combo.id}`]) await follow(`/dashboard${p}`);
await page.goBack();
await look("links: back");

// Signing in.
await call("PATCH", "/api/settings", { requireLogin: true }, { cookie });
await open("/dashboard/usage", "login: sent away");
await page.fill("#masuk-password", "salah");
await page.click("button[type=submit]");
await look("login: wrong");
await page.fill("#masuk-password", "123456");
await page.click("button[type=submit]");
await page.waitForURL("**/dashboard", { timeout: 8000 }).catch(() => said.push("stays at the door"));
await look("login: in");
await open("/masuk", "login: again");
await context.clearCookies();
await open("/dashboard/providers/openai", "login: out");

await browser.close();
fs.writeFileSync(path.join(work, "seen.json"), JSON.stringify(seen, null, 1));
console.log(`${Object.keys(seen).length} pages, ${Object.values(seen).flatMap((s) => s.said || []).length} complaints, secrets on ${Object.entries(seen).filter(([, s]) => s.secrets).map(([n]) => n).join(", ") || "none"}`);
server.kill("SIGTERM");
await Promise.race([new Promise((r) => server.on("exit", r)), wait(8000)]);
process.exit(0);
