// The parts of the made-up providers that are peculiar to Amazon and Google:
// signed requests, binary streams and sign-in with a service account. What is
// signed is checked here, and then replaced by a word for the comparison.
import crypto from "node:crypto";
import zlib from "node:zlib";
import { SECRETS } from "./profiles.mjs";

// ── Amazon ──────────────────────────────────────────────────────────────────

const sha = (data) => crypto.createHash("sha256").update(data).digest("hex");
const hmac = (key, data) => crypto.createHmac("sha256", key).update(data).digest();
const escape = (s) => encodeURIComponent(s).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);
/** How long ago something may have been signed. */
const isNow = (ms) => Math.abs(Date.now() - ms) < 60_000;

/** For Bedrock: which script to play, for which model and in which format.
 *  The secret key of an account is the text behind `sk-`, the other key all of
 *  it, with `AKIA` or `ASIA` in front. */
export function amazon(call) {
  const { host, url } = call;
  if (/^bedrock\.[a-z0-9-]+\.amazonaws\.com$/.test(host)) return { key: verify(call) };
  if (!/^bedrock-runtime\.[a-z0-9-]+\.amazonaws\.com$/.test(host)) return null;
  const key = verify(call);
  const [, , model, action] = url.split("/").map(decodeURIComponent);
  return { key, model, format: /(^|[./])xai\./.test(model) ? "openai" : "claude", streamed: action === "invoke-with-response-stream" };
}
/** Replaces a signature by a word if it is right. Keys of an account are their
 *  own secret, those of a profile have one of `secrets`. */
export function verify({ method = "POST", host, url, headers, raw }, secrets = SECRETS) {
  const [, id, day, region, scope, names, signature] = /^AWS4-HMAC-SHA256 Credential=([^/]+)\/(\d+)\/([^/]+)\/(\S+), SignedHeaders=(\S+), Signature=(\w+)$/.exec(headers.authorization) || [];
  const key = (id || "").replace(/^A[KS]IA/, "");
  const time = headers["x-amz-date"] || "";
  const lines = (names || "").split(";").map((n) => `${n}:${String(headers[n]).trim().replace(/\s+/g, " ")}\n`).join("");
  const request = [method, url.split("/").map(escape).join("/"), "", lines, names, sha(raw)].join("\n");
  const text = ["AWS4-HMAC-SHA256", time, `${day}/${region}/${scope}`, sha(request)].join("\n");
  const signs = (secret) => hmac([day, region, ...(scope || "").split("/")].reduce(hmac, `AWS4${secret}`), text).toString("hex") === signature;
  const right = host.includes(`.${region}.`) && time.startsWith(day) && isNow(Date.parse(time.replace(/^(....)(..)(..)T(..)(..)(..)Z$/, "$1-$2-$3T$4:$5:$6Z"))) && [key, ...secrets].some(signs);
  if (right) {
    headers.authorization = headers.authorization.replace(day, "<day>").replace(signature, "<right>");
    headers["x-amz-date"] = "<now>";
  }
  return key;
}

const u16 = (n) => { const b = Buffer.alloc(2); b.writeUInt16BE(n); return b; };
const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32BE(n >>> 0); return b; };
const header = (name, value, type = 7) => Buffer.concat([Buffer.from([name.length]), Buffer.from(name), Buffer.from([type]), ...(type === 7 || type === 6 ? [u16(Buffer.byteLength(value))] : []), Buffer.from(value)]);
/** One frame of `application/vnd.amazon.eventstream`. */
function frame(headers, payload, { total, size } = {}) {
  const head = Buffer.concat(Array.isArray(headers) ? headers : Object.entries(headers).map(([k, v]) => header(k, v)));
  const body = Buffer.from(payload === undefined ? "" : typeof payload === "string" ? payload : JSON.stringify(payload));
  const start = Buffer.concat([u32(total ?? 16 + head.length + body.length), u32(size ?? head.length)]);
  const data = Buffer.concat([start, u32(zlib.crc32(start)), head, body]);
  return Buffer.concat([data, u32(zlib.crc32(data))]);
}
const EVENT = { ":event-type": "chunk", ":content-type": "application/json", ":message-type": "event" };
const chunk = (text) => frame(EVENT, { bytes: Buffer.from(text).toString("base64"), p: "abcdefghijk".slice(0, text.length % 11) });
const broken = (b, at) => { const out = Buffer.from(b); out[at < 0 ? out.length + at : at] ^= 0xff; return out; };
const throttled = (payload, more = {}) => frame({ ":message-type": "exception", ":exception-type": "throttlingException", ":content-type": "application/json", ...more }, payload);

/** What goes wrong with the frames of a stream. */
const FRAMES = {
  badsum: (all) => [...all.slice(0, 4), broken(all[4], -1), ...all.slice(5)],
  badstart: (all) => [...all.slice(0, 4), broken(all[4], 9), ...all.slice(5)],
  tiny: (all) => [...all.slice(0, 4), frame(EVENT, {}, { total: 12 })],
  huge: (all) => [...all.slice(0, 4), frame(EVENT, {}, { total: 25 * 1024 * 1024 })],
  hugehead: (all) => [...all.slice(0, 4), frame(EVENT, {}, { size: 200 * 1024, total: 1024 * 1024 })],
  overhead: (all) => [...all.slice(0, 4), frame(EVENT, {}, { size: 1000 })],
  news: (all) => [...all.slice(0, 3), frame({ ...EVENT, ":event-type": "metadata" }, { metrics: 1 }), frame({ ":message-type": "event" }), frame([header(":event-type", "ab", 6)], "  "), ...all.slice(3)],
  exception: (all) => [...all.slice(0, 5), throttled({ message: "Too many tokens, please wait before trying again." }), ...all.slice(5)],
  exceptionfirst: () => [throttled({ Message: "Terlalu banyak permintaan" })],
  exceptionbare: (all) => [...all.slice(0, 5), frame({ ":message-type": "exception" })],
  errorframe: (all) => [...all.slice(0, 5), frame({ ":message-type": "error", ":error-code": "InternalFailure", ":error-message": "An internal server error occurred." })],
  exceptionodd: (all) => [...all.slice(0, 5), throttled({ message: { a: 1 } }, { ":exception-type": "" })],
  nobytes: (all) => [...all.slice(0, 5), frame(EVENT, { p: "abc" }), ...all.slice(5)],
  nopayload: (all) => [...all.slice(0, 5), frame(EVENT), ...all.slice(5)],
  notype: (all) => [...all.slice(0, 5), chunk('{"a":1}'), ...all.slice(5)],
  nojson: (all) => [...all.slice(0, 5), chunk('{"type":"mess'), ...all.slice(5)],
  payloadtext: (all) => [...all.slice(0, 5), frame(EVENT, "bukan json"), ...all.slice(5)],
  midframe: (all) => [...all.slice(0, 5), all[5].subarray(0, 30)],
  midstart: (all) => [...all.slice(0, 5), all[5].subarray(0, 7)],
  noend: (all) => all.slice(0, -1),
  double: (all) => [...all.slice(0, 5), frame([header(":event-type", "chunk"), header(":event-type", "chunk")], {})],
  badtype: (all) => [...all.slice(0, 5), frame([header(":event-type", "chunk"), header("aneh", "x", 10)], {})],
  short: (all) => [...all.slice(0, 5), frame([header(":event-type", "chunk"), Buffer.from([200, 97, 98])], {})],
  shortvalue: (all) => [...all.slice(0, 5), frame([header(":event-type", "chunk"), header("n", "ab", 4)], {})],
  alltypes: (all) => [...all.slice(0, 5), frame([header("ya", "", 0), header("tidak", "", 1), header("byte", "\x01", 2), header("short", "ab", 3), header("int", "abcd", 4), header("long", "12345678", 5), header("bytes", "xyz", 6), ...Object.entries(EVENT).map(([k, v]) => header(k, v)), header("time", "12345678", 8), header("uuid", "1234567890123456", 9), header("", "kosong")], JSON.stringify({ bytes: Buffer.from('{"type":"ping","choices":[]}').toString("base64") })), ...all.slice(5)],
  glued: (all) => [Buffer.concat(all)],
};
export const FRAMED = Object.keys(FRAMES);
/** The same stream in frames; `sse` is a list of server-sent events. */
export function frames(sse, script) {
  const all = sse.flatMap((e) => [...e.matchAll(/^data: ?(.*?)\r?$/gm)].map((m) => m[1])).filter((t) => t !== "[DONE]").map(chunk);
  return FRAMES[script]?.(all) || all;
}

// ── Google ──────────────────────────────────────────────────────────────────

const pair = (type, publicExponent) => crypto.generateKeyPairSync("rsa", { modulusLength: 2048, publicExponent, privateKeyEncoding: { type, format: "pem" }, publicKeyEncoding: { type: "spki", format: "pem" } });
const KEYS = pair("pkcs8", 65537);
/** One the gateway leaves to Node. */
const RARE = pair("pkcs8", 3);
export const PRIVATE = { usual: KEYS.privateKey, rare: RARE.privateKey, old: pair("pkcs1", 65537).privateKey };
/** The file of a service account whose token is `sk-<script>…`. */
export const serviceAccount = (script, more = {}) => JSON.stringify({
  type: "service_account", project_id: "proyek-uji", private_key_id: "abc", private_key: KEYS.privateKey,
  client_email: `sk-${script}@proyek-uji.iam.gserviceaccount.com`, client_id: "1", token_uri: "https://oauth2.googleapis.com/token", ...more,
}, null, 2);
export const userAccount = (script, more = {}) => JSON.stringify({ type: "authorized_user", client_id: "id-1", client_secret: "rahasia", refresh_token: `sk-${script}`, ...more });

/** Google's address for tokens: what it answers. */
export function google({ host, url, raw, body }) {
  if (host !== "oauth2.googleapis.com" || url !== "/token") return null;
  const form = Object.fromEntries(new URLSearchParams(raw));
  let token = form.refresh_token;
  if (form.assertion) {
    const [head, claims, signature] = form.assertion.split(".");
    const [h, c] = [head, claims].map((t) => JSON.parse(Buffer.from(t, "base64url")));
    const right = [KEYS, RARE].some((k) => crypto.verify("sha256", Buffer.from(`${head}.${claims}`), k.publicKey, Buffer.from(signature, "base64url")));
    if (right && isNow(c.iat * 1000) && c.exp === c.iat + 3600) form.assertion = { ...h, ...c, iat: "<now>", exp: "<in an hour>", signature: "<right>" };
    token = c.iss.replace(/@.*/, "");
  }
  body.form = form;
  const script = /^sk-token(\w+)/.exec(token)?.[1];
  if (script === "bad") return { status: 400, json: { error: "invalid_grant", error_description: "Invalid JWT Signature." } };
  if (script === "none") return { status: 200, json: { expires_in: 3599, token_type: "Bearer" } };
  if (script === "text") return { status: 200, json: "bukan json" };
  if (script === "gone") return { gone: true };
  const expires_in = script === "endless" ? undefined : { brief: 200, words: "3599" }[script] ?? 3599;
  return { status: 200, json: { access_token: token.replace(/^sk-token[a-z]+-/, "sk-"), expires_in, token_type: "Bearer" } };
}
/** What Vertex says when somebody asks for a model that is not there. */
export function vertex({ host, path, script }) {
  if (host !== "aiplatform.googleapis.com" || !path.includes("__probe__")) return null;
  const error = { code: 404, message: script === "noproject" ? "API key not valid. Please pass a valid API key." : "Publisher Model `projects/proyek-77/locations/global/publishers/google/models/__probe__` was not found.", status: "NOT_FOUND" };
  return { status: 404, json: script === "inalist" ? [{ error }] : { error } };
}
/** Videos: started, asked for, and what becomes of them. */
export function veo({ path, body, script }) {
  if (path.endsWith(":predictLongRunning")) return { json: script === "odd" ? { a: 1 } : { name: path.replace(/^\/v1\//, "").replace(/:.*/, `/operations/op-${script}`) } };
  if (!path.endsWith(":fetchPredictOperation")) return null;
  const done = (response) => ({ json: { name: body.operationName, done: true, response } });
  return {
    pending: { json: { name: body.operationName, metadata: { x: 1 } } },
    failed: { json: { name: body.operationName, done: true, error: { code: 3, message: "Ditolak" } } },
    samples: done({ generateVideoResponse: { generatedSamples: [{ video: { uri: "gs://x/a.mp4" } }, { video: { bytesBase64Encoded: "QUJD", mimeType: "video/webm" } }, { uri: "https://x.example/b.mp4", mimeType: "video/quicktime" }, {}] } }),
    none: done({ raiMediaFilteredCount: 1 }),
    hole: done({ videos: [null] }),
    notalist: done({ videos: "x" }),
    odd: { json: { a: 1 } },
  }[script] || done({ videos: [{ gcsUri: "gs://x/1.mp4", mimeType: "video/mp4" }, { bytesBase64Encoded: "QUJD" }] });
}
