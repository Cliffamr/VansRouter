// What counts as the same when Node and the gateway play the same case.
//   node compare.mjs <work dir> [regex for case names] [regex for kinds] [max]
// lists the differences of an earlier run, equal ones together.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { settle } from "./linking.mjs";
import { honest, isDecoy } from "./opencode.mjs";
import { level } from "./profiles.mjs";
import { known, tidy } from "./sign-in.mjs";

const SAME_HEADERS = ["content-type", "cache-control", "access-control-allow-origin", "access-control-allow-methods", "access-control-allow-headers", "retry-after", "x-accel-buffering", "x-vansroute-selected-connection-id", "x-request-id", "x-ratelimit-remaining-requests", "location", "content-disposition", "x-9router-connection-id"];
// Set by the HTTP library, or different on purpose.
const CALL_NOISE = ["host", "connection", "user-agent", "content-length", "accept-encoding", "accept-language", "sec-fetch-mode", "transfer-encoding", "cache-control", "pragma", "x-platform-version"];
/** Replaces what is random or depends on the clock, keeping which is which. */
function plain(value) {
  const seen = new Map();
  const mark = (kind) => (m) => { if (!seen.has(m)) seen.set(m, `<${kind}${seen.size}>`); return seen.get(m); };
  return JSON.stringify(value, null, 1)
    .replace(/\b(?!0{8}-)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(1[789]\d{11})?\b/g, mark("uuid"))
    .replace(/"(conversationId|userEventId|userUniqueMessageId)": "[^"]*"/g, '"$1": "<id>"')
    // Made up by the code for Node-only providers.
    .replace(/"(project|sessionId|traceparent|x-statsig-id|x-iflow-signature)": "[^"]*"/g, '"$1": "<random>"')
    .replaceAll("application/json, application/json", "application/json").replaceAll("2023-06-01, 2023-06-01", "2023-06-01")
    .replace(/\b20\d\d-\d\d-\d\dT[\d:.]+Z/g, "<date>")
    .replace(/\[\d\d:\d\d:\d\d\]/g, "[<time>]")
    // Made of the time alone: two in one millisecond are the same.
    .replace(/\bchatcmpl-1[789]\d{11}\b/g, "chatcmpl-<ms>")
    .replace(/\b(chatcmpl|msg|resp|call|toolu|fc|rs|item|gen|req|cmpl|reasoning|ocgo|ses|auto)[-_](?!mock|abc123|grep1)[A-Za-z0-9_-]{5,}/g, (m, p) => mark(p)(m))
    .replace(/"id": "(<ms>|\d{13}|<date>)-[0-9a-z]{4,10}(-[^"]*)?"/g, '"id": "<id>$2"')
    .replace(/\b1[789]\d{11}\b/g, "<ms>").replace(/\b1[789]\d{8}\b/g, (m) => (m === "1760000000" ? m : "<s>"))
    .replace(/"expiresIn": 359\d/g, '"expiresIn": 3599').replace(/"expiresIn": 2\d{8}/g, '"expiresIn": <until 2035>')
    .replace(/"(ttft|total|latencyMs|firstByteMs|duration\w*)": ?\d+/g, '"$1": 0').replace(/latencyMs\\":\d+/g, 'latencyMs\\":0')
    .replace(/((?:response_time|upstream_latency)_ms\\":)\d+/g, "$1<n>")
    .replace(/\b\d+(\.\d+)?m?s\b/g, "<n>s").replace(/\bms=\d+/g, "ms=<n>")
    .replace(/127\.0\.0\.1:\d+/g, "127.0.0.1:<port>")
    .replace(/\$2[aby]\$10\$[./\w]{53}/g, "<hash>")
    .replace(/code=kode-1\.[\w-]{22}/g, "code=kode-1.<nonce>").replace(/code_verifier=[\w-]{43}/g, "code_verifier=<random>").replace(/(elapsedMs\\":)\d+/g, "$1<n>")
    .replace(/\brelay-m[0-9a-z]{7}\b/g, "relay-<ms>")
    .replace(/-{4}formdata-[\w-]+/g, "<boundary>")
    .replace(/\bsk-([0-9a-f]{16})-([0-9a-z]{6})-([0-9a-f]{8})\b/g, (m, machine, id, sum) => (sum === sumOf(machine + id) ? `sk-${machine}-<id>` : m));
}
/** The last part of an API key (`generateCrc`). */
const sumOf = (s) => crypto.createHmac("sha256", "e2e-key-secret").update(s).digest("hex").slice(0, 8);
/** The chart of the last 24 hours names each by the clock at which it begins. */
const CLOCK = new Intl.DateTimeFormat("en-US", { timeZone: "Asia/Jakarta", hour: "2-digit", minute: "2-digit", hour12: false });
function unclocked(answer) {
  const hours = /^\[\{"label":"\d\d:\d\d"/.test(answer.body) ? JSON.parse(answer.body) : [];
  // The clock may move on between the answer and here.
  const now = [0, 60e3].find((ms) => hours.length && hours.every((h, i) => h.label === CLOCK.format(answer.at - ms - (24 - i) * 3600e3)));
  return now === undefined ? answer.body : JSON.stringify(hours.map((h, i) => ({ ...h, label: `${24 - i} h ago` })));
}
// Lines that differ on purpose: the gateway does not wait three seconds for a
// token refresh that cannot work, and it ends the pending counter of a stream
// that closed before its start, which Node leaves to a timer. The identity
// headers of Claude Code matter to Node only. Node calls it an error of Bedrock
// when the client leaves.
// It closes the file twice into which Headroom writes, when that ends.
// Next says so when it cannot pass on an answer that was cut. A circuit breaker
// opens after five failures in 30 s; if after fewer, it still counts those of the
// cases before, and how many fall into that time depends on the speed.
const KNOWN = /\[TOKEN_REFRESH\] (Retry \d|Attempt \d|All \d retry)|\[PENDING\] END \(ERROR\)|\[ClaudeHeaders\]|Bedrock stream read failed: This operation was aborted|failed to pipe response|EBADF: bad file descriptor, close|circuit breaker opened after [1-4] failures/;
const line = (l) => l.replace(/^(Error deploying .* relay: )\w*Error: /, "$1").replace(/^(Cloudflare \S+( \S+)? error: ).*/, "$1").replace(/(bin=)\S+?\/(node|rust)\//, "$1<home>/").replace("OpenCode free lane overloaded", "OpenCode overloaded").replace(/(proactively \{"provider":"[\w-]+","expiresIn":)-?\d+/, "$1<n>").replace(/( ct=\S+.* cl=)(\d+|\?)$/, "$1<n>").replace(/(SSE→JSON failed: TypeError: terminated).*/, "$1").replace(/\[(\[ProviderFailure\] .*)\] undefined$/, "$1").replace(/(Failed to parse JSON from \S+:) (?!terminated|Unexpected end of JSON input).*/, "$1 <why>");
/** Requests that run side by side finish in any order. */
const ordered = (list) => {
  const key = (x) => JSON.stringify(x).replace(/\d{4}-\d\d-\d\dT[\d:.]+Z|\[\d\d:\d\d:\d\d\]|\b1[789]\d{8,11}\b|\d+ms|"(id|ttft|total)":("[^"]*"|\d+)/g, "");
  return list.map((x) => [key(x), x]).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, x]) => x);
};
/** Where the gateway does better on purpose: for which cases, what its result
 *  must be like there, and what has to be the same all the same. */
const BETTER = [
  // Node asks itself for these voices, without the login it wants.
  [/^dashboard\/voices\/login-public$/, (r) => r.answers[0].status === 200 && r.answers[0].body.includes('"model":"dg/aura-asteria-en"') && r.calls.length === 1, ["accounts"]],
  // An event stream that answers a JSON request and is cut crashes Node's route:
  // an empty 500, or "Invalid JSON body" for Responses clients. The gateway
  // answers 502 and tries the next account.
  [/\/sseforjsonreset\/json$/, (r) => r.answers.every((a) => a.status === 502 && a.body.includes("Invalid SSE response for non-streaming request")), ["calls", "usage"]],
  // So does a page that is cut.
  [/^fetch\/answer\/jina-reader\/reset$/, (r) => r.answers.every((a) => a.status === 502 && a.body.includes("terminated")), ["usage"]],
  // Node's `guardedFetch` never ends when an answer has more than 64 KB, and it
  // follows a redirect into the user's own network.
  [/^search\/own-address\/huge$/, (r) => r.answers[0].status === 200 && r.answers[0].body.includes("Punya sendiri 1"), ["calls", "usage"]],
  // Node looks for missing addresses once; behind the gateway that is when the
  // first one is missing, not when the page is opened first.
  [/^dashboard\/quota\/codex-new$/, (r) => r.answers.every((a) => a.status === 200 && a.body.includes("dari@token.id")), ["by", "log"]],
  // Node stumbles over an address that is not there.
  [/^dashboard\/sign-in\/oidc\/noplace$/, (r) => r.answers.filter((a) => JSON.stringify([a.headers, a.body]).replaceAll("%20", " ").includes("The OpenID service names no token endpoint")).length === 2, ["calls", "records", "log", "by"]],
  // Node takes the address for "compact" from the request before.
  [/^program\/codex\/compact$/, (r) => r.calls.length === 3 && r.calls.every((c) => c.url === "/backend-api/codex/responses/compact"), ["usage", "accounts"]],
  // Node leaves the old end of a token with the new one.
  [/^renewal\/video\/refused(-still)?$/, (r) => r.accounts.every((a) => a.data.expiresIn === 3600), ["answers", "calls", "usage", "log"]],
  // Tokens that were renewed while an account was tried out get lost in Node when
  // the account does not work all the same.
  [/^dashboard\/check\/renewed-in-vain\/(codex|nous)$/, (r) => r.accounts.every((a) => /-baru$/.test(a.data.accessToken) && /-baru$/.test(a.data.refreshToken)), ["answers", "calls", "log"]],
  // The recording Node makes up to try a model that writes down speech arrives as
  // the text "[object FormData]".
  [/^dashboard\/check\/ping-stt\//, (r) => r.calls.length > 0 && r.calls.every((c) => /^multipart/.test(c.headers["content-type"])) && !r.answers[0].body.includes("Invalid multipart"), []],
  // With Cline it also renews with the same old token once more, and stumbles
  // over a connection that breaks.
  [/^dashboard\/check\/renewed-in-vain\/cline$/, (r) => r.accounts.every((a) => /-baru$/.test(a.data.accessToken) && a.data.testStatus === "error") && r.calls.filter((c) => c.body).length === 6, ["usage"]],
  [/^dashboard\/check\/signed-in\/cline$/, (r) => r.answers[8].body.includes('"error":"fetch failed"') && r.accounts[8].data.testStatus === "error", ["calls"]],
  // Node asks npm past the proxy of the environment, which the tests stand behind.
  [/^dashboard\/small\/server/, (r) => r.answers.filter((a) => a.body.includes('"latestVersion":"99.1.0","hasUpdate":true')).length > 0 && r.calls.length <= 1, ["log"]],
  [/^search\/own-address\/moved-inside$/, (r) => r.answers[0].status === 502 && r.answers[0].body.includes("Blocked URL: private IP") && r.calls.length === 1, ["usage"]],
];
/** Node sends the text "[object FormData]" to Cloudflare in place of the form:
 *  the `FormData` of Next is unknown to its `fetch`. */
const FORMLESS = (c) => c.body === "[object FormData]";
/** Two parts of Node ask xAI once each where to go, whoever needs it first. */
const DIRECTIONS = (c) => c.host === "auth.x.ai" && c.url === "/.well-known/openid-configuration";
/** Combo members the gateway asks Node for arrive there as requests of their own,
 *  and what both print about them can come in any order. */
const ASKED = /^combo\/(node|unknown)-member/;
const PARALLEL = /^(combo\/(fusion|timeout|(node|unknown)-member)|key\/|(dashboard\/)?models\/)|^dashboard\/(login\/|keys\/use$|check\/(batch|ping-all))|^refused\/methods$|^provider\/kimchi\/|\/keys$/;
/** With a new key for the models, Node also writes the proxy it picked for this
 *  one request to the account. */
const PICKED = ["connectionProxyEnabled", "connectionProxyUrl", "connectionNoProxy", "connectionProxyPoolId", "vercelRelayUrl", "proxyPoolId", "noFitPool", "strictProxy"];
const unpicked = ({ data: { providerSpecificData: own, ...data }, ...a }) => ({ ...a, data: { ...data, providerSpecificData: own && Object.fromEntries(Object.entries(own).filter(([k]) => !PICKED.includes(k))) } });
const sorted = (v) => (v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, sorted(x)])) : v);
const OWN = /^(x-opencode-.*|user-agent|x-platform-version|content-type|accept|originator|version|session_id)$/i;
function shownOnly(text) {
  const all = JSON.parse(text);
  if (all.result?.headers) all.result.headers = Object.fromEntries(Object.entries(all.result.headers).filter(([k]) => !OWN.test(k)).sort());
  if (all.result?.body?.tools) all.result.body.tools = all.result.body.tools.filter((t) => !isDecoy(t));
  return JSON.stringify(all)
    .replace(/[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}(\d{13})?/g, "<id>").replace(/"project":"\w+-\w+-[\da-f]{5}"/g, '"project":"<x>"').replace(/"requestId":"agent\/[^"]*"/g, '"requestId":"<x>"')
    .replace(/"sessionId":"-\d+"/g, '"sessionId":"<x>"').replace(/"x-iflow-(timestamp|signature)":"\w+"/g, '"x-iflow-$1":"<x>"');
}
/** With one account that is locked for 30 s, whether the test gives up after 30 s
 *  or the chat before that is chance. */
const WAITED = /Test timed out after|Rate limit reached across 1 accounts/;
function view(r, name) {
  r = { ...r, calls: r.calls.filter((c) => !DIRECTIONS(c)) };
  // An end that is no time is `null` there, and here not written down.
  if (/^dashboard\/link\/code\/cline-flawed$/.test(name)) r = { ...r, accounts: r.accounts.map(({ data: { expiresIn, ...data }, ...a }) => ({ ...a, data: { ...data, ...(expiresIn === null ? {} : { expiresIn }) } })) };
  if (/^bedrock\/profile\//.test(name)) r = level(r);
  if (/^speech\/local\//.test(name)) r = JSON.parse(JSON.stringify(r).replace(/\/tmp\/tts-\w+/g, "/tmp/tts-<x>"));
  if (/^dashboard\/check\/ping\//.test(name)) r = { ...r, answers: r.answers.map((a) => (WAITED.test(a.body) ? { ...a, body: "<waited>" } : a)), log: r.log.filter((l) => !/client disconnected during cooldown|all accounts rate-limited — waited|fallback attempt limit reached|all 1 accounts locked/.test(l.line)) };
  // Each request is given ids of its own there, and the names providers get are
  // compared where they are really asked.
  if (/^dashboard\/translator\/step3\//.test(name)) r = { ...r, calls: r.calls.filter((c) => c.host !== "api.github.com"), answers: r.answers.map((a) => ({ ...a, body: shownOnly(a.body) })) };
  if (/^renewal\/nous\//.test(name)) r = { ...r, accounts: r.accounts.map(unpicked) };
  if (PARALLEL.test(name)) r = { ...r, calls: ordered(r.calls), usage: ordered(r.usage), details: ordered(r.details), log: ordered(r.log) };
  // Whether a stream ends before or after the combo says it began is chance.
  if (/^(combo\/|gemini\/names|program\/[\w-]+\/combo)/.test(name)) r = { ...r, log: [...r.log.filter((l) => !/\[COMBO\] Model \S+ succeeded/.test(l.line)), ...r.log.filter((l) => /\[COMBO\] Model \S+ succeeded/.test(l.line))] };
  // The two streams reach us in no fixed order; what Node prints of an error
  // object over several lines is left out.
  const log = (from) => r.log.filter((l) => l.from === from && !KNOWN.test(l.line)).map((l) => line(l.line)).filter((l) => !/^(\s|\})/.test(l))
    .filter((l) => !ASKED.test(name) || !l.includes("📥")).map((l) => (ASKED.test(name) ? l.replace(/ POST \S+ → /, " POST … → ") : l));
  // So do proxies of one millisecond.
  if (/\/(import|deploy)\//.test(name)) {
    const byName = (list) => [...list].sort((a, b) => (a.name + a.proxyUrl < b.name + b.proxyUrl ? -1 : 1));
    r = { ...r, answers: r.answers.map((a) => (a.body.startsWith('{"proxyPools":') ? { ...a, body: JSON.stringify({ proxyPools: byName(JSON.parse(a.body).proxyPools) }) } : a)) };
  }
  // What is added up over a day names the models in the order they finished.
  if (/\/ping-all$/.test(name)) r = { ...r, accounts: r.accounts.map(sorted), records: { ...r.records, usageDaily: r.records.usageDaily.map((d) => ({ ...d, data: JSON.parse(JSON.stringify(sorted(JSON.parse(d.data))).replace(/"rawModel":"[^"]*"/g, '"rawModel":"<last>"')) })) } };
  // Node writes these to its console in another shape when an account is tried out.
  if (/^dashboard\/(check\/renewed|plan\/)/.test(name)) r = { ...r, log: r.log.filter((l) => !/TOKEN_REFRESH|Error refreshing cline token/.test(l.line)) };
  // For JSON one side counts, the other sends it in pieces.
  const length = (h) => (/^audio/.test(h["content-type"]) ? { "content-length": h["content-length"] } : {});
  const pick = (h, keys) => Object.fromEntries(keys.filter((k) => h[k] !== undefined).map((k) => [k, h[k]]));
  const cookies = (a) => (a.headers["set-cookie"] ? { location: a.headers.location && known(a.headers.location, a.headers["set-cookie"]), "set-cookie": a.headers["set-cookie"].map((c) => tidy(c, a.at)).sort() } : {});
  // Node tells Headroom what it notes for itself, a secret among it.
  const isOurs = (k) => /^dashboard\/(headroom|aside)\//.test(name) && /^x-(9r|forwarded)-/.test(k);
  const drop = (h) => Object.fromEntries(Object.entries(h).filter(([k]) => !CALL_NOISE.includes(k) && !isOurs(k)).sort());
  // Next writes this one twice.
  const all = (h) => Object.fromEntries(Object.entries(h).filter(([k]) => !["date", "connection", "keep-alive", "transfer-encoding", "content-length", "x-answered-by"].includes(k)).map(([k, v]) => [k, v === "1, 1" ? "1" : v]).sort());
  // Node builds pages for new names when they are asked for, with keys made of chance.
  if (/^dashboard\/pages\/name\//.test(name)) r = { ...r, answers: r.answers.map((a) => ({ ...a, headers: { ...a.headers, ...(a.headers["x-nextjs-cache"] ? { "x-nextjs-cache": "HIT" } : {}) }, body: a.body.replace(/"[\w-]{21}([vm])"/g, '"<key>$1"') })) };
  return {
    answers: r.answers.map((a) => ({ status: a.status, how: a.how, headers: { ...(/^dashboard\/pages\//.test(name) ? all(a.headers) : pick(a.headers, SAME_HEADERS)), ...length(a.headers), ...cookies(a) }, body: settle(a.at ? unclocked(a) : a.body).split("\n") })),
    ...(r.answers.some((a) => a.by) ? { by: r.answers.map((a) => a.by) } : {}),
    calls: r.calls.map((c) => ({ ...c, headers: drop(c.headers) })),
    accounts: r.accounts,
    usage: r.usage,
    details: r.details,
    records: r.records,
    ...(r.files ? { files: r.files } : {}),
    log: { stdout: log("stdout"), stderr: log("stderr") },
  };
}
/** The kinds of result that differ, with the text to show. */
export function differences(name, node, rust) {
  if (node.calls.some(FORMLESS)) rust = { ...rust, calls: rust.calls.map((c, i) => (node.calls[i] && FORMLESS(node.calls[i]) && /^multipart/.test(c.headers["content-type"]) ? { ...c, body: node.calls[i].body, headers: { ...c.headers, "content-type": node.calls[i].headers["content-type"] } } : c)) };
  // Left out first: what follows compares the calls one by one.
  [node, rust] = honest(node, rust);
  const [a, b] = [view(node, name), view(rust, name)];
  const kinds = BETTER.find(([cases, good]) => cases.test(name) && good(rust))?.[2] || Object.keys(a);
  return kinds.map((k) => [k, plain(a[k]), plain(b[k])]).filter(([, x, y]) => x !== y);
}
export function firstDifference(a, b) {
  const [x, y] = [a.split("\n"), b.split("\n")];
  const i = x.findIndex((l, n) => l !== y[n]);
  const at = i < 0 ? x.length : i;
  const cut = (l) => l.slice(Math.max(0, at - 1), at + 3).map((t) => `      ${t.slice(0, 400)}`).join("\n");
  return `    node:\n${cut(x)}\n    rust:\n${cut(y)}`;
}

/** Changed lines only: `-` Node, `+` gateway. */
function changes(a, b) {
  const [x, y] = [a.split("\n"), b.split("\n")];
  let [i, j] = [0, 0];
  const out = [];
  while (i < x.length || j < y.length) {
    if (x[i] === y[j]) { i++; j++; continue; }
    const near = (l, from, want) => { const at = l.slice(from, from + 60).indexOf(want); return at < 0 || want === undefined ? 1e9 : at; };
    const [skipX, skipY] = [near(x, i, y[j]), near(y, j, x[i])];
    if (skipX <= skipY && skipX < 1e9) while (skipX && x[i] !== y[j]) out.push(`- ${x[i++].trim()}`);
    else if (skipY < 1e9) while (x[i] !== y[j]) out.push(`+ ${y[j++].trim()}`);
    else { if (i < x.length) out.push(`- ${x[i++].trim()}`); if (j < y.length) out.push(`+ ${y[j++].trim()}`); }
  }
  return out;
}
if (process.argv[1] === import.meta.filename) {
  const [dir, names = ".", kinds = ".", max = "30"] = process.argv.slice(2);
  const groups = new Map();
  for (const d of fs.readdirSync(dir)) {
    const file = path.join(dir, d, "sides.json");
    if (!fs.existsSync(file)) continue;
    const { node, rust } = JSON.parse(fs.readFileSync(file, "utf8"));
    for (const name of Object.keys(node).filter((n) => new RegExp(names).test(n))) {
      for (const [k, a, b] of differences(name, node[name], rust[name]).filter(([k]) => new RegExp(kinds).test(k))) {
        const text = `${k}\n${changes(a, b).slice(0, 14).map((l) => `    ${l.slice(0, 330)}`).join("\n")}`.replace(/(openai|anthropic)-compatible-[\w-]+/gi, "<provider>");
        groups.set(text, [...(groups.get(text) || []), name]);
      }
    }
  }
  const list = [...groups].sort((a, b) => b[1].length - a[1].length);
  console.log(`${list.length} kinds of difference`);
  for (const [text, all] of list.slice(0, Number(max))) console.log(`\n${all.length}x ${all.slice(0, 5).join(" ")}\n  ${text}`);
}
