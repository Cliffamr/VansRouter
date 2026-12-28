// Signing in to the dashboard: with the password, and with the account of a
// made-up OpenID service.
import crypto from "node:crypto";
import { session } from "./dashboard.mjs";

const SECRET = "e2e-secret-e2e-secret-e2e-secret";
const b64 = (x) => Buffer.from(typeof x === "string" ? x : JSON.stringify(x)).toString("base64url");

// ── the made-up service ─────────────────────────────────────────────────────

export const SERVICE = "masuk.example";
const make = (type, options) => crypto.generateKeyPairSync(type, options);
const PAIRS = {
  RS256: make("rsa", { modulusLength: 2048 }), other: make("rsa", { modulusLength: 2048 }), ES256: make("ec", { namedCurve: "P-256" }),
  ES384: make("ec", { namedCurve: "P-384" }), EdDSA: make("ed25519"),
};
const jwk = (name, more = {}) => ({ ...PAIRS[name].publicKey.export({ format: "jwk" }), kid: name, ...more });
function signature(alg, text) {
  const { privateKey } = PAIRS[alg.replace(/^[RP]S.*/, "RS256")];
  if (alg === "EdDSA") return crypto.sign(null, Buffer.from(text), privateKey);
  const padding = alg.startsWith("PS") ? { padding: crypto.constants.RSA_PKCS1_PSS_PADDING, saltLength: Number(alg.slice(2)) / 8 } : {};
  return crypto.sign(`sha${alg.slice(2)}`, Buffer.from(text), { key: privateKey, dsaEncoding: "ieee-p1363", ...padding });
}
const NAMES = { sub: "orang-1", email: "budi@surat.example", name: "Budi ✓", preferred_username: "budi" };
/** What the service does otherwise: its description, its keys, the claims, the head of a token, the answer for one. */
const now = () => Math.floor(Date.now() / 1000);
const WAYS = {
  ok: {}, es256: { alg: "ES256" }, es384: { alg: "ES384" }, eddsa: { alg: "EdDSA" }, ps256: { alg: "PS256" }, rs512: { alg: "RS512" }, rs384: { alg: "RS384" }, ps512: { alg: "PS512" },
  noissuer: { about: { issuer: undefined } }, otherissuer: { claims: { iss: "https://lain.example" } }, noiss: { claims: { iss: undefined } }, manyaud: { claims: { aud: ["x", "klien-1"] } },
  otheraud: { claims: { aud: "lain" } }, noaud: { claims: { aud: undefined } }, old: { claims: () => ({ exp: now() - 5 }) }, early: { claims: () => ({ nbf: now() + 600 }) }, textexp: { claims: { exp: "nanti" } }, noexp: { claims: { exp: undefined } }, textiat: { claims: { iat: "x" } },
  onlymail: { claims: { preferred_username: undefined } }, onlyname: { claims: { preferred_username: undefined, email: undefined } }, onlysub: { claims: { preferred_username: "", email: null, name: undefined } }, nobody: { claims: { sub: undefined, preferred_username: undefined, email: undefined, name: undefined } },
  nokid: { head: { kid: undefined } }, nokidmany: { head: { kid: undefined }, keys: [jwk("other"), jwk("RS256")] }, otherkid: { head: { kid: "tak-ada" } }, wrongkey: { keys: [{ ...jwk("other"), kid: "RS256" }] }, encuse: { keys: [jwk("RS256", { use: "enc" })] }, otheralg: { keys: [jwk("RS256", { alg: "RS512" })] },
  signops: { keys: [jwk("RS256", { key_ops: ["sign"] })] }, twice: { keys: [jwk("RS256"), jwk("RS256")] }, nokeys: { keys: [] }, oddkeys: { jwks: { json: { keys: [5] } } }, keysfail: { jwks: { status: 500, json: {} } }, keysmoved: { jwks: { status: 302, json: {}, headers: { location: `https://${SERVICE}/ok/keys` } } }, keystext: { jwks: { json: "<html>" } },
  none: { head: { alg: "none" } }, hmac: { head: { alg: "HS256" } }, nohead: { token: () => "x.y.z" }, shorttoken: { token: () => "abc" }, badsign: { token: (t) => `${t.slice(0, -8)}AAAAAAAA` }, crit: { head: { crit: ["x"], x: 1 } }, listclaims: { token: (t) => t.replace(/\.[^.]+\./, `.${b64("[]")}.`) },
  notoken: { answer: { json: { access_token: "x" } } }, refused: { answer: { status: 400, json: { error: "invalid_grant", error_description: "Kode salah & kedaluwarsa" } } }, refused2: { answer: { status: 401, json: { error: "invalid_client" } } }, silent: { answer: { status: 503, json: "" } }, html: { answer: { json: "<html>" } },
  gone: { gone: true }, about404: { status: 404 }, abouttext: { text: "<html>" }, aboutempty: { text: "" }, noauth: { about: { authorization_endpoint: undefined } }, oddauth: { about: { authorization_endpoint: "masuk" } }, noplace: { about: { token_endpoint: undefined } }, nojwks: { about: { jwks_uri: undefined } },
  query: { about: { authorization_endpoint: `https://${SERVICE}/masuk?hd=a%20b&state=x&state=y&scope=lama#bagian` } },
  accepted: { answer: { json: { ok: true } } }, mismatch: { answer: { status: 400, json: { error: "x", error_description: "The Client secret has a Mismatch" } } }, unauthorized: { answer: { status: 400, json: { error: "UNAUTHORIZED_CLIENT" } } }, badcode: { answer: { status: 400, json: { error: "x", error_description: "Unknown code" } } }, unknown: { answer: { status: 418, json: { error: "teko" } } },
};
export function openid({ method, host, path, raw }) {
  if (host !== SERVICE) return null;
  if (path === "/lambat") return { silent: true };
  if (method === "HEAD") return { status: path.endsWith("/keys") ? 200 : 404, json: "" };
  const [, name, ...rest] = path.split("/");
  const way = WAYS[name] || {};
  const at = `https://${SERVICE}/${name}`;
  const asked = rest.join("/");
  if (asked === ".well-known/openid-configuration") {
    if (way.gone) return { gone: true };
    if (way.text !== undefined) return { status: 200, json: way.text };
    return { status: way.status || 200, json: { issuer: at, authorization_endpoint: `${at}/authorize`, token_endpoint: `${at}/token`, jwks_uri: `${at}/keys`, ...way.about } };
  }
  if (asked === "keys") return { status: 200, json: { keys: way.keys || [jwk("other"), jwk("RS256", { use: "sig" }), jwk("ES256"), jwk("ES384"), jwk("EdDSA")] }, ...way.jwks };
  if (asked !== "token" || method !== "POST") return null;
  if (way.answer) return { status: 200, ...way.answer };
  const form = new URLSearchParams(raw);
  const alg = way.alg || "RS256";
  const claims = { iss: at, aud: form.get("client_id"), iat: now(), exp: now() + 300, nonce: form.get("code").split(".")[1], ...NAMES, ...(typeof way.claims === "function" ? way.claims() : way.claims) };
  const text = `${b64({ alg, kid: alg.replace(/^[RP]S.*/, "RS256"), ...way.head })}.${b64(claims)}`;
  const token = `${text}.${signature(alg, text).toString("base64url")}`;
  return { status: 200, json: { access_token: "x", token_type: "Bearer", id_token: way.token ? way.token(token) : token } };
}

// ── comparing ───────────────────────────────────────────────────────────────

/** A cookie without what is random in it or depends on the clock, both checked. */
export function tidy(cookie, at) {
  const [pair, ...rest] = cookie.split("; ");
  const [name, value] = [pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1)];
  const age = Number(rest.find((x) => x.startsWith("Max-Age="))?.slice(8));
  const parts = rest.map((x) => (x.startsWith("Expires=") && Math.abs(Date.parse(x.slice(8)) - at - age * 1000) < 3000 ? "Expires=<then>" : x));
  const [head, claims, sign] = value.split(".");
  let shown = value;
  if (sign && crypto.createHmac("sha256", SECRET).update(`${head}.${claims}`).digest("base64url") === sign) {
    const c = JSON.parse(Buffer.from(claims, "base64url"));
    shown = `<signed ${Buffer.from(head, "base64url")} ${JSON.stringify({ ...c, iat: Math.abs(c.iat * 1000 - at) < 3000 ? "<now>" : c.iat, exp: `+${c.exp - c.iat}` })}>`;
  } else if (/^[\w-]{22}$|^[\w-]{43}$/.test(value)) shown = `<random ${value.length}>`;
  return [`${name}=${shown}`, ...parts].join("; ");
}
/** An address with the random values that are in the cookies of the same answer. */
export function known(location, cookies = []) {
  let out = location;
  for (const c of cookies) {
    const [, name, value] = /^(oidc_\w+)=([^;]*)/.exec(c) || [];
    if (!value) continue;
    out = out.replace(`=${value}`, `=<${name}>`).replace(`=${crypto.createHash("sha256").update(value).digest("base64url")}`, `=<hash of ${name}>`);
  }
  return out;
}

// ── cases ───────────────────────────────────────────────────────────────────

export function signIn({ add, account, combo, key, get, post, FAR, CLI }) {
  const node = (step) => ({ ...step, node: true });
  const patch = (path, body, headers = {}) => ({ method: "PATCH", path, headers, body });
  const remove = (path, headers = {}) => ({ method: "DELETE", path, headers });
  const enter = (password, headers = {}) => post("/api/auth/login", { password }, headers);
  /** As the browser of this case, with the cookies it was given. */
  const browser = { cookie: "<cookies>" };
  const NEW = "kata-sandi-panjang", NEWER = "kata-sandi-lebih-panjang";
  // Settings from the start, and nothing left of them afterwards.
  const fresh = (name, build) => add(`dashboard/sign-in/${name}`, (rows) => { const c = build(rows); return { fresh: true, ...(Array.isArray(c) ? { steps: c } : c) }; });
  const LOGIN = { requireLogin: true };
  const from = (n, more = {}) => ({ "x-real-ip": `10.7.${n >> 8}.${n & 255}`, ...more });

  fresh("first", () => ({ settings: LOGIN, steps: [get("/api/auth/status"), enter("123456"), get("/api/auth/status", browser), get("/api/keys", browser), get("/api/auth/check", browser), post("/api/auth/logout", undefined, browser), get("/api/auth/status", browser), node(get("/api/keys", browser))] }));
  fresh("open", () => ({ settings: { requireLogin: false }, steps: [get("/api/auth/status"), get("/api/auth/check"), enter("123456"), post("/api/auth/logout", {})] }));
  fresh("far", () => ({
    settings: LOGIN,
    // Whoever still has the usual password has to choose another one first.
    steps: [
      enter("123456", from(1)), node(get("/api/keys", { ...FAR, ...browser })), patch("/api/settings", { requireLogin: false }, { ...FAR, ...browser }), patch("/api/settings", {}, { ...FAR, ...browser }),
      patch("/api/settings", { newPassword: NEW }, { ...FAR, ...browser }), patch("/api/settings", { newPassword: NEW, currentPassword: "salah" }, { ...FAR, ...browser }), patch("/api/settings", { newPassword: NEW, currentPassword: "123456", requireLogin: false }, { ...FAR, ...browser }),
      patch("/api/settings", { newPassword: "pendek", currentPassword: "123456" }, { ...FAR, ...browser }), patch("/api/settings", { newPassword: NEW, currentPassword: "123456", password: "x" }, { ...FAR, ...browser }),
      enter("123456", from(1)), enter(NEW, from(1)), get("/api/settings", { ...FAR, ...browser }), get("/api/auth/status", { ...FAR, ...browser }),
    ],
  }));
  fresh("grant-elsewhere", () => ({ settings: LOGIN, steps: [enter("123456", from(2)), node(post("/api/keys", { name: "x" }, { ...FAR, ...browser })), node(patch("/api/pricing", {}, { ...FAR, ...browser })), node(get("/api/settings", { ...FAR, ...browser }))] }));
  // The same token under the name of a session is worth nothing.
  fresh("grant-as-session", () => {
    const own = { ...FAR, cookie: `auth_token=${session({ authenticated: undefined, scope: "password-change" })}` };
    return { settings: LOGIN, steps: [...["/api/settings", "/api/keys", "/api/settings/database", "/dashboard", "/masuk", "/", "/api/auth/status", "/api/auth/check", "/api/headroom/proxy/health", "/api/shutdown"].map((p) => get(p, own)), post("/api/keys", { name: "x" }, own), post("/api/auth/oidc/test", {}, own), patch("/api/settings", { newPassword: NEW, currentPassword: "123456" }, own)] };
  });
  fresh("change", () => ({
    settings: LOGIN,
    steps: [
      enter("123456"), ...["", null, 0, false].map((newPassword) => patch("/api/settings", { newPassword }, browser)), ...["pendek", "123456", "change-me-in-production", "            x", 5, ["a"], {}, "a".repeat(11)].map((newPassword) => patch("/api/settings", { newPassword }, browser)),
      patch("/api/settings", { newPassword: NEW, currentPassword: "salah" }, browser), patch("/api/settings", { newPassword: NEW, currentPassword: "123456", comboStrategy: "round-robin" }, browser),
      patch("/api/settings", { newPassword: NEWER }, browser), patch("/api/settings", { newPassword: NEWER, currentPassword: "" }, browser), patch("/api/settings", { newPassword: NEWER, currentPassword: "123456" }, browser), node(patch("/api/settings", { newPassword: NEWER, currentPassword: 5 }, browser)),
      patch("/api/settings", { newPassword: NEWER, currentPassword: NEW }, browser), enter(NEW), enter(NEWER), get("/api/settings", browser),
    ],
  }));
  // Behind the 72nd byte nothing counts.
  fresh("long", () => ({ settings: LOGIN, steps: [enter("123456"), patch("/api/settings", { newPassword: "é".repeat(40) }, browser), enter("é".repeat(36)), enter("é".repeat(36) + "lain"), enter("é".repeat(35)), patch("/api/settings", { newPassword: "😀 sandi \u0000 ganjil", currentPassword: "é".repeat(41) }, browser), enter("😀 sandi \u0000 ganjil"), enter("😀 sandi ")] }));
  fresh("locked", () => ({
    settings: LOGIN,
    steps: [...Array.from({ length: 6 }, () => enter("salah", from(3))), enter("123456", from(3)), enter("salah", from(4)), enter("123456", from(4)), enter("salah", from(4)), enter("salah", { "x-forwarded-for": "10.7.0.5, 10.7.0.3" }), enter("salah", { "x-real-ip": "10.7.0.6", "x-forwarded-for": "10.7.0.3" })],
  }));
  fresh("words", () => ({
    settings: LOGIN,
    steps: [
      ...["", "{", "[]", "null", "5", "\"teks\"", "{\"password\":\"123456\"} x", "\ufeff{\"password\":\"123456\"}"].map((raw, i) => ({ method: "POST", path: "/api/auth/login", headers: from(20 + i), raw })), ...[5, null, true, ["123456"], {}, " 123456", "123456 "].map((p, i) => enter(p, from(30 + i))),
      post("/api/auth/login", {}, from(40)), { ...enter("123456", from(41)), chunked: true }, enter("123456", from(42, { "x-forwarded-proto": "https" })), enter("123456", from(43, { "x-forwarded-proto": "http" })), enter("123456", { origin: "https://situs.example" }),
      ...["/api/auth/login/", "/api/auth", "/api/auth/lain"].map((p) => node(post(p, { password: "x" }))), node(get("/api/auth/login")), node({ method: "OPTIONS", path: "/api/auth/login" }), node(get("/api/auth/logout")),
    ],
  }));
  fresh("words-stored", () => ({ settings: LOGIN, steps: [post("/api/auth/reset-password", { newPassword: NEW }, { "x-9r-cli-token": CLI }), ...[5, true, null, {}, ["a"], ""].map((p, i) => enter(p, from(50 + i))), post("/api/auth/login", {}, from(57)), post("/api/auth/login", [], from(58)), enter(NEW, from(59))] }));
  fresh("reset", () => ({
    settings: LOGIN,
    steps: [
      node(post("/api/auth/reset-password", { newPassword: NEW })), node(post("/api/auth/reset-password", { newPassword: NEW }, { "x-9r-cli-token": "salah" })), enter("123456"), node(post("/api/auth/reset-password", { newPassword: NEW }, { ...FAR, ...browser })),
      ...["", "{", "[]", "null", "5"].map((raw) => ({ method: "POST", path: "/api/auth/reset-password", headers: browser, raw, node: /^(\[|n|5)/.test(raw) })), ...[{}, { newPassword: "pendek" }, { newPassword: 5 }, { newPassword: "password    " }, { newPassword: "x".repeat(12) }].map((b) => post("/api/auth/reset-password", b, browser)),
      enter("x".repeat(12)), post("/api/auth/reset-password", { newPassword: NEW, x: 1 }, { "x-9r-cli-token": CLI, ...FAR }), enter(NEW), enter("123456"),
    ],
  }));
  fresh("reset-open", () => ({ settings: { requireLogin: false }, steps: [post("/api/auth/reset-password", { newPassword: NEW }), node(post("/api/auth/reset-password", { newPassword: NEW }, FAR))] }));
  const TUNNEL = { ...LOGIN, tunnelUrl: "https://Terowongan.example/x", tailscaleUrl: "http://mesin.ts.example:8080" };
  for (const [name, more] of Object.entries({ closed: { tunnelDashboardAccess: false }, open: { tunnelDashboardAccess: true }, odd: { tunnelUrl: "bukan alamat", tunnelDashboardAccess: true } })) {
    fresh(`tunnel-${name}`, () => ({ settings: { ...TUNNEL, ...more }, steps: ["terowongan.example", "TEROWONGAN.example:443", "mesin.ts.example", "lain.example"].map((host, i) => enter("123456", from(60 + i, { host }))) }));
  }
  fresh("check", () => ({ settings: LOGIN, steps: [node(get("/api/auth/check")), get("/api/auth/check", { cookie: `auth_token=${session()}` }), get("/api/auth/check", { "x-9r-cli-token": CLI }), node(get("/api/auth/check", { cookie: `auth_token=${session({ exp: 5 })}` }))] }));
  fresh("status", () => ({
    settings: { ...LOGIN, authMode: "both", oidcIssuerUrl: "https://a.example/", oidcClientId: " k ", oidcClientSecret: "r", oidcLoginLabel: "  Masuk ✓ " },
    steps: [get("/api/auth/status"), ...[{}, { oidc: true }, { oidc: true, oidcName: " Budi ", oidcEmail: "b@x.example" }, { oidc: true, oidcName: null, oidcEmail: "b@x.example" }, { oidc: true, oidcName: 5 }, { oidcName: "Tanpa" }, { exp: 5, oidc: true }].map((c) => get("/api/auth/status", { cookie: `auth_token=${session(c)}` }))],
  }));
  for (const [i, more] of [{ oidcLoginLabel: "" }, { oidcLoginLabel: "   " }, { oidcIssuerUrl: " / " }, { oidcClientSecret: "" }, { authMode: "" }, { authMode: "oidc" }].entries()) {
    fresh(`status-${i}`, () => ({ settings: { ...LOGIN, authMode: "both", oidcIssuerUrl: "https://a.example", oidcClientId: "k", oidcClientSecret: "r", ...more }, steps: [get("/api/auth/status"), enter("123456", from(70 + i))] }));
  }

  // ── settings ──────────────────────────────────────────────────────────────

  fresh("settings", () => [
    ...[{}, { a: 1 }, { rtkEnabled: false, dnsToolEnabled: { a: true } }, { password: "x", mitmSudoEncrypted: "y" }, { oidcClientSecret: "" }, { oidcClientSecret: "  " }, { oidcClientSecret: null }, { oidcClientSecret: "rahasia" }, { oidcClientSecret: 5 }, { requireLogin: false, comboStrategies: { a: { fallbackStrategy: "round-robin" } } }, { customPrompt: "✓ 😀 \ud800" }, { tunnelUrl: null }, { currentPassword: "x" }].map((b) => patch("/api/settings", b)),
    ...["", "{", "[]", "null", "5"].map((raw) => node({ method: "PATCH", path: "/api/settings", raw })), get("/api/settings"),
  ]);

  // ── backup ────────────────────────────────────────────────────────────────

  const someOfAll = (rows) => {
    account(rows, { provider: "openai", apiKey: "sk-ok-1", name: "Satu ✓" }); account(rows, { provider: "deepseek", apiKey: "sk-ok-2", isActive: 0 });
    key(rows, "sk-satu"); key(rows, "sk-dua", { isActive: 0, allowedProviders: ["openai"], name: null }); combo(rows, "gabung", ["openai/gpt-4o"]);
    rows.kv.push(["modelAliases", "cepat", "openai/gpt-4o"], ["customModels", "openai|x|llm", { providerAlias: "openai", id: "x", type: "llm" }], ["pricing", "openai", { x: { input: 1 } }], ["mitmAlias", "alat", { a: "b" }]);
    rows.pools.push({ id: "00000000-0000-4000-8000-0000000000aa", isActive: 1, testStatus: "active", data: { name: "Kolam", proxyUrl: "http://a.example:1", type: "http" } });
  };
  const BACKUP = "/api/settings/database";
  fresh("backup-read", (rows) => {
    someOfAll(rows);
    const own = { cookie: `auth_token=${session()}` };
    return { settings: LOGIN, steps: [node(get(BACKUP)), get(BACKUP, { "x-9r-cli-token": CLI }), get(BACKUP, own), get(BACKUP, { ...own, "x-9r-password": "salah" }), get(BACKUP, { ...own, "x-9r-password": "123456" }), patch("/api/settings", { newPassword: NEW }, own), get(BACKUP, { ...own, "x-9r-password": "123456" }), get(BACKUP, { ...own, "x-9r-password": NEW })] };
  });
  // Not even an open dashboard gives it away.
  fresh("backup-open", () => ({ settings: { requireLogin: false }, steps: [node(get(BACKUP, { "x-9r-password": "123456" })), node(post(BACKUP, { password: "123456" }))] }));
  const whole = {
    settings: { requireLogin: false, comboStrategy: "round-robin" },
    providerConnections: [{ id: "a1", provider: "openai", authType: "apikey", name: "Satu", priority: 3, isActive: true, apiKey: "sk-ok-9", createdAt: "2026-01-02T00:00:00.000Z", updatedAt: "2026-01-02T00:00:00.000Z" }, { id: "a2", provider: "x", isActive: false, priority: 0, email: "" }, { id: "a1", provider: "ganti" }],
    providerNodes: [{ id: "n1", type: "openai-compatible", name: "Simpul", prefix: "s" }, { id: "n2" }], proxyPools: [{ id: "p1", proxyUrl: "http://a:1", testStatus: "active" }, { id: "p2", isActive: false }],
    proxyPoolFitness: [{ poolId: "p1", scope: "x", until: 1900000000000 }], apiKeys: [{ id: "k1", key: "sk-1", allowedProviders: ["x"] }, { id: "k2", key: "sk-2", isActive: false, name: "Dua", machineId: "m" }], combos: [{ id: "c1", name: "satu", models: ["a/b"], context_length: 5 }, { id: "c2", name: "dua" }],
    modelAliases: { a: "b/c", d: null }, customModels: [{ providerAlias: "p", id: "m" }, { id: "n", type: "tts" }], mitmAlias: { alat: null, lain: { a: 1 } }, pricing: { openai: { x: { input: 2 } }, y: null }, lain: [1],
  };
  const tool = { "x-9r-cli-token": CLI };
  const clear = post(BACKUP, {}, tool);
  fresh("backup-write", (rows) => { someOfAll(rows); return { settings: LOGIN, steps: [post(BACKUP, whole, tool), get(BACKUP, tool), get("/api/providers"), get("/api/combos"), get("/api/settings"), clear, get(BACKUP, tool)] }; });
  fresh("backup-password", () => ({ settings: LOGIN, steps: [...["salah", "", 5, undefined].map((password) => post(BACKUP, { ...whole, password }, { cookie: `auth_token=${session()}` })), node(post(BACKUP, whole)), post(BACKUP, { ...whole, password: "123456" }, { cookie: `auth_token=${session()}` }), clear] }));
  fresh("backup-odd", (rows) => {
    someOfAll(rows);
    const odd = [{ settings: 5 }, { settings: [] }, { providerConnections: {} }, { providerConnections: [5] }, { providerConnections: [{}] }, { providerConnections: [{ id: "x" }] }, { providerConnections: [{ id: "x", provider: "y", priority: "3" }] }, { combos: [{ id: "x" }] }, { apiKeys: [{ id: "x", key: 5 }] }, { proxyPoolFitness: [{ poolId: "x" }] }];
    return { settings: LOGIN, steps: [post(BACKUP, { combos: [{ id: "a", name: "sama" }, { id: "b", name: "sama" }] }, tool), get("/api/combos", tool), ...odd.map((b) => node(post(BACKUP, b, tool))), ...["", "{", "[]", "null"].map((raw) => node({ method: "POST", path: BACKUP, raw, headers: tool })), clear] };
  });

  // ── a proxy on trial ──────────────────────────────────────────────────────

  const TRIAL = "/api/settings/proxy-test";
  fresh("proxy-test", () => [
    ...[{}, { proxyUrl: "" }, { proxyUrl: "  " }, { proxyUrl: "bukan" }, { proxyUrl: "http://127.0.0.1:1" }, { proxyUrl: "http://127.0.0.1:MOCK", testUrl: "https://api.openai.com/v1/x" }, { proxyUrl: " http://127.0.0.1:MOCK ", testUrl: " https://masuk.example/ok/keys ", timeoutMs: "5000" }, { proxyUrl: "http://127.0.0.1:1", testUrl: "bukan" }, { proxyUrl: "http://127.0.0.1:MOCK", testUrl: "https://masuk.example/lambat", timeoutMs: 200 }].map((b) => post(TRIAL, b)),
    node({ method: "POST", path: TRIAL, raw: "{" }),
  ]);

  // ── combos ────────────────────────────────────────────────────────────────

  const COMBO = { name: "baru", models: ["openai/gpt-4o", "a/b"] };
  fresh("combos", () => {
    const at = "/api/combos/<id 0>";
    return [
      post("/api/combos", COMBO), post("/api/combos", COMBO), ...[{}, { name: "" }, { name: null }, { name: "a b" }, { name: "a/b" }, { name: "ä" }, { name: "x1", context_length: -1 }, { name: "x2", context_length: 1.5 }, { name: "x3", context_length: "abc" }, { name: "x4", context_length: 3e6 }].map((b) => post("/api/combos", b)),
      ...[{ name: "y1" }, { name: "y2", models: null, kind: "llm" }, { name: "y3", models: "teks", kind: "" }, { name: "y4", models: [{ model: "a/b", weight: 2 }], context_length: "128000" }, { name: "y5", context_length: "" }, { name: "y6", context_length: true }, { name: "y7", context_length: 2e6, lain: 1 }, { name: "Y.8_-" }].map((b) => post("/api/combos", b)),
      ...[{ name: 5 }, { name: ["a"] }, { name: "z1", kind: 5 }, { name: "z2", context_length: [5] }].map((b) => node(post("/api/combos", b))), ...["", "{", "[]", "null"].map((raw) => node({ method: "POST", path: "/api/combos", raw })),
      { method: "PUT", path: at, body: { models: ["a/c"] } }, ...[{}, { name: "y1" }, { name: "baru" }, { name: "a b" }, { name: "ganti", kind: "tts", context_length: 5, lain: { a: 1 } }, { context_length: null }, { context_length: 0 }, { context_length: "x" }, { name: "" }, { id: "lain", createdAt: "x" }].map((body) => ({ method: "PUT", path: at, body })),
      ...[{ name: null }, { name: 5 }, { kind: {} }].map((body) => node({ method: "PUT", path: at, body })), { method: "PUT", path: "/api/combos/tak-ada", body: { name: "q" } }, get("/api/combos"), remove(at), remove(at), remove("/api/combos/tak-ada"), get("/api/combos"),
    ];
  });

  // ── with the account of another service ───────────────────────────────────

  const oidc = (way, more = {}) => ({ ...LOGIN, authMode: "both", oidcIssuerUrl: `https://${SERVICE}/${way}`, oidcClientId: "klien-1", oidcClientSecret: "rahasia-1", ...more });
  const start = (headers = {}, query = "") => get(`/api/auth/oidc/start${query}`, headers);
  const back = (query = {}) => ({ method: "GET", path: "/api/auth/oidc/callback", query: { code: "kode-1.<cookie oidc_nonce>", state: "<cookie oidc_state>", ...query }, headers: browser });
  for (const way of Object.keys(WAYS)) fresh(`oidc/${way}`, () => ({ settings: oidc(way), steps: [start(), back(), get("/api/auth/status", browser), post("/api/auth/oidc/test", {}, { "x-9r-cli-token": CLI, cookie: `auth_token=${session()}` })] }));
  fresh("oidc-off", () => ({ settings: LOGIN, steps: [start(), start({ "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }), back({ state: "a" })] }));
  for (const [i, more] of [{ authMode: "password" }, { authMode: "oidc" }, { oidcClientSecret: "" }, { oidcIssuerUrl: ` https://${SERVICE}/ok// ` }, { oidcScopes: "  " }, { oidcScopes: " openid groups " }, { oidcClientId: " klien-1 " }, { oidcIssuerUrl: "tak-ada" }].entries()) {
    fresh(`oidc-settings-${i}`, () => ({ settings: oidc("ok", more), steps: [start(), back(), enter("123456", from(80 + i))] }));
  }
  fresh("oidc-start", () => ({
    settings: oidc("ok"),
    steps: [
      start({ "sec-purpose": "prefetch" }), start({ purpose: "Prefetch" }), start({ "sec-fetch-mode": "cors" }), start({ "sec-fetch-dest": "empty" }), start({ "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }), start({ host: "rumah.example:8443" }), start({ host: "x.example", "x-forwarded-host": "luar.example", "x-forwarded-proto": "https" }),
      start({ "x-forwarded-proto": "https:" }), node(post("/api/auth/oidc/start", {})), node(get("/api/auth/oidc")), node(get("/api/auth/oidc/lain")),
    ],
  }));
  fresh("oidc-callback", () => ({
    settings: oidc("ok"),
    steps: [
      back({ code: "", state: "" }), back({ error: "access_denied" }), back({ error: "a b&c=ü" }), back(), start(), back({ state: "salah" }), start(), back({ code: "" }), back({ state: "" }), back(), get("/api/auth/status", browser), start(), back({ code: "kode-1" }),
      { ...back(), headers: { cookie: "oidc_state=%zz; oidc_nonce=a; oidc_code_verifier=b" } }, { ...back({ state: "a b" }), headers: { cookie: "oidc_state=a%20b; oidc_nonce=a; oidc_code_verifier=b" } },
    ],
  }));
  fresh("oidc-test", () => ({
    settings: { ...LOGIN, oidcScopes: "" },
    steps: [
      post("/api/auth/oidc/test", {}), ...[{}, { issuerUrl: `https://${SERVICE}/ok` }, { issuerUrl: ` https://${SERVICE}/ok/ `, clientId: " klien-2 " }, { issuerUrl: `https://${SERVICE}/refused2`, clientId: "k", clientSecret: "x" }, { issuerUrl: `https://${SERVICE}/refused`, clientId: 5, clientSecret: 7, scopes: " a " }, { issuerUrl: "x", clientId: "k" }].map((b) => post("/api/auth/oidc/test", b, { cookie: `auth_token=${session()}` })),
      ...["", "{", "[]"].map((raw) => ({ method: "POST", path: "/api/auth/oidc/test", raw, headers: { cookie: `auth_token=${session()}` } })),
    ],
  }));
}
