#!/usr/bin/env node
// Generates crates/core/data/*.json from the JS source of truth.
//   node rust/scripts/export-data.mjs           write the files
//   node rust/scripts/export-data.mjs --check   fail when they are out of date
// Run it after merging upstream changes to providers, models, pricing or config.
import fs from "node:fs";
import path from "node:path";
import { ROOT, exposePrivate, load } from "./js-hooks.mjs";

exposePrivate("open-sse/providers/capabilities.js", ["SERVICE_KIND_CAPABILITIES", "COMMANDCODE_TEXT_ONLY"]);
exposePrivate("open-sse/providers/thinkingLevels.js", ["L", "FORMAT_LEVELS", "PATTERN_THINKING", "CODEX_GPT_5_6_LEVELS"]);
exposePrivate("open-sse/services/model.js", ["ALIAS_TO_PROVIDER_ID", "BUILTIN_MODEL_ALIASES", "MODEL_PREFIX_PROVIDERS"]);
exposePrivate("open-sse/providers/models/helpers.js", ["OPENCODE_FAMILIES"]);

const OUT = path.join(ROOT, "rust/crates/core/data");
// Values that identify a private client; the gateway reads them from the JS
// registry when it needs them, they do not get a second copy here.
const SECRET_KEYS = new Set(["clientSecret"]);
// Providers whose JS code passes the router off as another vendor's own client
// (cloaked requests, captcha solving, borrowed client identities). That code is
// not ported: Rust hands these providers to the Node process, so their request
// headers are not exported either.
const NODE_ONLY = ["claude", "antigravity", "zcode", "opencode", "freebuff", "mimo-free", "agentrouter", "codebuddy-cn", "codebuddy-intl"];

function enc(v, at) {
  if (v === null || typeof v === "string" || typeof v === "boolean") return v;
  if (typeof v === "number") {
    if (!Number.isFinite(v)) throw new Error(`non-finite number at ${at}`);
    return v;
  }
  if (v instanceof RegExp) return { $re: [v.source, v.flags] };
  if (v instanceof Set) return [...v].map((x, i) => enc(x, `${at}[${i}]`));
  if (Array.isArray(v)) return v.map((x, i) => enc(x, `${at}[${i}]`));
  if (typeof v === "object" && [Object.prototype, null].includes(Object.getPrototypeOf(v))) {
    const out = {};
    for (const [k, x] of Object.entries(v)) if (x !== undefined && !SECRET_KEYS.has(k)) out[k] = enc(x, `${at}.${k}`);
    return out;
  }
  throw new Error(`cannot export ${typeof v} ${v?.constructor?.name ?? ""} at ${at}`);
}

const registry = (await load("open-sse/providers/registry/index.js")).default;
const providers = await load("open-sse/providers/index.js");
const caps = await load("open-sse/providers/capabilities.js");
const pricing = await load("open-sse/providers/pricing.js");
const thinking = await load("open-sse/providers/thinkingLevels.js");
const model = await load("open-sse/services/model.js");
const helpers = await load("open-sse/providers/models/helpers.js");
const errors = await load("open-sse/config/errorConfig.js");
const pm = await load("open-sse/config/providerModels.js");
const caveman = await load("open-sse/rtk/cavemanPrompts.js");
const ponytail = await load("open-sse/rtk/ponytailPrompts.js");
const signatures = await load("open-sse/config/defaultThinkingSignature.js");

const files = {
  // One entry per provider without the parts that have their own file.
  registry: registry.map(({ transport, transports, models, oauth, ...rest }) => ({
    ...rest,
    hasTransport: !!transport,
    ...(oauth ? { oauth } : {}),
  })),
  providers: Object.fromEntries(Object.entries(providers.PROVIDERS).map(([id, { headers, ...rest }]) => [
    id, NODE_ONLY.includes(id) ? rest : { ...rest, headers },
  ])),
  nodeOnly: NODE_ONLY,
  prompts: {
    caveman: caveman.CAVEMAN_PROMPTS ?? caveman.default,
    ponytail: ponytail.PONYTAIL_PROMPTS ?? ponytail.default,
  },
  models: providers.PROVIDER_MODELS,
  media: providers.PROVIDER_MEDIA,
  aliases: {
    toProvider: model.__rs_ALIAS_TO_PROVIDER_ID,
    idToAlias: pm.PROVIDER_ID_TO_ALIAS,
    builtinModels: model.__rs_BUILTIN_MODEL_ALIASES,
    modelPrefixes: model.__rs_MODEL_PREFIX_PROVIDERS,
    opencodeFamilies: helpers.__rs_OPENCODE_FAMILIES,
  },
  capabilities: {
    default: caps.DEFAULT_CAPABILITIES,
    serviceKind: caps.__rs_SERVICE_KIND_CAPABILITIES,
    model: caps.MODEL_CAPABILITIES,
    provider: caps.PROVIDER_CAPABILITIES,
    pattern: caps.PATTERN_CAPABILITIES,
    commandcodeTextOnly: caps.__rs_COMMANDCODE_TEXT_ONLY,
  },
  pricing: { model: pricing.MODEL_PRICING, pattern: pricing.PATTERN_PRICING, provider: pricing.PROVIDER_PRICING },
  thinking: {
    base: thinking.__rs_L.base,
    formatLevels: thinking.__rs_FORMAT_LEVELS,
    patterns: thinking.__rs_PATTERN_THINKING,
    fullLadder: thinking.__rs_CODEX_GPT_5_6_LEVELS,
  },
  signatures: Object.fromEntries(Object.entries(signatures).filter(([, v]) => typeof v === "string")),
  errors: {
    types: errors.ERROR_TYPES,
    messages: errors.DEFAULT_ERROR_MESSAGES,
    rules: errors.ERROR_RULES,
    backoff: errors.BACKOFF_CONFIG,
    transientCooldownMs: errors.TRANSIENT_COOLDOWN_MS,
    maxRateLimitCooldownMs: errors.MAX_RATE_LIMIT_COOLDOWN_MS,
  },
};

const check = process.argv.includes("--check");
fs.mkdirSync(OUT, { recursive: true });
let stale = 0;
for (const [name, data] of Object.entries(files)) {
  const file = path.join(OUT, `${name}.json`);
  const text = `${JSON.stringify(enc(data, name), null, 1)}\n`;
  const old = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  if (old === text) continue;
  if (check) { stale++; console.error(`stale: ${path.relative(ROOT, file)}`); }
  else { fs.writeFileSync(file, text); console.log(`${path.relative(ROOT, file)} ${(text.length / 1024).toFixed(0)} KB`); }
}
if (stale) { console.error("run: node rust/scripts/export-data.mjs"); process.exit(1); }
if (check) console.log("data files are up to date");
process.exit(0);
