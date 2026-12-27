// The dashboard's pages and their files, asked for the way a browser does. All
// headers of these answers are compared.
import fs from "node:fs";
import path from "node:path";
import { arg } from "./servers.mjs";

const built = arg("node", "");
const below = (dir) => (fs.existsSync(path.join(built, dir)) ? fs.readdirSync(path.join(built, dir), { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => path.relative(path.join(built, dir), path.join(f.parentPath, f.name))).sort() : []);
const DATA = { rsc: "1" };
const part = (name) => ({ ...DATA, "next-router-prefetch": "1", "next-router-segment-prefetch": name, "next-url": "/dashboard/usage" });
const spelled = (file) => file.split("/").map(encodeURIComponent).join("/");

export function pages({ add, get, session, CLI }) {
  const node = (step) => ({ ...step, node: true });
  const of = (name, steps, settings = {}) => add(`dashboard/pages/${name}`, () => ({ settings, steps }));
  const in_ = (all, size) => Array.from({ length: Math.ceil(all.length / size) }, (_, i) => all.slice(i * size, (i + 1) * size));
  const LOGIN = { requireLogin: true };
  const own = { cookie: `auth_token=${session()}` };

  const app = below(".next/server/app");
  const made = app.filter((f) => /^[^_].*\.html$/.test(f)).map((f) => `/${f.slice(0, -5)}`);
  // Of the many pages for one provider a few are looked at in full.
  const isOne = (p) => /^\/dashboard\/(providers|cli-tools|media-providers\/\w+)\/(?!new$)/.test(p);
  const isShown = (p) => !isOne(p) || /\/(openai|claude|gemini|codex|__any__|custom-embedding-__any__)$/.test(p);
  in_(made.filter((p) => !isShown(p)), 40).forEach((list, i) => of(`one/${i}`, list.flatMap((p) => [get(p), get(`${p}?_rsc=1`, DATA), get(`${p}?_rsc=1`, part("/_tree"))])));
  // Names that only the database knows: Node builds these pages when they are asked for.
  const NAMES = ["openai-compatible-chat-5b1f0c1e-7a51-4a40-9d7c-0c3a8f0f6f10", "openai-compatible-responses-1", "openai-compatible-", "anthropic-compatible-9c", "custom-embedding-77", "tak-ada", "x"];
  const ODD = ["A.b_c~d", "__any__x"];
  const PLACES = ["/dashboard/providers/", "/dashboard/cli-tools/", "/dashboard/media-providers/", "/dashboard/media-providers/combo/", "/dashboard/media-providers/embedding/", "/dashboard/media-providers/tts/"];
  of("name/odd", PLACES.flatMap((at) => ODD.map((name) => node(get(`${at}${name}`)))));
  for (const at of PLACES) for (const name of NAMES) {
    const p = `${at}${name}`;
    of(`name${p}`, [get(p), get(p), get(`${p}?_rsc=1`, DATA), ...["/_tree", "/_head", "/_index", "/!KGRhc2hib2FyZCk", `/!KGRhc2hib2FyZCk${at}$d$id/__PAGE__`, `/!KGRhc2hib2FyZCk${at}$d$id`].map((x) => get(`${p}?_rsc=1`, part(x))), { method: "HEAD", path: p }, get(`${p}/`)]);
  }
  of("name/unknown", ["/dashboard/cli-tools/claude/x", "/dashboard/providers/openai/x", "/dashboard/media-providers/tts/openai/x"].flatMap((p) => [get(p), get(p, DATA)]).concat(node(get("/dashboard/media-providers/tak-ada/openai"))));
  for (const p of made.filter(isShown)) {
    const parts = app.filter((f) => f.startsWith(`${p.slice(1)}.segments/`)).map((f) => `/${f.slice(p.length + 9, -12)}`);
    of(`made${p}`, [get(p), get(`${p}?_rsc=a1`, DATA), get(`${p}?_rsc=a2`, { ...DATA, "next-router-state-tree": "%5B%22%22%2C%7B%7D%5D", "next-url": "/dashboard" }), get(`${p}?_rsc=a3`, { ...DATA, "next-router-prefetch": "1" }), ...parts.map((x) => get(`${p}?_rsc=b`, part(x))), { method: "HEAD", path: p }, get(`${p}?_rsc=b`, part("/tak/ada")), get(`${p}/`), get(`${p}/?a=1&b=2`)]);
  }
  const files = [...below("public"), ...below(".next/static").map((f) => `_next/static/${f}`)];
  in_(files, 40).forEach((list, i) => of(`files/${i}`, list.map((f) => get(`/${spelled(f)}`))));
  of("files/lost", ["/_next/static/tak.js", "/_next/static/chunks/tak.js", "/_next/static/chunks", "/providers/tak.webp", "/providers/tak", "/providers", "/i18n/tak.json", "/i18n", "/icons/tak.png", "/sw.jsx", "/tak.png", "/tak.svg", "/favicon.png"].map((p) => get(p)).concat(["/_next/static/", "/_next/static", "/_next"].map((p) => node(get(p)))));
  of("files/special", ["/favicon.ico", "/manifest.webmanifest", "/robots.txt", "/sitemap.xml", "/index.html", "/index", "/server.js", "/package.json"].flatMap((p) => [get(p), { method: "HEAD", path: p }, get(p, DATA)]));

  const kept = (p) => [
    ...['"x"', "*", 'W/"x", "y"'].map((m) => get(p, { "if-none-match": m })), get(p, { "if-modified-since": "Fri, 01 Jan 2100 00:00:00 GMT" }), get(p, { "if-modified-since": "Fri, 01 Jan 2010 00:00:00 GMT" }), get(p, { "if-modified-since": "kapan" }),
    get(p, { "if-none-match": "*", "cache-control": "no-cache" }), get(p, { "if-none-match": "*", "cache-control": "max-age=0" }), { method: "HEAD", path: p, headers: { "if-none-match": "*" } },
  ];
  for (const p of ["/dashboard/usage", "/landing", "/sw.js", "/providers/claude.webp", "/favicon.ico", "/tak-ada"]) of(`kept${p}`, [...kept(p), get(p, { ...DATA, "if-none-match": "*" })]);
  of("kept/range", ["/sw.js", "/dashboard/usage"].flatMap((p) => ["bytes=0-9", "bytes=9999999-"].map((range) => node(get(p, { range })))));

  const lost = ["/tak-ada", "/tak/ada", "/tak.txt", "/dashboard/tak-ada", "/dashboard/usage/tak", "/dashboard/providers/new/x", "/dashboardx", "/masuk/x", "/login/x", "/landing/x", "/a_b-c.d~e"];
  const NEXT = ["/_not-found", "/_global-error", "/_error", "/404", "/500"].map((p) => node(get(p)));
  of("lost/html", [...lost.map((p) => get(p)), ...NEXT]);
  of("lost/data", lost.map((p) => get(`${p}?_rsc=1`, DATA)));
  of("lost/part", lost.map((p) => get(`${p}?_rsc=1`, part("/_tree"))));
  of("lost/head", lost.map((p) => ({ method: "HEAD", path: p })));
  of("odd/paths", ["//dashboard", "/dashboard//usage", "/dashboard/./usage", "/dashboard/usage/..", "/dashboard/%75sage", "/%2e%2e/x", "/dashboard/usage%2F", "/dashboard/usage/?a=%20", "/tak%20ada", "/a+b", "/DASHBOARD", "/dashboard/Usage", "/Masuk", "/..%2f..%2fetc%2fpasswd", "/_next/static/..%2f..%2fpackage.json", "/_next/static/%2e%2e/BUILD_ID", "/providers/..%2f..%2fserver.js", "/_next/image?url=%2Ffavicon.svg&w=64&q=75", "/_next/data/x.json"].map((p) => ({ ...get(p), any: true })));
  of("odd/headers", [get("/dashboard/usage", { rsc: "0" }), get("/dashboard/usage", { rsc: "" }), get("/dashboard/usage", { ...DATA, "next-router-segment-prefetch": "/_tree" }), get("/dashboard/usage", { "next-router-prefetch": "1" }), get("/dashboard/usage", { "next-router-segment-prefetch": "/_tree" }), get("/dashboard/usage", part("../x")), get("/dashboard/usage", part("")), get("/dashboard/usage", part("/..")), get("/dashboard/usage", { "x-nextjs-data": "1" }), get("/dashboard/usage", { "x-middleware-prefetch": "1" }), get("/dashboard/usage", { "x-matched-path": "/landing" }), get("/dashboard/usage", { "user-agent": "Googlebot/2.1" }), get("/dashboard/usage", { accept: "application/json" }), get("/dashboard/usage", { purpose: "prefetch" })].map((s) => ({ ...s, any: true })));
  of("odd/methods", ["POST", "PUT", "DELETE", "OPTIONS", "PATCH"].flatMap((method) => ["/dashboard/usage", "/sw.js", "/tak-ada", "/", "/masuk"].map((p) => node({ method, path: p }))));

  // Who may see them.
  const doors = ["/", "/masuk", "/login", "/masuk/", "/login/", "/dashboard", "/dashboard/usage", "/dashboard/usage?a=1", "/dashboard/usage/", "/dashboard/tak-ada", "/dashboardx", "/landing", "/callback?code=1", "/sw.js", "/tak-ada"];
  const ways = (headers = {}) => [...doors.map((p) => get(p, headers)), ...["/", "/masuk", "/login", "/dashboard/usage", "/dashboard/tak-ada"].flatMap((p) => [get(`${p}?_rsc=1`, { ...headers, ...DATA }), get(`${p}?_rsc=1`, { ...headers, ...part("/_tree") })])];
  of("door/open", ways());
  of("door/closed", ways(), LOGIN);
  of("door/signed", ways(own), LOGIN);
  of("door/expired", ways({ cookie: `auth_token=${session({ exp: 5 })}` }), LOGIN);
  of("door/tool", ways({ "x-9r-cli-token": CLI }), LOGIN);
  of("door/new-password", ways({ cookie: `password_change=${session({ authenticated: undefined, scope: "password-change" })}` }), LOGIN);
  const TUNNEL = { ...LOGIN, tunnelDashboardAccess: false, tunnelUrl: "https://Aku.trycloudflare.com/x", tailscaleUrl: "https://mesin.ts.net" };
  const hosts = ["aku.trycloudflare.com", "AKU.trycloudflare.com:443", "mesin.ts.net", "lain.contoh.id", "localhost:1", ""];
  const seen = (more = {}) => hosts.flatMap((host) => [get("/dashboard/usage", { ...more, host }), get("/", { ...more, host }), get("/masuk", { ...more, host })]);
  of("tunnel/closed", seen(own), TUNNEL);
  of("tunnel/open", seen(own), { ...TUNNEL, tunnelDashboardAccess: true });
  of("tunnel/no-login", seen(), { ...TUNNEL, requireLogin: false });
  of("tunnel/broken", seen(own), { ...TUNNEL, tailscaleUrl: "bukan alamat" });
  of("tunnel/broken-first", seen(own), { ...TUNNEL, tunnelUrl: "bukan alamat" });
  of("tunnel/odd", seen(own), { ...TUNNEL, tunnelUrl: 5, tailscaleUrl: "" });
}
