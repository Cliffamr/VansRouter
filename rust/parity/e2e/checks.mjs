// Whether accounts and keys work, and which models they offer: what the
// providers answer, and the cases.
//
// A key is `sk-k<how>`: a status, or one of the words below.
import fs from "node:fs";

const read = (path) => fs.readFileSync(new URL(path, import.meta.url), "utf8");
/** Providers Node talks to. */
const IN_NODE = new Set([...JSON.parse(read("../../crates/core/data/nodeOnly.json")), ...[.../const IN_NODE[^[]*&?\[([^;]*)\];/.exec(read("../../crates/gateway/src/executor.rs"))[1].matchAll(/"([\w-]+)"/g)].map((m) => m[1])]);

const LIST = [
  { id: "m-1", name: "Satu", context_length: 128000, pricing: { prompt: "0", completion: "0" }, extra: { a: 1 } },
  { id: "nousresearch/hermes-4", name: "", description: "Baik", top_provider: { context_length: 262144, max_completion_tokens: 8192 }, pricing: { prompt: 0, completion: "0.0" } },
  { id: " spasi ", context_length: "300000", architecture: { output_modalities: ["text", "image"] }, pricing: { prompt: "0", completion: "0" } },
  { id: "gambar", name: "Gambar", architecture: { output_modalities: ["image"] }, context_length: 1.5 },
  { slug: "gpt-6", display_name: "GPT 6" }, { id: "gpt-6-review" }, { id: "gambar-2", type: "image" }, { model: "text-embedding-9", displayName: "Embed" }, { name: "cuma-nama" }, { id: "" }, {},
];
const FREE = [
  { id: "big-pickle" }, { id: "nemotron-3-ultra-free" }, { id: "nvidia/nemotron-3-ultra-550b-a55b", name: "x" }, { id: "z-ai/glm-5.2" }, { id: "mimo-v2" }, { id: "x/y", name: "Xiaomi MiMo" }, { id: 5 }, { id: "mahal", name: "Mahal", pricing: { prompt: "0.1", completion: "0" }, context_length: 900000 },
  { id: "kecil", pricing: { prompt: "0", completion: "0" }, context_length: 199999 }, { id: "a/besar", name: "Besar", pricing: { prompt: "0", completion: "0" }, context_length: 200000 }, { id: "a/raksasa", name: "Raksasa", pricing: { prompt: "0", completion: "0" }, context_length: 1000000 },
  { id: "gratis", name: "Gratis", isFree: true, context_length: 5 }, { id: "gratis-2", isFree: true }, { id: "bohong", isFree: "ya" },
];
const good = (json, headers) => ({ status: 200, json, headers: { "content-type": "application/json", ...headers } });
const ANSWERS = {
  models: good({ models: LIST }), results: good({ results: LIST }), list: good(LIST), object: good({ data: { a: 1 } }), empty: good({ data: [] }), nothing: good({}), null: good("null"), text: good("bukan json"), number: good("5"),
  gone: { gone: true }, silent: { silent: true }, moved: { status: 302, json: "", headers: { location: "https://api.openai.com/v1/pindah" } },
  // The words Amazon uses.
  denied: { status: 403, json: { message: "not authorized to perform" }, headers: { "x-amzn-errortype": "AccessDeniedException" } }, unknown: { status: 403, json: { message: "The security token is invalid." }, headers: { "x-amzn-errortype": "UnrecognizedClientException:http://x" } },
  quiet: { status: 403, json: "", headers: { "x-amzn-errortype": "ExpiredTokenException" } },
};
const VECTOR = { data: [{ embedding: [0.1, 0.2, 0.3] }] };
export function checked({ method, host, url, key }) {
  if (host === "models.contoh.id") return ANSWERS[url.slice(1)] || (url === "/semua" ? good({ data: FREE }) : url === "/langsung" ? good(FREE) : url === "/kode" ? good({ minimax: 1, data: [{ providers: [{ providerId: "x" }, { providerId: "minimax", config: { models: { "MiniMax-M3": { name: "M3", limit: { context: 1000000 } }, "m-2": { limit: { context: "200000" } }, " ": {}, "m-1": null, "m-0": {} } } }] }] }) : { status: 404, json: {} });
  if (host === "api.kilo.ai" && url === "/api/gateway/models") return good({ data: FREE });
  const how = /^sk-k(\d+|[a-z]+)(?:-(\d+|[a-z]+))?(?:-.*)?$/.exec(key);
  if (!how) return null;
  // `sk-k<list>-<chat>`: another answer for the second question.
  const [, first, then] = how;
  const script = method === "POST" && then ? then : first;
  if (ANSWERS[script]) return ANSWERS[script];
  const status = Number(script);
  if (!status) return null;
  if (status > 299) return { status, json: { error: { message: `Ditolak ${status}` }, message: "Tidak boleh" } };
  return { status, json: method === "GET" ? { data: LIST } : /embeddings$/.test(url) ? VECTOR : { id: "x" } };
}

/** `make` holds what `cases.mjs` builds cases with. */
export function checks({ add, account, compatible, key, get, post, later, FAR, models, aliases, PSD, PROVIDERS, REGISTRY, serviceAccount }) {
  const node = (step) => ({ ...step, node: true });
  const where = (id, step) => (IN_NODE.has(id) ? node(step) : step);
  const STATUSES = ["200", "400", "401", "402", "403", "404", "429", "500", "gone", "moved"];
  const ALL = [...new Set([...REGISTRY.map((e) => e.id), ...Object.keys(PROVIDERS)])];
  // Asked by Node with things that differ each time.
  const QUIET = new Set(["grok-web", "perplexity-web", "muse-spark-web", "commandcode", "qoder", "qoder-cn", "agentrouter", "cursor", "kiro", "zcode"]);
  const TRIED = ALL.filter((id) => !QUIET.has(id));
  const EXTRA = { ...PSD, "xiaomi-tokenplan": { region: "sgp" }, bedrock: undefined };
  const isAws = (id) => /^bedrock/.test(id);
  const psd = (id, how) => (isAws(id) ? { accessKeyId: `AKIAsk-k${how}`, region: "us-east-1" } : EXTRA[id]);

  // ── keys ──────────────────────────────────────────────────────────────────
  const KEY = "/api/providers/validate";
  const validate = (id, how, more = {}) => post(KEY, { provider: id, apiKey: `sk-k${how}`, ...(psd(id, how) ? { providerSpecificData: psd(id, how) } : {}), ...more });
  for (const id of TRIED) add(`dashboard/check/key/${id}`, () => STATUSES.map((s) => where(id, validate(id, s))));
  for (const id of ["llm7", "opencode-zen", "novita", "zai", "sensenova"].filter((id) => ALL.includes(id))) add(`dashboard/check/key-twice/${id}`, () => ["404-200", "404-401", "500-403", "gone-200", "gone-gone", "404-500"].map((s) => where(id, validate(id, s))));
  add("dashboard/check/key-names", () => [
    ...["ds", "cc-tidak-ada", "tak-ada", "openai-compatible-x", "anthropic-compatible-x", "custom-embedding-x", "gemini-cli-x"].map((provider) => post(KEY, { provider, apiKey: "sk-k200" })),
    ...[{}, { provider: "openai" }, { provider: "openai", apiKey: "" }, { provider: "openai", apiKey: null }, { apiKey: "sk-k200" }, { provider: "", apiKey: "sk-k200" }, { provider: "ollama-local" }, { provider: "ollama-local", apiKey: "" }, { provider: "searxng" }, { provider: "azure", apiKey: "sk-k200" }, { provider: "cloudflare-ai", apiKey: "sk-k200" }, { provider: "cloudflare-ai", apiKey: "sk-k200", providerSpecificData: { accountId: 5 } }].map((b) => post(KEY, b)),
    ...[{ provider: "openai", apiKey: 5 }, { provider: "openai", apiKey: "sk-k200", providerSpecificData: "x" }].map((b) => node(post(KEY, b))),
    ...["", "{", "[]", "null", "5"].map((raw) => node({ method: "POST", path: KEY, raw })),
  ]);
  add("dashboard/check/key-aws", () => [
    ...["denied", "unknown", "quiet", "nothing"].map((s) => validate("bedrock", s)),
    ...[{}, { providerSpecificData: { region: "di sini" } }, { providerSpecificData: { region: "eu-west-1", accessKeyId: "AKIAsk-k200" } }, { providerSpecificData: { region: "us-east-1" } }].map((more) => validate("bedrock", "200", more)),
  ]);
  add("dashboard/check/key-vertex", () => ["vertex", "vertex-partner"].flatMap((provider) => [serviceAccount("k200"), JSON.stringify({ type: "service_account", client_email: "x" }), "{}", "sk-k200", "sk-k401"].map((apiKey) => post(KEY, { provider, apiKey }))));
  add("dashboard/check/key-servers", (rows) => ["chat", "claude"].flatMap((kind) => { const { id } = compatible(rows, kind, []); return ["200", "401", "403", "404", "500", "gone"].map((s) => validate(id, s)); }));
  add("dashboard/check/key-embedding", (rows) => {
    rows.nodes.push({ id: "custom-embedding-uji", type: "custom-embedding", name: "Embed", data: { prefix: "emb", baseUrl: "http://127.0.0.1:MOCK/v1/" } });
    return ["200", "401", "403", "404-200", "404-401", "500-403", "500-404", "gone", "404-gone"].map((s) => validate("custom-embedding-uji", s));
  });
  add("dashboard/check/key-slow", () => ["groq", "exa"].map((id) => validate(id, "silent")));

  // ── servers of the user's own ─────────────────────────────────────────────
  const NODE = "/api/provider-nodes/validate";
  const HERE = "http://127.0.0.1:MOCK/v1";
  add("dashboard/check/node", () => ["openai-compatible", "anthropic-compatible", "custom-embedding", undefined, "lain"].flatMap((type) => [
    ...["200", "401", "403", "404", "500", "gone", "404-200", "404-400", "404-401", "404-404", "404-500", "500-429", "200-text", "200-empty", "200-404", "404-gone"].flatMap((s) => [{}, { modelId: " m-1 " }].map((more) => post(NODE, { type, baseUrl: HERE, apiKey: `sk-k${s}`, ...more }))),
  ]));
  add("dashboard/check/node-addresses", () => [
    ...["", "x", "ftp://a", "http://127.0.0.1:20999/v1", "https://tidak.ada.invalid/v1", `${HERE}/`, `${HERE}/messages`, "http://127.0.0.1:MOCK", " http://127.0.0.1:MOCK/v1/messages/ "].flatMap((baseUrl) => ["openai-compatible", "anthropic-compatible", "custom-embedding"].map((type) => post(NODE, { type, baseUrl, apiKey: "sk-k200", modelId: "m" }))),
    ...[{}, { baseUrl: HERE }, { apiKey: "x" }].map((b) => post(NODE, b)), ...[{ baseUrl: 5, apiKey: "x" }].map((b) => node(post(NODE, b))),
  ]);
  add("dashboard/check/node-far", () => ({ settings: { requireLogin: false }, steps: [HERE, "http://localhost:1/v1", "http://192.168.1.5/v1", "http://10.0.0.1", "http://[::1]/v1", "file:///etc/passwd"].map((baseUrl) => post(NODE, { type: "openai-compatible", baseUrl, apiKey: "sk-k200" }, FAR)) }));

  // ── accounts ──────────────────────────────────────────────────────────────
  const one = (rows, id, how, more = {}) => {
    const made = account(id, `k${how}`, { ...more, providerSpecificData: { ...psd(id, how), ...more.providerSpecificData } });
    rows.connections.push(made);
    return `/api/providers/${made.id}`;
  };
  const test = (at) => ({ method: "POST", path: `${at}/test` });
  for (const id of TRIED) add(`dashboard/check/account/${id}`, (rows) => STATUSES.map((s) => where(id, test(one(rows, id, s)))));
  let n = 0;
  const renewable = (how, to = "200") => ({ refreshToken: `rt-${how}-k${to}-n${++n}` });
  const signed = (how, more = {}) => ({ authType: "oauth", apiKey: undefined, accessToken: `sk-k${how}`, expiresAt: later(9000), email: "saya@contoh.id", ...more });
  for (const id of ["codex", "kilocode", "gitlab", "cline", "clinepass", "kimchi", "muse", "nous", "xai", "kimi", "kimi-coding", "openai"]) {
    add(`dashboard/check/signed-in/${id}`, (rows) => STATUSES.filter((s) => id !== "codex" || s !== "moved").map((s) => test(one(rows, id, s, signed(s)))));
    // `rt-<how>-<script>`: the new token is `sk-<script>-…`.
    add(`dashboard/check/renewed/${id}`, (rows) => ["ok", "kept", "endless", "words", "bad", "e500", "gone", "id"].flatMap((how) => [60, -60, 9000].map((s) => test(one(rows, id, "401", signed("401", { expiresAt: later(s), ...renewable(how) }))))));
    add(`dashboard/check/renewed-in-vain/${id}`, (rows) => ["401", "500", "gone"].flatMap((to) => [60, 9000].map((s) => test(one(rows, id, "401", signed("401", { expiresAt: later(s), ...renewable("ok", to) }))))));
  }
  add("dashboard/check/odd", (rows) => [
    test("/api/providers/00000000-0000-4000-8000-999999999999"), test(one(rows, "kilocode", "200", signed("200", { accessToken: undefined }))), test(one(rows, "codex", "200", signed("200", { accessToken: "" }))), test(one(rows, "deepseek", "200", { authType: "cookie" })),
    test(one(rows, "deepseek", "200", { apiKey: undefined })), test(one(rows, "tak-ada", "200")), test(one(rows, "azure", "200", { providerSpecificData: { azureEndpoint: undefined } })), test(one(rows, "cloudflare-ai", "200", { providerSpecificData: { accountId: "" } })),
    test(one(rows, "llm7", "200", { providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/v1/" } })), test(one(rows, "deepseek", "200", { isActive: 0 })), { ...test(one(rows, "groq", "200")), raw: "bukan json" }, { ...test(one(rows, "groq", "200")), body: { a: 1 } },
  ]);
  add("dashboard/check/servers", (rows) => ["chat", "responses", "claude"].flatMap((kind) => { compatible(rows, kind, ["k200", "k401", "k403", "k404", "kgone", ["k200", { providerSpecificData: { baseUrl: "" } }], ["k200", { defaultModel: "m-9", providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/v1/messages/" } }]]); return rows.connections.slice(-7).map((c) => test(`/api/providers/${c.id}`)); }));
  add("dashboard/check/proxied", (rows) => [
    { connectionProxyEnabled: true, connectionProxyUrl: "http://127.0.0.1:1" }, { connectionProxyEnabled: true, connectionProxyUrl: "bukan alamat" }, { connectionProxyEnabled: true, connectionProxyUrl: "" }, { connectionProxyEnabled: false, connectionProxyUrl: "http://127.0.0.1:1" },
    { connectionProxyEnabled: true, connectionProxyUrl: "ftp://127.0.0.1:1" }, { proxyPoolId: "tak-ada" },
  ].map((providerSpecificData) => test(one(rows, "deepseek", "200", { providerSpecificData }))));
  const BATCH = "/api/providers/test-batch";
  const several = (rows) => {
    for (const [id, how] of [["deepseek", "200"], ["deepseek", "401"], ["groq", "500"], ["searxng", "200"], ["tak-ada", "200"]]) one(rows, id, how, { priority: rows.connections.length + 1 });
    one(rows, "kilocode", "200", signed("200")), one(rows, "xai", "200", signed("200")), one(rows, "deepseek", "200", { isActive: 0 }), one(rows, "groq", "200", { authType: "" }), one(rows, "groq", "200", { authType: "cookie", name: "" , email: null });
    compatible(rows, "chat", ["k200", "k401"]), compatible(rows, "claude", ["k200"]);
  };
  add("dashboard/check/batch", (rows) => { several(rows); return [...["oauth", "free", "apikey", "compatible", "all", "lain", "", "cookie"].map((mode) => post(BATCH, { mode })), post(BATCH, {}), ...["deepseek", "tak-pernah", ""].map((providerId) => post(BATCH, { mode: "provider", providerId })), post(BATCH, { mode: "oauth", providerId: "x" })]; });

  // ── models ────────────────────────────────────────────────────────────────
  const offers = (at) => get(`${at}/models`);
  for (const id of TRIED) add(`dashboard/check/models/${id}`, (rows) => ["200", "models", "401", "gone"].map((s) => where(id, offers(one(rows, id, s)))));
  for (const id of ["deepseek", "gemini", "openrouter", "nous", "anthropic", "kimchi", "muse", "ollama-local", "novita", "alicode"].filter((id) => ALL.includes(id))) {
    add(`dashboard/check/models-shapes/${id}`, (rows) => ["results", "list", "object", "empty", "nothing", "null", "text", "number", "500"].map((s) => where(id, offers(one(rows, id, s)))));
  }
  for (const id of ["codex", "cline", "kilocode", "gitlab", "kimchi", "muse", "nous", "xai", "kimi", "openai"]) {
    add(`dashboard/check/models-signed-in/${id}`, (rows) => ["200", "models", "empty", "401", "500", "text"].flatMap((s) => [{}, renewable("ok"), renewable("bad")].map((more) => offers(one(rows, id, s, signed(s, more))))));
  }
  add("dashboard/check/models-odd", (rows) => [
    offers("/api/providers/00000000-0000-4000-8000-999999999999"), offers(one(rows, "tak-ada", "200")), offers(one(rows, "deepseek", "200", { apiKey: undefined })), offers(one(rows, "codex", "200", signed("200", { accessToken: undefined }))), offers(one(rows, "novita", "200", { apiKey: "" })),
    offers(one(rows, "deepseek", "200", { providerSpecificData: { copilotToken: "sk-k401" } })), offers(one(rows, "deepseek", "200", { accessToken: "sk-k401" })),
  ]);
  add("dashboard/check/models-servers", (rows) => ["chat", "claude"].flatMap((kind) => { compatible(rows, kind, ["k200", "kmodels", "kresults", "kempty", "knull", "k401", "kgone", ["k200", { providerSpecificData: { baseUrl: "" } }], ["k200", { providerSpecificData: { baseUrl: "http://127.0.0.1:MOCK/v1/messages/" } }]]); return rows.connections.slice(-9).map((c) => offers(`/api/providers/${c.id}`)); }));

  // ── a word to a model ─────────────────────────────────────────────────────
  const PING = "/api/models/test";
  const kindOf = (m) => m.kind || m.type || "llm";
  const first = (id, kind) => (models[aliases.idToAlias?.[id] || id] || []).find((m) => kindOf(m) === kind)?.id;
  for (const script of ["ok", "tools", "think", "empty", "e400", "e401", "e429", "e500", "html", "plain", "nobody", "badjson", "cut0", "reset0", "nousage"]) {
    add(`dashboard/check/ping/${script}`, (rows) => { const { prefix } = compatible(rows, "chat", [script]); return [{ model: `${prefix}/m-1` }, { model: `${prefix}/m-1`, kind: "llm" }].map((b) => post(PING, b)); });
    for (const [kind, id] of [["embedding", "openai"], ["image", "openai"], ["stt", "groq"]]) add(`dashboard/check/ping-${kind}/${script}`, (rows) => { rows.connections.push(account(id, script)); return [post(PING, { model: `${id}/${first(id, kind)}`, kind })]; });
  }
  add("dashboard/check/ping-odd", (rows) => {
    const { prefix } = compatible(rows, "chat", ["ok"]);
    key(rows, "sk-mati", { isActive: 0 }); key(rows, "sk-hidup");
    return { settings: { requireApiKey: true }, steps: [...[{}, { model: "" }, { model: "tak-ada/m" }, { model: "nama" }, { model: `${prefix}/m`, kind: "lain" }, { model: "openai/x", kind: "systemone" }].map((b) => post(PING, b))] };
  });
  add("dashboard/check/ping-all", (rows) => [["deepseek", "ok"], ["cerebras", "e401"], ["tak-ada", "ok"], ["cohere", "ok"]].map(([id, how]) => { rows.connections.push(account(id, how)); return post(`/api/providers/${rows.connections.at(-1).id}/test-models`, {}); }));
  add("dashboard/check/ping-all-servers", (rows) => { compatible(rows, "chat", ["ok"]); return [post(`/api/providers/${rows.connections.at(-1).id}/test-models`, {}), post("/api/providers/00000000-0000-4000-8000-999999999999/test-models", {})]; });

  // ── lists for everybody ───────────────────────────────────────────────────
  const SUGGESTED = "/api/providers/suggested-models";
  const TYPES = ["openrouter-free", "opencode-free", "opencode-go", "mimo-free", "minimax-code", "nvidia-free", "nous-free"];
  add("dashboard/check/suggested", () => [
    ...TYPES.flatMap((type) => ["semua", "langsung", "kode", "nothing", "null", "text", "gone", "moved", "number", "lain"].map((page) => ({ ...get(SUGGESTED), query: { url: `https://models.contoh.id/${page}`, type } }))),
    ...[{}, { url: "https://models.contoh.id/semua" }, { type: "nous-free" }, { url: "https://models.contoh.id/semua", type: "lain" }, { url: "bukan alamat", type: "nous-free" }, { url: "http://127.0.0.1:MOCK/v1/models", type: "nous-free" }].map((query) => ({ ...get(SUGGESTED), query })),
    node({ ...get(SUGGESTED), query: { url: "https://models.contoh.id/semua", type: "constructor" } }),
  ]);
  add("dashboard/check/kilo", () => [get("/api/providers/kilo/free-models"), get("/api/providers/kilo/free-models")]);
}
