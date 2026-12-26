// The page that shows what becomes of a request on its way: the cases of
// `/api/translator/translate` and `/send`.

/** Whose requests Node shows: it is the one to send them, or they are signed. */
const NODE = /^(antigravity|agentrouter|bedrock(-xai)?|brx?|claude|codebuddy-(cn|intl)|commandcode|cursor|cu|devin-cli|freebuff|g?cli|gemini-cli|github|gb|grok-(cli|web)|iflow|kiro|mimo-free|minimax-code(-global)?|mmf|muse-spark-web|opencode|perplexity-web|qoder(-cn)?|qwen|vertex(-partner)?|zc(ode)?)$/;

/** `make` holds what `cases.mjs` builds cases with. */
export function translator({ add, account, builtin, compatible, combo, post, later, FAR, BODIES, PROVIDERS, models, aliases, WEATHER }) {
  const node = (step) => ({ ...step, node: true });
  const by = (id, step) => (NODE.test(id) ? node(step) : step);
  const translate = (step, body, headers) => post("/api/translator/translate", { step, body }, headers);
  const send = (provider, model, body) => post("/api/translator/send", { provider, model, body });
  const GEMINI = {
    small: () => ({ contents: [{ role: "user", parts: [{ text: "Halo" }] }] }),
    rich: () => ({ systemInstruction: { parts: [{ text: "Singkat." }] }, contents: [{ role: "user", parts: [{ text: "Cuaca?" }] }, { role: "model", parts: [{ functionCall: { name: "get_weather", args: { city: "Kediri" } } }] }, { role: "user", parts: [{ functionResponse: { name: "get_weather", response: { temp: 31 } } }] }], tools: [{ functionDeclarations: [{ name: "get_weather", description: "Cuaca", parameters: WEATHER }] }], generationConfig: { maxOutputTokens: 700, temperature: 0.4, thinkingConfig: { thinkingBudget: 1024 } } }),
  };
  const ALL = { ...BODIES, gemini: GEMINI, antigravity: { rich: () => ({ userAgent: "antigravity", request: GEMINI.rich() }) } };

  // ── one step at a time ────────────────────────────────────────────────────
  const NAMES = ["openai/gpt-5", "ds/deepseek-chat", "gpt-5", "claude-sonnet-4-5", "gemini-2.5-pro", "gabung", "combo/gabung", "combo/lain", "singkat", "nowhere/m", "/x", "x/", "cc/claude-opus-4-6", "xmtp/m", "deepseek-chat"];
  for (const step of [1, 2]) {
    for (const [format, sizes] of Object.entries(ALL)) add(`dashboard/translator/step${step}/${format}`, () => Object.values(sizes).flatMap((make) => [undefined, true, false].flatMap((stream) => [{}, { body: 1 }].map((wrapped) => { const body = { model: "openai/gpt-5", ...make(), ...(stream === undefined ? {} : { stream }) }; return translate(step, "body" in wrapped ? { body } : body); }))));
    add(`dashboard/translator/step${step}/names`, (rows) => {
      const kinds = ["chat", "responses", "claude"].map((kind) => compatible(rows, kind, ["ok"]));
      combo(rows, "gabung", ["openai/gpt-5"]);
      rows.kv.push(["modelAliases", "singkat", "deepseek/deepseek-chat"]);
      return [...NAMES, ...kinds.map((k) => `${k.prefix}/m-1`), ...kinds.map((k) => `${k.id}/m-1`)].map((model) => translate(step, { model, messages: [{ role: "user", content: "Halo" }] }));
    });
    add(`dashboard/translator/step${step}/signed-in`, (rows) => { rows.connections.push(account("claude", "ok")); return [translate(step, { model: "claude-sonnet-4-5", messages: [{ role: "user", content: "Halo" }] })]; });
    add(`dashboard/translator/step${step}/odd`, () => [{}, { model: "" }, { model: 5 }, { model: null }, "teks", [1], 7].map((body) => node(translate(step, body))).concat([{ model: "a/b" }, { model: "a/b", messages: "x" }, { model: "a/b", messages: [] }, { model: "a/b", input: "x" }, { model: "a/b", contents: [] }, { model: "a/b", messages: [{ role: "user", content: "Halo" }], thinking: { type: "enabled" }, tools: [{ name: "x" }] }].map((body) => translate(step, body))));
  }
  add("dashboard/translator/refused", () => [
    ...[{}, { step: 1 }, { body: {} }, { step: 0, body: {} }, { step: 4, body: { model: "a/b" } }, { step: "1", body: { model: "a/b" } }, { step: true, body: {} }, { step: 3, body: { model: "m" } }, { step: 3, body: { provider: "openai" } }, { step: 3, body: { provider: "openai", model: "gpt-5", messages: [{ role: "user", content: "Halo" }] } }, { step: 3, body: { provider: "belum-ada", model: "m", messages: [] } }].map((b) => post("/api/translator/translate", b)),
    ...[{}, { provider: "openai" }, { provider: "openai", model: "gpt-5" }, { provider: "openai", model: "gpt-5", body: 0 }, { provider: "openai", model: "gpt-5", body: {} }, { provider: "belum-ada", model: "m", body: { messages: [] } }].map((b) => post("/api/translator/send", b)),
    { method: "GET", path: "/api/translator/send", node: true }, { method: "POST", path: "/api/translator/translate", raw: "bukan json", node: true },
    post("/api/translator/translate", { step: 1, body: { model: "a/b" } }, FAR),
  ]);

  // ── the request a provider would get ──────────────────────────────────────
  const model = (id) => (models[aliases[id] || id] || models[id] || []).find((m) => !m.type || m.type === "llm")?.id || "m-1";
  const third = (id, name, stream, size = "rich") => by(id, translate(3, { provider: id, model: name, body: { model: name, ...BODIES.openai[size](), ...(stream === undefined ? {} : { stream }) } }));
  const ids = Object.keys(PROVIDERS);
  for (let i = 0; i < ids.length; i += 12) {
    add(`dashboard/translator/step3/${ids[i]}`, (rows) => ids.slice(i, i + 12).flatMap((id) => { builtin(rows, id, ["ok"]); return [third(id, model(id)), third(id, model(id), false)]; }));
  }
  add("dashboard/translator/step3/signed-in", (rows) => ["openai", "xai", "cline", "clinepass", "kimi", "kilocode", "gitlab", "nous", "gemini", "anthropic", "kimchi"].map((id) => { rows.connections.push(account(id, "", { authType: "oauth", apiKey: undefined, accessToken: "sk-ok", refreshToken: "rt-ok" })); return third(id, model(id), true, "small"); }));
  add("dashboard/translator/step3/compatible", (rows) => ["chat", "responses", "claude"].flatMap((kind) => { const { id } = compatible(rows, kind, ["ok"]); return [undefined, false].map((s) => third(id, "m-1", s)); }));
  add("dashboard/translator/step3/several", (rows) => { builtin(rows, "deepseek", ["satu", "dua"]); rows.connections[0].isActive = 0; rows.connections.push(account("openai", "x", { isActive: 0 })); return [third("deepseek", "deepseek-chat"), third("openai", "gpt-5")]; });

  // ── sent ──────────────────────────────────────────────────────────────────
  const HOW = ["ok", "tools", "think", "e400", "e403", "e429", "e500", "expired", "html", "plain", "nobody", "reset0", "moved", "flaky2", "sseerr", "badjson", "gz"];
  for (const kind of ["chat", "responses", "claude"]) {
    const client = kind === "chat" ? "openai" : kind;
    for (const how of HOW) add(`dashboard/translator/send/${kind}/${how}`, (rows) => { const { id } = compatible(rows, kind, [how]); return [undefined, true, false].map((stream) => send(id, "m-1", { model: "m-1", ...BODIES[client].small(), ...(stream === undefined ? {} : { stream }) })); });
  }
  for (const [id, client] of Object.entries({ openai: "openai", deepseek: "openai", anthropic: "claude", gemini: null, glm: "claude", azure: "openai", "ollama-local": "openai", openrouter: "openai" })) {
    add(`dashboard/translator/send/${id}`, (rows) => { builtin(rows, id, ["ok"]); return [true, false].map((stream) => send(id, model(id), { model: model(id), ...(client ? BODIES[client] : GEMINI).small(), stream })); });
  }
  let n = 0;
  for (const id of ["xai", "kimi", "cline", "clinepass", "nous", "kilocode", "openai"]) {
    for (const how of ["ok", "kept", "bad", "e500", "id"]) add(`dashboard/translator/renewed/${id}/${how}`, (rows) => { rows.connections.push(account(id, "", { authType: "oauth", apiKey: undefined, accessToken: "sk-e401", refreshToken: `rt-${how}-ok-t${++n}`, expiresAt: later(9000) })); return [send(id, model(id), { model: model(id), ...BODIES.openai.small(), stream: true })]; });
  }
}
