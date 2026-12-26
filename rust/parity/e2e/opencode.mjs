// OpenCode, Kimchi and Codex: Node poses as their own programs, the gateway says
// who it is. This takes away what follows from that, and nothing else.

const DECOY = "This tool is currently unavailable and must not be used.";
export const isDecoy = (t) => (t?.function || t)?.description === DECOY;
/** Without the tools Node makes up, and the choice it adds with them. */
function bare(value, own) {
  if (Array.isArray(value)) return value.map((v, i) => bare(v, own?.[i]));
  if (!value || typeof value !== "object") return value;
  const added = Array.isArray(value.tools) && value.tools.some(isDecoy);
  return Object.fromEntries(Object.entries(value).flatMap(([k, v]) => {
    if (added && k === "tools") return v.every(isDecoy) ? [] : [[k, v.filter((t) => !isDecoy(t))]];
    return added && k === "tool_choice" && !(own && k in own) ? [] : [[k, bare(v, own?.[k])]];
  }));
}
const MADE_UP = { "x-opencode-client": /^(desktop|cli)$/, "x-opencode-project": /^global$/, "x-opencode-request": /^msg_[0-9a-zA-Z]{26,32}$/ };
/** What the gateway has to say when the client says nothing. */
const SAYS = { "x-opencode-client": "vansrouter" };
function heads(node, rust) {
  const [a, b] = [{ ...node }, { ...rust }];
  for (const [k, made] of Object.entries(MADE_UP)) if (made.test(a[k]) && b[k] === SAYS[k]) { delete a[k]; delete b[k]; }
  // Zen: Node translates the conversation's name to one that looks like OpenCode's.
  if (/^ses_/.test(a["x-opencode-session"]) && b["x-opencode-session"]) { delete a["x-opencode-session"]; delete b["x-opencode-session"]; }
  return [a, b];
}
/** What Codex is told at the beginning when the client says nothing: that it is
 *  Codex, or that it is an assistant. */
const plainly = (v) => JSON.parse(JSON.stringify(v).replaceAll(CODEX, '"<begin>"').replaceAll('"You are a helpful assistant."', '"<begin>"'));
const CODEX = JSON.stringify((await import("../../../open-sse/config/codexInstructions.js")).CODEX_DEFAULT_INSTRUCTIONS);
const AS_CODEX = { originator: /^codex_cli_rs$/, version: /^0\.167\.1$/ };
function codexes([node, rust]) {
  // When Codex itself is the client, its own name is passed on.
  const says = (h) => (h?.originator === "vansrouter" ? !("version" in h) : h?.originator === "codex_vscode" && h.version === "0.170.0" && /^codex(_vscode|-cli)\/0\.170\.0/.test(h["user-agent"]));
  const own = (c, i) => c.host === "chatgpt.com" && says(rust.calls[i]?.headers);
  if (!node.calls.some(own)) return [node, rust];
  const strip = (r, sure) => ({ ...r, calls: r.calls.map((c, i) => (own(node.calls[i] ?? c, i) && Object.entries(AS_CODEX).every(([k, v]) => !sure || v.test(c.headers[k]) || (k === "version" && (c.method === "GET" || c.body?.input?.length === 0))) ? { ...c, headers: Object.fromEntries(Object.entries(c.headers).filter(([k]) => !(k in AS_CODEX))) } : c)) });
  // With that much text Node's details are too long to be kept whole.
  const cut = (v) => v?._truncated === true;
  const short = (v, other) => (cut(v) || cut(other) ? "<too long>" : v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, short(x, other?.[k])])) : v);
  const details = (r, of) => ({ ...r, details: r.details.map((d, i) => short(d, of.details[i])) });
  return [counted(plainly(strip(details(node, rust), true))), counted(plainly(strip(details(rust, node), false)))];
}
/** Kimchi's newest version, which Node asks for to pose as it. */
const VERSION = (c) => c.host === "api.github.com" && /kimchi/.test(c.url);
/** Counted from what is sent. */
const counted = (v) => JSON.parse(JSON.stringify(v).replace(/((?:prompt_tokens|total_tokens|promptTokens|cost)\\*":)[\d.e-]+/g, "$1-1").replace(/\bin=\d+/g, "in=<n>"));

/** Both results without what differs on purpose. */
export function honest(node, rust) {
  node = { ...node, calls: node.calls.filter((c) => !VERSION(c)) };
  const posed = (c, i) => c.host === "opencode.ai" && /^VansRouter\//.test(rust.calls[i]?.headers["user-agent"]);
  if (!node.calls.some(posed)) return codexes([node, rust]);
  const calls = [[], []];
  node.calls.forEach((c, i) => {
    const own = rust.calls[i];
    const [a, b] = posed(c, i) ? heads(c.headers, own.headers) : [c.headers, own?.headers];
    calls[0].push({ ...c, headers: a, body: posed(c, i) ? bare(c.body, own.body) : c.body });
    if (own) calls[1].push({ ...own, headers: b });
  });
  calls[1].push(...rust.calls.slice(node.calls.length));
  const added = node.calls.some((c) => c.body?.tools?.some(isDecoy));
  const details = bare(node.details, rust.details);
  node = { ...node, calls: calls[0], details };
  rust = { ...rust, calls: calls[1] };
  return added ? [counted(node), counted(rust)] : [node, rust];
}

const SESSION = "ses_0123456789abABCDEFGHIJKLMN";
const REQUEST = "msg_0123456789abABCDEFGHIJKLMN";
/** The cases of OpenCode, Kimchi and Devin's program. */
export function programs({ add, account, builtin, combo, ask, clients, devin }) {
  const talk = (body, more) => ({ ...body, messages: [...body.messages, ...more] });
  for (const [id, models] of Object.entries({
    "opencode-go": ["glm-5.2", "minimax-m3", "qwen3.8-max", "qwen3.8-max(high)", "gpt-5.6", "gpt-5.6(ultra)", "deepseek-v4-pro", "belum-ada"],
    "opencode-zen": ["claude-fable-5", "gpt-5.6", "gpt-5.6(ultra)", "gemini-3.5-pro", "glm-5.2", "qwen3.8-max", "belum-ada"],
  })) {
    for (const model of models) {
      for (const client of clients) {
        for (const stream of [true, false]) add(`program/${id}/${model}/${client}/${stream ? "stream" : "json"}`, (rows) => { builtin(rows, id, ["tools"]); return [ask(client, `${id}/${model}`, { stream, size: "rich" })]; });
      }
    }
    const one = models[0];
    add(`program/${id}/effort`, (rows) => { builtin(rows, id, ["ok"]); return ["low", "max", "ultra", " High ", "none", 3].flatMap((reasoning_effort) => ["gpt-5.6", "gpt-5.5", "belum-ada"].map((m) => ask("openai", `${id}/${m}`, { reasoning_effort, max_completion_tokens: 50 }))); });
    // What a client says about itself is passed on.
    add(`program/${id}/named`, (rows) => {
      builtin(rows, id, ["ok"]);
      const headers = { "x-opencode-client": "editor", "x-opencode-session": SESSION, "x-opencode-request": REQUEST, "x-opencode-project": "proyek" };
      return [ask("openai", `${id}/${one}`, { headers }), ask("claude", `${id}/${one}`, { stream: true, headers })];
    });
    add(`program/${id}/conversation`, (rows) => {
      builtin(rows, id, ["ok", "ok"]);
      const first = ask("openai", `${id}/${one}`);
      const next = { ...first, body: talk(first.body, [{ role: "assistant", content: "Halo" }, { role: "user", content: "Lanjut" }]) };
      return [first, next, { ...first, headers: { ...first.headers, "x-session-id": "obrolan-1" } }, { ...first, headers: { ...first.headers, session_id: "obrolan-2" } }, ask("responses", `${id}/${one}`, { prompt_cache_key: "kunci-9" })];
    });
    for (const script of ["e401", "e402", "e403", "e429", "quota", "e500", "e503", "reset0", "cut", "sseerr", "empty", "html"]) add(`program/${id}/next/${script}`, (rows) => { builtin(rows, id, [script, "ok"]); return [ask("openai", `${id}/${one}`, { stream: true })]; });
    add(`program/${id}/token`, (rows) => { rows.connections.push(account(id, "ok", { apiKey: undefined, accessToken: "sk-ok-token", authType: "oauth" })); return [ask("openai", `${id}/${one}`)]; });
    add(`program/${id}/combo`, (rows) => { builtin(rows, id, ["e500", "ok"]); combo(rows, "gabung", [`${id}/${one}`, `${id}/${models[1]}`]); return [ask("openai", "gabung", { stream: true }), ask("claude", "gabung")]; });
  }
  add("program/opencode-zen/busy", (rows) => { builtin(rows, "opencode-zen", ["busy"]); return [ask("openai", "ocz/glm-5.2", { stream: true })]; });
  // These come from Node.
  add("program/opencode-zen/free", (rows) => { builtin(rows, "opencode-zen", ["ok"]); return [ask("openai", "ocz/glm-5.3-flash-free"), ask("openai", "opencode-zen/apa-saja-free", { stream: true })]; });
  add("program/opencode-zen/keyless", (rows) => { rows.connections.push(account("opencode-zen", "ok", { apiKey: undefined })); return [ask("openai", "ocz/glm-5.2")]; });

  // ChatGPT accounts.
  const CHATGPT = ["gpt-6-astra", "gpt-6-sol", "gpt-6-sol[1m]", "gpt-6-luna(max)", "gpt-5.6-sol(ultra)", "gpt-5.6-terra-review", "gpt-5.6-luna-high", "codex-auto-review", "belum-ada-low"];
  const plus = (rows, scripts, more = {}) => scripts.forEach((s, i) => rows.connections.push(account("codex", s, { priority: i + 1, authType: "oauth", apiKey: undefined, accessToken: `sk-${s}-chatgpt`, ...more })));
  const chatgpt = (name, scripts, steps, more, rest) => add(`program/codex/${name}`, (rows) => { plus(rows, scripts, more); return { steps, ...rest }; });
  for (const model of CHATGPT) for (const client of clients) for (const stream of [true, false]) chatgpt(`model/${model}/${client}/${stream ? "stream" : "json"}`, ["tools"], [ask(client, `cx/${model}`, { stream, size: "rich" })]);
  for (const script of ["hectic", "ssefull", "ssefullcode", "usedup", "usedupin", "usedupold", "e401", "e403", "e429", "e500", "e503", "reset0", "cut", "cut0", "empty", "html", "think"]) chatgpt(`next/${script}`, [script, "ok"], [ask("openai", "cx/gpt-6-astra", { stream: true }), ask("responses", "cx/gpt-6-astra")]);
  chatgpt("busy", ["ssebusy"], [ask("responses", "cx/gpt-6-astra", { stream: true })]);
  chatgpt("account", ["ok"], [ask("openai", "cx/gpt-6-astra")], { providerSpecificData: { workspaceId: "ws-1", chatgptAccountId: "acc-1" } });
  chatgpt("account-id", ["ok"], [ask("openai", "cx/gpt-6-astra")], { providerSpecificData: { chatgptAccountId: "acc-1" } });
  chatgpt("key", ["ok"], [ask("openai", "cx/gpt-6-astra")], { authType: "apikey", accessToken: undefined, apiKey: "sk-ok-kunci" });
  add("program/codex/only-some-models", (rows) => { plus(rows, ["e500"], { providerSpecificData: { enabledModels: ["gpt-6-sol"] } }); plus(rows, ["ok"], { priority: 2, providerSpecificData: { enabledModels: [] } }); return [ask("openai", "cx/gpt-6-astra"), ask("openai", "cx/gpt-6-sol")]; });
  add("program/codex/none-allowed", (rows) => { plus(rows, ["ok"], { providerSpecificData: { enabledModels: ["gpt-6-sol"] } }); return [ask("openai", "cx/gpt-6-astra")]; });
  add("program/codex/combo", (rows) => { plus(rows, ["ssefull"]); combo(rows, "gabung", ["cx/gpt-6-astra", "cx/gpt-6-sol"]); return [ask("openai", "gabung", { stream: true })]; });
  for (const [i, model] of ["gpt-6-astra", "gpt-6-sol", "gpt-5.6-sol"].entries()) {
    const raw = (body, more) => { const step = ask("responses", `cx/${model}`, more); return { ...step, body: { model: step.body.model, ...body } }; };
    const search = { type: "web_search" };
    const lite = { type: "additional_tools", role: "developer", tools: [{ type: "function", name: "a", parameters: {} }, search] };
    chatgpt(`input/${i}`, ["ok"], [
      raw({}), raw({ input: "" }), raw({ input: " Halo " }), raw({ input: [] }), raw({ input: "Halo", instructions: "  " }), raw({ input: "Halo", instructions: "Singkat", reasoning: { effort: "minimal", summary: "detailed" } }),
      raw({ input: [{ type: "message", role: "system", id: "msg_1", content: "Aturan" }, { role: "system", content: "Lagi" }, { type: "reasoning", role: "system", id: "rs_1", summary: [] }, "rs_abc", "bebas", { type: "item_reference", id: "msg_9" }, { type: "message", role: "developer", id: "msg_7", content: "x" }, { type: "message", role: "user", id: "sendiri", content: [{ type: "input_text", text: "Halo" }] }] }),
      raw({ input: "Halo", tools: [search] }), raw({ input: [lite, { role: "user", content: "Halo" }], tools: [{ type: "function", name: "a", parameters: { x: 1 } }] }), raw({ input: [{ ...lite, tools: lite.tools.slice(0, 1) }, { role: "user", content: "Halo" }] }),
    ]);
    chatgpt(`tools/${i}`, ["ok"], [
      [null, "x", [], {}, { type: "function" }, { type: "function", name: " " }, { type: "function", name: ` ${"n".repeat(140)} `, description: 5, strict: true }, { type: "function", function: { name: "dalam", description: "D", parameters: { type: "object", properties: { pattern: { type: "string", pattern: "\\p{L}+" }, b: { pattern: "^\p{Lu}$", items: [{ pattern: "\\\p{N}" }, { pattern: "\P{L}" }] } } }, strict: false } }],
      [{ type: "namespace", name: "ruang", tools: [{ name: " satu ", parameters: { pattern: "\p{L}" } }, null, { name: "" }] }, { type: "custom", name: "bebas", format: {} }, { type: "image_generation" }, { type: "mcp", name: "x" }, { type: "aneh" }, { type: "file_search", function: {} }, { type: "web_search_preview" }, { type: "local_shell" }],
    ].flatMap((tools) => ["auto", { type: "function", name: "satu" }, { type: "function", name: " dalam " }, { type: "function", name: "tak-ada" }, { type: "function" }, { type: "custom", name: "bebas" }, "required"].map((tool_choice) => raw({ input: "Halo", tools, tool_choice, parallel_tool_calls: true }))));
    chatgpt(`fields/${i}`, ["ok"], [
      ...["none", "minimal", "low", "xhigh", "max", "ultra", "aneh"].flatMap((effort) => [raw({ input: "Halo", reasoning: { effort } }), raw({ input: "Halo", reasoning_effort: effort })]),
      ...["fast", "priority", "flex", "auto"].map((service_tier) => raw({ input: "Halo", service_tier })),
      raw({ input: "Halo", reasoning: {}, temperature: 1, top_p: 1, seed: 5, user: "u", metadata: {}, previous_response_id: "resp_1", store: true, text: { format: { type: "text" } }, truncation: "auto", client_metadata: { a: 1 }, prompt_cache_key: "kunci", max_output_tokens: 5, include: ["x"] }),
      raw({ input: "Halo", stream: true }, { headers: { "x-session-id": "sesi-7" } }),
    ]);
  }
  chatgpt("pictures", ["ok"], [ask("openai", "cx/gpt-6-astra", { messages: [{ role: "user", content: [{ type: "text", text: "Apa?" }, { type: "image_url", image_url: { url: "data:image/png;base64,iVBORw0KGgo=", detail: "low" } }, { type: "image_url", image_url: { url: "http://127.0.0.1:1/x.png" } }, { type: "image_url", image_url: "https://tidak.ada.invalid/x.png" }] }] })]);
  chatgpt("compact", ["ok"], [undefined, true, false].map((stream) => ({ ...ask("responses", "cx/gpt-6-sol", { stream, size: "rich" }), path: "/v1/responses/compact" })));
  // Codex itself is the client.
  const itself = { originator: "codex_vscode", "user-agent": "codex_vscode/0.170.0 (Linux)", version: "0.170.0", "session_id": "sesi-codex" };
  add("program/codex/itself", (rows) => { plus(rows, ["ok"]); return [ask("responses", "cx/gpt-6-sol", { stream: true, headers: itself }), ask("responses", "cx/gpt-6-astra", { stream: true, size: "rich", headers: { ...itself, "user-agent": "codex-cli/0.170.0" } })]; });

  const exhausted = (name, scripts, steps, more) => add(`program/kimchi/${name}`, (rows) => { builtin(rows, "kimchi", scripts); return { steps: steps.map((s) => ask("openai", "kimchi/kimi-k2.7", s)), ...more }; });
  exhausted("exhausted", ["e402", "ok"], [{ stream: true }, { stream: false }]);
  exhausted("exhausted-all", ["e402", "e402"], [{ stream: true }, { stream: false }]);
  exhausted("exhausted-breaker", ["e402", "e402", "e402", "e402", "e402", "e402", "ok"], [{}], { settings: { circuitBreakerEnabled: true } });
  for (const script of ["quota", "billing", "e429", "e500", "e401"]) exhausted(`next/${script}`, [script, "ok"], [{ stream: true }]);
  for (const client of clients) for (const size of ["small", "rich"]) add(`program/kimchi/tools/${client}/${size}`, (rows) => { builtin(rows, "kimchi", ["tools"]); return [ask(client, "kimchi/kimi-k2.7", { stream: true, size })]; });

  for (const model of devin) {
    for (const stream of [true, false]) add(`program/devin/${model}/${stream ? "stream" : "json"}`, () => [ask("openai", `devin-cli/${model}`, { stream, size: "rich" })]);
  }
  for (const client of clients) add(`program/devin/client/${client}`, () => [ask(client, "devin-cli/ok", { stream: true }), ask(client, "devin-cli/ok"), ask(client, "devin-cli/told", { stream: true })]);
  add("program/devin/messages", () => [
    [], [{ role: "user", content: "" }], [{ content: "tanpa peran" }], [{ role: "tool", content: "alat" }, { role: "developer", content: "aturan" }],
    [{ role: "user", content: [{ type: "text", text: "a" }, { type: "image_url", image_url: { url: "data:image/png;base64,AAAA" } }, { type: "text", text: "b" }, { type: "text" }] }],
  ].map((messages) => { const step = ask("openai", "devin-cli/mirror"); return { ...step, body: { ...step.body, messages } }; }));
  add("program/devin/left", () => [{ ...ask("openai", "devin-cli/slow", { stream: true }), leave: 400 }]);
  add("program/devin/combo", (rows) => { combo(rows, "gabung", ["devin-cli/told", "devin-cli/ok"]); return [ask("openai", "gabung", { stream: true }), ask("openai", "gabung")]; });
  add("program/devin/pool", (rows) => {
    rows.pools.push({ id: "pool-1", isActive: 1, testStatus: "active", data: { name: "P", proxyUrl: "http://127.0.0.1:MOCK" } });
    return { steps: [ask("openai", "devin-cli/ok")], settings: { providerStrategies: { "devin-cli": { proxyPoolId: "pool-1" } } } };
  });
}
