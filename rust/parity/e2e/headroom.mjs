// Headroom: a made-up program and a made-up Python in the home of each side,
// and its pages at the made-up provider.

const PYTHON = `#!/bin/sh
at="$HOME/.local/bin"
case "$*" in
  --version) cat "$at/version" 2>/dev/null || echo "Python 3.12.1";;
  "-m pip show headroom-ai") exit $(cat "$at/show" 2>/dev/null || echo 0);;
  "-m pip list --format=json --disable-pip-version-check") cat "$at/packages" 2>/dev/null || exit 1;;
  "-m pip install"*|"-m pip uninstall"*) echo "pip $*"; echo galat >&2; [ -f "$at/after" ] && cp "$at/after" "$at/packages"; exit $(cat "$at/pip" 2>/dev/null || echo 0);;
  *) exit 9;;
esac
`;
const HEADROOM = `#!/bin/sh
echo "headroom $*"; echo "ke galat" >&2
[ -f "$HOME/.local/bin/ends" ] && exit $(cat "$HOME/.local/bin/ends")
[ -f "$HOME/.local/bin/deaf" ] && trap "" TERM
[ -f "$HOME/.local/bin/deaf" ] && { while :; do sleep 0.2; done; }
exec sleep 60
`;
const PACKAGES = [{ name: "Headroom-AI", version: "0.9.1" }, { name: "torch", version: "2" }, { name: "lain" }];
const BIN = ".local/bin";
const THERE = { [`${BIN}/headroom`]: HEADROOM, [`${BIN}/python3`]: PYTHON, [`${BIN}/packages`]: PACKAGES };

const page = (status, json, headers) => ({ status, json, headers });
const HTML = `<html><script src="/dashboard/static/app.js"></script><link href='/dashboard/static/a.css'>"/dashboard/lain"
fetch('/stats') fetch('/stats-lifetime?x=1') fetch('/health') fetch('/transformations/feed') fetch('/lain') fetch("/stats")</html>`;
/** What it answers, at the address `headroomUrl` names. */
export function shortened({ method, host, url, body, headers }) {
  const path = url.split("?")[0];
  if (host === "headroom.contoh.id" || path.startsWith("/dashboard") || ["/stats", "/stats-lifetime", "/stats-history", "/transformations/feed"].includes(path)) {
    if (path === "/dashboard") return page(url.includes("bukan") ? 404 : 200, HTML, { "content-type": url.includes("teks") ? "text/plain" : "text/html; charset=utf-8", "x-lain": "1", "set-cookie": "a=1; Path=/" });
    if (path === "/dashboard/static/app.js") return page(200, "let x = '/dashboard/static/y';", { "content-type": "application/javascript", etag: '"1"', "cache-control": "max-age=60" });
    if (path === "/dashboard/pindah") return page(307, "", { location: "/dashboard" });
    if (path === "/dashboard/putus") return { gone: true };
    return page(200, { method, url, body: body ?? null, cookie: headers.cookie, authorization: headers.authorization }, { "content-type": "application/json" });
  }
  if (path === "/sehat/health") return page(200, { ok: true });
  if (path === "/sakit/health") return page(503, "");
  if (path === "/bisu/health") return { silent: true };
  return null;
}
export const PLACES = ["headroom.contoh.id"];

export function headroom({ add, get, post, FAR, session, CLI }) {
  const at = (name) => `/api/headroom/${name}`;
  const node = (step) => ({ ...step, node: true });
  const signed = { cookie: `auth_token=${session()}` };
  const drop = (body, more = {}) => ({ method: "DELETE", path: at("extras"), body, ...more });
  const MOCK = "http://127.0.0.1:MOCK";
  const of = (name, files, steps, settings = {}) => add(`dashboard/headroom/${name}`, () => ({ files, steps, settings }));
  const [status, extras] = [get(at("status")), get(at("extras"))];

  of("none", {}, [status, extras, get(at("extras?log=1")), post(at("start"), {}), post(at("stop"), {}), post(at("restart"), {}), post(at("extras"), { extras: ["ml"] })]);
  of("status/usual", THERE, [status, extras]);
  for (const [name, files] of Object.entries({
    "no-packages": { [`${BIN}/packages`]: null }, "bad-packages": { [`${BIN}/packages`]: "{" }, "other-packages": { [`${BIN}/packages`]: [{ name: "torch" }] }, "no-version": { [`${BIN}/packages`]: [{ name: "headroom-ai" }, { name: "Tree-Sitter" }] },
    old: { [`${BIN}/version`]: "Python 3.9.18" }, new: { [`${BIN}/version`]: "Python 4.0" }, odd: { [`${BIN}/version`]: "PyPy" }, unshown: { [`${BIN}/show`]: "1" },
  })) of(`status/${name}`, { ...THERE, ...files }, [status, extras]);
  for (const [name, url] of Object.entries({ well: `${MOCK}/sehat/`, ill: `${MOCK}/sakit`, silent: `${MOCK}/bisu`, closed: "http://localhost:20999", any: "http://0.0.0.0:20999", six: "http://[::1]:20999/x", far: "https://headroom.contoh.id", broken: "bukan alamat", empty: "" })) {
    of(`place/${name}`, THERE, [status, ...(["far", "broken"].includes(name) ? [post(at("start"), {}), post(at("restart"), {})] : [])], { headroomUrl: url });
  }

  // It takes eight seconds to believe that a program goes on.
  of("start/usual", THERE, [post(at("start"), {}), post(at("start"), {}), status, { method: "POST", path: at("stop"), raw: "{" }, post(at("stop"), {}), status], { headroomUrl: "http://localhost:20998", headroomCodeAware: true, headroomKompress: false });
  of("start/restart", THERE, [post(at("restart"), {}), { method: "POST", path: at("restart"), raw: "" }, post(at("stop"), {})], { headroomUrl: "http://127.0.0.1", headroomCodeAware: "ya", headroomKompress: 0 });
  of("start/deaf", { ...THERE, [`${BIN}/deaf`]: "" }, [post(at("start"), {}), post(at("restart"), {}), post(at("stop"), {}), { ...status, late: 2500 }]);
  of("start/ends", { ...THERE, [`${BIN}/ends`]: "3" }, [post(at("start"), {}), post(at("restart"), {}), status]);
  of("start/left", { ...THERE, [`${BIN}/ends`]: "0", "headroom/proxy.pid": "999999" }, [status, post(at("stop"), {}), post(at("start"), {})]);
  of("start/odd-pid", { ...THERE, [`${BIN}/ends`]: "0", "headroom/proxy.pid": "bukan" }, [status, post(at("stop"), {})]);

  const wishes = [{ extras: ["code", "ml"] }, { extras: ["ml", "lain", 5, "ml"] }, { extras: [] }, { extras: "code" }, {}];
  of("extras/add", { ...THERE, [`${BIN}/after`]: [...PACKAGES, { name: "tree-sitter" }] }, [...wishes.map((w) => post(at("extras"), w)), get(at("extras?log=1")), ...["", "{", "null"].map((raw) => ({ method: "POST", path: at("extras"), raw }))]);
  of("extras/remove", { ...THERE, [`${BIN}/after`]: PACKAGES.slice(0, 1) }, [...wishes.map((w) => drop(w)), get(at("extras?log=1")), drop(undefined), ...["", "{"].map((raw) => drop(undefined, { raw }))]);
  of("extras/fail", { ...THERE, [`${BIN}/pip`]: "2", "headroom/install.log": "lama" }, [get(at("extras?log=1")), post(at("extras"), { extras: ["ml"] }), drop({ extras: ["ml"] }), get(at("extras?log=1"))]);
  of("extras/log", { "headroom/install.log": `${Array.from({ length: 20 }, (_, i) => `baris ${i}`).join("\r\n\n")}\n` }, [get(at("extras?log=1"))]);

  const P = (path, more) => get(at(`proxy/${path}`), more);
  const PAGES = [P("dashboard"), P("dashboard?teks=1"), P("dashboard?bukan=1"), P("dashboard/static/app.js"), P("dashboard/pindah"), P("dashboard/putus"), P("stats?a=1&b=dua+kata&c=%F0%9F%8C%8F"), P("stats", { authorization: "Bearer x", cookie: "lain=1" }), post(at("proxy/stats"), { a: 1 }), { method: "DELETE", path: at("proxy/stats") }, { method: "HEAD", path: at("proxy/stats") }];
  of("pages/usual", {}, PAGES, { headroomUrl: `${MOCK}/tak/dipakai?x=1` });
  of("pages/far", {}, [P("stats", { authorization: "Bearer x", cookie: "lain=1" }), P("dashboard")], { headroomUrl: "https://headroom.contoh.id" });
  of("pages/refused", {}, [P("dashboard")], { headroomUrl: "ftp://headroom.contoh.id" });
  of("pages/broken", {}, [P("dashboard")], { headroomUrl: "bukan" });
  of("pages/odd", {}, ["a%2Fb", "%2e%2e/x", "a//b", "a%20b", "x/", ""].map((p) => node(P(p))), { headroomUrl: MOCK });
  const OPEN = ["dashboard", "stats", "transformations/feed", "dashboard/static/app.js"];
  add("dashboard/headroom/login", () => ({ files: {}, settings: { requireLogin: true, headroomUrl: MOCK }, steps: [
    node(status), node(P("dashboard")), ...OPEN.map((p) => P(p, { ...signed, ...FAR })), node(P("lain", { ...signed, ...FAR })), node(P("dashboard/static/.x", { ...signed, ...FAR })), node({ ...post(at("proxy/stats"), {}, { ...signed, ...FAR }) }), P("health", signed), post(at("proxy/stats"), {}, signed),
    node(post(at("start"), {})), node(post(at("start"), {}, { ...signed, ...FAR })), node(post(at("stop"), {}, { ...signed, ...FAR })), post(at("stop"), {}, signed), post(at("stop"), {}, { ...FAR, "x-9r-cli-token": CLI }), get(at("extras?log=1"), { ...signed, ...FAR }), node(get(at("extras"))),
  ] }));
  const M = ["/api/mcp/browsermcp/sse", "/api/mcp/x/sse", "/api/mcp/x/message?sessionId=1"];
  const mcp = (more) => [get(M[0], more), get(M[1], more), post(M[2], { a: 1 }, more)];
  add("dashboard/headroom/mcp", () => ({ files: {}, steps: [...mcp({}), { method: "POST", path: M[2], raw: "{" }, ...mcp(FAR).map(node)] }));
  add("dashboard/headroom/mcp-login", () => ({ files: {}, settings: { requireLogin: true }, steps: [...mcp({}).map(node), ...mcp(signed), ...mcp({ ...signed, ...FAR }).map(node), ...mcp({ ...FAR, "x-9r-cli-token": CLI })] }));
}
