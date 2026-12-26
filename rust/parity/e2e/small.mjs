// The calls that need little more than a table or a file, and proxies from
// elsewhere: public lists, and relays put on somebody's servers.

const ok = (json, status = 200) => ({ status, json, headers: { "content-type": "application/json" } });
const FAILURES = { gone: { gone: true }, text: { status: 200, json: "bukan json", headers: { "content-type": "text/plain" } } };
const PROXY = (n, more) => ({ is_valid: 1, connect_string: `http://203.0.113.${n}:8080`, ip: `203.0.113.${n}`, port: 8080, country: "ID", anonymity: "elite", speed: n, check_success_count: n * 10, ...more });
const ROWS = [
  PROXY(3), PROXY(1, { check_success_count: "50", speed: "0.25" }), PROXY(2, { speed: 0 }), PROXY(3, { country: "US" }), PROXY(4, { is_valid: 0 }), PROXY(5, { is_valid: "1" }), PROXY(6, { connect_string: " socks5://203.0.113.6:1080 ", port: 1080, country: "" }), PROXY(7, { connect_string: "https://203.0.113.7:1" }), PROXY(8, { connect_string: 5 }),
  PROXY(9, { connect_string: "http://203.0.113.9:80/", port: null, anonymity: "lain", speed: 12.25 }), PROXY(10, { connect_string: "http://u:p@h.example:3128", ip: undefined, port: "3128", speed: "cepat", check_success_count: null }), null, 5, PROXY(11, { connect_string: "http://", check_success_count: 7 }), PROXY(12, { speed: 0.05, check_success_count: 120 }),
];
const LINES = ["# daftar", "", "203.0.113.1:80", " 203.0.113.2:3128 ", "203.0.113.2:3128", "203.0.113.300:80", "203.0.113.3:99999", "203.0.113.4", "http://203.0.113.5:1", "203.0.113.6:8080\r", "010.0.0.1:8080", "203.0.113.7:1", "203.0.113.8:2", "203.0.113.9:3"];

/** What those servers answer. `tok-<how>`: a status, or a word of their own. */
export function relayed({ method, host, url, headers, body }, nth) {
  if (host === "registry.npmjs.org" && url === "/vansrouter/latest") return ok({ version: "99.1.0" });
  if (host === "raw.githubusercontent.com") {
    const file = url.split("/").pop();
    const answers = { "http_elite.txt": { status: 404, json: "404: Not Found" }, "http_anonymous.txt": { status: 429, json: "x".repeat(300) }, "http_transparent.txt": { status: 500, json: "" }, "http_ssl_elite.txt": { gone: true }, "http_ssl_anonymous.txt": { status: 200, json: "\ufeff" } };
    return answers[file] || { status: 200, json: LINES.join(file.startsWith("socks") ? "\r" : "\n"), headers: { "content-type": "text/plain" } };
  }
  if (host === "freeproxydb.com") {
    const land = new URL(url, "http://x").searchParams.get("country");
    return { AA: { status: 429, json: { error: "pelan" } }, BB: FAILURES.text, CC: { status: 503, json: "sibuk" }, DD: { gone: true }, EE: ok({ data: [] }), FF: ok({ data: { data: "x" } }), GG: ok("null") }[land] || ok({ data: { data: ROWS } });
  }
  if (host === "mock" && url.startsWith("/relay/")) return { gone: { gone: true }, moved: { status: 302, json: "", headers: { location: "/relay/200" } } }[url.slice(7)] || { status: Number(url.slice(7)), json: { origin: "1.2.3.4" } };
  if (!["api.vercel.com", "api.cloudflare.com", "api.deno.com", "api.netlify.com"].includes(host)) return null;
  const how = /^Bearer tok-(\w+)/.exec(headers.authorization)?.[1] || "";
  const at = `${method} ${url}`;
  // `<step>_<answer>`: what goes wrong, and how.
  const [step, answer] = how.split("_");
  const fails = (name, usual) => (step !== name ? usual : FAILURES[answer] || (Number(answer) ? { status: Number(answer), json: ANGRY[host] } : usual));
  const late = (states) => states[Math.min(nth(`${host} ${headers.authorization}`), states.length - 1)];
  if (host === "api.vercel.com") {
    if (at.startsWith("POST /v13")) return fails("new", ok(step === "uid" ? { uid: "dpl_2" } : { id: "dpl_1", projectId: "prj_1" }));
    if (method === "PATCH") return fails("open", ok({}));
    return fails("state", ok({ readyState: step === "ERROR" || step === "CANCELED" ? step : step === "late" ? late(["BUILDING", "READY"]) : "READY", url: step === "nourl" ? undefined : "relay-uji.vercel.app" }));
  }
  if (host === "api.cloudflare.com") {
    if (method === "PUT") return fails("new", ok({ success: true }));
    if (method === "POST") return fails("open", ok({}));
    return fails("state", ok({ result: step === "nosub" ? null : { subdomain: "saya" } }));
  }
  if (host === "api.deno.com") {
    if (method === "DELETE") return ok({});
    if (at === "POST /v2/apps") return fails("new", ok({ id: "app-1" }));
    if (method === "POST") return fails("open", ok({ id: "rev-1", status: step === "late" || step === "state" ? "queued" : step === "failed" ? "failed" : "succeeded" }));
    return fails("state", ok({ status: late(["building", "succeeded"]) }));
  }
  if (at === "POST /api/v1/sites") return fails("new", ok(step === "nosite" ? {} : step === "old" ? { site_id: "s-2", url: "http://situs.netlify.app" } : { id: "s-1", ssl_url: "https://situs.netlify.app/" }));
  if (method === "POST") return fails("open", ok(step === "noid" ? {} : { id: "d-1", required: step === "kept" ? [] : [body.files["/index.html"]], required_functions: step === "kept" ? undefined : [body.functions.relay] }));
  if (url.includes("/files/")) return fails("file", ok({}));
  if (url.includes("/functions/")) return fails("code", ok({}));
  if (step === "error") return ok({ state: "error", error_message: answer ? "Kuota habis" : undefined });
  return ok({ state: step === "late" ? late(["uploading", "ready"]) : "ready" });
}
const ANGRY = { "api.vercel.com": { error: { message: "Ditolak Vercel" } }, "api.cloudflare.com": { errors: [{ message: "Ditolak Cloudflare" }] }, "api.deno.com": "Ditolak Deno", "api.netlify.com": { message: "Ditolak Netlify" } };

export const PLACES = ["registry.npmjs.org", "raw.githubusercontent.com", "freeproxydb.com", "api.vercel.com", "api.cloudflare.com", "api.deno.com", "api.netlify.com"];

export function small({ add, account, combo, get, post, FAR, REGISTRY, session, CLI }) {
  const node = (step) => ({ ...step, node: true });
  const put = (path, body) => ({ method: "PUT", path, body });
  const raws = (method, path) => ["", "{", "[]", "null", "5", "\"teks\""].map((raw) => ({ method, path, raw }));
  const LOGIN = { settings: { requireLogin: true } };
  const signed = { cookie: `auth_token=${session()}` };

  // ── the server itself ─────────────────────────────────────────────────────
  const OPEN = ["health", "ready", "init", "version"].map((p) => get(`/api/${p}`));
  const HERE = [...OPEN, get("/api/tags"), ...["health", "tags"].map((p) => ({ method: "OPTIONS", path: `/api/${p}`, headers: { origin: "https://situs.example" } })), node({ method: "POST", path: "/api/shutdown" }), post("/api/locale", { locale: "id" })];
  add("dashboard/small/server", () => [...HERE, ...HERE.map((s) => ({ ...s, headers: { ...s.headers, ...FAR } })), get("/api/version")]);
  add("dashboard/small/server-login", () => ({ ...LOGIN, steps: [...OPEN, HERE[5], post("/api/locale", { locale: "en" }), ...[get("/api/tags"), HERE[6], HERE[7]].map(node), get("/api/tags", signed), post("/api/shutdown", {}, signed), post("/api/shutdown", {}, { "x-9r-cli-token": CLI })] }));
  add("dashboard/small/locale", () => [...["id", "en", "zh-CN", "pt-BR", "xx", "", 5, null, ["id"]].map((locale) => post("/api/locale", { locale })), post("/api/locale", {}), ...raws("POST", "/api/locale")]);

  // ── ready-made combos ─────────────────────────────────────────────────────
  const PRESETS = "/api/combos/presets";
  const some = (rows) => { combo(rows, "sonnet", ["openai/gpt-5"]), combo(rows, "auto", ["openai/gpt-5"]), combo(rows, "lain", ["openai/gpt-5"]); };
  add("dashboard/small/presets", (rows) => { some(rows); return [...["?source=cursor", "?source=claude", "?source=x", "", "?source="].map((q) => get(`${PRESETS}${q}`)), post(PRESETS, { source: "claude" }), post(PRESETS, { source: "claude" }), get(`${PRESETS}?source=claude`), post(PRESETS, { source: "cursor" }), ...[{ source: 5 }, { source: "x" }, {}].map((b) => post(PRESETS, b)), ...raws("POST", PRESETS), get("/api/combos")]; });
  add("dashboard/small/presets-login", () => ({ ...LOGIN, steps: [node(get(`${PRESETS}?source=claude`)), node(post(PRESETS, { source: "claude" })), get(`${PRESETS}?source=claude`, signed)] }));

  // ── headers of one's own ──────────────────────────────────────────────────
  const own = (id) => `/api/providers/${id}/overrides`;
  add("dashboard/small/overrides-read", () => ["openai", "ds", "openrouter", "glm", "kimi", "tak-ada", "gh", "a%2Fb", "nvidia"].map((id) => get(own(id))));
  add("dashboard/small/overrides", () => ({ fresh: true, steps: [
    put(own("ds"), { headers: { "X-Satu": "1", "x-kosong": "", "x-null": null, "X-Dua": " dua " } }), get(own("deepseek")), put(own("openai"), { headers: { "user-agent": "saya" } }), get(own("openai")), get("/api/settings"), put(own("ds"), { headers: {} }), get(own("ds")),
    ...[["x"], "teks", 5, true].map((headers) => put(own("glm"), { headers })), ...[{ "x y": "1" }, { "é": "1" }, { "": "1" }, { a: 5 }, { a: "x\ny" }, { a: ["x"] }, { a: "y".repeat(8193) }, { a: "y".repeat(8192) }, { Host: "x" }, { "Content-Type": "x" }, { AUTHORIZATION: "x" }, { cookie: "x" }, { Cookie: 5 }].map((headers) => put(own("glm"), { headers })),
    put(own("glm"), { headers: Object.fromEntries(Array.from({ length: 21 }, (_, i) => [`x-${i}`, "1"])) }), put(own("glm"), { headers: Object.fromEntries(Array.from({ length: 22 }, (_, i) => [`x-${i}`, i > 19 ? "" : "1"])) }), get(own("glm")),
    put(own("glm"), {}), ...raws("PUT", own("glm")).map((s) => (s.raw === "null" ? node(s) : s)), put(own("openai"), { headers: null }), get("/api/settings"),
  ] }));
  add("dashboard/small/overrides-node", () => ["claude", "antigravity"].map((id) => node(get(own(id)))));

  // ── the translator page ───────────────────────────────────────────────────
  const files = "/api/translator";
  add("dashboard/small/files", () => [
    get(`${files}/load?file=7_res_client.json`), get(`${files}/load`), get(`${files}/load?file=`), get(`${files}/load?file=../db/data.sqlite`), get(`${files}/load?file=1_req_client.json%00`),
    ...[["1_req_client.json", "{\"a\":\"é 😀\"}"], ["5_res_provider.txt", ""], ["6_res_openai.txt", "\ufeffawal"], ["x.json", "{}"], ["", "x"], ["1_req_client.json", undefined], [undefined, "x"]].map(([file, content]) => post(`${files}/save`, { file, content })), ...raws("POST", `${files}/save`).map((s) => node(s)),
    node(post(`${files}/save`, { file: "2_req_source.json", content: 5 })), node(post(`${files}/save`, { file: "2_req_source.json", content: null })), ...["1_req_client.json", "5_res_provider.txt", "6_res_openai.txt"].map((file) => get(`${files}/load?file=${file}`)),
  ]);

  // ── proxies ───────────────────────────────────────────────────────────────
  const POOLS = "/api/proxy-pools";
  const NONE = "00000000-0000-4000-8000-999999999999";
  const pool = (rows, more) => { const id = `00000000-0000-4000-8000-0000000000b${rows.pools.length + 1}`; rows.pools.push({ id, isActive: 1, testStatus: "unknown", data: { name: `Proksi ${id.slice(-1)}`, proxyUrl: "http://127.0.0.1:MOCK/relay/200", noProxy: "", type: "vercel", strictProxy: false, ...more } }); return id; };
  add("dashboard/small/pool-test", (rows) => [
    ...["200", "404", "500", "gone", "moved"].map((s, i) => pool(rows, { proxyUrl: `http://127.0.0.1:MOCK/relay/${s}`, type: ["vercel", "cloudflare", "deno", "netlify", "vercel"][i] })), pool(rows, { proxyUrl: "bukan alamat" }), pool(rows, { proxyUrl: "http://127.0.0.1:20999" }),
  ].map((id) => ({ method: "POST", path: `${POOLS}/${id}/test` })).concat({ method: "POST", path: `${POOLS}/${NONE}/test` }, get(POOLS)));
  add("dashboard/small/pool-test-plain", (rows) => [pool(rows, { type: "http", proxyUrl: "http://127.0.0.1:20999" }), pool(rows, { type: "http", proxyUrl: "bukan alamat" }), pool(rows, { type: "http", proxyUrl: "" }), pool(rows, { type: "http", proxyUrl: "ftp://a:1" })].map((id) => ({ method: "POST", path: `${POOLS}/${id}/test`, body: {} })).concat(get(POOLS)));
  const marked = (rows) => { const ids = [pool(rows, {}), pool(rows, {}), pool(rows, { fitness: { "openai::*": { until: 1900000000000, reason: "lama" } } })]; rows.unfit = [[ids[0], "openai::gpt-5", 1900000000000, "429"], [ids[0], "openai::*", 1900000000000, ""], [ids[0], "deepseek::x", 1900000000001, null], [ids[1], "openai::gpt-5", 1500000000000, "lewat"], [ids[1], "open_ai::x", 1900000000000, "garis"]]; return ids; };
  const clear = (id, body) => post(`${POOLS}/${id}/fitness/clear`, body);
  add("dashboard/small/fitness", (rows) => { const [a, b] = marked(rows); return [get(`${POOLS}/fitness`), get(`${POOLS}/fitness`), clear(a, { scope: " openai::* " }), clear(a, { scope: "tak-ada" }), clear(NONE, { scope: "x" }), clear(a, { scope: "" }), clear(a, { scope: 5 }), clear(a, {}), ...raws("POST", `${POOLS}/${b}/fitness/clear`), get(`${POOLS}/fitness`)]; });
  add("dashboard/small/fitness-all", (rows) => { marked(rows); const at = `${POOLS}/fitness/clear-all`; return [post(at, { provider: " open_ai " }), get(`${POOLS}/fitness`), post(at, { provider: "openai" }), get(`${POOLS}/fitness`), post(at, { provider: 5 }), get(`${POOLS}/fitness`), ...raws("POST", at)]; });
  add("dashboard/small/pools-login", () => ({ ...LOGIN, steps: [...[get(`${POOLS}/fitness`), post(`${POOLS}/import-public`, { source: "vpslab" }), post(`${POOLS}/vercel-deploy`, {})].map(node), get(`${POOLS}/fitness`, signed)] }));

  const IMPORT = `${POOLS}/import-public`;
  const lists = (source, wishes) => (rows) => { pool(rows, { type: "http", proxyUrl: "http://203.0.113.1" }); return [...wishes.map((w) => post(IMPORT, { source, ...w })), get(POOLS)]; };
  add("dashboard/small/import/vpslab", lists("vpslab", [{ count: 2 }, {}, {}, { protocol: "socks5" }, { httpsOnly: true, count: "3x" }, { httpsOnly: true, anonymity: "transparent", count: -5 }]));
  for (const [name, wish] of Object.entries({ elite: { anonymity: "elite" }, anonymous: { anonymity: " Anonymous " }, transparent: { anonymity: "transparent" }, "ssl-elite": { httpsOnly: true, anonymity: "elite" }, "ssl-anonymous": { httpsOnly: true, anonymity: "anonymous" }, "socks-elite": { protocol: "socks5", anonymity: "elite", httpsOnly: true } })) add(`dashboard/small/import/vpslab-${name}`, lists("vpslab", [wish]));
  for (const [name, wish] of Object.entries({ usual: {}, latency: { orderBy: "latency" }, recent: { orderBy: "recent", count: 3 }, other: { orderBy: "lain" }, filters: { country: " id,us ", anonymity: "Elite", httpsOnly: true, maxSpeed: "2.50", protocol: "socks5", count: 500 }, few: { count: 1, maxSpeed: 3, protocol: "ftp" }, zero: { count: 0, maxSpeed: 0 }, ...Object.fromEntries(["AA", "BB", "CC", "DD", "EE", "FF", "GG"].map((c) => [c, { country: c }])) })) add(`dashboard/small/import/freeproxydb-${name}`, lists("freeproxydb", [wish]));
  add("dashboard/small/import/refused", () => [
    ...[{}, { source: "x" }, { source: 5 }, { source: "constructor" }, { source: "vpslab", country: "ID" }, { source: "freeproxydb", country: "IDN" }, { source: "freeproxydb", country: "I D" }, { source: "vpslab", anonymity: "x" }, { source: "vpslab", maxSpeed: 5 }, { source: "vpslab", orderBy: "latency" }].map((b) => post(IMPORT, b)), ...raws("POST", IMPORT),
  ]);

  const deploy = (where, body) => post(`${POOLS}/${where}-deploy`, body);
  const FIELDS = { vercel: (how) => ({ vercelToken: `tok-${how}` }), cloudflare: (how) => ({ accountId: " akun-1 ", apiToken: ` tok-${how} ` }), deno: (how) => ({ denoToken: `tok-${how}`, orgDomain: "saya.deno.net" }), netlify: (how) => ({ netlifyToken: ` tok-${how}` }) };
  const WAYS = {
    vercel: ["ok", "uid", "nourl", "late", "ERROR", "CANCELED", "new_401", "new_text", "new_gone", "open_500", "open_gone", "state_text"],
    cloudflare: ["ok", "nosub", "new_403", "new_gone", "open_500", "open_gone", "state_404", "state_text"],
    deno: ["ok", "late", "failed", "new_409", "new_401", "new_text", "new_gone", "open_500", "open_text", "state_500", "state_gone"],
    netlify: ["ok", "old", "kept", "late", "nosite", "noid", "error", "error_kuota", "new_422", "new_401", "new_gone", "new_text", "open_500", "file_500", "code_403", "file_gone"],
  };
  for (const [where, ways] of Object.entries(WAYS)) {
    for (const how of ways) add(`dashboard/small/deploy/${where}/${how}`, () => [deploy(where, { ...FIELDS[where](how), projectName: " Relay Saya! " })]);
    add(`dashboard/small/deploy/${where}/fields`, () => [
      ...[{}, FIELDS[where]("ok"), { ...FIELDS[where]("ok"), projectName: "--a__b--" }, { ...FIELDS[where]("ok"), projectName: "  " }, ...Object.keys(FIELDS[where]("ok")).map((k) => ({ ...FIELDS[where]("ok"), [k]: "" }))].map((b) => deploy(where, b)),
      ...Object.keys(FIELDS[where]("ok")).map((k) => node(deploy(where, { ...FIELDS[where]("ok"), [k]: 5 }))), get(POOLS),
    ]);
  }
  void account, REGISTRY;
}
