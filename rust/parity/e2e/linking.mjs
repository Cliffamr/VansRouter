// Signing in to accounts of providers: what they answer, and the cases.
//
// A code is `kode-<how>`, a token `sk-<how>-…`: how the provider answers it.
import crypto from "node:crypto";

export const PLACES = ["api.kilo.ai", "app.kimchi.dev", "api.cast.ai", "cloud.zed.dev", "auth.meta.com", "api.meta.ai", "auth.kimi.com", "api.cline.bot", "gitlab.com", "git.contoh.id"];
const b64 = (x) => Buffer.from(JSON.stringify(x)).toString("base64url");
const jwt = (claims) => `${b64({ alg: "none" })}.${b64(claims)}.x`;
const good = (json) => ({ status: 200, json });
const BAD = { fail: { status: 400, json: { error: "invalid_grant", error_description: "Kode sudah dipakai" } }, text: good("bukan json"), null: good("null"), empty: good({}), gone: { gone: true }, e500: { status: 500, json: "gangguan" } };

const ID = {
  ok: { email: "saya@contoh.id", sub: "1" }, name: { preferred_username: "saya" }, sub: { sub: "u-1" }, nothing: {}, again: { email: "saya@contoh.id" }, less: { email: "saya@contoh.id" },
};
function token(how, more = {}) {
  if (BAD[how]) return BAD[how];
  return good({
    access_token: `sk-${how}-akses`, ...(how === "less" ? {} : { refresh_token: `rt-ok-ok-${how}`, scope: "a b" }), ...(how === "forever" ? {} : { expires_in: { words: "lama", past: -5, zero: 0, digits: "60" }[how] ?? 3600 }), ...more,
  });
}
const USERS = {
  ok: { username: "budi", email: "budi@contoh.id", public_email: "umum@contoh.id", name: "Budi", id: 7 }, public: { username: "ani", public_email: "umum@contoh.id" }, bare: {}, nameless: { id: "x-1" },
  odd: { username: "", email: null, name: "Ünal 😀", id: 0 },
};
const user = (how) => BAD[how] || (how === "denied" ? { status: 401, json: { message: "401 Unauthorized" } } : good(USERS[how] || USERS.ok));
/** How a device sign-in begins: another answer each time. */
const BEGUN = [null, { status: 400, json: { error: "client" } }, { status: 429, json: "pelan" }, BAD.null, BAD.text, BAD.empty, BAD.gone];

/** What a provider answers, `null` for all other calls. `nth` counts the calls to one address. */
export function linked({ method, host, url, raw, body, headers }, nth) {
  const path = url.split("?")[0];
  const form = new URLSearchParams(typeof body === "string" ? raw : "");
  const as = (answer) => ({ ...answer, ...(form.size ? { form: Object.fromEntries(form) } : {}) });
  const how = (text) => /^(?:Bearer )?(?:sk|kode)-(\w+)/.exec(text || "")?.[1];
  const begun = (json) => as(BEGUN[nth(`${host}${path}`)] ?? good(json));
  if (path === "/api/v4/user") return user(how(headers["private-token"] || headers.authorization));
  if (host === "api.cast.ai") return how(headers.authorization) === "refused" ? { status: 403, json: {} } : good({});
  if (host === "app.kimchi.dev") return user(how(headers.authorization));
  if (host === "cloud.zed.dev") {
    const at = headers.authorization.split(" ")[1];
    const people = {
      own: { email: "zed@contoh.id", name: "Zed", organizations: [{ id: "o-1" }, { id: "o-2", is_personal: true }] }, first: { username: "z", organizations: [{ id: ["o-3"] }, { id: "o-4" }] }, usual: { display_name: "Zed D", default_organization_id: { id: "o-5" } },
      number: { defaultOrganizationId: 12, email: "" }, saysno: undefined, silent: "",
    };
    const name = how(at);
    if (name === "saysno") return { status: 401, json: { error: { message: "Masuk lagi" } } };
    if (name === "says") return { status: 403, json: { error: "dilarang" } };
    if (name === "quiet") return { status: 503, json: "" };
    return BAD[name] || good(people[name] ?? {});
  }
  if (host === "api.kilo.ai" && path === "/api/device-auth/codes") return begun({ code: "KODE-1", verificationUrl: "https://app.kilo.ai/device?code=KODE-1", ...(nth("kilo") ? {} : { expiresIn: 600 }) });
  if (host === "api.kilo.ai" && path.startsWith("/api/device-auth/codes/")) {
    const name = how(path.split("/").pop());
    const status = { wait: 202, denied: 403, late: 410, e500: 500 }[name];
    if (status) return { status, json: {} };
    return BAD[name] || good({ status: name === "seen" ? "pending" : "approved", token: name === "tokenless" ? "" : `sk-${name}-kilo`, ...(name === "nobody" ? {} : { userEmail: `${name}@contoh.id` }) });
  }
  if (host === "api.kilo.ai" && path === "/api/profile") return how(headers.authorization) === "noorg" ? good({ organizations: [] }) : how(headers.authorization) === "noprofile" ? BAD.e500 : good({ organizations: [{ id: "org-9" }] });
  if (path === "/api/oauth/device_authorization") return begun({ device_code: "kode-ok", user_code: "ABCD", expires_in: 900, ...(nth("kimi") ? { interval: 2, verification_uri: "https://x", verification_uri_complete: "https://x?y" } : {}) });
  if (path === "/api/oauth/device/code" || path === "/oidc/device/authorization/") return begun({ device_code: "kode-ok", user_code: "ABCD", verification_uri: "https://x", expires_in: 900, interval: 5, more: { a: 1 }, codeVerifier: nth(path) ? "" : "punya-sendiri" });
  if (path === "/api/v1/auth/token") {
    const name = how(body.code);
    if (BAD[name]) return BAD[name];
    const data = { accessToken: `sk-${name}-cline`, refreshToken: "rt-ok-ok-cline", ...(name === "endless" ? {} : { expiresAt: name === "odd" ? "besok" : new Date(Date.now() + 3600e3 + 500).toISOString() }), userInfo: name === "nobody" ? null : { email: "cline@contoh.id" } };
    return good(name === "flat" ? data : { success: true, data });
  }
  if (host === "api.meta.ai" && path === "/muse-code/key") {
    const name = how(headers.authorization);
    const key = { api_key: `sk-${name}-kunci`, user_email: " Saya@Contoh.ID ", subs_tier_name: "Pro", is_subs_active: true };
    return {
      ended: good({ ...key, is_subs_active: false }), pay: good({ require_payment: true }), page: good({ require_payment_action_url: "https://muse.ai/beli" }), keyless: good({ user_email: "x" }), plain: good({ api_key: "sk-plain-kunci" }),
      told: { status: 403, json: { title: "Belum aktif", detail: "Aktifkan dulu", action_url: "https://muse.ai/a" } }, title: { status: 402, json: { title: "Belum aktif" } }, long: { status: 400, json: "x".repeat(300) },
      moved: { status: 302, json: "", headers: { location: "https://api.meta.ai/lain" } }, busy: nth("muse") ? good(key) : { status: 429, json: {} }, nokey: BAD.text, nothing: BAD.null,
    }[name] || good(key);
  }
  if (form.get("grant_type") === "authorization_code") {
    const name = how(form.get("code"));
    return as(token(name, host === "auth.x.ai" ? (name === "noid" ? {} : { id_token: name === "strange" ? "a.b" : jwt(ID[name] || ID.ok) }) : {}));
  }
  if (/device_code$/.test(form.get("grant_type"))) {
    const name = how(form.get("device_code"));
    const waits = { wait: "authorization_pending", slow: "slow_down" }[name];
    if (waits) return as({ status: 400, json: { error: waits, error_description: "Tunggu" } });
    if (name === "waitok") return as(good({ error: "authorization_pending", message: "Tunggu ya" }));
    if (name === "late") return as({ status: 400, json: { error: "expired_token", error_description: "Terlambat" } });
    if (name === "badtext") return as({ status: 502, json: "<html>" });
    if (name === "says") return as(good({ message: "Tidak ada" }));
    return as(token(name));
  }
  return null;
}

// ── comparing ───────────────────────────────────────────────────────────────

/** An answer without its random values, once they fit together. */
export function settle(text) {
  let a;
  try { a = JSON.parse(text); } catch { return text; }
  if (typeof a?.codeVerifier !== "string" || !/^[\w-]{43}([\w-]{85})?$/.test(a.codeVerifier)) return text;
  const right = a.codeChallenge === undefined || a.codeChallenge === crypto.createHash("sha256").update(a.codeVerifier).digest("base64url");
  const swap = { [a.codeVerifier]: `<verifier of ${a.codeVerifier.length}>`, ...(a.state ? { [a.state]: `<state of ${a.state.length}>` } : {}), ...(right && a.codeChallenge ? { [a.codeChallenge]: "<its hash>" } : {}) };
  // The gateway gives its own name there.
  return Object.entries(swap).reduce((t, [k, v]) => t.replaceAll(k, v), text).replace(/nonce=[0-9a-f]{32}&/, "nonce=<nonce>&").replace(/referrer=(cli-proxy-api|vansrouter)"/, 'referrer=<name>"');
}

// ── cases ───────────────────────────────────────────────────────────────────

export function link({ add, account, get, post, later, FAR }) {
  const node = (step) => ({ ...step, node: true });
  const one = (name, steps, rows) => add(`dashboard/link/${name}`, (r) => { rows?.(r); return steps; });
  const BACK = "http://localhost:20128/callback";
  const at = (id, action, query) => get(`/api/oauth/${id}/${action}${query ? `?${new URLSearchParams(query)}` : ""}`);
  const DEVICES = ["kimi", "kimi-coding", "kilocode", "nous", "muse"];
  const CODES = ["xai", "gitlab", "cline", "kimchi"];

  one("begin", [...CODES, ...DEVICES].flatMap((id) => [at(id, "authorize"), at(id, "authorize", { redirect_uri: `${BACK}?a=b&c=ü d`, x: "y" }), at(id, "authorize", { redirect_uri: "" })]));
  one("begin/gitlab", [{ baseUrl: "https://git.contoh.id/x", clientId: "app 1", clientSecret: "rahasia" }, { baseUrl: "", clientId: "" }].map((q) => at("gitlab", "authorize", { redirect_uri: BACK, ...q })));
  one("wrong", [
    ...CODES.map((id) => at(id, "device-code")), ...["gitlab", "kimi"].flatMap((id) => ["start-proxy", "poll-status", "stop-proxy"].map((a) => at(id, a))), ...["xai", "kimi"].map((id) => node(at(id, "tidak-ada"))),
    node(at("tidak-ada", "authorize")), node(at("claude", "authorize")), node(at("codex", "authorize")), node(post("/api/oauth/xai/tidak-ada", {})), post("/api/oauth/gitlab/manual-code", { code: "x" }), node(get("/api/oauth/gitlab/pat")),
    node({ method: "DELETE", path: "/api/oauth/xai/authorize" }), node(get("/api/oauth/xai")),
  ]);
  // Who is not signed in gets no further.
  add("dashboard/link/refused", () => ({ settings: { requireLogin: true }, steps: [at("xai", "authorize"), at("kimi", "device-code"), at("xai", "stop-proxy")].flatMap((s) => [node(s), node({ ...s, headers: { ...FAR } })]).concat([node(post("/api/oauth/gitlab/pat", { token: "sk-ok-pat" })), node(post("/api/oauth/xai/exchange", { code: "kode-ok", redirectUri: BACK, codeVerifier: "v" }, FAR))]) }));
  const BODIES = ["", "{", "[1] x"].map((raw) => ({ raw }));
  const ODD = ["null", "[]", "5", "\"teks\""].map((raw) => ({ raw }));
  one("bodies", ["xai/exchange", "kimi/poll", "xai/manual-code", "gitlab/pat"].flatMap((p) => [...BODIES.map((b) => ({ method: "POST", path: `/api/oauth/${p}`, ...b })), ...ODD.map((b) => node({ method: "POST", path: `/api/oauth/${p}`, ...b }))]));
  one("bodies/zed", [...BODIES, ...ODD].map((b) => ({ method: "POST", path: "/api/oauth/zed/import", ...b })));

  // Codes.
  const change = (id, code, more = {}) => post(`/api/oauth/${id}/exchange`, { code, redirectUri: BACK, codeVerifier: "v-1", state: "s-1", ...more });
  const FLAWED = Object.keys(BAD);
  one("code/missing", CODES.flatMap((id) => [{ code: "" }, { redirectUri: "" }, { code: undefined }].map((m) => change(id, "kode-ok", m))));
  one("code/without-verifier", ["xai", "gitlab"].map((id) => change(id, "kode-ok", { codeVerifier: undefined })));
  one("code/odd", [node(change("xai", 5)), node(change("xai", ["x"])), node(change("gitlab", "kode-ok", { meta: { baseUrl: 5 } }))]);
  one("code/xai", ["ok", "ok", "name", "sub", "nothing", "noid", "strange", "forever", "past", "zero", "digits", "less"].map((c) => change("xai", `kode-${c}`)));
  one("code/xai-known", ["less"].map((c) => change("xai", `kode-${c}`)), (r) => r.connections.push(account("xai", "", { authType: "oauth", apiKey: undefined, email: "saya@contoh.id", accessToken: "a", refreshToken: "b", scope: "c", expiresAt: later(-60), testStatus: "unavailable", lastError: "x", errorCode: 401, backoffLevel: 3, priority: 4 })));
  one("code/xai-flawed", [...FLAWED, "words"].map((c) => change("xai", `kode-${c}`)));
  one("code/gitlab", ["ok", "ok", "public", "bare", "odd", "denied", "less"].map((c) => change("gitlab", `kode-${c}`)));
  one("code/gitlab-own", [change("gitlab", "kode-ok", { meta: { baseUrl: "https://git.contoh.id", clientId: "app-1", clientSecret: "rahasia" } }), change("gitlab", "kode-ok", { meta: null }), change("gitlab", "kode-ok", { meta: { baseUrl: "bukan alamat" } })]);
  one("code/gitlab-flawed", FLAWED.map((c) => change("gitlab", `kode-${c}`)));
  const packed = (x, tail = "") => Buffer.from(`${typeof x === "string" ? x : JSON.stringify(x)}${tail}`).toString("base64");
  const CLINE = { accessToken: "sk-ok-isi", refreshToken: "rt-1", email: "isi@contoh.id", firstName: "Isi", lastName: "Ü", expiresAt: "2035-01-01T00:00:00.000Z" };
  one("code/cline", [packed(CLINE), packed(CLINE, "tanda-tangan"), packed(CLINE).replace(/=+$/, ""), packed({ ...CLINE, firstName: undefined, email: undefined }), packed({}), "kode-ok", "kode-flat", "kode-endless", "kode-nobody", "kode-ok"].map((c) => change("cline", c, { codeVerifier: undefined })));
  one("code/cline-flawed", [...FLAWED, "odd"].map((c) => change("cline", `kode-${c}`)));
  one("code/kimchi", ["ok", "ok", "public", "bare", "nameless", "odd", "refused", "denied", ...FLAWED].map((c) => change("kimchi", ` sk-${c}-kimchi `, { codeVerifier: undefined })));
  one("code/kimchi-blank", [change("kimchi", "  ")]);
  // A token in place of the code.
  const AUTH = "https://api.openai.com/auth";
  one("code/token", [
    { email: "a@contoh.id", [AUTH]: { chatgpt_account_id: "acc-1", chatgpt_plan_type: "plus" } }, { account_id: "acc-2", plan_type: "pro" }, {}, { email: "", account_id: "" },
  ].flatMap((c) => ["xai", "gitlab"].map((id) => change(id, jwt(c), { redirectUri: undefined }))).concat([change("kimchi", `eyJx.${b64({ email: "dua@contoh.id" })}`), change("xai", "eyJx.!!")]));

  // Devices.
  one("device/begin", DEVICES.flatMap((id) => BEGUN.map(() => at(id, "device-code"))));
  const ask = (id, code, more = {}) => post(`/api/oauth/${id}/poll`, { deviceCode: code, codeVerifier: "v-1", ...more });
  one("device/missing", [...DEVICES.map((id) => ask(id, "")), ask("muse", "kode-ok", { codeVerifier: "" }), node(ask("xai", "kode-ok")), node(ask("kimi", 7))]);
  for (const id of ["kimi", "nous", "muse"]) {
    one(`device/${id}`, ["ok", "ok", "less", "forever", "past"].map((c) => ask(id, `kode-${c}`)));
    one(`device/${id}-waits`, ["wait", "slow", "waitok", "late", "says", "badtext", ...FLAWED].map((c) => ask(id, `kode-${c}`)));
  }
  one("device/kimi-names", [ask("kimi-coding", "kode-ok", { extraData: { _kimiDeviceId: "alat-1" } }), ask("kimi", "kode-ok", { extraData: { _kimiDeviceId: "" } }), ask("kimi", "kode-ok", { extraData: null })]);
  one("device/kilocode", ["ok", "ok", "noorg", "noprofile", "nobody", "tokenless", "seen", "wait", "denied", "late", "e500", "text", "null", "gone", "x/../y z?a#b"].map((c) => ask("kilocode", `kode-${c}`)));
  one("device/nous-key", ["nokey", "gone", "text", "noname"].map((c) => ask("nous", `kode-key${c}`)));
  one("device/muse-key", ["ended", "pay", "page", "keyless", "plain", "told", "title", "long", "moved", "nokey", "nothing"].map((c) => ask("muse", `kode-${c}`)));
  one("device/muse-busy", [ask("muse", "kode-busy")]);

  // Tokens somebody pastes.
  const pat = (token, more = {}) => post("/api/oauth/gitlab/pat", { token, ...more });
  one("pasted/gitlab", ["ok", "ok", "public", "bare", "odd"].map((c) => pat(` sk-${c}-pat `)).concat([pat("sk-ok-pat", { baseUrl: " https://git.contoh.id/ " }), pat("sk-ok-pat", { baseUrl: "https://git.contoh.id//" }), pat("sk-ok-pat", { baseUrl: "bukan alamat" }), pat(""), pat("  "), pat(null), node(pat(5)), node(pat("sk-ok-pat", { baseUrl: 5 }))]));
  one("pasted/gitlab-flawed", ["denied", ...FLAWED].map((c) => pat(`sk-${c}-pat`)));
  const zed = (how, more = {}) => post("/api/oauth/zed/import", { accessToken: ` sk-${how}-zed `, userId: 42, systemId: "sis-1", ...more });
  one("pasted/zed", ["own", "own", "first", "usual", "number", "silent"].map((c) => zed(c)).concat([zed("own", { userId: " u-1 ", systemId: undefined }), zed("own", { userId: "" }), zed("own", { userId: null }), zed("own", { accessToken: "" }), zed("own", { accessToken: 5 }), zed("own", { systemId: 5 })]));
  one("pasted/zed-flawed", ["saysno", "says", "quiet", ...FLAWED].map((c) => zed(c)));

  // xAI sends the browser to a port of its own; only this case uses it.
  const back = (path, headers = {}) => ({ ...get(path, headers), port: 56121 });
  const open = (state, more = {}) => at("xai", "start-proxy", { app_port: "20128", state, code_verifier: "v-9", redirect_uri: "http://127.0.0.1:56121/callback", ...more });
  const status = (state) => at("xai", "poll-status", { state });
  const manual = (code, state) => post("/api/oauth/xai/manual-code", { code, state });
  one("xai/browser", [
    at("xai", "start-proxy"), back("/callback"), open("st-1"), open("st-1"), at("xai", "poll-status"), status("st-1"), status("lain"), back("/lain"), back("/callback?state=st-1", { origin: "https://jahat.example" }), status("st-1"),
    back("/callback?code=kode-ok&state=st-1", { origin: "http://localhost:20128" }), back("/callback"), status("st-1"), status("st-1"),
    open("st-2"), back("/auth/callback?error=access_denied&error_description=Tidak+%3Cb%3E%22boleh%22%3C/b%3E+%26&state=st-2"), status("st-2"), open("st-3"), back("/callback?error=x&state=st-3"), status("st-3"),
    open("st-4"), back("/callback?state=st-4"), status("st-4"), open("st-5"), back("/callback?state=st-5&code=kode-fail"), status("st-5"), open("st-6", { state: "" }), back("/callback?code=a%20b&state=lain"), back("/callback"),
    open("st-7", { code_verifier: "" }), status("st-7"), at("xai", "stop-proxy"), back("/callback"), at("xai", "stop-proxy"), open("", { app_port: "x" }), back("/callback"),
    manual("kode-ok", "st-8"), open("st-8"), manual("", " st-8 "), manual(" kode-fail ", "st-8"), status("st-8"), open("st-9"), manual("kode-name", "st-9"), status("st-9"), back("/callback"), manual(undefined, undefined), manual(5, 6),
  ]);
}
