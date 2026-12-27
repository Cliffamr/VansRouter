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
const presets = await load("src/lib/comboPresets.js");
const { PROVIDER_ALIASES } = await load("src/lib/modelCatalog/sync.js");
// A module of the older kind, which Node takes for one of the newer.
const cowork = {};
new Function("module", fs.readFileSync(path.join(ROOT, "src/shared/constants/coworkPlugins.js"), "utf8"))(cowork);
const netlify = await load("src/lib/network/netlifyRelay.js");
const { RELAY_TARGET_GUARD_SOURCE } = await load("src/shared/utils/ssrfGuard.js");
/** The template a route keeps the program for a relay in. The route itself needs Next. */
function relay(name) {
  const source = fs.readFileSync(path.join(ROOT, `src/app/api/proxy-pools/${name}-deploy/route.js`), "utf8").replaceAll("\r\n", "\n");
  const template = /^const \w+_CODE = (`(?:[^`\\]|\\.)*`);$/ms.exec(source)[1];
  return new Function("RELAY_TARGET_GUARD_SOURCE", `return ${template}`)(RELAY_TARGET_GUARD_SOURCE.replaceAll("\r\n", "\n"));
}
const zipped = netlify.buildRelayFunctionZip();
const page = netlify.buildIndexFile();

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
  dashboard: {
    presets: Object.fromEntries([...presets.PRESET_SOURCES].map((source) => [source, presets.buildPresetItems(source).map(({ name, models }) => ({ name, models }))])),
    locales: (await load("src/i18n/config.js")).LOCALES,
    ollamaModels: (await load("open-sse/config/ollamaModels.js")).ollamaModels,
    proxySources: (await load("src/shared/constants/publicProxySources.js")).PUBLIC_PROXY_SOURCES,
    geminiVoices: (await (await load("open-sse/handlers/ttsProviders/gemini.js")).fetchGeminiVoices()),
    coworkPlugins: { remote: cowork.exports.DEFAULT_PLUGINS, local: cowork.exports.LOCAL_STDIO_PLUGINS },
    // The small programs people put on servers elsewhere to send requests through.
    relays: {
      vercel: relay("vercel"),
      cloudflare: relay("cloudflare"),
      deno: relay("deno"),
      netlify: { zip: Buffer.from(zipped.zip).toString("base64"), sha256: zipped.sha256, page: Buffer.from(page.content).toString(), sha1: page.sha1 },
    },
  },
};

files.catalog = {
  names: PROVIDER_ALIASES,
  entries: registry.flatMap((provider) => (provider.models || []).map((m) => {
    const { contextWindow, maxOutput } = caps.getCapabilitiesForModel(provider.id, m.id);
    return { provider: provider.id, model: m.id, contextLength: m.contextLength, current: { contextWindow, maxOutput } };
  })),
};

/** What `Intl.DisplayNames` calls languages, scripts and regions in English. */
function names() {
  const letters = [..."abcdefghijklmnopqrstuvwxyz"];
  const pairs = letters.flatMap((a) => letters.map((b) => a + b));
  const languageNames = new Intl.DisplayNames(["en"], { type: "language" });
  const regionNames = new Intl.DisplayNames(["en"], { type: "region" });
  const pick = (codes, of, same = (c) => c) => Object.fromEntries(codes.map((c) => [c, of(c)]).filter(([c, name]) => name !== same(c)));
  const regions = pick([...pairs.map((c) => c.toUpperCase()), ...Array.from({ length: 1000 }, (_, i) => String(i).padStart(3, "0"))], (c) => regionNames.of(c));
  const languages = pick([...pairs, ...pairs.flatMap((p) => letters.map((c) => p + c))], (c) => languageNames.of(c));
  const inside = (name) => name.replaceAll("(", "[").replaceAll(")", "]");
  const scripts = {};
  for (const [a, b] of pairs.flatMap((p) => pairs.map((q) => [p, q]))) {
    const code = a[0].toUpperCase() + a.slice(1) + b;
    const name = languageNames.of(`sr-${code}`).slice("Serbian (".length, -1);
    if (name !== code) scripts[code] = name;
  }
  // Names of their own, such as "Brazilian Portuguese".
  const own = {};
  for (const [language, name] of Object.entries(languages)) {
    if (new Intl.Locale(language).toString() !== language) continue;
    for (const [code, part] of [...Object.entries(regions), ...Object.entries(scripts)]) {
      const known = languageNames.of(`${language}-${code}`);
      if (new Intl.Locale(`${language}-${code}`).toString() === `${language}-${code}` && known !== `${inside(name)} (${inside(part)})`) own[`${language}-${code}`] = known;
    }
  }
  // "UK" is another way to write "GB".
  const aliases = Object.fromEntries(Object.keys(regions).map((c) => [c, new Intl.Locale(`en-${c}`).region]).filter(([c, r]) => r !== c));
  return { icu: process.versions.icu, languages, scripts, regions, own, aliases };
}

const check = process.argv.includes("--check");
// They change with the version of Node only.
const named = path.join(OUT, "names.json");
if (!fs.existsSync(named) || JSON.parse(fs.readFileSync(named, "utf8")).icu === process.versions.icu) files.names = names();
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
