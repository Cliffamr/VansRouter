// The dashboard's calls on the records of the database. The gateway answers
// them itself, except those marked with `node()`.
import crypto from "node:crypto";

// ── who asks ────────────────────────────────────────────────────────────────

const SECRET = "e2e-secret-e2e-secret-e2e-secret";
const b64 = (x) => Buffer.from(typeof x === "string" ? x : JSON.stringify(x)).toString("base64url");
/** What the dashboard gives somebody who signs in (`createDashboardAuthToken`). */
export function session(claims = {}, { secret = SECRET, header = { alg: "HS256" }, hash = "sha256" } = {}) {
  const now = Math.floor(Date.now() / 1000);
  const text = `${b64(header)}.${b64(typeof claims === "string" ? claims : { authenticated: true, iat: now, exp: now + 86400, ...claims })}`;
  return `${text}.${crypto.createHmac(hash, secret).update(text).digest("base64url")}`;
}
/** The runner puts the token of the machine's own tools here. */
export const CLI = "<token of the command line>";

export function dashboard({ add, account, builtin, compatible, combo, key, get, post, later, FAR, models, REGISTRY }) {
  /** A step Node has to answer. */
  const node = (step) => ({ ...step, node: true });
  const put = (path, body, headers = {}) => ({ method: "PUT", path, headers, body });
  const patch = (path, body, headers = {}) => ({ method: "PATCH", path, headers, body });
  const remove = (path, headers = {}) => ({ method: "DELETE", path, headers });
  /** Bodies that are no object at all. */
  const broken = (method, path) => ["", "{", "[]", "[1]", "null", "5", "\"teks\"", "{\"name\":\"a\"} x"].map((raw) => node({ method, path, raw }));
  const UNKNOWN = "00000000-0000-4000-8000-999999999999";

  // Every call once: [method, path, body].
  const READ = [
    "settings", "keys", `keys/${UNKNOWN}`, "combos", `combos/${UNKNOWN}`, "models", "models/alias", "models/custom", "models/disabled", "models/availability",
    "usage/chart", "usage/history", "usage/logs", "usage/request-logs", "usage/providers", "usage/request-details", `usage/request-details/${UNKNOWN}`, "pricing",
    "proxy-pools", `proxy-pools/${UNKNOWN}`, "provider-nodes", "providers", "providers/client", `providers/${UNKNOWN}`,
  ].map((p) => get(`/api/${p}`));
  const WRITE = [
    post("/api/keys", {}), put(`/api/keys/${UNKNOWN}`, {}), remove(`/api/keys/${UNKNOWN}`), put("/api/models", {}), put("/api/models/alias", {}), remove("/api/models/alias?alias=tak-ada"),
    post("/api/models/custom", {}), remove("/api/models/custom?providerAlias=a&id=b"), post("/api/models/disabled", {}), remove("/api/models/disabled?providerAlias=a"), post("/api/models/availability", {}),
    patch("/api/pricing", {}), remove("/api/pricing?provider=tak-ada"), post("/api/proxy-pools", {}), put(`/api/proxy-pools/${UNKNOWN}`, {}), remove(`/api/proxy-pools/${UNKNOWN}`),
    post("/api/provider-nodes", {}), put(`/api/provider-nodes/${UNKNOWN}`, {}), remove(`/api/provider-nodes/${UNKNOWN}`),
    post("/api/providers", {}), post("/api/providers/bulk", {}), put(`/api/providers/${UNKNOWN}`, {}), remove(`/api/providers/${UNKNOWN}`),
  ];
  const ALL = [...READ, ...WRITE];
  const as = (steps, headers) => steps.map((s) => ({ ...s, headers: { ...s.headers, ...headers } }));
  const signed = (token) => ({ cookie: `auth_token=${token}` });
  const LOGIN = { requireLogin: true };

  add("dashboard/login/off", () => [...ALL, ...as([READ[0], READ[1], WRITE[0]], FAR), ...as([READ[1]], { origin: "https://situs.example" })]);
  add("dashboard/login/none", () => ({ settings: LOGIN, steps: [...ALL.map(node), get("/api/settings/require-login"), get("/api/settings/require-login", FAR), node(as([READ[1]], { "x-9r-cli-token": "salah" })[0])] }));
  add("dashboard/login/cookie", () => ({ settings: LOGIN, steps: as(ALL, signed(session())) }));
  add("dashboard/login/tool", () => ({ settings: LOGIN, steps: as(ALL, { "x-9r-cli-token": CLI }) }));
  add("dashboard/login/cookies", () => {
    const [good, bad] = [session(), session({}, { secret: "lain" })];
    const cookies = { ours: [`a=b; auth_token=${good}; c=d`, `a=b;auth_token=${good}`, `auth_token=${bad}; auth_token=${good}`, `auth_token=${good};`], node: [`auth_token=${good}; auth_token=${bad}`, `AUTH_TOKEN=${good}`, `auth_token="${good}"`, `auth_token=${good}%20`, `auth_token=${encodeURIComponent(good).replace("e", "%65")}`, "auth_token=", "auth_token", `xauth_token=${good}`, `auth_token =${good}`] };
    return { settings: LOGIN, steps: [...cookies.ours.map((cookie) => get("/api/keys", { cookie })), ...cookies.node.map((cookie) => node(get("/api/keys", { cookie })))] };
  });
  add("dashboard/login/tokens", () => {
    const now = Math.floor(Date.now() / 1000);
    const good = session();
    const parts = good.split(".");
    const tokens = [
      session({ exp: now - 1 }), session({ exp: undefined }), session({ exp: String(now + 99) }), session({ nbf: now + 600 }), session({ nbf: "x" }), session({ iat: "x" }),
      session({ authenticated: false }), session({ authenticated: undefined, scope: "password-change" }), session("bukan json"), session("[]"), session("null"),
      session({}, { secret: "lain" }), session({}, { header: { alg: "none" } }), session({}, { header: {} }), session({}, { header: { alg: "HS512" } }), session({}, { header: { alg: "HS512" }, hash: "sha512" }), session({}, { header: { alg: "HS256", crit: ["x"] } }), session({}, { header: { alg: "HS256", b64: false, crit: ["b64"] } }), session({}, { header: "bukan json" }),
      `${parts[0]}.${parts[1]}.`, `${parts[0]}.${parts[1]}`, parts[0], "", "..", `${good}.x`, `${good}=`, `${good.slice(0, -1)}`, `${good.slice(0, -4)}AAAA`, `${parts[0]}.${b64({ authenticated: true, exp: now + 99999 })}.${parts[2]}`, `${good}x`,
    ];
    return { settings: LOGIN, steps: [...[good, session({ nbf: now - 5, user: "x" }), session({ iat: now + 600 }), session({ iat: undefined })].map((t) => get("/api/keys", signed(t))), ...tokens.map((t) => node(get("/api/keys", signed(t))))] };
  });
  add("dashboard/login/settings", () => ({
    settings: { ...LOGIN, tunnelDashboardAccess: false, tunnelUrl: "https://a.example", tailscaleUrl: "http://b.example" },
    steps: [get("/api/settings/require-login"), node(get("/api/settings/require-login/")), node(get("/api/settings/require-login/x")), node(post("/api/settings/require-login", {})), get("/api/settings", signed(session())), node(get("/api/settings/database"))],
  }));
  add("dashboard/login/after", () => ({ settings: { tunnelDashboardAccess: true, tunnelUrl: "", tailscaleUrl: "" }, steps: [get("/api/settings/require-login")] }));

  // Paths that only look like the ones above.
  add("dashboard/paths", (rows) => {
    key(rows, "sk-satu");
    const id = rows.keys[0].id;
    return [
      get(`/api/keys/${id}`), get(`/api/keys/%30${id.slice(1)}`), get(`/api/keys/${id}?x=1`), get("/api/keys/a%2Fb"), get("/api/keys/%F0%9F%98%80"), get("/api/keys/a%20b"),
      ...["/api/keys/", `/api/keys/${id}/`, "/api/keys//", "/api//keys", "/api/keys/a/b", "/api/keys/%FF", "/api/Keys", "/api/kunci", "/api/combos/presets", "/api/provider-nodes/validate", "/api/providers/validate", "/api/usage/x", "/api/usage", "/api/models/lain", "/api/pricing/x", "/api/%6Beys", "/%61pi/keys", "/api/providers/%6Bilo", "/api/providers/%63lient", "/api/keys%2F"].map((p) => node(get(p))),
      ...[["POST", "/api/settings", {}], ["PUT", "/api/keys", {}], ["DELETE", "/api/keys"], ["PATCH", `/api/keys/${id}`, {}], ["HEAD", "/api/keys"], ["OPTIONS", "/api/keys"], ["PUT", "/api/providers", {}], ["PUT", "/api/pricing", {}], ["POST", "/api/usage/chart", {}], ["GET", "/api/providers/bulk"], ["PUT", "/api/models/custom", {}]].map(([method, path, body]) => node({ method, path, body })),
      // A body that is too long to read here, and one that does not say how long it is.
      node(post("/api/keys", { pad: "y".repeat(9 * 1024 * 1024) })), node({ ...post("/api/keys", {}), chunked: true }), { method: "POST", path: "/api/keys", raw: "\ufeff{}" }, { method: "POST", path: "/api/keys", headers: { "content-type": "text/plain" }, raw: " {} " },
    ];
  });

  // ── API keys ──────────────────────────────────────────────────────────────

  const someKeys = (rows) => {
    key(rows, "sk-satu"); key(rows, "sk-dua", { isActive: 0, allowedProviders: ["openai", "ds"], allowedCombos: [], allowedKinds: ["llm"], name: null });
    key(rows, "sk-tiga", { machineId: null, name: "Kunci ✓" });
    return rows.keys.map((k) => `/api/keys/${k.id}`);
  };
  add("dashboard/keys/read", (rows) => [get("/api/keys"), ...someKeys(rows).map((p) => get(p)), get(`/api/keys/${UNKNOWN}`)]);
  add("dashboard/keys/create", () => [
    ...[{ name: "Baru" }, { name: "  Kunci ✓ 😀 " }, { name: "Baru", isActive: false, allowedKinds: ["llm"], key: "sk-pilihan", id: "x" }, {}, { name: "" }, { name: null }, { name: 0 }, { name: false }, { nama: "x" }].map((b) => post("/api/keys", b)),
    ...[{ name: 5 }, { name: true }, { name: {} }, { name: ["a"] }].map((b) => node(post("/api/keys", b))), ...broken("POST", "/api/keys"), get("/api/keys"),
  ]);
  add("dashboard/keys/change", (rows) => {
    const [a, b, c] = someKeys(rows);
    const changes = [{}, { isActive: false }, { isActive: true }, { isActive: 0 }, { isActive: "x" }, { isActive: null }, { name: " Nama baru " }, { name: "" }, { name: "   " }, { name: 5 }, { name: null }, { allowedProviders: ["a", 5] }, { allowedProviders: null }, { allowedProviders: "x" }, { allowedCombos: [] }, { allowedCombos: {} }, { allowedKinds: ["llm", "tts"], allowedProviders: [] }, { allowedKinds: 0 }, { key: "sk-lain", machineId: "x", id: "y", createdAt: "z", lain: 1 }];
    return [...changes.flatMap((x) => [put(a, x), put(b, x)]), put(c, { isActive: false, name: "Tiga", allowedProviders: ["x"], allowedCombos: ["y"], allowedKinds: ["z"] }), put(`/api/keys/${UNKNOWN}`, { name: "x" }), ...broken("PUT", a), get("/api/keys")];
  });
  add("dashboard/keys/delete", (rows) => { const [a, b] = someKeys(rows); return [remove(a), remove(a), get(a), put(a, { name: "x" }), remove(b), remove(`/api/keys/${UNKNOWN}`), get("/api/keys")]; });
  // A key that was made here has to open the door.
  add("dashboard/keys/use", (rows) => {
    const { prefix } = compatible(rows, "chat", ["ok"]);
    key(rows, "sk-lama");
    const chat = (k) => ({ ...post("/v1/chat/completions", { model: `${prefix}/m-1`, messages: [{ role: "user", content: "Halo" }] }, { authorization: `Bearer ${k}` }) });
    return { settings: { requireApiKey: true }, steps: [chat("sk-lama"), put(`/api/keys/${rows.keys[0].id}`, { isActive: false }), chat("sk-lama"), put(`/api/keys/${rows.keys[0].id}`, { isActive: true, allowedProviders: ["openai"] }), chat("sk-lama"), put(`/api/keys/${rows.keys[0].id}`, { allowedProviders: null }), chat("sk-lama"), remove(`/api/keys/${rows.keys[0].id}`), chat("sk-lama")].map((s) => (s.path.startsWith("/v1") ? { ...s, node: undefined } : s)) };
  });

  // ── combos and models ─────────────────────────────────────────────────────

  add("dashboard/combos", (rows) => {
    combo(rows, "satu", ["openai/gpt-5", { model: "x", weight: 2 }], { context_length: 1234 }); combo(rows, "dua", [], { kind: "webSearch" });
    return [get("/api/combos"), ...rows.combos.map((c) => get(`/api/combos/${c.id}`)), get(`/api/combos/${UNKNOWN}`), get("/api/combos/satu"),
      node(post("/api/combos", { name: "tiga", models: ["a/b"] })), node(put(`/api/combos/${rows.combos[0].id}`, { name: "empat" })), get("/api/combos"), node(remove(`/api/combos/${rows.combos[1].id}`)), get("/api/combos")];
  });
  add("dashboard/models/aliases", (rows) => {
    rows.kv.push(["modelAliases", "cepat", "deepseek/deepseek-chat"], ["modelAliases", "7", "openai/gpt-5"], ["modelAliases", "aneh", { a: 1 }]);
    const at = "/api/models/alias";
    return [
      get(at), ...[{ model: "a/b", alias: "baru" }, { model: "c/d", alias: "cepat" }, { model: { a: 1, 2: 3 }, alias: "objek" }, { model: ["x"], alias: "daftar" }, { model: 5, alias: "angka" }, { model: "x", alias: " spasi ✓ " }, { model: "x", alias: "12" }, {}, { model: "a" }, { alias: "a" }, { model: "", alias: "a" }, { model: "a", alias: 0 }, { model: null, alias: null }].map((b) => put(at, b)),
      ...[{ model: "a", alias: 5 }, { model: "a", alias: {} }, { model: "a", alias: "constructor" }, { model: "a", alias: "toString" }].map((b) => node(put(at, b))), ...broken("PUT", at),
      get(at), remove(`${at}?alias=cepat`), remove(`${at}?alias=tak-ada`), remove(at), remove(`${at}?alias=`), remove(`${at}?alias=%20spasi%20%E2%9C%93%20`), remove(`${at}?alias=12&alias=7`), remove(`${at}?alias=a+b`), get(at),
    ];
  });
  add("dashboard/models/rename", (rows) => {
    rows.kv.push(["modelAliases", "openai/gpt-5", "cepat"], ["modelAliases", "x", "y"]);
    const at = "/api/models";
    return [
      ...[{ model: "openai/gpt-5", alias: "cepat" }, { model: "lain/m", alias: "cepat" }, { model: "deepseek/deepseek-chat", alias: "ds-cepat" }, { model: "a", alias: "" }, {}, { model: "", alias: "x" }].map((b) => put(at, b)),
      ...[{ model: 5, alias: "x" }, { model: "a", alias: 5 }, { model: "a", alias: ["x"] }, { model: "constructor", alias: "x" }].map((b) => node(put(at, b))), ...broken("PUT", at), get("/api/models/alias"),
    ];
  });
  add("dashboard/models/custom", (rows) => {
    rows.kv.push(["customModels", "ds|lama|llm", { providerAlias: "ds", id: "lama", type: "llm", name: "Lama" }]);
    const at = "/api/models/custom";
    const one = { providerAlias: "ds", id: "baru" };
    return [
      get(at), ...[one, one, { ...one, name: "Nama", caps: { vision: true, reasoning: false, search: true } }, { ...one, type: "tts" }, { ...one, id: "a/b:c", type: "stt", transport: " gemini-live " }, { ...one, id: "d", type: "stt", transport: "lain" }, { ...one, id: "e", type: "llm", transport: "gemini-live" }, { ...one, id: "f", caps: { vision: "ya" } }, { ...one, id: "g", caps: ["x"] }, { ...one, id: "h", caps: "x", name: "" }, { ...one, id: "i", type: "", name: null }, { ...one, id: "j", type: null }, {}, { id: "x" }, { providerAlias: "x" }, { providerAlias: "", id: "x" }, { ...one, id: "lama", name: "Ganti" }].map((b) => post(at, b)),
      ...[{ ...one, id: 5 }, { ...one, providerAlias: ["x"] }, { ...one, id: "k", type: 5 }, { ...one, id: "l", name: 5 }].map((b) => node(post(at, b))),
      ...[[], [one, { providerAlias: "ds", id: "m1", name: "M1" }, { providerAlias: "ds", id: "m1" }, { providerAlias: "ds", id: "m2", type: "image", caps: { vision: true } }, {}, { id: "x" }, { providerAlias: "x", id: "" }]].map((list) => post(at, { models: list })),
      ...[[null], [5], ["x"], [one, { providerAlias: "ds", id: 7 }]].map((list) => node(post(at, { models: list }))), post(at, { models: "x", ...one }), ...broken("POST", at), get(at),
      remove(`${at}?providerAlias=ds&id=baru`), remove(`${at}?providerAlias=ds&id=baru&type=tts`), remove(`${at}?providerAlias=ds&id=a%2Fb%3Ac&type=stt`), remove(`${at}?providerAlias=ds&id=tak-ada`), remove(`${at}?providerAlias=ds`), remove(`${at}?id=x`), remove(at), get(at),
    ];
  });
  add("dashboard/models/off", (rows) => {
    rows.kv.push(["disabledModels", "ds", ["deepseek-chat"]], ["disabledModels", "openai", []]);
    const at = "/api/models/disabled";
    return [
      get(at), get(`${at}?providerAlias=ds`), get(`${at}?providerAlias=tak-ada`), get(`${at}?providerAlias=`), node(get(`${at}?providerAlias=constructor`)),
      ...[{ providerAlias: "ds", ids: ["a", "b", "a", "deepseek-chat"] }, { providerAlias: "baru", ids: ["x"] }, { providerAlias: "kosong", ids: [] }, {}, { providerAlias: "x" }, { ids: ["a"] }, { providerAlias: "x", ids: "a" }, { providerAlias: "", ids: ["a"] }].map((b) => post(at, b)),
      ...[{ providerAlias: 5, ids: ["a"] }, { providerAlias: "x", ids: [5, null] }, { providerAlias: "toString", ids: ["a"] }].map((b) => node(post(at, b))), ...broken("POST", at), get(at),
      remove(`${at}?providerAlias=ds&id=a`), remove(`${at}?providerAlias=ds&id=tak-ada`), remove(`${at}?providerAlias=baru&id=x`), remove(`${at}?providerAlias=ds&id=`), remove(`${at}?providerAlias=tak-ada&id=x`), remove(`${at}?providerAlias=tak-ada`), remove(at), get(at),
    ];
  });
  add("dashboard/models/list", (rows) => {
    const [alias, list] = Object.entries(models).find(([, l]) => l.length > 3);
    rows.kv.push(["disabledModels", "ds", ["deepseek-chat"]], ["disabledModels", alias, [list[0].id]], ["modelAliases", `${alias}/${list[1].id}`, "sebutan"], ["modelAliases", "deepseek/deepseek-reasoner", "lain"]);
    return [get("/api/models"), get("/api/models?x=1")];
  });
  add("dashboard/models/resting", (rows) => {
    const rest = { testStatus: "unavailable", lastError: "Terlalu cepat", lastErrorAt: later(-9), backoffLevel: 3, errorCode: 429 };
    builtin(rows, "deepseek", ["ok"], { "modelLock_m-1": later(90), "modelLock_m-2": later(-5), ...rest });
    builtin(rows, "deepseek", ["ok"], { "modelLock_m-1": later(60), "modelLock_m/3:x": later(50), name: "", email: "saya@contoh.id" });
    builtin(rows, "openai", ["ok"], { ...rest, isActive: 0 });
    builtin(rows, "openai", ["ok"], { "modelLock___all": later(70), modelLock_: later(70), "modelLock_rusak": "bukan tanggal", "modelLock_kosong": null, "modelLock_angka": 99999999999999, name: null, lastError: "" });
    builtin(rows, "gemini", ["ok"]);
    const at = "/api/models/availability";
    const clear = (provider, model) => post(at, { action: "clearCooldown", provider, model });
    return [
      get(at), clear("deepseek", "m-1"), clear("deepseek", "tak-ada"), clear("tak-ada", "m-1"), clear("openai", "__all"), clear("deepseek", "m/3:x"), get(at),
      ...[{}, { action: "lain", provider: "deepseek", model: "m-1" }, { action: "clearCooldown", provider: "deepseek" }, { action: "clearCooldown", model: "x", provider: "" }].map((b) => post(at, b)), ...[[5, "m"], ["deepseek", 5]].map(([p, m]) => node(clear(p, m))), ...broken("POST", at),
    ];
  });

  // ── what was used ─────────────────────────────────────────────────────────

  const HOUR = 3600;
  const used = (hours, more = {}) => ({ timestamp: { $since: -hours * HOUR }, provider: "deepseek", model: "deepseek-chat", connectionId: null, apiKey: null, endpoint: "/v1/chat/completions", promptTokens: 100, completionTokens: 20, cost: 0.0125, status: "ok", tokens: { prompt_tokens: 100, completion_tokens: 20 }, ...more });
  const day = (ago, data) => ({ ago, data });
  function history(rows) {
    builtin(rows, "deepseek", ["ok"], { name: "Akun saya" }); builtin(rows, "openai", ["ok"], { name: "", email: "saya@contoh.id" });
    const [a, b] = rows.connections.map((c) => c.id);
    const { id } = compatible(rows, "chat", ["ok"]);
    rows.usage.push(
      used(1.5, { connectionId: a, apiKey: "sk-0123456789abcdef-abc123-01234567" }), used(1.4, { connectionId: b, provider: "openai", model: "gpt-5", apiKey: "sk-pendek", cost: 0.1 }), used(1.3, { cost: 0.2, status: "error" }),
      used(5.5, { provider: id, model: "a/b", connectionId: UNKNOWN, tokens: null }), used(23.5, { promptTokens: null, completionTokens: null, tokens: { prompt_tokens: 7, completion_tokens: 3 }, cost: null, status: null }), used(24.5, { model: null, provider: null, endpoint: null }),
      used(30, { apiKey: "", tokens: "rusak" }), used(24 * 6, { cost: 1e-7 }), used(24 * 40, { promptTokens: 1234567, completionTokens: 7654321, cost: 12.345678901 }), used(-0.5, { status: "nanti" }),
    );
    rows.days.push(day(0, { requests: 3, promptTokens: 10, completionTokens: 5, cost: 0.30000000000000004 }), day(1, { requests: 1 }), day(6, { requests: 2, promptTokens: 7 }), day(7, { requests: 9, cost: 1 }), day(29, { requests: 4 }), day(59, { requests: 5 }), day(60, { requests: 6 }), day(80, {}));
    return [a, b, id];
  }
  add("dashboard/usage/chart", (rows) => { history(rows); return [...["", "?period=7d", "?period=30d", "?period=60d", "?period=all", "?period=today", "?period=24h", "?period=", "?period=x", "?period=7D", "?period=7d&period=x"].map((q) => get(`/api/usage/chart${q}`))]; });
  add("dashboard/usage/chart-empty", () => ["7d", "all", "today", "24h"].map((p) => get(`/api/usage/chart?period=${p}`)));
  add("dashboard/usage/history", (rows) => {
    const [, , id] = history(rows);
    const at = "/api/usage/history";
    const time = (hours) => ({ $since: -hours * HOUR });
    return [
      ...["", "?provider=deepseek", "?provider=tak-ada", `?provider=${id}`, "?model=gpt-5", "?provider=deepseek&model=deepseek-chat", "?provider=&model=", "?startDate=2020-01-01", "?endDate=2020-01-01", "?startDate=2020-01-01T07:00&endDate=2099-12-31T23:59:59%2B07:00"].map((q) => get(`${at}${q}`)), ...["2020", "Jan%201%202020"].map((q) => node(get(`${at}?startDate=${q}`))),
      { ...get(at), query: { startDate: time(25) } }, { ...get(at), query: { endDate: time(25), provider: "deepseek" } }, node(get(`${at}?startDate=bukan-tanggal`)),
      get("/api/usage/logs"), get("/api/usage/request-logs"),
    ];
  });
  add("dashboard/usage/many", (rows) => { for (let i = 0; i < 230; i++) rows.usage.push(used(200 - i / 2, { promptTokens: i })); return [get("/api/usage/logs"), get("/api/usage/history")]; });
  add("dashboard/usage/details", (rows) => {
    const { id } = compatible(rows, "chat", ["ok"]);
    const at = "/api/usage/request-details";
    const detail = (n, more = {}) => ({ id: `rinci-${n}`, timestamp: { $since: -n * HOUR }, provider: "deepseek", model: "deepseek-chat", connectionId: "c-1", status: "success", request: { messages: [] }, providerRequest: null, providerResponse: "x", response: { a: 1 }, latency: { ttft: 1, total: 2 }, ...more });
    const all = [detail(1), detail(2, { provider: id, status: "error" }), detail(3, { provider: "openai", model: "gpt-5", response: undefined }), detail(4, { provider: "claude", request: undefined }), detail(5, { provider: "tak-dikenal" }), detail(6, { provider: "gemini", connectionId: "c-2" }), detail(7, { provider: null }), detail(8, { provider: "cc" }), detail(9, { provider: "" })];
    rows.details.push(...all, { ...detail(10), text: "{rusak" });
    const time = (hours) => ({ $since: -hours * HOUR });
    return [
      get("/api/usage/providers"),
      ...["", "?page=1", "?page=2", "?pageSize=3", "?pageSize=3&page=2", "?pageSize=3&page=9", "?page=0", "?page=-1", "?page=x", "?page=1.9", "?page=%202x", "?pageSize=0", "?pageSize=101", "?pageSize=100", "?pageSize=x", "?page=0&pageSize=0", "?provider=deepseek", `?provider=${id}`, "?model=gpt-5", "?status=error", "?connectionId=c-2", "?provider=deepseek&status=success&pageSize=1", "?startDate=2020-01-01&endDate=x", "?endDate=2020-01-01", "?startDate=x"].map((q) => get(`${at}${q}`)),
      { ...get(at), query: { startDate: time(4.5) } }, { ...get(at), query: { endDate: time(4.5) } }, node(get(`${at}?page=9999999999`)),
      ...[1, 2, 10, 99].map((n) => get(`${at}/rinci-${n}`)), node(get(`${at}/a/b`)),
    ];
  });
  add("dashboard/usage/details-odd", (rows) => {
    rows.details.push(...["null", "[1]", "5", "{}"].map((text, i) => ({ id: `aneh-${i}`, timestamp: { $since: -i }, provider: "x", model: "x", connectionId: null, status: null, text })));
    return [...rows.details.map((d) => get(`/api/usage/request-details/${d.id}`)), node(get("/api/usage/request-details")), get("/api/usage/request-details?page=2&pageSize=3")];
  });

  // ── prices ────────────────────────────────────────────────────────────────

  add("dashboard/pricing/read", (rows) => { rows.kv.push(["pricing", "gh", { "gpt-5": { input: 9 }, baru: { input: 1, output: 2 } }], ["pricing", "tak-ada", { m: { input: 1 }, 7: { input: 2 } }], ["pricing", "kosong", {}]); return [patch("/api/pricing", {}), get("/api/pricing")]; });
  add("dashboard/pricing/change", () => {
    const at = "/api/pricing";
    const some = { ds: { "deepseek-chat": { input: 1.5, output: 2, cached: 0, reasoning: 0.1, cache_creation: 3 } } };
    return [
      patch(at, some), patch(at, { ds: { lain: { input: 1 } }, baru: { "a/b": { output: 1e-7 } } }), patch(at, { ds: { "deepseek-chat": { input: 2 } } }), patch(at, { ds: {} }), patch(at, { ds: { kosong: {} } }), get(at),
      ...[{ ds: null }, { ds: 5 }, { ds: "x" }, { ds: { m: null } }, { ds: { m: 1 } }, { ds: { m: { masuk: 1 } } }, { ds: { m: { input: -1 } } }, { ds: { m: { input: "1" } } }, { ds: { m: { input: null } } }, { a: { m: { input: 1 } }, ds: { m: { input: -1 } } }].map((b) => patch(at, b)),
      ...[{ ds: [] }, { ds: [{ input: 1 }] }, { ds: { m: [] } }, { constructor: { m: { input: 1 } } }, { ds: { toString: { input: 1 } } }].map((b) => node(patch(at, b))), node(remove(`${at}?provider=constructor`)), ...broken("PATCH", at),
      remove(`${at}?provider=ds&model=lain`), remove(`${at}?provider=ds&model=tak-ada`), remove(`${at}?model=x`), remove(`${at}?provider=baru`), patch(at, some), remove(`${at}?provider=ds`), remove(`${at}?provider=ds&model=x`), patch(at, some), remove(at), get(at),
    ];
  });

  // ── proxies ───────────────────────────────────────────────────────────────

  const pool = (rows, more = {}) => { const { isActive = 1, testStatus = "unknown", updatedAt, ...data } = more; const n = rows.pools.length + 1; const id = `00000000-0000-4000-8000-0000000000a${n}`; rows.pools.push({ id, isActive, testStatus, updatedAt, data: { name: `Proksi ${n}`, proxyUrl: `http://p${n}.example:8080`, noProxy: "", type: "http", strictProxy: false, lastTestedAt: null, lastError: null, ...data } }); return id; };
  const somePools = (rows) => {
    const ids = [pool(rows, { testStatus: "active" }), pool(rows, { isActive: 0, updatedAt: "2026-02-01T00:00:00.000Z", type: "vercel" }), pool(rows, { updatedAt: "2026-01-15T00:00:00.000Z", strictProxy: true, noProxy: "localhost" })];
    builtin(rows, "deepseek", ["ok"], { providerSpecificData: { proxyPoolId: ids[0] } }); builtin(rows, "openai", ["ok"], { providerSpecificData: { proxyPoolId: ids[0], proxyPoolIds: [ids[0], ids[2], ids[2], UNKNOWN] } }); builtin(rows, "gemini", ["ok"], { providerSpecificData: { proxyPoolIds: "bukan daftar" } });
    return ids;
  };
  add("dashboard/proxies/read", (rows) => { const ids = somePools(rows); const at = "/api/proxy-pools"; return [...["", "?isActive=true", "?isActive=false", "?isActive=x", "?includeUsage=true", "?includeUsage=1", "?isActive=true&includeUsage=true"].map((q) => get(`${at}${q}`)), ...ids.map((id) => get(`${at}/${id}`)), get(`${at}/${UNKNOWN}`), node(get(`${at}/fitness`))]; });
  const PROXIES = [{ name: " Baru ", proxyUrl: " http://u:p@h:1 " }, { name: "Baru", proxyUrl: "socks5://h:1", noProxy: " a,b ", isActive: false, strictProxy: true, type: "cloudflare" }, { name: "x", proxyUrl: "y", isActive: "ya", strictProxy: "ya", type: "lain", noProxy: 5, id: "pilihan", testStatus: "active", lastError: "x" }, { name: "x", proxyUrl: "y", isActive: null, type: null, noProxy: null }, {}, { name: "x" }, { proxyUrl: "y" }, { name: " ", proxyUrl: "y" }, { name: 5, proxyUrl: "y" }, { name: "x", proxyUrl: 5 }];
  add("dashboard/proxies/create", () => [...PROXIES.map((b) => post("/api/proxy-pools", b)), ...broken("POST", "/api/proxy-pools")]);
  add("dashboard/proxies/change", (rows) => { const ids = somePools(rows); const at = `/api/proxy-pools/${ids[1]}`; return [...PROXIES.map((b) => put(at, b)), put(at, { testStatus: "active", lain: 1 }), put(`/api/proxy-pools/${UNKNOWN}`, { name: "x" }), ...broken("PUT", at), get(at)]; });
  add("dashboard/proxies/delete", (rows) => { const ids = somePools(rows); const at = "/api/proxy-pools"; return [...ids.map((id) => remove(`${at}/${id}`)), remove(`${at}/${ids[1]}`), remove(`${at}/${UNKNOWN}`)]; });

  // ── the user's own servers ────────────────────────────────────────────────

  const NODES = "/api/provider-nodes";
  const server = (more = {}) => ({ name: " Server ", prefix: " sv ", apiType: "chat", baseUrl: " http://s.example/v1/ ", ...more });
  add("dashboard/servers/create", () => [
    ...[server(), server({ apiType: "responses", baseUrl: undefined }), server({ baseUrl: "" }), server({ baseUrl: null, type: "" }), server({ baseUrl: "   " }), server({ type: "openai-compatible", baseUrl: "http://s/v1/messages" }),
      server({ apiType: undefined }), server({ apiType: "lain" }), server({ apiType: ["chat"] }), server({ name: "" }), server({ name: " " }), server({ name: undefined }), server({ prefix: "" }), server({ prefix: null }), server({ type: "lain" }), server({ type: 5 }), {}].map((b) => post(NODES, b)),
    ...["custom-embedding", "anthropic-compatible"].flatMap((type) => [undefined, "http://s.example", " http://s.example/ ", "http://s.example/v1", "http://s.example/v1/", "http://s.example/v1//", "http://s.example/v1/messages", "http://s.example/v1/messages/", "http://s.example/embeddings", "http://s.example/v1/embeddings/"].map((baseUrl) => post(NODES, server({ type, baseUrl })))),
    ...[server({ name: 5 }), server({ prefix: ["x"] }), server({ baseUrl: 5 }), server({ type: "anthropic-compatible", baseUrl: {} })].map((b) => node(post(NODES, b))), ...broken("POST", NODES),
  ]);
  for (const kind of ["chat", "claude", "embedding"]) {
    add(`dashboard/servers/change/${kind}`, (rows) => {
      const { id } = compatible(rows, kind === "embedding" ? "chat" : kind, ["ok", ["ok", { providerSpecificData: { enabledModels: ["m-1"], prefix: "lama", apiType: "lama" } }]]);
      if (kind === "embedding") Object.assign(rows.nodes[0], { type: "custom-embedding", data: { prefix: "p", baseUrl: "http://lama" } });
      const at = `${NODES}/${id}`;
      return [
        get(NODES), ...[server(), server({ apiType: "responses", baseUrl: "http://s.example/v1/messages/" }), server({ baseUrl: "http://s.example/embeddings/" }), server({ baseUrl: "http://s.example", name: "Lain ✓", type: "lain", id: "x" }), server({ apiType: "lain" }), server({ apiType: undefined }), server({ baseUrl: "" }), server({ baseUrl: undefined }), server({ name: "" }), server({ prefix: " " }), {}].map((b) => put(at, b)),
        ...[server({ name: 5 }), server({ prefix: {} }), server({ baseUrl: 5 })].map((b) => node(put(at, b))), ...broken("PUT", at), put(`${NODES}/${UNKNOWN}`, server()), get(NODES), get("/api/providers"),
      ];
    });
  }
  add("dashboard/servers/delete", (rows) => {
    const [a, b] = [compatible(rows, "chat", ["ok", "ok"]), compatible(rows, "claude", ["ok"])];
    rows.kv.push(["customModels", `${a.id}|x|llm`, { providerAlias: a.id, id: "x", type: "llm", name: "x" }], ["customModels", "ds|x|llm", { providerAlias: "ds", id: "x", type: "llm", name: "x" }], ["disabledModels", a.id, ["x"]], ["disabledModels", "ds", ["x"]]);
    return [remove(`${NODES}/${a.id}`), remove(`${NODES}/${a.id}`), remove(`${NODES}/${UNKNOWN}`), get(NODES), get("/api/providers"), remove(`${NODES}/${b.id}`), get(NODES)];
  });

  // ── accounts ──────────────────────────────────────────────────────────────

  const AT = "/api/providers";
  const AWS = { region: "us-east-1", accessKeyId: "AKIA", sessionToken: "rahasia", profile: "p" };
  const token = (claims) => `${b64({ alg: "none" })}.${b64(claims)}.x`;
  function some(rows) {
    builtin(rows, "deepseek", ["ok", "ok", "ok"]);
    builtin(rows, "claude", ["ok"], { authType: "oauth", apiKey: undefined, accessToken: "rahasia-a", refreshToken: "rahasia-b", idToken: "rahasia-c", expiresAt: later(9000), email: "saya@contoh.id", name: null, scope: "x" });
    builtin(rows, "bedrock", ["ok"], { providerSpecificData: AWS });
    builtin(rows, "azure", ["ok"], { isActive: 0, providerSpecificData: { sessionToken: "tampil" }, "modelLock_m-1": later(90), testStatus: "unavailable", lastError: "x", lastErrorAt: later(-9), backoffLevel: 2 });
    builtin(rows, "tak-dikenal", ["ok"], { name: "" });
    const [a, b, c] = [compatible(rows, "chat", [["ok", { name: "" }], "ok"]), compatible(rows, "claude", [["ok", { name: null }]]), compatible(rows, "responses", [["ok", { name: "", providerSpecificData: { nodeName: "Dari akun" } }], ["ok", { name: "", providerSpecificData: { nodeName: "" } }]])];
    rows.nodes.find((n) => n.id === c.id).name = "";
    return { ids: rows.connections.map((x) => x.id), a, b, c };
  }
  add("dashboard/accounts/read", (rows) => { const { ids } = some(rows); return [get(AT), ...ids.map((id) => get(`${AT}/${id}`)), get(`${AT}/${UNKNOWN}`), node(get(`${AT}/kilo`))]; });
  add("dashboard/accounts/none", () => [get(AT), get(`${AT}/client`)]);

  const fresh = (provider, more = {}) => ({ provider, apiKey: "sk-baru", name: "Baru", ...more });
  // Every provider, by each of its names.
  for (let part = 0; part < 4; part++) {
    add(`dashboard/accounts/names/${part}`, () => REGISTRY.filter((_, i) => i % 4 === part).flatMap((e) => [post(AT, fresh(e.id, { name: undefined })), post(AT, fresh(` ${e.display?.name ?? e.id} `)), post(AT, fresh(`${e.id.toUpperCase().replaceAll("-", " ")}!`, { apiKey: "" }))]).concat(get(AT)));
  }
  add("dashboard/accounts/create", (rows) => {
    const { a, b } = some(rows);
    const proxy = pool(rows);
    rows.nodes.push({ id: "custom-embedding-x", type: "custom-embedding", name: "Emb", data: { prefix: "em", baseUrl: "http://e/v1", apiType: "tak dipakai" } });
    const bodies = [
      fresh("deepseek"), fresh("deepseek"), fresh("deepseek", { name: "akun-lain", priority: 1 }), fresh("deepseek", { name: "ketiga", priority: 99, globalPriority: 5, defaultModel: "deepseek-chat", testStatus: "active", isActive: false, email: "x@y.z" }), fresh("openai", { priority: 0, globalPriority: 0, defaultModel: "", testStatus: "" }), fresh("openai", { priority: null, name: "p" }),
      fresh("openai", { name: "", displayName: "Tampil" }), fresh("openai", { name: "", displayName: "" }), fresh("openai", { name: "kosong", apiKey: "" }), fresh("openai", { name: "tanpa", apiKey: undefined }), fresh("openai", { name: "angka", apiKey: 5 }),
      fresh("tak-ada"), fresh(""), fresh(undefined), fresh(null), fresh("codex"), fresh("claude"), fresh("glm"), fresh("grok-web"), fresh("grok-web", { apiKey: "" }), fresh("gemini-cli"),
      fresh("ollama-local", { apiKey: "", baseUrl: " http://o:1 " }), fresh("ollama-local", { name: "b", apiKey: "", baseURL: "http://o:2" }), fresh("ollama-local", { name: "c", apiKey: "", ollamaHostUrl: "http://o:3", providerSpecificData: { baseUrl: "", x: 1 } }), fresh("ollama-local", { name: "d", apiKey: "", providerSpecificData: { baseUrl: " http://o:4 " }, baseUrl: "http://o:5" }), fresh("ollama-local", { name: "e", apiKey: "" }),
      fresh("bedrock", { providerSpecificData: AWS, apiKey: "" }), fresh("bedrock", { name: "b", providerSpecificData: { region: "x" }, apiKey: "" }), fresh("bedrock", { name: "c", providerSpecificData: { ...AWS, profile: "" }, apiKey: undefined }), fresh("openai", { name: "profil", providerSpecificData: { profile: "x" }, apiKey: "" }),
      fresh(a.id), fresh(a.id, { name: "", providerSpecificData: { prefix: "x", enabledModels: ["m"] } }), fresh(b.id, { providerSpecificData: { apiType: "tetap" } }), fresh("custom-embedding-x", { providerSpecificData: { apiType: "tetap" } }), fresh("openai-compatible-chat-tak-ada"), fresh("anthropic-compatible-tak-ada"), fresh("custom-embedding-tak-ada"), fresh("custom-embedding-x", { apiKey: "" }),
      fresh("openai", { name: "x1", providerSpecificData: null }), fresh("openai", { name: "x2", providerSpecificData: {} }), fresh("openai", { name: "x3", providerSpecificData: { connectionProxyEnabled: true, a: 1 } }), fresh("openai", { name: "x4", providerSpecificData: 0 }),
      fresh("openai", { name: "p1", connectionProxyEnabled: true }), fresh("openai", { name: "p2", connectionProxyEnabled: true, connectionProxyUrl: " http://p ", connectionNoProxy: " a " }), fresh("openai", { name: "p3", connectionProxyEnabled: "ya", connectionProxyUrl: 5, connectionNoProxy: null }), fresh("tak-ada", { connectionProxyEnabled: true, connectionProxyUrl: " " }),
      fresh("openai", { name: "q1", proxyPoolId: proxy }), fresh("openai", { name: "q2", proxyPoolId: ` ${proxy} ` }), fresh("openai", { name: "q3", proxyPoolId: "__none__" }), fresh("openai", { name: "q4", proxyPoolId: UNKNOWN }), fresh("openai", { name: "q5", proxyPoolId: 5 }), fresh("openai", { name: "q6", proxyPoolId: " " }), fresh("openai", { name: "q7", proxyPoolId: null }), fresh("openai", { name: "q8", proxyPoolId: [proxy] }), fresh("tak-ada", { proxyPoolId: UNKNOWN }),
    ];
    const odd = [fresh(5), fresh("constructor"), fresh("openai", { name: 5 }), fresh("openai", { name: "", displayName: {} }), fresh("openai", { name: "y", priority: "2" }), fresh("openai", { name: "y", priority: 1.5 }), fresh("openai", { name: "z", providerSpecificData: "teks" }), fresh("openai", { name: "z", providerSpecificData: ["a"] }), fresh("ollama-local", { name: "z", apiKey: "", baseUrl: 5 })];
    return [...bodies.map((x) => post(AT, x)), get(AT), ...odd.map((x) => node(post(AT, x))), ...broken("POST", AT), get(AT)];
  });
  add("dashboard/accounts/change", (rows) => {
    const { ids } = some(rows);
    const at = (i) => `${AT}/${ids[i]}`;
    const [p, q] = [pool(rows), pool(rows, { isActive: 0 })];
    const changes = [
      {}, { name: "Ganti ✓" }, { name: "" }, { name: null }, { isActive: false }, { isActive: true }, { isActive: 0 }, { isActive: null }, { globalPriority: 3 }, { globalPriority: null }, { defaultModel: "m" }, { apiKey: "sk-ganti" }, { apiKey: "" }, { apiKey: null },
      { testStatus: "unavailable", lastError: "Rusak", lastErrorAt: "2026-01-02T00:00:00.000Z" }, { testStatus: "active" }, { testStatus: "active", lastError: null, lastErrorAt: null }, { lastError: { a: 1 } }, { projectId: "pr", isProjectIdManual: true }, { projectId: null },
      { provider: "x", authType: "oauth", accessToken: "x", email: "x", id: "y" }, { providerSpecificData: { enabledModels: ["a"] } }, { providerSpecificData: { sessionToken: "baru", region: null } }, { providerSpecificData: { sessionToken: "" } }, { providerSpecificData: { sessionToken: null } }, { providerSpecificData: null }, { providerSpecificData: {} }, { providerSpecificData: 0 },
      { connectionProxyEnabled: true }, { connectionProxyEnabled: true, connectionProxyUrl: "http://p" }, { connectionNoProxy: " a " }, { connectionProxyUrl: "http://q" }, { connectionProxyUrl: null },
      { proxyPoolId: p }, { proxyPoolId: "" }, { proxyPoolId: q }, { proxyPoolId: "__none__" }, { proxyPoolId: UNKNOWN }, { proxyPoolId: 5 }, { proxyPoolId: "  " }, { proxyPoolId: null },
      { proxyPoolIds: [p, q, p, ` ${q} `, ""] }, { proxyPoolIds: [p], proxyRotationStrategy: " Round-Robin " }, { proxyPoolIds: [p], proxyRotationStrategy: "lain" }, { proxyPoolIds: [p], proxyRotationStrategy: 5 }, { proxyPoolIds: [UNKNOWN] }, { proxyPoolIds: [5] }, { proxyPoolIds: [null, false] }, { proxyPoolIds: [], proxyRotationStrategy: "random" }, { proxyPoolIds: "x" }, { proxyPoolIds: null, proxyPoolId: p },
    ];
    return [...[1, 3, 4, 5, 7].flatMap((i) => [...changes.map((x) => put(at(i), x)), get(at(i))]), ...[{ name: 5 }, { name: ["x"] }, { priority: "1" }, { priority: 1.5 }, { providerSpecificData: "x" }, { providerSpecificData: [1] }].map((x) => node(put(at(0), x))), ...broken("PUT", at(0)), put(`${AT}/${UNKNOWN}`, { name: "x" }), get(AT)];
  });
  add("dashboard/accounts/order", (rows) => {
    builtin(rows, "deepseek", ["ok", "ok", "ok", "ok"]); builtin(rows, "openai", ["ok", "ok"], { priority: 7 });
    const ids = rows.connections.map((c) => c.id);
    return [...[[3, 1], [0, 2], [1, 0], [2, -4], [0, 99], [1, null], [2, undefined], [4, 1], [5, 1]].map(([i, priority]) => put(`${AT}/${ids[i]}`, { priority })), get(AT), remove(`${AT}/${ids[1]}`), get(AT)];
  });
  add("dashboard/accounts/delete", (rows) => { const { ids } = some(rows); return [remove(`${AT}/${ids[0]}`), remove(`${AT}/${ids[0]}`), remove(`${AT}/${UNKNOWN}`), remove(`${AT}/${ids[8]}`), get(`${AT}/${ids[0]}`), get(AT)]; });
  add("dashboard/accounts/many", (rows) => {
    const { a, b } = some(rows);
    const at = `${AT}/bulk`;
    const items = (...list) => post(at, { items: list });
    return [
      items(fresh("deepseek", { priority: 8 }), fresh("openai", { name: " O ", apiKey: " k ", priority: 3 }), fresh("DeepSeek", { name: "Baru 2", priority: 1.5 }), fresh("openai", { name: "P", priority: "2" })),
      items(fresh("deepseek", { apiKey: "sk-ganti", priority: 9, providerSpecificData: { x: 1 } }), fresh("deepseek", { name: "akun-001" })), items(fresh(a.id, { providerSpecificData: { prefix: "x", y: 1 } }), fresh(b.id), fresh("grok-web"), fresh("grok-web", { name: "psd", priority: 2, providerSpecificData: null })),
      items(fresh("deepseek", { name: "sama" }), fresh("deepseek", { name: "sama " })), items(fresh(a.id), fresh("openai-compatible-chat-tak-ada")), items(fresh("anthropic-compatible-tak-ada")), items(fresh("custom-embedding-tak-ada")),
      ...[fresh("tak-ada"), fresh("codex"), fresh("glm"), fresh(undefined), fresh("openai", { name: "" }), fresh("openai", { name: 5 }), fresh("openai", { apiKey: " " }), fresh("openai", { apiKey: 5 }), {}].map((x) => items(fresh("openai", { name: "ikut" }), x)),
      ...[{}, { items: [] }, { items: null }, { items: "x" }, { items: {} }, { items: Array(501).fill(fresh("openai")) }].map((x) => post(at, x)), items(...Array.from({ length: 500 }, (_, i) => fresh("nvidia", { name: `n-${i}`, priority: 500 - i }))), get(AT),
      ...[[null], ["x"], [fresh(5)], [fresh(a.id, { providerSpecificData: "x" })]].map((list) => node(items(...list))), ...broken("POST", at),
    ];
  });

  // Accounts whose quota can be shown.
  const QUOTA = REGISTRY.filter((e) => e.features?.usage).map((e) => e.id);
  const long = "a".repeat(40);
  add("dashboard/quota/all", (rows) => {
    for (const id of [...QUOTA, "openai", "gemini"]) builtin(rows, id, ["ok"], { priority: 1 });
    for (const id of QUOTA.slice(0, 9)) builtin(rows, id, ["ok"], { authType: "oauth", accessToken: "x", refreshToken: "y", email: "saya@contoh.id", priority: 2, isActive: 0, lastUsedAt: later(-9), consecutiveUseCount: 3, expiresAt: later(99) });
    builtin(rows, "deepseek", ["ok"], { name: long, priority: null }); builtin(rows, "deepseek", ["ok"], { name: "nama yang panjang sekali", priority: 5 }); builtin(rows, "deepseek", ["ok"], { name: `kunci ${long}`, providerSpecificData: { baseUrl: "b", rahasia: "x", proxyPoolId: "p", username: null } });
    const at = `${AT}/client`;
    return ["", "?sort=provider", "?sort=x", "?provider=deepseek", "?provider=openai", "?provider=all&accountStatus=active", "?accountStatus=inactive", "?accountStatus=x", "?page=2&pageSize=5", "?page=99&pageSize=7", "?page=0", "?page=-1&pageSize=0", "?pageSize=9999", "?page=x&pageSize=y", "?page=2.7&pageSize=3.9", "?provider=tak-ada"].map((q) => get(`${at}${q}`));
  });
  const codex = (rows, more) => builtin(rows, "codex", ["ok"], { authType: "oauth", apiKey: undefined, accessToken: "x", ...more });
  add("dashboard/quota/codex-known", (rows) => { codex(rows, { email: "a@b.c", idToken: "x", providerSpecificData: { chatgptAccountId: "acc" } }); codex(rows, { email: null }); codex(rows, { authType: "apikey", idToken: "x" }); return [get(`${AT}/client`)]; });
  // Node reads the address from the login, once.
  add("dashboard/quota/codex-new", (rows) => { codex(rows, { email: null, idToken: token({ email: "dari@token.id", "https://api.openai.com/auth": { chatgpt_account_id: "acc-9", chatgpt_plan_type: "plus" } }) }); return [node(get(`${AT}/client`)), get(`${AT}/client`), get(AT)]; });

  // ── settings ──────────────────────────────────────────────────────────────

  add("dashboard/settings/read", () => ({ settings: { oidcIssuerUrl: "https://id.example", oidcClientId: "c", oidcClientSecret: "rahasia", newPassword: "kata-sandi-yang-panjang", outboundNoProxy: "localhost", providerStrategies: { 7: {}, a: { fallbackStrategy: "x" } } }, steps: [get("/api/settings"), node(patch("/api/settings", { oidcIssuerUrl: "" })), get("/api/settings"), node(patch("/api/settings", { oidcClientId: "" }))] }));
}
