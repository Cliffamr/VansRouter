// How much of its plan an account has used, and the resets Codex gives away:
// what the providers answer, and the cases.
//
// A key is `sk-q<how>`: a status, a word, or `j<n>` for the n-th answer of the
// provider's own list; `f`, `g` and `v` with a number: only the second address
// answers, after a 404, a broken connection or a 500 from the first.

const says = (json, status = 200) => ({ status, json, headers: { "content-type": "application/json" } });
const failing = (status, json) => ({ failing: status, json });
const WORDS = { gone: { gone: true }, text: says("bukan json"), empty: says(""), nothing: says({}), null: says("null"), number: says("5"), list: says([]), quote: says('"teks"'), moved: { status: 302, json: "", headers: { location: "https://api.openai.com/v1/pindah" } }, bare: { status: 503, json: "" }, long: { status: 502, json: "é".repeat(300) } };
const SOON = 1893456000; // 2030

const go = [
  { usage: { rolling: { percent: 12.5, resetsAt: "2030-01-01T00:00:00Z" }, weekly: { percent: "40", resetsAt: SOON }, monthly: { percent: 101, resetsAt: SOON * 1000 } } },
  { usage: { rolling: { percent: -4, resetsAt: "" }, weekly: { percent: "", resetsAt: 1 }, monthly: null } },
  { usage: { rolling: { percent: 0, resetsAt: "besok" }, monthly: { percent: 33.333333, resetsAt: `${SOON}` } } },
  { usage: {} }, { usage: [] }, { usage: 5 }, { usage: { rolling: "x", weekly: { percent: null } } }, failing(403, { error: { type: "EntitlementError" } }), failing(403, { error: "x" }), failing(403, "x"), failing(403, "null"),
];
const glm = [
  { data: { level: "pro", limits: [{ type: "TOKENS_LIMIT", unit: 3, number: 5, percentage: 12, nextResetTime: SOON * 1000 }, { type: "TOKENS_LIMIT", unit: 6, number: 1, percentage: "55.5" }, { type: "TIME_LIMIT", unit: 5, percentage: 9 }, { type: "CREDIT_LIMIT", number: 7, percentage: 130, nextResetTime: `${SOON * 1000}` }, { type: "TOKENS_LIMIT", unit: 9 }] } },
  { data: { level: "", limits: [{ type: "CREDIT_LIMIT" }, { type: "CREDIT_LIMIT", number: null, percentage: -5 }, { type: "TOKENS_LIMIT", unit: "3" }, { type: "TOKENS_LIMIT", unit: 3 }, null, 5] } },
  { data: { level: 5, limits: "x" } }, { data: "x" }, { data: { level: "éCO max", limits: [{ type: "TOKENS_LIMIT", percentage: 1, nextResetTime: 9e15 }] } },
];
const minimax = [
  { base_resp: { status_code: 0, status_msg: "success" }, model_remains: [
    { model_name: "MiniMax-M*", current_interval_total_count: 1500, current_interval_usage_count: 300, current_weekly_total_count: 15000, current_weekly_usage_count: 100, end_time: SOON * 1000, weekly_end_time: `${SOON}` },
    { model_name: "speech-02-hd", current_interval_total_count: "100", current_interval_usage_count: "250" }, { model_name: "text_to--speech tts", current_interval_remaining_percent: 40.4 },
    { modelName: "image-01", currentIntervalTotalCount: 7, currentIntervalUsageCount: 2, currentIntervalRemainingPercent: "31", currentWeeklyRemainingPercent: 120 },
  ] },
  { baseResp: { statusCode: 0 }, modelRemains: [{ model_name: "general", current_weekly_remaining_percent: 33.4 }, { model_name: " ", current_interval_total_count: 3, current_interval_usage_count: -1 }, { model_name: 5, current_interval_remaining_percent: "x", current_weekly_total_count: 2, end_time: "besok" }, null, "x", { model_name: "kosong" }] },
  { base_resp: { status_code: 1004, status_msg: "x" } }, { base_resp: { status_code: 2013, status_msg: " salah isi " } }, { base_resp: { status_code: "7" } }, { base_resp: { status_code: 2056, status_msg: "Token Plan habis" } }, { model_remains: [] }, { model_remains: "x" }, { model_remains: [{ model_name: "x", current_interval_total_count: 0 }] },
  { note: "INACTIVE" }, { model_remains: [{ model_name: "jauh", current_interval_total_count: 1, remains_time: 9e15 }] }, failing(400, { base_resp: { status_code: 0, status_msg: "salah" } }), failing(429, "pelan"),
];
const kimi = [
  { usage: { limit: "2048", used: "214", remaining: "1834", resetTime: "2030-01-09T15:23:13.716839300Z" }, limits: [{ window: { duration: 300 }, detail: { limit: "200", used: "139", remaining: "61", resetTime: "2030-01-06T13:33:02.717479433Z" } }], user: { membership: { level: "LEVEL_INTERMEDIATE" } } },
  { usage: { Limit: 10, Used: 12, ResetTime: SOON }, limits: [{ detail: { Limit: 7 } }, { detail: { limit: 7, Remaining: 9, reset_at: "x" } }, { detail: 5 }, null], user: { membership: { level: "LEVEL_BARU" } } },
  { usage: { limit: 10, remaining: "", used: "x", reset_at: 0 }, user: { membership: { level: "LEVEL_" } } }, { usage: { limit: 0 }, limits: { a: 1 }, user: { membership: { level: "LEVEL_BASIC" } } }, { usage: { limit: 10, remaining: -5 }, user: { membership: { level: "LEVEL_ADVANCED" } } }, { usage: [], user: { membership: { level: "LEVEL_STANDARD" } } },
  failing(403, { code: "permission_denied", message: "Tidak boleh" }), failing(403, { details: [{ debug: { reason: "REASON_FEATURE_NO_PERMISSION" } }] }), failing(403, { details: [{ debug: { reason: "LAIN", localizedMessage: { message: "Pesan setempat" } } }], message: "x" }), failing(403, { message: "Please SUBSCRIBE first" }), failing(403, ""),
  failing(500, { details: [{ localizedMessage: { message: "p".repeat(150) } }] }), failing(400, { debug: { reason: "x" }, message: "Isi salah" }), failing(429, ""), failing(401, { message: "x" }),
];
const deepseek = [
  { is_available: true, balance_infos: [{ currency: "cny", total_balance: "110.00", granted_balance: "10.00", topped_up_balance: "100.00" }, { currency: "USD", totalBalance: 0 }] },
  { isAvailable: true, balance_infos: [{ currency: "USD", total_balance: -4 }, { currency: "" }, { currency: 5 }, null, { currency: "EUR", total_balance: "x" }] },
  { is_available: "true", balance_infos: [{ currency: "USD", total_balance: 1e21 }] }, { balance_infos: [] }, { balance_infos: "x" }, failing(400, "z".repeat(200)),
];
const synthetic = [
  { subscription: { limit: 135, requests: 27.5, renewsAt: "2030-01-01T00:00:00Z" } }, { subscription: { limit: "10", requests: "30", renewsAt: SOON } }, { subscription: { limit: 3, requests: 2 } }, { subscription: { limit: 0 } }, { subscription: [] }, { subscription: "x" }, { subscription: { limit: 3, requests: null, renewsAt: "besok" } },
];
const vercel = [{ balance: "4.5", total_used: "0.5" }, { balance: 0, total_used: 0 }, { balance: -1, total_used: 3 }, { balance: 7.77 }, { balance: "x", total_used: {} }];
const clinepass = [
  { data: { limits: [{ type: "monthly", percentUsed: 12.75, resetsAt: "2030-01-01T00:00:00Z" }, { type: "five_hour", percentUsed: "7", resetsAt: SOON }, { type: "five_hour", percentUsed: 8 }, { type: "weekly", percentUsed: 180, resetsAt: "x" }, { type: "lain" }, null] } },
  { data: { limits: [] } }, { data: { limits: "x" } }, { data: { limits: [{ type: "weekly" }] } }, failing(400, "salah"), failing(403, "x"),
];
const zed = [
  { id: 1, plan: { plan_v3: "zed_pro", subscription_period: { started_at: "2029-12-01T00:00:00Z", ended_at: "2030-01-01T00:00:00Z" }, usage: { edit_predictions: { used: 12, limit: "unlimited" }, model_requests: { used: 3, limit: { limited: 500 } } } } },
  { plan: { plan_v2: "zed_free", usage: { edit_predictions: { used: "2500", limit: { limited: 2000 } }, model_requests: { used: 0, limit: { limited: 0 } } }, trial_started_at: "2029-12-01T00:00:00Z" } },
  { plan: { plan: "zed_pro_trial", trialStartedAt: "x", hasOverdueInvoices: 1, subscriptionPeriod: { endedAt: SOON }, usage: { editPredictions: { used: -3, limit: " 40 " }, modelRequests: { used: 7 } } } },
  { plan_v3: " paket  BARU_sekali ", plan: { usage: { edit_predictions: {}, model_requests: { used: 5, limit: { unlimited: true } } }, subscription_period: { ended_at: "bukan" } } },
  { plan: { usage: { edit_predictions: { used: 1, limit: { Limited: 9 } }, model_requests: { used: 1, limit: "x" } } } }, { plan: "x" }, {},
  failing(400, { message: "Isi salah" }), failing(500, { error: { message: "Di dalam" } }), failing(500, { error: "Teks" }), failing(500, { error: { a: 1 } }), failing(502, "bukan json"), failing(503, ""),
];
const codex = [
  { plan_type: "plus", rate_limit: { limit_reached: false, primary_window: { used_percent: 12, reset_at: SOON }, secondary_window: { used_percent: 55.5, reset_at: SOON } }, code_review_rate_limit: { primary_window: { used_percent: 3 } }, additional_rate_limits: [{ limit_name: "GPT-5.3-Codex-Spark", rate_limit: { limit_reached: true, primary_window: { used_percent: 100, resets_at: `${SOON}` } } }], rate_limit_reset_credits: { available_count: 2 } },
  { summary: { plan: "pro" }, rate_limits: { primary: { percent_used: "7" }, secondary: { used_percent: 130, resetAt: "2030-01-01T00:00:00Z" } }, rate_limits_by_limit_id: { codex_review: { limit_reached: 1, secondary: {} }, spark: { rate_limit: {}, primary_window: { used_percent: 4 } } }, rate_limit_reset_credits: { available_count: "-1" } },
  { rate_limits_by_limit_id: { codex: { primary: { used_percent: 1 } } }, additional_rate_limits: [{ limit_name: "x" }] }, { additional_rate_limits: [{ metered_feature: "code_review", rate_limit: { primary_window: {} } }, null, { id: 5 }, { id: "spark-lain", primary: { used_percent: 2 } }] },
  { rate_limit: { primary_window: null }, rate_limits_by_limit_id: [], spark_rate_limit: "x" }, {}, { rate_limit: [], review_rate_limit: { rate_limit: null, primary: { used_percent: 9 } } },
];
const credits = [
  { available_count: 2, credits: [{ status: "available", granted_at: "2029-12-01T00:00:00Z", expires_at: SOON }, { grantedAt: SOON * 1000, expiresAt: "besok" }, null, { status: 5, granted_at: 0 }] }, { availableCount: "3" }, { available_count: -2, credits: {} },
  failing(500, { message: "Rusak" }), failing(400, { error: { a: 1 } }), failing(404, { detail: "Tidak ada" }), failing(403, { detail: "Token expired" }), failing(502, "bukan json"), failing(401, ""),
];
const consumed = [
  { code: "reset", windows_reset: 2, credit: { id: "c-1" } }, { windows_reset: "1" }, { code: "no_credit" }, { code: "nothing_to_reset", message: "Belum perlu" }, {}, { code: "reset", windows_reset: "x" },
  failing(400, { code: "salah", message: "Isi salah" }), failing(500, { message: "Rusak" }), failing(404, ""), failing(429, "bukan json"), failing(401, { detail: "Unauthorized" }), failing(403, { error: { a: 1 } }), failing(409, { code: "no_credit" }),
];
const ollama = [
  { limits: { session: { usage: 0.125 }, weekly: { usage: "0.5" }, monthly: { usage: 2 } } }, { limits: { session: { usage: "x" }, weekly: { usage: -1 }, monthly: { usage: 0.333 } } }, { limits: { monthly: { usage: 0.1 } } }, { limits: { session: { usage: null }, weekly: 5 } }, {}, { limits: "x" }, {}, {}, {}, {},
];
const me = [{ Plan: "pro", CreatedAt: "2025-01-31T10:20:30.5Z" }, { Plan: "FREE", CreatedAt: "2025-01-31T10:20:30.5Z" }, { Plan: "free", CreatedAt: "bukan" }, {}, { Plan: 5 }, "bukan json", failing(500, "x"), { Plan: "free" }, "null", {}];
const balance = [
  {}, {}, {}, { included: { session: { remaining_percent: 40.126, resets_at: "2030-01-01T00:00:00Z" }, weekly: { remaining_percent: null }, allowance_usd: 20, balance_usd: "3.337", period: { until: "2030-02-01T00:00:00Z" } }, purchased: { balance_usd: "12.5" } },
  { included: { session: {}, weekly: { remaining_percent: 140 }, allowance_usd: 0, balance_usd: 5 }, purchased: { balance_usd: 0 } }, failing(500, "x"), "bukan json", { included: { allowance_usd: 3 }, purchased: { balance_usd: "x" } }, "null", { included: { allowance_usd: 7, balance_usd: 9 } },
];

const LISTS = {
  "opencode.ai/inference/go/v1/usage": go, "opencode.ai/zen/v1/usage": go, "api.z.ai/api/monitor/usage/quota/limit": glm, "open.bigmodel.cn/api/monitor/usage/quota/limit": glm,
  "www.minimax.io/v1/token_plan/remains": minimax, "api.minimax.io/v1/api/openplatform/coding_plan/remains": minimax, "www.minimaxi.com/v1/api/openplatform/coding_plan/remains": minimax, "api.minimaxi.com/v1/api/openplatform/coding_plan/remains": minimax,
  "api.kimi.com/coding/v1/usages": kimi, "api.deepseek.com/user/balance": deepseek, "api.synthetic.new/v2/quotas": synthetic, "ai-gateway.vercel.sh/v1/credits": vercel, "api.cline.bot/api/v1/users/me/plan/usage-limits": clinepass, "cloud.zed.dev/client/users/me": zed,
  "chatgpt.com/backend-api/wham/usage": codex, "chatgpt.com/backend-api/wham/rate-limit-reset-credits": credits, "chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume": consumed,
  "ollama.com/api/usage": ollama, "ollama.com/api/me": me, "ollama.com/api/balance": balance,
};
export const PLACES = Object.keys(LISTS).map((at) => at.split("/")[0]);

export function planned({ host, url, key }) {
  const how = /^(?:workos:)?sk-q(\d{3}|[fgv]\d+|[a-z]+\d*)(?:-|$)/.exec(key)?.[1];
  const list = LISTS[`${host}${url.split("?")[0]}`];
  if (!how || !list) return null;
  if (/^\d/.test(how)) return says({ error: { message: `Ditolak ${how}` }, message: "Tidak boleh" }, Number(how));
  if (WORDS[how]) return WORDS[how];
  const [, kind, n] = /^([fgjv])(\d+)$/.exec(how) || [];
  if (!kind) return null;
  if (kind !== "j" && host.startsWith("www.")) return { f: says({}, 404), g: WORDS.gone, v: says({}, 500) }[kind];
  const answer = list[n] ?? {};
  return answer?.failing ? { ...says(answer.json, answer.failing) } : says(answer);
}

/** `make` holds what `cases.mjs` builds cases with. */
export function plans({ add, account, get, post, later, FAR }) {
  const node = (step) => ({ ...step, node: true });
  const HOW = ["200", "400", "401", "403", "404", "429", "500", ...Object.keys(WORDS)];
  const every = (list) => [...HOW.filter((h) => h !== "200"), ...list.map((_, n) => `j${n}`)];
  const one = (rows, id, how, more = {}) => {
    const made = account(id, `q${how}`, more);
    rows.connections.push(made);
    return `/api/usage/${made.id}`;
  };
  let n = 0;
  const signed = (how, more = {}) => ({ authType: "oauth", apiKey: undefined, accessToken: `sk-q${how}`, expiresAt: later(9000), email: "saya@contoh.id", ...more });
  const renewable = (how, to = "j0") => ({ refreshToken: `rt-${how}-q${to}-n${++n}` });
  const ZED = { providerSpecificData: { userId: 77, systemId: "sis-1" } };
  const OWN = { "opencode-go": go, "opencode-zen": go, glm, "glm-cn": glm, minimax, "minimax-cn": minimax, kimi, deepseek, synthetic, "vercel-ai-gateway": vercel, clinepass, ollama };

  for (const [id, list] of Object.entries(OWN)) add(`dashboard/plan/key/${id}`, (rows) => every(list).map((how) => get(one(rows, id, how))));
  for (const id of ["minimax", "minimax-cn"]) add(`dashboard/plan/second/${id}`, (rows) => ["f0", "g1", "v3", "f11", "g12", "v0", "g8"].map((how) => get(one(rows, id, how))));
  const SIGNED = { codex, kimi, clinepass, zed, glm, "glm-cn": glm };
  for (const [id, list] of Object.entries(SIGNED)) add(`dashboard/plan/signed-in/${id}`, (rows) => every(list).map((how) => get(one(rows, id, how, signed(how, id === "zed" ? ZED : {})))));
  // Those that say nothing about a plan, or want a key.
  add("dashboard/plan/others", (rows) => ["kilocode", "gitlab", "cline", "kimchi", "muse", "nous", "xai", "kimi-coding", "openai", "tak-ada", "ollama", "minimax", "vercel-ai-gateway", "deepseek", "synthetic", "opencode-go"].flatMap((id) => [signed("j0"), signed("j0", { expiresAt: later(-60) })].map((more) => get(one(rows, id, "j0", more)))));
  add("dashboard/plan/no-token", (rows) => ["codex", "kimi", "clinepass", "zed", "glm"].flatMap((id) => [{ accessToken: undefined }, { accessToken: "" }, { accessToken: undefined, expiresAt: later(-60) }, { accessToken: undefined, expiresAt: later(-60), refreshToken: `rt-bad-q200-n${++n}` }].map((more) => get(one(rows, id, "j0", signed("j0", { ...(id === "zed" ? ZED : {}), ...more }))))));
  add("dashboard/plan/keys-odd", (rows) => ["kimi", "deepseek", "ollama", "clinepass", "minimax", "vercel-ai-gateway", "synthetic", "opencode-zen", "glm"].flatMap((id) => [{ apiKey: "" }, { apiKey: undefined }, { apiKey: "  " }, { apiKey: " sk-qj0 " }].map((more) => get(one(rows, id, "j0", more)))));
  add("dashboard/plan/zed-odd", (rows) => [{}, { providerSpecificData: { userId: "u" } }, { providerSpecificData: { userId: "" } }, { ...ZED, accessToken: "  " }, { ...ZED, accessToken: " sk-qj0 " }].map((more) => get(one(rows, "zed", "j0", signed("j0", more)))));
  add("dashboard/plan/not-for", (rows) => [
    get("/api/usage/00000000-0000-4000-8000-999999999999"), get("/api/usage/tidak%2Fada"), get(one(rows, "groq", "j0")), get(one(rows, "deepseek", "j0", { authType: "cookie" })), get(one(rows, "deepseek", "j0", { authType: "api_key" })), get(one(rows, "zed", "j0")), get(one(rows, "codex", "j0")), get(one(rows, "kimi-coding", "j0")), get(one(rows, "deepseek", "j0", { isActive: 0 })),
    get(`${one(rows, "deepseek", "j0")}?force=1`), node(get(one(rows, "github", "j0", signed("j0")))), node(get(one(rows, "qwen", "j0", signed("j0")))), node(get(one(rows, "gemini", "j0", signed("j0")))), node({ method: "OPTIONS", path: one(rows, "deepseek", "j0") }),
  ]);
  add("dashboard/plan/far", (rows) => ({ settings: { requireLogin: true }, steps: ["", "/codex-reset-credits"].map((end) => node(get(`${one(rows, "codex", "j0", signed("j0"))}${end}`, FAR))) }));
  add("dashboard/plan/proxied", (rows) => [
    { connectionProxyEnabled: true, connectionProxyUrl: "http://127.0.0.1:1" }, { connectionProxyEnabled: true, connectionProxyUrl: "bukan alamat" }, { connectionProxyEnabled: false, connectionProxyUrl: "http://127.0.0.1:1" }, { proxyPoolId: "tak-ada" }, { proxyPoolId: "__none__" },
  ].flatMap((providerSpecificData) => [get(one(rows, "deepseek", "j0", { providerSpecificData })), get(one(rows, "codex", "j0", signed("j0", { providerSpecificData })))]));

  // ── tokens at their end ───────────────────────────────────────────────────
  for (const id of ["codex", "kimi", "clinepass", "zed", "kimi-coding", "cline", "xai", "nous"]) {
    const more = id === "zed" ? ZED : {};
    add(`dashboard/plan/renewed/${id}`, (rows) => ["ok", "kept", "endless", "words", "bad", "e500", "gone", "id"].flatMap((how) => [60, -60, 9000].map((s) => get(one(rows, id, "401", signed("401", { ...more, expiresAt: later(s), ...renewable(how) }))))));
    add(`dashboard/plan/renewed-in-vain/${id}`, (rows) => ["401", "500", "gone"].flatMap((to) => [60, 9000].map((s) => get(one(rows, id, "401", signed("401", { ...more, expiresAt: later(s), ...renewable("ok", to) }))))));
  }
  add("dashboard/plan/again", (rows) => ["codex", "kimi", "clinepass"].flatMap((id) => { const at = one(rows, id, "401", signed("401", { expiresAt: later(-60), ...renewable("ok") })); const lost = one(rows, id, "401", signed("401", { expiresAt: later(-60), ...renewable("bad") })); return [at, at, lost, lost].map((p) => get(p)); }));

  // ── the resets of Codex ───────────────────────────────────────────────────
  const END = "/codex-reset-credits";
  const both = (at) => [get(`${at}${END}`), post(`${at}${END}`, {})];
  add("dashboard/plan/resets/known", (rows) => every(credits).map((how) => get(`${one(rows, "codex", how, signed(how))}${END}`)));
  add("dashboard/plan/resets/used", (rows) => every(consumed).map((how) => post(`${one(rows, "codex", how, signed(how))}${END}`, {})));
  add("dashboard/plan/resets/tokens", (rows) => ["j0", "404"].flatMap((how) => both(one(rows, "codex", how, { ...signed(how), authType: "access_token", expiresAt: later(-60), ...renewable("ok") }))));
  add("dashboard/plan/resets/account", (rows) => [{ workspaceId: "ws", accountId: "ac" }, { accountId: 5 }, { chatgptAccountId: "cg" }, {}].flatMap((providerSpecificData) => both(one(rows, "codex", "j0", signed("j0", { providerSpecificData })))));
  add("dashboard/plan/resets/not-for", (rows) => [
    ...both("/api/usage/00000000-0000-4000-8000-999999999999"), ...both(one(rows, "kimi", "j0", signed("j0"))), ...both(one(rows, "codex", "j0")), ...both(one(rows, "codex", "j0", signed("j0", { accessToken: undefined }))), ...both(one(rows, "codex", "j0", signed("j0", { accessToken: undefined, expiresAt: later(-60) }))),
    ...["", "{", "[]", "null"].map((raw) => ({ method: "POST", path: `${one(rows, "codex", "j0", signed("j0"))}${END}`, raw })), { method: "POST", path: `${one(rows, "codex", "j0", signed("j0"))}${END}` },
  ]);
  for (const how of ["ok", "bad", "e500", "gone"]) add(`dashboard/plan/resets/renewed/${how}`, (rows) => [60, 9000].flatMap((s) => ["401", "j10", "j6"].flatMap((was) => ["j0", "401"].flatMap((to) => { const fresh = () => one(rows, "codex", was, signed(was, { expiresAt: later(s), ...renewable(how, to) })); return [both(fresh())[0], both(fresh())[1]]; }))));
  add("dashboard/plan/resets/claude", (rows) => ["/api/usage/00000000-0000-4000-8000-999999999999", one(rows, "kimi", "j0", signed("j0")), one(rows, "claude", "j0")].flatMap((at) => [post(`${at}/claude-reset`, { grantId: "g" }), { method: "POST", path: `${at}/claude-reset`, raw: "{" }]));
}
