// The settings of command line tools: what lies in somebody's home, what the
// dashboard makes of it, and the list of tool servers.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

// ── the home ────────────────────────────────────────────────────────────────

/** Everything these tools keep. */
const PLACES_AT_HOME = ["headroom", "tunnel", "pxpipe", ".pm2", "model-catalog.json", "model-catalog-raw.json", ".local/bin", ".claude", ".claude.json", ".codex", ".config", ".factory", ".openclaw", ".agen", ".hermes", ".cline", ".local/share/kilo", ".deepseek", ".jcode", ".grok", ".pi", ".omp", ".forge", ".smelt", ".codewhale"];
const PROGRAMS = ["claude", "codex", "opencode", "droid", "openclaw", "hermes", "cline", "kilo", "deepseek", "jcode", "grok", "pi", "omp", "crush", "forge", "smelt", "codewhale"];
const KEYS = "CREATE TABLE auth_credentials (id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT, data TEXT, disabled_cause TEXT, identity_key TEXT, created_at INTEGER, updated_at)";

/** `{ [file]: text or value }`; `null` for a folder, `"db"` for a database of `omp`. `HOME` in a text is the home. */
export function furnish(home, files) {
  for (const place of [...PLACES_AT_HOME, ...PROGRAMS.map((p) => `programs/${p}`)]) fs.rmSync(path.join(home, place), { recursive: true, force: true });
  for (const [file, content] of Object.entries(files)) {
    const at = path.join(home, file);
    fs.mkdirSync(content === null ? at : path.dirname(at), { recursive: true });
    if (content === null) continue;
    if (content === "db") {
      const db = new DatabaseSync(at);
      db.exec(`${KEYS}; INSERT INTO auth_credentials (provider, data) VALUES ('9router', 'lama'), ('lain', 'tetap')`);
      db.close();
      continue;
    }
    const text = Buffer.isBuffer(content) ? content : (typeof content === "string" ? content : JSON.stringify(content, null, 2)).replaceAll("HOME", home);
    fs.writeFileSync(at, text, { mode: /^(programs|\.local\/bin)\//.test(file) ? 0o755 : 0o644 });
  }
}
/** What is there now. */
export function found(home) {
  const list = (at) => {
    const whole = path.join(home, at);
    const about = fs.lstatSync(whole, { throwIfNoEntry: false });
    if (!about) return [];
    if (about.isDirectory()) return [[`${at}/`, ""], ...fs.readdirSync(whole).sort().flatMap((name) => list(`${at}/${name}`))];
    if (at.endsWith(".pid")) return [[at, "a number"]];
    if (!at.endsWith(".db")) return [[at, fs.readFileSync(whole, "utf8").replaceAll(home, "<home>")]];
    if (about.size === 0) return [[at, "empty"]];
    const db = new DatabaseSync(whole);
    const rows = db.prepare("SELECT *, typeof(created_at) AS a, typeof(updated_at) AS b FROM auth_credentials ORDER BY id").all();
    db.close();
    const now = Date.now() / 1000;
    return [[at, JSON.stringify(rows.map((r) => ({ ...r, created_at: r.created_at && Math.abs(now - r.created_at) < 60, updated_at: r.updated_at && Math.abs(now - r.updated_at) < 60 })))]];
  };
  return PLACES_AT_HOME.flatMap(list);
}

// ── tool servers ────────────────────────────────────────────────────────────

const ok = (json, more = {}) => ({ status: 200, json, headers: { "content-type": "application/json", ...more } });
const listed = (name, url, more = {}, about = {}) => ({ server: { name, remotes: [{ type: "streamable-http", url }], ...more }, _meta: { "com.anthropic.api/mcp-registry": { slug: `slug-${name}`, ...about } } });
const SHOP = {
  "": [
    listed("a", "https://a.example/mcp", { title: "A", description: "Satu" }, { toolNames: ["x", "y"], isAuthless: true, iconUrl: "https://a.example/i.png" }), listed("b", "https://b.example/sse", { remotes: [{ type: "sse", url: "https://b.example/sse" }, { url: "https://lain.example" }] }, { displayName: "Be", oneLiner: "Dua", slug: "" }),
    listed("c", "http://c.example/mcp"), listed("d", "https://mcp.claude.com/x"), listed("e", "https://api.anthropic.com/mcp/x"), listed("f", "https://f.example/{tenant}"), listed("g", "https://g.example/<x>"), listed("h", "https://h.example/mcp", {}, { requiredFields: ["x"] }), listed("i", "HTTPS://i.example/mcp", {}, { requiredFields: [], toolNames: "x" }),
    {}, { server: { remotes: [] } }, { server: { remotes: [{ url: 5 }] } }, { server: { remotes: [{ url: "https://tanpa-nama.example" }] } }, listed("a2", "https://a.example/mcp"),
  ],
  "dua&?": [listed("j", "https://j.example/mcp"), listed("a3", "https://a.example/mcp")],
};
const TOOLS = [{ name: "cari", description: "Mencari", inputSchema: {} }, { name: "tanpa" }, { description: "tak bernama" }, {}];
/** `/mcp/<what goes wrong>` at the made-up provider. */
const SERVERS = {
  ok: ({ id }) => ok({ jsonrpc: "2.0", id, result: id === 2 ? { tools: TOOLS } : {} }),
  session: ({ id }, headers) => (id === 1 ? ok({}, { "mcp-session-id": "sesi 1" }) : headers["mcp-session-id"] === "sesi 1" ? SERVERS.ok({ id }) : { status: 400, json: "" }),
  events: ({ id }) => ({ status: 200, json: `event: message\ndata: rusak\n\ndata: {"id":1,"result":{}}\n\ndata:{"id":2,"result":${JSON.stringify({ tools: TOOLS })}}\n\n`, headers: { "content-type": id === 2 ? "text/event-stream; charset=utf-8" : "application/json" } }),
  none: ({ id }) => ok({ id, result: {} }),
  text: () => ({ status: 200, json: "bukan json", headers: { "content-type": "text/plain" } }),
  login: () => ({ status: 401, json: "" }),
  closed: ({ id }) => (id === 2 ? { status: 403, json: "" } : ok({})),
  broken: () => ({ status: 500, json: "" }),
  late: ({ id }) => (id === 2 ? { status: 500, json: "galat" } : ok({})),
  moved: () => ({ status: 302, json: "", headers: { location: "/mcp/ok" } }),
  deaf: (call) => (call.method === "notifications/initialized" ? { gone: true } : SERVERS.ok(call)),
  gone: () => ({ gone: true }),
  "gone-late": ({ id }) => (id === 2 ? { gone: true } : ok({})),
  silent: () => ({ silent: true }),
};
export function served({ method, host, url, body, headers }, nth) {
  if (host === "api.anthropic.com" && method === "GET") {
    const cursor = new URL(url, "http://x").searchParams.get("cursor") || "";
    // Each case looks once with a page that is missing, too.
    if (cursor && nth("page") === 1) return { status: 503, json: "" };
    return ok({ servers: SHOP[cursor], metadata: cursor ? {} : { nextCursor: "dua&?" } });
  }
  if (host === "mock" && url.startsWith("/mcp/")) return SERVERS[url.slice(5)]?.(body || {}, headers);
  return null;
}
export const PLACES = ["api.anthropic.com"];

// ── cases ───────────────────────────────────────────────────────────────────

const GATEWAY = "http://localhost:20128";
const json = (v) => JSON.stringify(v);

/** Tools and their files: some that are usual, and some that nobody expects. */
const CLIS = {
  claude: {
    file: ".claude/settings.json", fields: { env: { ANTHROPIC_BASE_URL: GATEWAY, ANTHROPIC_AUTH_TOKEN: "sk-1", ANTHROPIC_DEFAULT_OPUS_MODEL: "cc/opus" } },
    usual: [{ ".claude/settings.json": { model: "opus", env: { ANTHROPIC_AUTH_TOKEN: "lama", LAIN: "1", CLAUDE_CODE_AUTO_COMPACT_WINDOW: "5" }, hooks: {} }, ".claude.json": { mcpServers: { exa: { url: "x" }, lain: {} }, n: 1.50 } }, { ".claude/settings.json": { env: {} }, ".claude.json": { mcpServers: {} } }, { ".claude/settings.json": { env: { API_TIMEOUT_MS: 5 } }, ".claude.json": { mcpServers: { exa: {} } } }, { ".claude.json": "{}" }],
    odd: [{ ".claude/settings.json": { env: "teks" } }, { ".claude/settings.json": { env: [1] } }, { ".claude/settings.json": "{}", ".claude.json": "{" }, { ".claude/settings.json": "{}", ".claude.json": "[]" }, { ".claude/settings.json": "{}", ".claude.json": { mcpServers: "x" } }],
    bodies: [{ exaMcpEnabled: true, autoCompactWindow: 200000 }, { env: { ANTHROPIC_BASE_URL: `${GATEWAY}/v1`, BARU: 5 }, autoCompactWindow: "90000" }, { env: {} }, { env: { ANTHROPIC_BASE_URL: "" } }],
    wrong: [{ env: null }, { env: "x" }, { env: [] }, { env: { ANTHROPIC_BASE_URL: 5 } }],
  },
  droid: {
    file: ".factory/settings.json", fields: { baseUrl: GATEWAY, apiKey: "sk-1", models: ["cc/opus", "", 5, "cx/gpt"], activeModel: "cx/gpt" },
    usual: [{ ".factory/settings.json": { theme: "x", customModels: [{ id: "custom:9Router-0", model: "lama" }, { id: "lain-1", model: "m" }, { model: "tanpa-id" }, { id: null, index: 7, model: "nol" }] } }, { ".factory/settings.json": { customModels: [{ id: "custom:9Router", index: 0 }] } }, { ".factory/settings.json": { customModels: [] } }, { ".factory/settings.json": '{"a":[1,2,],}' }],
    odd: [{ ".factory/settings.json": { customModels: "x" } }, { ".factory/settings.json": { customModels: [null] } }, { ".factory/settings.json": { customModels: [{ id: 5 }] } }, { ".factory/settings.json": { customModels: {} } }],
    bodies: [{ activeModel: "" }, { activeModel: "tak-ada", apiKey: "" }, { models: undefined, model: "satu", baseUrl: `${GATEWAY}/v1` }, { activeModel: undefined, models: ["", "b"] }, { activeModel: 5, models: ["a", "b"] }],
    wrong: [{ models: [], model: "x" }, { models: "x" }, { models: undefined, model: 5 }],
  },
  cline: {
    file: ".cline/data/globalState.json", fields: { baseUrl: `${GATEWAY}/v1`, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".cline/data/globalState.json": { actModeApiProvider: "openai", openAiBaseUrl: "http://127.0.0.1:1", planModeOpenAiModelId: "x", lain: 1 }, ".cline/data/secrets.json": { openAiApiKey: "x", y: 1 } }, { ".cline/data/globalState.json": { planModeApiProvider: "openai", openAiBaseUrl: "https://api.9router.example", openAiModelId: null } }, { ".cline/data/globalState.json": { actModeApiProvider: "openai", openAiBaseUrl: "https://lain.example" } }, { ".cline/data/globalState.json": { actModeApiProvider: "anthropic" }, ".cline/data/secrets.json": "{" }],
    odd: [{ ".cline/data/globalState.json": { actModeApiProvider: "openai", openAiBaseUrl: 5 } }, { ".cline/data/globalState.json": "{}", ".cline/data/secrets.json": "[]" }],
    bodies: [{ baseUrl: GATEWAY }, { model: { a: 1 }, apiKey: 5 }], wrong: [],
  },
  kilo: {
    file: ".local/share/kilo/auth.json", fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".local/share/kilo/auth.json": { "openai-compatible": { baseUrl: "http://localhost:1/v1" }, anthropic: {} }, ".config/Code/User/settings.json": { "editor.x": 1, "kilocode.defaultModel": "lama" } }, { ".local/share/kilo/auth.json": { "9router": { baseURL: "https://9router.example" } }, ".config/Code/User/": null }, { ".local/share/kilo/auth.json": { "openai-compatible": { baseUrl: "https://lain.example" }, "9router": {} }, ".config/Code/User/settings.json": '{"a":1,}' }, { ".local/share/kilo/auth.json": "{}", ".config/Code/User/settings.json": "" }],
    odd: [{ ".local/share/kilo/auth.json": { "9router": { baseUrl: 5 } } }, { ".local/share/kilo/auth.json": { "9router": "teks" } }],
    bodies: [{ baseUrl: `${GATEWAY}/v1`, model: 5 }], wrong: [],
  },
  copilot: {
    file: ".config/Code/User/chatLanguageModels.json", fields: { baseUrl: GATEWAY, apiKey: "sk-1", models: ["cc/opus", "x/y"] },
    usual: [{ ".config/Code/User/chatLanguageModels.json": [{ name: "Lain" }, { name: "9Router", models: [{ id: "lama", url: "http://x" }] }, { name: "9Router" }] }, { ".config/Code/User/chatLanguageModels.json": [{ name: "9Router", models: [] }, "teks", 5] }, { ".config/Code/User/chatLanguageModels.json": { name: "9Router" } }, { ".config/Code/User/chatLanguageModels.json": "[{},]" }],
    odd: [{ ".config/Code/User/chatLanguageModels.json": [null] }],
    bodies: [{ apiKey: "", models: [5, null] }, { baseUrl: `${GATEWAY}/v1`, apiKey: "sk_9router" }], wrong: [{ models: [] }, { models: "x" }, { models: {} }],
  },
  smelt: {
    file: ".smelt/config.json", nested: true, fields: { baseUrl: GATEWAY, apiKey: " sk-1 ", model: "cc/opus" },
    usual: [{ ".smelt/config.json": { _managedBy: "9router", baseUrl: "x", apiKey: "y", model: "z" } }, { ".smelt/config.json": { model: "lama", theme: 1, baseUrl: "http://h:20128/v1" } }, { ".smelt/config.json": { baseUrl: 20128 } }, { ".smelt/config.json": '{"a":1,}' }],
    odd: [{ ".smelt/config.json": "null" }, { ".smelt/config.json": "[1]" }],
    bodies: [{ model: "" }, { model: undefined, apiKey: undefined }, { model: 5 }], wrong: [],
  },
  crush: {
    file: ".config/crush/crush.json", nested: true, fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".config/crush/crush.json": { providers: { "9router": { base_url: "x" }, lain: { base_url: "https://x" } }, z: 1 } }, { ".config/crush/crush.json": { providers: { "9router": {}, lain: { base_url: "http://h:20128" } } } }, { ".config/crush/crush.json": { providers: { "9router": {} } } }, { ".config/crush/crush.json": { providers: {} } }, { ".config/crush/crush.json": { lain: 1 } }],
    odd: [{ ".config/crush/crush.json": { providers: "x" } }, { ".config/crush/crush.json": { providers: [1] } }, { ".config/crush/crush.json": { providers: { x: null } } }, { ".config/crush/crush.json": { providers: { x: { base_url: 5 } } } }, { ".config/crush/crush.json": "null" }],
    bodies: [{ model: "" }, { model: 5, apiKey: "sk_9router" }], wrong: [],
  },
  opencode: {
    file: ".config/opencode/opencode.json", fields: { baseUrl: GATEWAY, apiKey: "sk-1", models: ["cc/claude-opus-4-7", "cx/gpt-5.6", "openai/o3", "tanpa-garis", "", 5, "kimi/kimi-k3"], activeModel: "cx/gpt-5.6", subagentModel: "oc/kecil" },
    usual: [
      { ".config/opencode/opencode.json": { $schema: "x", provider: { VansRoute: { npm: "lain", options: { baseURL: "http://x/v1", timeout: 5 }, models: { "cx/gpt-5.6": { name: "lama", variants: { low: {} }, limit: 1 }, a: {} } }, "9router": { models: { z: {} } }, lain: {} }, model: "9router/z", agent: { explorer: { model: "9router/z" }, build: {} } } },
      { ".config/opencode/opencode.json": { provider: { "9router": { options: { baseURL: "http://y" }, models: { "2": {}, z: {}, "1": {} } } }, model: "VansRoute/a", agent: { explorer: { model: "9router/z" } } } }, { ".config/opencode/opencode.json": { provider: { VansRoute: {} }, model: "lain/x" } }, { ".config/opencode/opencode.json": { provider: {}, agent: {} } }, { ".config/opencode/opencode.json": '{"model":"VansRoute/x",}' },
    ],
    odd: [{ ".config/opencode/opencode.json": { provider: "x" } }, { ".config/opencode/opencode.json": { model: 5 } }, { ".config/opencode/opencode.json": { provider: { VansRoute: "x" } } }, { ".config/opencode/opencode.json": { provider: { VansRoute: { models: [1], options: 5 } } } }, { ".config/opencode/opencode.json": { agent: 5 } }, { ".config/opencode/opencode.json": { agent: { explorer: { model: 5 } } } }, { ".config/opencode/opencode.json": "null" }],
    bodies: [{ activeModel: "", subagentModel: "" }, { activeModel: undefined, models: undefined, model: "satu/dua" }, { models: ["", "b"], activeModel: undefined, subagentModel: undefined }, { baseUrl: "ftp://x" }, { baseUrl: "bukan" }, { apiKey: undefined }],
    wrong: [{ models: [] }, { models: [5, "a"] }, { activeModel: 5 }, { subagentModel: {} }],
    more: ["PATCH", "?model=cx/gpt-5.6", "?model=a", "?model=tak-ada", "?model="],
  },
  pi: {
    file: ".pi/agent/models.json", nested: true, fields: { baseUrl: GATEWAY, apiKey: "sk-1", models: ["cc/opus", { id: "x", name: "Ix", contextWindow: "1000", maxTokens: 0, more: 1 }, { id: "y", name: "y" }, { name: "tanpa" }, ""] },
    usual: [
      { ".pi/agent/models.json": { providers: { "9router": { baseUrl: "x", apiKey: "lama", api: "lain", extra: 1, models: ["cc/opus", { id: "x", name: "Lama", contextWindow: 5, maxTokens: 7 }, { id: "y", name: "Ye", maxTokens: 9e9 }, null, { name: "tanpa id" }, { id: "x", name: "Dua" }] }, lain: {} } } },
      { ".pi/models.json": '// catatan\n{\n  /* a\n b */ "providers": {\n  // satu\n  "lain": {"baseUrl": "http://h:20128",},\n},}\n' }, { ".pi/agent/models.json": "{}", ".pi/models.json": { x: 1 } }, { ".pi/agent/models.json": { providers: { "9router": {} } } }, { ".pi/agent/models.json": "// kosong" },
    ],
    odd: [{ ".pi/agent/models.json": { providers: "x" } }, { ".pi/agent/models.json": { providers: { "9router": "x" } } }, { ".pi/agent/models.json": "null" }],
    bodies: [{ models: undefined, model: "satu" }, { models: [], apiKey: "" }, { models: "x", model: "", apiKey: undefined }, { models: [{ id: 5 }, { id: "z", contextWindow: 2000001, maxTokens: null }] }], wrong: [{ models: [null] }, { models: [5] }],
  },
  openclaw: {
    file: ".openclaw/openclaw.json", fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus", agentModels: { satu: "cx/gpt", dua: "", tiga: "cc/opus" } },
    usual: [
      { ".openclaw/openclaw.json": { agents: { defaults: { model: { primary: "lain/x", fallbacks: [] }, models: { "9router/lama": {}, "lain/x": {} } }, list: [{ id: "satu", agentDir: "HOME/.agen/satu", model: "9router/lama" }, { id: "dua", agentDir: "HOME/.agen/dua", model: { primary: "9router/x" } }, { id: "tiga", model: { fallbacks: [] } }, { id: "empat", model: "lain/y", x: 1 }, { agentDir: "HOME/.agen/lima", model: ["x"] }] }, models: { mode: "merge", providers: { lain: {} } }, z: 1 }, ".agen/satu/models.json": { providers: { "9router": { models: [{ id: "lama" }] }, lain: {} }, z: 1 }, ".agen/dua/models.json": "{" },
      { ".openclaw/openclaw.json": { agents: { defaults: { model: { primary: "9router/x" }, models: { "9router/x": {} } } }, models: { providers: { "9router": { x: 1 } } } } }, { ".openclaw/openclaw.json": { agents: { defaults: { models: {} }, list: [] }, models: { providers: {} } } }, { ".openclaw/openclaw.json": { agents: null, models: 0 } }, { ".openclaw/openclaw.json": '{"a":[1,]}' },
    ],
    odd: [{ ".openclaw/openclaw.json": { agents: { list: [null] } } }, { ".openclaw/openclaw.json": { agents: { list: "x" } } }, { ".openclaw/openclaw.json": { agents: { list: [{ agentDir: "relatif/agen" }] } } }, { ".openclaw/openclaw.json": { agents: { list: [{ agentDir: 5 }] } } }, { ".openclaw/openclaw.json": { agents: { defaults: { model: "x" } } } }, { ".openclaw/openclaw.json": { agents: { list: [{ model: { primary: 5 } }] } } }, { ".openclaw/openclaw.json": { models: { providers: "x" } } }],
    bodies: [{ agentModels: undefined, apiKey: "" }, { model: "berakhir/", baseUrl: `${GATEWAY}/v1` }], wrong: [{ agentModels: null }, { agentModels: { satu: 5 } }, { agentModels: "x" }],
  },
  codex: {
    file: ".codex/config.toml", fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cx/gpt-5.6", subagentModel: "cx/kecil" },
    usual: [
      { ".codex/config.toml": '\n\n# catatan\nmodel = "gpt"\nmodel_provider = "openai"\nangka = 1.50\nbesar = 1_000\nmati = false\nhex = 0xff\n"kunci aneh" = [1, "dua", [3]]\ntitik.satu = 1\n\n[tui]\nnotif = ["a\\tb", "\\u00e9\\u007f"]\nkosong = []\nsebaris = { a = 1, "b c" = { } }\n\n[mcp_servers.x]\ncommand = \'npx\'\n[mcp_servers.x.env]\nA = """\nbaris\ndua"""\n[projects."/a/b.c"]\ntrust_level = "trusted"\n[kosong]\n[kosong.dalam]\n[agents]\nmax = 2\n[agents.subagent]\nmodel = "x"\n[[daftar]]\na = 1\n[[daftar]]\n[daftar.bawah]\nb = 2\n[model_providers.lain]\nname = "L"\n\n', ".codex/auth.json": { OPENAI_API_KEY: "x", auth_mode: "apikey" } },
      { ".codex/config.toml": 'model_provider = "9router"\r\nmodel = "x"\r\n[model_providers.9router]\r\nname = "9Router"\r\n[agents]\r\ndefault_subagent_model = "x"\r\n', ".codex/auth.json": { OPENAI_API_KEY: "x", tokens: { a: 1 } } }, { ".codex/config.toml": "" }, { ".codex/config.toml": "\n \n", ".codex/auth.json": "null" }, { ".codex/config.toml": "1 = 1\nb = 2\n0 = 3\n[z]\n2 = 1\n1 = 2\n" }, { ".codex/config.toml": "[a.b.c]\nx = -0.0\ny = 1e3\nz = 1e21\n[a]\nq = -5\n" },
    ],
    odd: [{ ".codex/config.toml": "a = 1979-05-27\n" }, { ".codex/config.toml": "a = inf\n" }, { ".codex/config.toml": "a = 9007199254740993\n" }, { ".codex/config.toml": "a = \n" }, { ".codex/config.toml": "\ufeffa = 1\n" }, { ".codex/config.toml": 'agents = "x"\n' }, { ".codex/config.toml": 'model_providers = [1]\n' }, { ".codex/config.toml": "a = 1\n", ".codex/auth.json": "{" }, { ".codex/config.toml": "a = 1\n", ".codex/auth.json": "[1]" }],
    bodies: [{ subagentModel: "" }, { baseUrl: `${GATEWAY}/v1`, subagentModel: undefined, model: 'aneh "\\ é\u007f' }], wrong: [{ model: 5 }, { subagentModel: 5 }],
  },
  codewhale: {
    file: ".codewhale/config.toml", nested: true, fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".codewhale/config.toml": '# punya saya\ntema = "gelap"\n[openai]\nmodel = "x"\n[lain]\na = 1\n' }, { ".codewhale/config.toml": '[openai]\nbase_url = "http://localhost:20128/v1"\n' }, { ".codewhale/config.toml": "" }],
    odd: [{ ".codewhale/config.toml": "rusak" }], bodies: [{ model: "" }, { apiKey: undefined, baseUrl: `${GATEWAY}/v1` }], wrong: [{ model: 5 }],
  },
  forge: {
    file: ".forge/config.toml", nested: true, fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".forge/config.toml": '# Forge config — managed by 9Router\n\n[openai]\nmodel = "x"\n' }, { ".forge/config.toml": "a = 1\n\n\n" }], odd: [{ ".forge/config.toml": "a = 07:32:00\n" }], bodies: [{ model: undefined }], wrong: [],
  },
  jcode: {
    file: ".jcode/config.toml", fields: { baseUrl: GATEWAY, apiKey: "sk-1", models: ["cc/opus"] },
    usual: [
      { ".jcode/config.toml": '[providers.VansRoute]\nbase_url = "x"\n[providers.lain]\ntype = "y"\n', ".config/jcode/provider-VansRoute.env": "# c\nJCODE_VansRoute_API_KEY='lama'\n LAIN = \"a b\" \nKOSONG=\nPETIK=\"\nTANPA\n=x\nSAMA=a=b\r\n" }, { ".jcode/config.toml": '[providers.x]\nbase_url = "http://localhost:20128/v1"\n', ".config/jcode/": null }, { ".jcode/": null, ".config/jcode/": null }, { ".jcode/config.toml": "a = 1\n", ".config/jcode/": null }, { ".jcode/config.toml": 'providers = ""\n', ".config/jcode/": null },
    ],
    odd: [{ ".jcode/config.toml": "[providers.x]\nbase_url = 5\n" }, { ".jcode/config.toml": "providers = 5\n" }, { ".jcode/config.toml": "rusak" }], bodies: [{ models: [] }, { models: undefined, baseUrl: `${GATEWAY}/v1` }], wrong: [{ models: "x" }, { models: [5] }, { apiKey: 5 }],
  },
  "deepseek-tui": {
    file: ".deepseek/config.toml", fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" },
    usual: [{ ".deepseek/config.toml": 'provider = "openai"\n\n[providers.openai]\nbase_url = "http://127.0.0.1:1/v1"\napi_key = " berspasi "\nn = 5 # komentar\nbukan baris\n[[x]]\n[a b]\r\n k="v" \r\n[providers.openai]\nz = "a"b"\n' }, { ".deepseek/config.toml": 'provider = "openai"\n[providers.openai]\nbase_url = "https://api.openai.com"\n' }, { ".deepseek/config.toml": "" }, { ".deepseek/config.toml": 'provider = "deepseek"\n' }],
    odd: [{ ".deepseek/config.toml": 'a = "x"\n[a]\nb = "c"\n' }, { ".deepseek/config.toml": "[constructor]\n" }], bodies: [{ apiKey: "sk_9router", baseUrl: `${GATEWAY}/v1` }, { apiKey: undefined }], wrong: [{ model: 5 }],
  },
  "grok-build": {
    file: ".grok/config.toml", fields: { baseUrl: GATEWAY, apiKey: "sk-1", model: " cx/gpt-5.6 ", contextWindow: "1234.9", subagentModels: { explore: { model: " cc/opus ", contextWindow: 5 }, plan: "tanpa-garis", "general-purpose": { model: "" }, lain: "x" } },
    usual: [
      { ".grok/config.toml": '# punya saya\n[models]\ndefault = "grok-4"\nlain = 1\n\n[subagents.models]\nexplore = "grok-kecil"\nplan = ""\n\n[ui]\ntema = "gelap"' }, { ".grok/config.toml": '[model.9router]\nmodel = "x"\nbase_url = "http://x"\ncontext_window = 12.5\n\n\n\n[models]\ndefault = "9router"\n' }, { ".grok/config.toml": '# 9router-prev-default = "grok-lama"\n# 9router-prev-subagent-explore = "grok-dulu"\n# 9router-prev-subagent-plan = "__9router_unset__"\n[model.9router]\nmodel = "x"\n[models]\ndefault = "9router"\n[subagents.models]\nexplore = "9router-explore"\nplan = "9router-plan"\n[model.9router-explore]\nmodel = "y"\nname = "Z"\ncontext_window = 0\n[model.9router-plan]\n' },
      { ".grok/config.toml": '[models]\r\ndefault = "grok-4"\r\n[subagents.models]\r\nplan = "p"\r\n' }, { ".grok/config.toml": "" }, { ".grok/bin/grok": "x" }, { ".grok/config.toml": '[subagents.models]\nplan = "9router-plan"\n\n[lain]\nx = 1' },
    ],
    odd: [], bodies: [{ subagentModels: undefined, contextWindow: undefined }, { subagentModels: null }, { subagentModels: ["x"], apiKey: "" }, { model: "a$&b$1$$c", apiKey: "k$&", contextWindow: -5 }, { contextWindow: "banyak", model: "tak/dikenal" }], wrong: [{ model: "  " }, { model: 5 }, { subagentModels: { plan: { model: 5 } } }],
  },
  omp: {
    file: ".omp/agent/models.yml", nested: true, fields: { baseUrl: GATEWAY, apiKey: "sk-1" },
    usual: [{ ".omp/agent/models.yml": "providers:\n  lain:\n    baseUrl: x\n  9router:\n    baseUrl: lama\n    api: y\n  akhir:\n    a: 1\nroot: 1\n", ".omp/agent/agent.db": "db" }, { ".omp/agent/models.yml": "providers:\n  9router:\n    baseUrl: http://localhost:20128/v1\n" }, { ".omp/agent/models.yml": "\nroot: 1\n\n" }, { ".omp/agent/agent.db": "db" }, { ".omp/agent/models.yml": "" }],
    odd: [], bodies: [{ apiKey: undefined, baseUrl: `${GATEWAY}/v1` }, { apiKey: "a$&b" }], wrong: [],
  },
  cowork: {
    file: ".config/Claude/x", fields: {},
    usual: [
      { ".config/Claude/configLibrary/_meta.json": { appliedId: "id-1" }, ".config/Claude/configLibrary/id-1.json": { inferenceProvider: "gateway", inferenceGatewayBaseUrl: GATEWAY, inferenceModels: ["a", { name: "b" }, { x: 1 }, "", null], managedMcpServers: [{ name: "exa", url: "https://mcp.exa.ai/mcp", transport: "http", toolPolicy: { x: "allow" } }, { name: "lain", url: "https://l", oauth: true, toolPolicy: { a: "allow", "lain-a": "allow", "lain-lain-b": "allow" } }, { name: "browsermcp", url: "http://localhost:20128/api/mcp/browsermcp/sse", transport: "sse" }, { name: "browsermcp", url: "https://x" }, { name: "saya", url: "http://localhost:20128/api/mcp/saya/sse" }, { name: "kamu", custom: true }, { url: 5 }] }, ".config/Claude/claude_desktop_config.json": { mcpServers: { browsermcp: {}, lain: {} }, z: 1 }, ".config/Claude-3p/config.json": { operonSkipMcpApprovals: { x: true }, y: 1 } },
      { ".config/Claude-3p/configLibrary/_meta.json": { appliedId: "id-2" }, ".config/Claude/configLibrary/_meta.json": { appliedId: "id-1" }, ".config/Claude/claude_desktop_config.json": { mcpServers: { browsermcp: {} } }, ".config/Claude-3p/config.json": "{" }, { ".config/Claude/": null }, { ".config/Claude/configLibrary/_meta.json": "{" }, { ".config/Claude/configLibrary/_meta.json": { appliedId: "" } }, { ".config/Claude/configLibrary/_meta.json": { appliedId: "id-3" }, ".config/Claude/configLibrary/id-3.json": "null" },
    ],
    odd: [{ ".config/Claude/configLibrary/_meta.json": { appliedId: "id-1" }, ".config/Claude/configLibrary/id-1.json": { managedMcpServers: [null] } }], bodies: [], wrong: [], login: false,
  },
};

const HERMES = {
  usual: 'model:\n  default: "gpt"\n  provider: openai\n\ndelegation:\n  model: \'kecil\'\n  provider: "custom"\n  base_url: http://localhost:1/v1\n\nauxiliary:\n  vision:\n    provider: "custom"\n    model: "v"\n    base_url: "https://jauh"\n  web:\n    provider: auto\n\n  7:\n    model: tujuh\nstt:\n  enabled: false\n  provider: local\n  local:\n    model: base\n  openai:\n    model: whisper-1\n    language: id\nlain: 1\n',
  ours: '\nmodel:\n  default: "a"\n  provider: "custom"\n  base_url: "http://127.0.0.1:20128/v1"\n  api_key: ${OPENAI_API_KEY}\n\n\ndelegation:\n  model: "b"\n  provider: "custom"\n  base_url: "http://0.0.0.0/v1"\nauxiliary:\n  vision:\n    provider: "custom"\n    model: "v"\n    base_url: "http://localhost/v1"\n  _x:\n    provider: custom\nstt:\n  enabled: true\n  provider: "openai"\n  openai:\n    model: "w"\n    base_url: "http://localhost/v1"\n    api_key: ${OPENAI_API_KEY}\n',
  line: "model: gpt-4o\nlain:\n  a: 1", crlf: 'model:\r\n  default: "a"\r\n  provider: custom\r\n  base_url: http://localhost/v1\r\n\r\nstt:\r\n  enabled: "true"\r\n  provider: \'openai\'\r\n  openai:\r\n    model: w\r\n    base_url: http://localhost\r\n    api_key: "${OPENAI_API_KEY}"\r\n    bahasa: id\r\nz: 1\r\n',
  empty: "", bare: "# kosong", stt: "stt:\n  # catatan\n  provider: openai\n", aux: "auxiliary:\n  vision:\n    model: x\n    provider: custom",
};

export function tools({ add, account, key, get, post, FAR, REGISTRY, session, CLI }) {
  const any = (step) => ({ ...step, any: true });
  const node = (step) => ({ ...step, node: true });
  const LOGIN = { settings: { requireLogin: true } };
  const signed = { cookie: `auth_token=${session()}` };
  const keyed = (rows) => { key(rows, "sk-mati", { isActive: 0 }); key(rows, "sk-hidup"); key(rows, "sk-kedua"); };
  const drop = (path, body) => ({ method: "DELETE", path, body });

  for (const [name, cli] of Object.entries(CLIS)) {
    const at = `/api/cli-tools/${name}-settings`;
    const program = { "deepseek-tui": "deepseek", "grok-build": "grok" }[name] || name;
    const send = (more = {}) => post(at, { ...cli.fields, ...more });
    const round = (more) => [get(at), send(more), get(at), send(more), drop(at), get(at), drop(at)];
    const of = (kind, files, steps, more = {}) => add(`dashboard/tools/${name}/${kind}`, (rows) => { keyed(rows); return { files, steps, ...more }; });
    of("none", {}, round());
    of("path", { [`programs/${program}`]: "#!/bin/sh\n", ...(name === "jcode" ? { ".config/jcode/": null } : {}) }, [get(at), (["jcode", "omp"].includes(name) ? any : (step) => step)(drop(at)), get(at)]);
    of("no-program", { [`programs/${program}/x`]: "y" }, [get(at)]);
    cli.usual.forEach((files, i) => {
      // Files that Node cannot read either are left to it.
      const strict = name === "opencode" && Object.values(files).some((text) => String(text).endsWith(",}")) ? any : (step) => step;
      of(`usual/${i}`, files, round());
      of(`usual/${i}/reset`, files, [strict(drop(at)), get(at)]);
      for (const more of cli.more || []) of(`usual/${i}/${more.replace(/\W+/g, "-")}`, files, more === "PATCH" ? [strict({ method: "PATCH", path: at, body: {} }), strict({ method: "PATCH", path: at, body: { clearActiveModel: true } }), get(at)] : [strict(drop(`${at}${more}`)), get(at), strict(drop(`${at}${more}`))]);
      cli.bodies.forEach((body, j) => of(`usual/${i}/body/${j}`, files, [send(body), send(), send(body)]));
    });
    for (const [i, text] of ["", "{", "[]", "null", "5", '"teks"', "0", "\ufeff{}", Buffer.from('{"a":"\xff"}', "latin1")].entries()) for (const [how, steps] of Object.entries({ show: [get(at)], apply: [send()], reset: [drop(at)] })) of(`file/${i}/${how}`, { [cli.file]: text }, steps.map(any));
    cli.odd.forEach((files, i) => { const isElsewhere = json(files).includes("relatif/"); for (const [how, steps] of Object.entries({ show: [get(at)], ...(isElsewhere ? {} : { apply: [send()] }), reset: [drop(at)], ...(cli.more ? { one: [drop(`${at}?model=a`)], unset: [{ method: "PATCH", path: at, body: { clearActiveModel: true } }] } : {}) })) of(`odd/${i}/${how}`, files, steps.map(any)); });
    // A folder where a file should be, and a file where a folder should be.
    of("odd/folder", { [`${cli.file}/`]: null }, [get(at), send(), drop(at)].map(any));
    of("odd/file", { [cli.file.split("/").slice(0, cli.file.startsWith(".config") || cli.file.startsWith(".local") ? 3 : 1).join("/")]: "x" }, [get(at), send(), drop(at)].map(any));
    const wrong = [{ baseUrl: "" }, { baseUrl: 5 }, { baseUrl: undefined }, { apiKey: 5 }, { apiKey: "" }, { model: "" }, { model: undefined }, ...cli.wrong];
    of("bodies", {}, [...cli.bodies.map((b) => send(b)), ...wrong.map((b) => any(send(b))), ...["", "{", "[]", "null", "5"].map((raw) => any({ method: "POST", path: at, raw })), get(at)]);
    add(`dashboard/tools/${name}/keyless`, () => ({ files: {}, steps: [send({ apiKey: "" }), send({ apiKey: " sk_9router " })] }));
    add(`dashboard/tools/${name}/login`, () => ({ ...LOGIN, files: cli.usual[0], steps: [node(get(at)), node(send()), node(drop(at)), get(at, signed), get(at, { "x-9r-cli-token": CLI }), ...(name === "cowork" ? [node(get(at, { ...FAR, ...signed }))] : [get(at, { ...FAR, ...signed })])] }));
  }

  // ── Hermes ────────────────────────────────────────────────────────────────
  const H = "/api/cli-tools/hermes-settings";
  const P = "/api/cli-tools/hermes-profiles";
  const FILE = ".hermes/config.yaml";
  const FOR = { baseUrl: GATEWAY, apiKey: "sk-1", model: "cc/opus" };
  const MANY = { ...FOR, selections: [{ role: "default", model: "cx/gpt" }, { role: "delegation", model: "cx/kecil" }, { role: "vision", model: "g/lihat" }, { role: "baru-1", model: "g/baru" }, { role: "", model: "x" }, null, { role: "x" }] };
  const AUDIO = { ...FOR, audio: { enabled: "1", model: " w-1 " } };
  const hermes = (name, files, steps, more = {}) => add(`dashboard/tools/hermes/${name}`, (rows) => { keyed(rows); return { files, steps, ...more }; });
  hermes("none", {}, [get(H), get(P), drop(H), post(H, MANY), get(H), post(H, MANY), drop(H), get(H), get(P)]);
  hermes("path", { "programs/hermes": "" }, [get(H), get(P)]);
  for (const [kind, yaml] of Object.entries(HERMES)) {
    hermes(`${kind}/show`, { [FILE]: yaml }, [get(H), get(P), drop(H), get(H), drop(H, {})]);
    for (const [how, body] of Object.entries({ one: FOR, many: MANY, audio: AUDIO, only: { ...AUDIO, model: undefined }, off: { baseUrl: `${GATEWAY}/v1`, audio: { enabled: false } } })) hermes(`${kind}/${how}`, { [FILE]: yaml, ".hermes/.env": { one: "A=1\nOPENAI_API_KEY=lama\r\nB=2", many: "A=1", audio: "" }[how] ?? "\n" }, [post(H, body), get(H), post(H, body), drop(H), get(H)]);
  }
  const FOLK = { [FILE]: HERMES.usual, ".hermes/profiles/Ani/config.yaml": HERMES.ours, ".hermes/profiles/ani2/.env": "X=1", ".hermes/profiles/budi/profile.yaml": 'display_name: "Pak Budi"  \n', ".hermes/profiles/kosong/": null, ".hermes/profiles/default/config.yaml": HERMES.ours, ".hermes/profiles/_x/config.yaml": "", ".hermes/profiles/-y/config.yaml": "", ".hermes/profiles/berkas": "x", ".hermes/profiles/a.b/SOUL.md": "", ".hermes/profiles/Zed/state.db.x": "", ".hermes/profiles/citra/config.yaml": 'model:\n  default: ""\n' };
  hermes("profiles", FOLK, [get(P), get(`${H}?profile=Ani`), get(`${H}?profile=%20Ani%20`), get(`${H}?profile=default`), get(`${H}?profile=`), get(`${H}?profile=Default`), get(`${H}?profile=tak-ada`), get(`${H}?profile=../x`), get(`${H}?profile=berkas`), get(`${H}?profile=${"x".repeat(65)}`)]);
  hermes("profiles/apply", FOLK, [post(H, { ...MANY, profile: "budi" }), post(`${H}?profile=Ani`, MANY), post(H, { ...FOR, profile: "tak-ada" }), post(H, { ...FOR, profile: "a/b" }), post(H, { ...FOR, profile: 5 }), post(`${H}?profile=Ani`, { ...FOR, profile: "default" }), get(P)]);
  hermes("profiles/reset", FOLK, [drop(`${H}?profile=Ani`), drop(H, { profile: "ani2" }), drop(H, { profile: "tak-ada" }), drop(H, { profile: "a b" }), drop(H, { profile: null }), drop(H, "teks"), drop(H, [1]), { method: "DELETE", path: `${H}?profile=Ani`, raw: "{" }, get(P)]);
  for (const [i, body] of [{ ...FOR, applyToAll: true }, { baseUrl: GATEWAY, audio: { enabled: 0 }, applyToAll: "1" }, { ...FOR, apiKey: undefined, applyToAll: "true" }].entries()) hermes(`profiles/all/${i}`, FOLK, [post(H, body), get(P), post(H, body)]);
  hermes("profiles/all/query", FOLK, [post(`${H}?applyToAll=1`, FOR), post(`${H}?applyToAll=1`, { ...FOR, applyToAll: false })]);
  hermes("bodies", {}, [
    ...[{}, { model: "" }, { baseUrl: "" }, { baseUrl: 5 }, { baseUrl: 'a"b' }, { model: "a\nb" }, { model: 5 }, { selections: [{ role: "a b", model: "x" }] }, { selections: [{ role: 5, model: "x" }] }, { selections: [{ role: "x".repeat(33), model: "x" }] }, { selections: [{ role: "x", model: 'a"' }] }, { selections: [{ role: "x", model: "y" }] }, { selections: "x" }, { selections: [], model: undefined }, { audio: { enabled: true } }, { audio: { enabled: true, model: 5 } }, { audio: { model: 'a"' } }, { audio: "x" }, { apiKey: "k$&" }].map((b) => post(H, { ...FOR, ...b })),
    any(post(H, { ...FOR, apiKey: 5 })), ...["", "{", "[]", "null"].map((raw) => any({ method: "POST", path: H, raw })), get(H),
  ]);
  for (const [i, files] of [{ [`${FILE}/`]: null }, { ".hermes": "x" }, { [FILE]: "auxiliary:\n  constructor:\n    model: x\n" }, { [FILE]: "", ".hermes/profiles": "x" }, { [FILE]: "", ".hermes/profiles/a/config.yaml/": null }].entries()) hermes(`odd/${i}`, files, [get(H), get(P), post(H, FOR), post(H, { ...FOR, applyToAll: true }), drop(H)].map(any));
  add("dashboard/tools/hermes/login", () => ({ ...LOGIN, files: { [FILE]: HERMES.usual }, steps: [node(get(H)), node(get(P)), node(drop(H)), get(P, signed), drop(H, undefined)].map((s, i) => (i === 4 ? { ...s, headers: signed } : s)) }));

  // ── Codex's profiles ──────────────────────────────────────────────────────
  const X = "/api/cli-tools/codex-profiles";
  const SOME = { ".codex/b.config.toml": 'model = "x/y" # c\n', ".codex/A.config.toml": "a = 1\n  model='z'\n", ".codex/config.toml": 'model = "bukan"', ".codex/.config.toml": "", ".codex/a-2.config.toml": 'model = "beda\'\n', ".codex/_c.config.toml/": null, ".codex/lain.toml": "" };
  const profiles = (name, files, steps) => add(`dashboard/tools/codex-profiles/${name}`, () => ({ files, steps }));
  profiles("none", {}, [get(X), drop(X, { name: "x" }), post(X, { name: " Kerja_1 ", model: " cx/gpt " }), get(X), post(X, { name: "kerja_1", model: "lain" }), get(X), drop(X, { name: "KERJA_1" }), drop(X, { name: "kerja_1" }), get(X)]);
  profiles("some", SOME, [get(X), drop(X, { name: "b" }), get(X)]);
  profiles("refused", {}, [...[{}, { name: "" }, { name: "Config", model: "x" }, { name: "a b", model: "x" }, { name: "x".repeat(65), model: "x" }, { name: "x".repeat(64), model: "x" }, { name: 5, model: "x" }, { name: "x", model: "" }, { name: "x", model: 'a"b' }, { name: "x", model: "a\nb" }, { name: "x", model: "é".repeat(256) }, { name: "x", model: "é".repeat(257) }, { name: "x", model: 5 }].map((b) => post(X, b)), ...[{}, { name: "config" }, { name: 5 }, { name: "../x" }].map((b) => drop(X, b)), ...["", "{", "null"].flatMap((raw) => ["POST", "DELETE"].map((method) => any({ method, path: X, raw }))), any(drop(X)), get(X)]);
  profiles("odd", { ".codex": "x" }, [get(X), post(X, { name: "a", model: "b" }), drop(X, { name: "a" })].map(any));

  // ── all of them, Devin, and servers of tools ──────────────────────────────
  const ALL = "/api/cli-tools/all-statuses";
  const D = "/api/cli-tools/devin-settings";
  add("dashboard/tools/all/none", () => ({ files: {}, steps: [get(ALL), get(D), node(post(D, {}))] }));
  add("dashboard/tools/all/some", () => ({ files: Object.assign({}, ...Object.values(CLIS).map((c) => c.usual[0]), { [FILE]: HERMES.ours }), steps: [get(ALL), get(`${ALL}?profile=x`)] }));
  add("dashboard/tools/all/odd", () => ({ files: { ".codex/config.toml/": null, ".factory/settings.json": { customModels: "x" } }, steps: [any(get(ALL))] }));
  add("dashboard/tools/all/login", () => ({ ...LOGIN, files: {}, steps: [node(get(ALL)), node(get(D)), get(ALL, signed), get(D, signed)] }));
  const SHOPS = "/api/cli-tools/cowork-mcp-registry";
  add("dashboard/tools/servers/list", () => ({ files: {}, steps: [get(`${SHOPS}?refresh=1`), get(SHOPS), get(`${SHOPS}?refresh=0`), get(`${SHOPS}?refresh=1`), get(SHOPS)] }));
  const T = "/api/cli-tools/cowork-mcp-tools";
  for (const how of Object.keys(SERVERS)) add(`dashboard/tools/servers/${how}`, () => ({ files: {}, steps: [post(T, { url: `http://127.0.0.1:MOCK/mcp/${how}` })] }));
  add("dashboard/tools/servers/refused", () => ({ files: {}, steps: [...[{}, { url: "" }, { url: 5 }, { url: "http://127.0.0.1:20999/x" }, { url: "bukan alamat" }].map((b) => post(T, b)), any({ method: "POST", path: T, raw: "{" })] }));
  add("dashboard/tools/mitm", () => ({ files: {}, steps: [node(get("/api/cli-tools/antigravity-mitm/alias")), node(get("/api/cli-tools/tak-ada"))] }));
  void account, REGISTRY;
}
