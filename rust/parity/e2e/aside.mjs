// Dashboard calls Node used to answer because it knows a part of the answer, or
// because it refuses strangers.
const EVENT = (ago, more = {}) => JSON.stringify({ ts: Date.now() - ago * 3600e3, provider: "claude", model: "claude-opus-4-6", ...more });
const DONE = { applied: true, tokensBeforeEst: 900, tokensAfterEst: 317, tokensSavedEst: 583, imageCount: 2, durationMs: 41.5 };

const LISTED = (input, context, output, more = {}) => ({ name: "é 😀", modalities: input && { input, output: ["text"] }, limit: { context, output }, ...more });
const LIST = {
  zai: { id: "zai", models: { "glm-4.6v": LISTED(["text", "image"], 5000, 100), "Org/GLM-5:free": LISTED(["pdf", "x"], 0, null, { reasoning: true }) } },
  openai: { models: { "gpt-5": LISTED(["audio", "video"], 12345, 678, { reasoning: false }), "gpt-5.1": {}, x: null } }, kosong: null, rumah: { models: { "a/b/c": LISTED(["image"]) } },
};
/** What models.dev answers, one after the other. */
export function catalog({ host, headers }, nth) {
  // The free models are asked for there as well, in another way.
  if (host !== "models.dev" || headers.accept !== "application/json") return null;
  const turns = [{ status: 500, json: { error: "x" } }, { status: 200, json: LIST, headers: { etag: '"a1"' } }, { status: 304, json: "" }, { status: 200, json: "bukan json" }, { status: 200, json: { rumah: LIST.rumah } }, { status: 304, json: "" }];
  return { ...turns[Math.min(nth("models.dev"), turns.length - 1)], seen: headers["if-none-match"] };
}

export function aside({ add, builtin, get, post, FAR, session, CLI }) {
  const signed = { cookie: `auth_token=${session()}` };
  const LOGIN = { settings: { requireLogin: true } };

  // ── who may come in ─────────────────────────────────────────────────────────
  const WHERE = [
    "/api/keys", "/api/keys/", "/api//keys", "/api/./keys", "/api/x/../keys", "/api/%2e%2e/keys", "/api/tak-ada", "/api/Keys", "/api", "/api/",
    "/api/shutdown", "/api/settings/database", "/api/version/shutdown", "/api/version/update", "/api/mcp/x/sse", "/api/tunnel/enable", "/api/tunnel/disable", "/api/tunnel/status",
    "/api/tunnel/tailscale-install", "/api/tunnel/tailscale-check", "/api/oauth/cursor/auto-import", "/api/oauth/zed/auto-import", "/api/auth/reset-password", "/api/auth/check",
    "/api/cli-tools/cowork-settings", "/api/cli-tools/antigravity-mitm", "/api/cli-tools/antigravity-mitm/alias", "/api/headroom/start", "/api/headroom/status",
    "/api/headroom/proxy/dashboard", "/api/headroom/proxy/dashboard/static/a.js", "/api/headroom/proxy/dashboard/static/.a", "/api/headroom/proxy/v1/compress", "/api/headroom/proxy",
    "/api/health", "/api/healthy", "/api/settings/require-login", "/api/auth/status", "/api/usage/stream", "/api/translator/console-logs/stream", "/api/pxpipe/health",
  ];
  const any = (s) => ({ ...s, any: true });
  // Those that go on for ever, or change this machine, are only asked for by strangers.
  const RISKY = /stream|sse|tailscale|tunnel\/|auto-import|update|antigravity|reset-password|cowork/;
  add("dashboard/aside/stranger", () => ({ ...LOGIN, steps: WHERE.flatMap((p) => [get(p, FAR), get(p)]).map(any) }));
  add("dashboard/aside/stranger-post", () => ({ ...LOGIN, steps: WHERE.map((p) => any(post(p, {}, FAR))) }));
  add("dashboard/aside/stranger-open", () => ({ settings: { requireLogin: false }, steps: WHERE.filter((p) => !RISKY.test(p)).flatMap((p) => [get(p, FAR), get(p)]).map(any) }));
  add("dashboard/aside/signed-from-afar", () => ({ ...LOGIN, steps: WHERE.filter((p) => !RISKY.test(p) || /tunnel\/(en|dis)able|reset|mitm$/.test(p)).map((p) => any(get(p, { ...FAR, ...signed }))) }));
  add("dashboard/aside/signs", () => ({ ...LOGIN, steps: [
    { "x-9r-cli-token": "salah" }, { cookie: "auth_token=salah" }, { cookie: "auth_token=" }, { "x-9r-real-ip": "127.0.0.1", ...FAR }, { host: "router.contoh.id" }, { origin: "https://situs.example" },
    { "x-forwarded-for": "203.0.113.9, 127.0.0.1" }, { "cf-connecting-ip": "203.0.113.7" }, { ...FAR, host: "localhost:20128" },
  ].flatMap((h) => [get("/api/keys", h), post("/api/tunnel/enable", {}, h), get("/api/settings/database", h), { method: "PATCH", path: "/api/settings", headers: h, body: { x: 1 } }]).map(any) }));

  // ── tunnels ─────────────────────────────────────────────────────────────────
  // Node remembers its answer for three seconds.
  const STATUS = { ...get("/api/tunnel/status"), late: 3100 };
  for (const [name, state, settings] of [
    ["none", {}, {}], ["known", { "tunnel/state.json": { shortId: "ab12cd", tunnelUrl: "https://a-b.trycloudflare.com" } }, { tailscaleUrl: "https://mesin.ts.net" }],
    ["odd", { "tunnel/state.json": "bukan json" }, { tunnelEnabled: "ya", tailscaleEnabled: 1, tailscaleUrl: null }],
  ]) add(`dashboard/aside/tunnel/${name}`, () => ({ files: state, settings: { tunnelEnabled: false, tailscaleEnabled: false, tailscaleUrl: "", ...settings }, steps: [STATUS] }));

  // ── PXPIPE ──────────────────────────────────────────────────────────────────
  const all = ["status", "stats", "stats?limit=2", "stats?limit=x", "stats?limit=0", "stats?limit=9999", "logs", "logs?limit=1", "health"].map((p) => get(`/api/pxpipe/${p}`)).concat(post("/api/pxpipe/health", {}));
  const AT = "pxpipe/node_modules/pxpipe-proxy";
  const LIBRARY = { [`${AT}/dist/core/library.js`]: "export const x = 1;\n" };
  const px = (name, files, settings = {}) => add(`dashboard/aside/pxpipe/${name}`, () => ({ files, settings, steps: all }));
  px("none", {});
  px("settings", {}, { pxpipeAutoInstall: true, pxpipeMinChars: 5, pxpipeTimeoutMs: "9" });
  px("library-only", LIBRARY);
  px("package-only", { [`${AT}/package.json`]: { version: "1.2.3" } });
  for (const [name, text] of Object.entries({ usual: { version: "1.2.3" }, unnamed: {}, broken: "{", nothing: "null" })) {
    add(`dashboard/aside/pxpipe/there-${name}`, () => ({ files: { ...LIBRARY, [`${AT}/package.json`]: text }, steps: all.slice(0, 1).concat(all.slice(-1).map(any)) }));
  }
  const EVENTS = [EVENT(900, DONE), EVENT(200, DONE), EVENT(100, { applied: false, reason: "timeout" }), EVENT(50, { applied: false, reason: "too_small" }), "rusak{", "", EVENT(30, DONE), EVENT(20, { ...DONE, tokensBeforeEst: 0 }), EVENT(3, { applied: false, reason: "transform_error" }), EVENT(1, DONE), EVENT(2, { applied: true })];
  px("events", { "pxpipe/events.jsonl.1": `${EVENTS.slice(0, 4).join("\n")}\n`, "pxpipe/events.jsonl": EVENTS.slice(4).join("\n"), "pxpipe/install.log": `\r\n[2026] npm install\r\n\nselesai\n${Array.from({ length: 230 }, (_, i) => `baris ${i}`).join("\n")}\n` });
  add("dashboard/aside/pxpipe/odd-events", () => ({ files: { "pxpipe/events.jsonl": `null\n${EVENT(1)}` }, steps: ["stats", "logs"].map((p) => any(get(`/api/pxpipe/${p}`))) }));

  // ── what models.dev knows ───────────────────────────────────────────────────
  const [SYNC, now] = ["/api/models/catalog-sync", (more = {}) => ({ method: "POST", path: "/api/models/catalog-sync", ...more })];
  add("dashboard/aside/catalog", () => ({ files: {}, steps: [get(SYNC), now(), get(SYNC), now({ body: {} }), get(SYNC), get("/api/models"), now({ raw: "{" }), get(SYNC), now(), get(SYNC), now(), get(SYNC), now(), get(SYNC)] }));

  // Two models that get other limits and abilities from it.
  const KNOWN = { v: 2, etag: null, syncedAt: 1, models: { "deepseek:deepseek-chat": { vision: true, pdf: true }, "deepseek:deepseek-reasoner": { audioInput: true } }, providers: { deepseek: { "deepseek-chat": { maxOutput: 50, contextWindow: 1000 }, "deepseek-reasoner": { maxOutput: 777 } } } };
  const SEE = [{ role: "user", content: [{ type: "text", text: "lihat" }, { type: "image_url", image_url: { url: "data:image/png;base64,iVBORw0KGgo=" } }, { type: "file", file: { filename: "a.pdf", file_data: "data:application/pdf;base64,JVBERi0=" } }] }];
  for (const [name, files] of [["synced", { "model-catalog.json": KNOWN }], ["broken", { "model-catalog.json": "{" }], ["none", {}]]) {
    add(`models/catalog/${name}`, (rows) => {
      builtin(rows, "deepseek", ["ok"]);
      const say = (path, model) => post(path, { model: `deepseek/${model}`, max_tokens: 99999, messages: SEE });
      return { files, steps: [...["deepseek-chat", "deepseek-reasoner"].flatMap((m) => [say("/v1/chat/completions", m), say("/v1/messages", m)]), get("/v1/models"), get("/v1/models/info?id=deepseek/deepseek-chat"), get("/api/models")] };
    });
  }

  // ── usage, circuit breakers, the log ────────────────────────────────────────
  add("dashboard/aside/usage/none", () => ["", "?period=today", "?period=24h", "?period=7d", "?period=30d", "?period=60d", "?period=all", "?period=", "?period=x"].map((q) => get(`/api/usage/stats${q}`)));
  add("dashboard/aside/breakers", (rows) => { builtin(rows, "deepseek", ["ok"]); return [get("/api/providers/circuit-breakers"), post("/api/providers/circuit-breakers/tak-ada/reset", {}), post("/api/providers/circuit-breakers/ada%20spasi/reset", {})]; });
  add("dashboard/aside/breakers-login", () => ({ ...LOGIN, steps: [{}, signed, { "x-9r-cli-token": CLI }, FAR].flatMap((h) => [get("/api/providers/circuit-breakers", h), post("/api/providers/circuit-breakers/tak-ada/reset", {}, h)]) }));
  const PM2 = { ".pm2/logs/router-error.log": "satu\n[PM2] dua\n\u001b[31m[ERROR] tiga\u001b[0m\n\n", ".pm2/logs/router-out.log": `${Array.from({ length: 300 }, (_, i) => `baris ${i} ${"é".repeat(i % 7)}`).join("\r\n")}\n[INFO] habis`, ".pm2/logs/lain.log": "x" };
  for (const [name, files] of Object.entries({ none: {}, pm2: PM2, "pm2-half": { ".pm2/logs/my-router-out-0.log": "a\nb" }, "pm2-empty": { ".pm2/logs": null } })) add(`dashboard/aside/log/${name}`, () => ({ files, steps: [get("/api/translator/console-logs"), { method: "DELETE", path: "/api/translator/console-logs" }] }));
}
