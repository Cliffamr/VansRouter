// Accounts somebody signed in to: the addresses where providers hand out new
// tokens, and the cases that need one.
//
// A refresh token is `rt-<how>-<script>-<serial>`: how the provider answers it,
// and the script of the key it hands out.

export const PORTAL = "portal.nousresearch.com";
const PLACES = { "gitlab.com/oauth/token": "form", "auth.x.ai/oauth2/token": "form", "auth.x.ai/v2/token": "form", "auth.kimi.com/api/oauth/token": "form", [`${PORTAL}/api/oauth/token`]: "form", "api.cline.bot/api/v1/auth/refresh": "cline", "auth.openai.com/oauth/token": "json" };
const FAILS = {
  bad: [400, { error: "invalid_grant", error_description: "Refresh token has been used" }], request: [400, { error: "invalid_request" }],
  e401: [401, { error: "unauthorized" }], e500: [500, "gangguan"], reused: [401, { error: { code: "refresh_token_reused", message: "Your refresh token was already used" } }], coded: [403, { error_code: "refresh_token_expired", message: "habis" }], empty: [200, {}], text: [200, "bukan json"], null: [200, "null"], html: [502, "<html></html>"],
};
const tokens = (how, key, next) => ({
  access_token: key, ...(how === "kept" ? {} : { refresh_token: next }), ...(how === "endless" ? {} : { expires_in: { brief: 200, words: "3600", zero: 0 }[how] ?? 3600 }),
  token_type: "Bearer", ...(how === "id" ? { id_token: "a.b.c" } : {}),
});
const cline = (how, key, next) => {
  const data = { accessToken: key, ...(how === "kept" ? {} : { refreshToken: next }), ...(how === "endless" ? {} : how === "seconds" ? { expiresIn: 1800 } : { expiresAt: new Date(Date.now() + 3600e3 + 500).toISOString() }) };
  return how === "bare" ? data : { success: true, data };
};
/** What the address answers, `null` for all others. */
export function renewed({ method, host, url, raw, body, headers }) {
  const path = url.split("?")[0];
  if (host === "auth.x.ai" && path === "/.well-known/openid-configuration") return { status: 200, json: { authorization_endpoint: "https://auth.x.ai/v2/authorize", token_endpoint: "https://auth.x.ai/v2/token" } };
  if (host === PORTAL && path === "/api/oauth/agent-key") {
    const how = /^Bearer sk-\w+-(\w+)/.exec(headers.authorization)?.[1];
    if (how === "nokey") return { status: 403, json: { error: "no_subscription" } };
    if (how === "gone") return { gone: true };
    if (how === "text") return { status: 200, json: "bukan json" };
    return { status: 200, json: { ...(how === "noname" ? {} : { api_key: `${headers.authorization.slice(7)}-agen`, key_id: "kunci-7" }), expires_at: "2027-01-01T00:00:00Z" } };
  }
  const kind = PLACES[`${host}${path}`];
  if (!kind || method !== "POST") return null;
  const form = kind === "form" ? Object.fromEntries(new URLSearchParams(raw)) : body;
  const [, how, script, ...rest] = (form.refresh_token ?? form.refreshToken ?? "").split("-");
  const out = { form: kind === "form" ? form : undefined, wait: how === "slow" ? 400 : 0 };
  if (how === "gone") return { ...out, gone: true };
  if (FAILS[how]) return { ...out, status: FAILS[how][0], json: FAILS[how][1] };
  const [key, next] = [`sk-${script}-${rest.join("-")}-baru`, `rt-ok-${script}-${rest.join("-")}-baru`];
  return { ...out, status: 200, json: (kind === "cline" ? cline : tokens)(how, key, next) };
}

/** `make` holds what `cases.mjs` builds cases with. */
export function renewals({ add, account, ask, later, times, combo, film, poll, embed, compatible }) {
  let n = 0;
  const person = (how, script, more = {}) => ({ authType: "oauth", apiKey: undefined, accessToken: `sk-${script}-lama`, refreshToken: `rt-${how}-${script}-${more.tail ? `${more.tail}-` : ""}${++n}`, expiresAt: later(60), email: "saya@contoh.id", ...more, tail: undefined });
  const MODELS = { xai: "xai/grok-4", gitlab: "gitlab/duo", cline: "cline/anthropic/claude-sonnet-4.5", clinepass: "clinepass/glm-5.2", kimi: "kimi/kimi-k2.5", "kimi-coding": "kimi-coding/kimi-k2.5", nous: "nous/hermes-4", codex: "cx/gpt-6-astra" };
  const one = (name, id, make, steps) => add(`renewal/${name}`, (rows) => { rows.connections.push(account(id, "", make())); return steps ? steps(MODELS[id], rows) : [ask("openai", MODELS[id]), ask("openai", MODELS[id], { stream: true })]; });
  for (const id of Object.keys(MODELS)) {
    for (const how of ["ok", "kept", "endless", "brief", "words", "zero", "id", "seconds", "bare", ...Object.keys(FAILS), "gone"]) one(`${id}/${how}`, id, () => person(how, "ok"));
    one(`${id}/not-due`, id, () => person("ok", "ok", { expiresAt: later(3600) }));
    one(`${id}/ended`, id, () => person("ok", "ok", { expiresAt: later(-3600) }));
    one(`${id}/no-end`, id, () => person("ok", "ok", { expiresAt: undefined }));
    one(`${id}/nothing-to-renew-with`, id, () => person("ok", "ok", { refreshToken: undefined }));
    one(`${id}/refused`, id, () => person("ok", "ok", { accessToken: "sk-e401-lama", expiresAt: later(9000) }), (m) => [ask("openai", m)]);
    one(`${id}/refused-still`, id, () => person("ok", "e401", { expiresAt: later(9000) }), (m) => [ask("openai", m)]);
    one(`${id}/refused-lost`, id, () => person("bad", "e403", { expiresAt: later(9000) }), (m) => [ask("openai", m)]);
    one(`${id}/other-clients`, id, () => person("ok", "tools"), (m) => ["claude", "responses"].map((c) => ask(c, m, { stream: true, size: "rich" })));
  }
  for (const how of ["nokey", "gone", "text", "noname"]) one(`nous/agent-key/${how}`, "nous", () => person("ok", "ok", { tail: how }));
  // Tokens of ChatGPT are also renewed when that was long ago.
  for (const [name, more] of Object.entries({ lately: { lastRefreshAt: later(-3600) }, "long-ago": { lastRefreshAt: later(-9 * 86400) }, own: { providerSpecificData: { lastRefreshAt: later(-60) } }, seconds: { lastRefresh: 1.7e9 } })) one(`codex/renewed/${name}`, "codex", () => person("id", "ok", { expiresAt: later(86400), ...more }));
  // Times as numbers, and what else an account can say about its end.
  for (const [name, more] of Object.entries({ seconds: { expiresAt: 1e9 }, ms: { expiresAt: 1.6e12 }, words: { expiresAt: "besok" }, empty: { expiresAt: "" }, before: { lastRefreshAt: later(-9000) }, device: { providerSpecificData: { deviceId: " alat-1 " } }, key: { apiKey: "sk-tools-kunci" } })) one(`times/${name}`, "kimi", () => person("ok", "ok", more));
  one("own-app/gitlab", "gitlab", () => person("ok", "ok", { providerSpecificData: { clientId: "app-1", clientSecret: "rahasia-app" } }));
  one("own-app/id-only", "gitlab", () => person("ok", "ok", { providerSpecificData: { clientId: "app-1" } }));
  // Providers that have no address for it.
  for (const [id, m] of [["openai", "gpt-5"], ["kilocode", "x-ai/grok-4"], ["anthropic", "claude-sonnet-4-5"], ["deepseek", "deepseek-chat"]]) add(`renewal/no-address/${id}`, (rows) => { rows.connections.push(account(id, "", person("ok", "ok"))); return times(2, ask("openai", `${id}/${m}`)); });
  add("renewal/no-address/compatible", (rows) => { const { prefix } = compatible(rows, "chat", [["ok", person("ok", "ok")]]); return [ask("openai", `${prefix}/m-1`)]; });
  // More than one account, and other ways to them.
  add("renewal/next", (rows) => { ["bad", "ok"].forEach((how, i) => rows.connections.push(account("xai", "", { ...person(how, i ? "ok" : "e401"), priority: i + 1 }))); return times(2, ask("openai", MODELS.xai)); });
  add("renewal/mixed", (rows) => { rows.connections.push(account("xai", "e429"), account("xai", "", { ...person("ok", "ok"), priority: 2 })); return times(2, ask("openai", MODELS.xai)); });
  add("renewal/combo", (rows) => { for (const id of ["cline", "kimi"]) rows.connections.push(account(id, "", person("ok", id === "cline" ? "e500" : "ok"))); combo(rows, "gabung", [MODELS.cline, MODELS.kimi]); return times(2, ask("openai", "gabung", { stream: true })); });
  add("renewal/shared", (rows) => { const p = person("ok", "ok"); for (const id of ["cline", "clinepass"]) rows.connections.push(account(id, "", p)); return [ask("openai", MODELS.cline), ask("openai", MODELS.clinepass)]; });
  add("renewal/shared-lost", (rows) => { const p = person("e500", "ok"); for (const id of ["kimi", "kimi-coding"]) rows.connections.push(account(id, "", p)); return [ask("openai", MODELS.kimi), ask("openai", MODELS["kimi-coding"])]; });
  add("renewal/embeddings", (rows) => { rows.connections.push(account("openai", "", person("ok", "ok"))); return [embed("openai/text-embedding-3-small")]; });
  // Videos.
  const studio = (name, make) => add(`renewal/video/${name}`, (rows) => { rows.connections.push(account("xai", "", { ...make(), providerSpecificData: { enabledModels: ["film-1"] } })); return [film("xai/film-1"), poll("vid-1", rows.connections[0].id)]; });
  studio("due", () => person("ok", "ok"));
  studio("not-due", () => person("ok", "ok", { expiresAt: later(9000) }));
  studio("refused", () => person("ok", "ok", { accessToken: "sk-e401-lama", expiresAt: later(9000) }));
  studio("refused-still", () => person("ok", "e403", { expiresAt: later(9000) }));
  studio("lost", () => person("bad", "e401", { expiresAt: later(9000) }));
  studio("key-first", () => person("ok", "ok", { apiKey: "sk-e401-kunci", expiresAt: later(9000) }));
}
