// Profiles of Amazon's command line tools: the files, what Amazon's servers say,
// and the cases.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { verify } from "./cloud.mjs";

const REGIONS = ["us-east-1", "eu-west-1", "ap-southeast-3"];
export const AMAZON = [...REGIONS.flatMap((r) => [`sts.${r}.amazonaws.com`, `portal.sso.${r}.amazonaws.com`, `oidc.${r}.amazonaws.com`, `${r}.signin.aws.amazon.com`]), "sts.cn-north-1.amazonaws.com.cn"];

const role = (how) => `arn:aws:iam::123456789012:role/${how}`;
const print = (x) => `printf '%s' '${typeof x === "string" ? x : JSON.stringify(x)}'`;
const PRINTED = { Version: 1, AccessKeyId: "AKIAsk-ok-cetak", SecretAccessKey: "rahasia-cetak", SessionToken: "sesi-cetak" };
const FAR = "2035-01-01T00:00:00Z";
const HOWS = { ok: "", brief: "", past: "", denied: "", keyless: "", none: "", e500: "", busy: "", flaky: "", html: "", gone: "", plain: "", bare: "", again: "", minute: "", refused: "" };

/** What a program prints that a profile names. */
const PROGRAMS = {
  ok: print({ ...PRINTED, Expiration: FAR }), endless: print(PRINTED), sessionless: print({ ...PRINTED, SessionToken: undefined }), version: print({ ...PRINTED, Version: 2 }), text: print("bukan json"), nothing: "true", fails: "echo rusak >&2; exit 3",
  missing: "/tidak/ada --x", keyless: print({ Version: 1 }), nulls: print({ ...PRINTED, AccessKeyId: null }), past: print({ ...PRINTED, Expiration: "2001-01-01T00:00:00Z" }), words: print({ ...PRINTED, Expiration: "besok" }), list: print("[1]"), null: print("null"), env: `printf '{"Version":1,"AccessKeyId":"AKIAsk-ok-%s","SecretAccessKey":"x"}' "$AWS_ACCESS_KEY_ID"`,
  spaces: `sleep 0; echo '  ${JSON.stringify(PRINTED)}  '`,
};
const START = "https://contoh.awsapps.com/start";
const sso = (how, more = "") => `sso_session = kantor\nsso_account_id = 123456789012\nsso_role_name = ${how}\n${more}`;
const old = (how, start = START) => `sso_start_url = ${start}\nsso_region = eu-west-1\nsso_account_id = 123456789012\nsso_role_name = ${how}\n`;
/** Sessions whose stored token is like this. */
const SESSIONS = {
  kantor: { accessToken: "masuk", expiresAt: "2035-01-01T00:00:00Z" }, habis: { accessToken: "masuk", expiresAt: "2001-01-01T00:00:00Z" }, segar: { accessToken: "lama", expiresAt: "2001-01-01T00:00:00Z", clientId: "k", clientSecret: "r", refreshToken: "segar-ok", registrationExpiresAt: FAR, region: "eu-west-1", startUrl: START },
  tolak: { accessToken: "lama", expiresAt: "2001-01-01T00:00:00Z", clientId: "k", clientSecret: "r", refreshToken: "segar-denied" }, kosong: {}, rusak: "{", tanpabatas: { accessToken: "masuk" }, kata: { accessToken: "masuk", expiresAt: "besok" }, tanpakunci: { accessToken: "lama", expiresAt: "2001-01-01T00:00:00Z", clientId: "k", clientSecret: "r" },
  kurang: { accessToken: "lama", expiresAt: "2001-01-01T00:00:00Z", clientId: "k", clientSecret: "r", refreshToken: "segar-less" },
};
const own = (session) => `sso_session = ${session}\nsso_account_id = 1\nsso_role_name = ok\n`;

/** Sessions of `aws login`. */
const soon = (s) => new Date(Date.now() + s * 1000).toISOString();
const keys = (how, end) => ({ accessKeyId: `ASIAsk-ok-${how}`, secretAccessKey: "r", sessionToken: `sesi-${how}`, accountId: "1", expiresAt: end });
const LOGINS = (key) => ({
  ok: { accessToken: keys("login", FAR) }, segar: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-ok" }, sebentar: { accessToken: keys("lama", soon(200)), refreshToken: "segar-ok" }, bertahan: { accessToken: keys("lama", soon(200)), refreshToken: "segar-expired" }, putus: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-gone" },
  expired: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-expired" }, changed: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-changed" }, permission: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-permission" }, other: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-other" }, invalid: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-invalid" },
  less: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-less" }, endless: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-endless" }, kunci: { accessToken: keys("lama", soon(-60)), refreshToken: "segar-ok", dpopKey: "bukan kunci" }, kurang: { accessToken: { ...keys("x", FAR), accountId: undefined }, refreshToken: "", dpopKey: key }, rusak: "{", kata: { accessToken: keys("login", "besok") },
});

const CREDENTIALS = `
; komentar
[kerja]
aws_access_key_id = AKIAsk-ok-kerja # komentar
aws_secret_access_key=rahasia=/+x
[sesi]
aws_access_key_id = AKIAsk-ok-sesi
aws_secret_access_key = r
aws_session_token = ses/i+=
region = eu-west-1
[setengah]
aws_access_key_id = AKIAsk-ok-setengah
[menang]
aws_access_key_id = AKIAsk-ok-credentials
[default]
aws_access_key_id = AKIAsk-ok-baku
aws_secret_access_key = r
[pro fil]
aws_access_key_id = AKIAsk-ok-spasi
aws_secret_access_key = r
[profile bertanda]
aws_access_key_id = AKIAsk-ok-bertanda
aws_secret_access_key = r
`;
const profile = (name, text) => `[profile ${name}]\n${text}\n`;
const CONFIG = [
  profile("menang", "aws_access_key_id = AKIAsk-ok-config\naws_secret_access_key = r"),
  profile("\"dalam kutip\"", "aws_access_key_id = AKIAsk-ok-kutip\naws_secret_access_key = r"), profile("'kutip'", "aws_access_key_id = AKIAsk-ok-kutip2\naws_secret_access_key = r"),
  "[tanpa-awalan]\naws_access_key_id = AKIAsk-ok-x\naws_secret_access_key = r\n",
  profile("kosong", "region = eu-west-1"), profile("anak", "s3 =\n  max_concurrent_requests = 5\n  aws_access_key_id = bukan\naws_access_key_id = AKIAsk-ok-anak\naws_secret_access_key = r"),
  profile("galat", "aws_access_key_id = AKIAsk-e403-galat\naws_secret_access_key = r"),
  ...Object.keys(HOWS).map((how) => profile(`peran-${how}`, `role_arn = ${role(how)}\nsource_profile = kerja\n`)),
  profile("peran-lengkap", `role_arn = ${role("ok")}\nsource_profile = sesi\nregion = eu-west-1\nrole_session_name = saya di-sini\nexternal_id = luar&=+ ü\nduration_seconds = 900`),
  profile("peran-odd", `role_arn = ${role("ok")}\nsource_profile = kerja\nduration_seconds = 15m`), profile("peran-kata", `role_arn = ${role("ok")}\nsource_profile = kerja\nduration_seconds = lama`),
  profile("peran-mfa", `role_arn = ${role("ok")}\nsource_profile = kerja\nmfa_serial = arn:aws:iam::1:mfa/x`), profile("peran-hilang", `role_arn = ${role("ok")}\nsource_profile = tidak-ada`), profile("peran-cina", `role_arn = arn:aws-cn:iam::1:role/ok\nsource_profile = kerja\nregion = cn-north-1`),
  profile("peran-dua", `role_arn = ${role("kedua")}\nsource_profile = peran-lengkap`), profile("putar-a", `role_arn = ${role("ok")}\nsource_profile = putar-b`), profile("putar-b", `role_arn = ${role("ok")}\nsource_profile = putar-a`), profile("sendiri", `role_arn = ${role("ok")}\nsource_profile = sendiri\naws_access_key_id = AKIAsk-ok-sendiri\naws_secret_access_key = r`),
  profile("peran-dari-program", `role_arn = ${role("ok")}\nsource_profile = program-ok`), profile("peran-dari-sso", `role_arn = ${role("ok")}\nsource_profile = sso-ok`), profile("peran-saja", `role_arn = ${role("ok")}`), profile("peran-keduanya", `role_arn = ${role("ok")}\nsource_profile = kerja\ncredential_source = Environment`),
  profile("peran-kunci", `role_arn = ${role("ok")}\nsource_profile = kerja\naws_access_key_id = AKIAsk-ok-kunci\naws_secret_access_key = r`),
  profile("lingkungan", `role_arn = ${role("ok")}\ncredential_source = Environment`), profile("sumber-odd", `role_arn = ${role("ok")}\ncredential_source = Bulan`), profile("sumber-lewat", `role_arn = ${role("ok")}\nsource_profile = sumber-saja`), profile("sumber-saja", "credential_source = Environment"),
  profile("mesin", `role_arn = ${role("ok")}\ncredential_source = Ec2InstanceMetadata`), profile("wadah", `role_arn = ${role("ok")}\ncredential_source = EcsContainer`),
  ...["ok", "denied", "none", "keyless"].map((how) => profile(`web-${how}`, `role_arn = ${role(how)}\nweb_identity_token_file = HOME/.aws/web\n${how === "ok" ? "role_session_name = sesi-web" : ""}`)), profile("web-hilang", `role_arn = ${role("ok")}\nweb_identity_token_file = HOME/.aws/tidak-ada`), profile("web-wilayah", `role_arn = ${role("ok")}\nweb_identity_token_file = HOME/.aws/web\nregion = eu-west-1`),
  ...Object.entries(PROGRAMS).map(([name, line]) => profile(`program-${name}`, `credential_process = ${line}`)),
  ...Object.keys(HOWS).map((how) => profile(`sso-${how}`, sso(how))), profile("sso-lama", old("ok")), profile("sso-lama-hilang", old("ok", "https://lain")), profile("sso-lama-habis", old("ok", "https://habis")), profile("sso-lama-kosong", old("ok", "https://kosong")), profile("sso-setengah", "sso_start_url = https://x\nregion = eu-west-1"), profile("sso-tanpa-peran", "sso_session = kantor"), profile("sso-tanpa-sesi", own("bukan-sesi")),
  ...Object.keys(SESSIONS).map((name) => profile(`sesi-${name}`, own(name))), profile("sesi-setengah", own("setengah")),
  ...Object.keys(SESSIONS).map((name) => `[sso-session ${name}]\nsso_start_url = ${START}\nsso_region = eu-west-1\nsso_registration_scopes = sso:account:access\n`), "[sso-session setengah]\nsso_start_url = x\n",
  ...Object.keys(LOGINS()).map((name) => profile(`login-${name}`, `login_session = arn:aws:sts::1:assumed-role/${name}\nregion = eu-west-1`)), profile("login-hilang", "login_session = tidak-ada\nregion = eu-west-1"), profile("login-tanpa-wilayah", "login_session = arn:aws:sts::1:assumed-role/tanpa-wilayah"),
  "[services lokal]\nsts =\n  endpoint_url = http://127.0.0.1:1\n",
].join("");

/** Writes the files into a home. */
export function furnish(home) {
  const put = (file, text) => { const at = path.join(home, ".aws", file); fs.mkdirSync(path.dirname(at), { recursive: true }); fs.writeFileSync(at, typeof text === "string" ? text : JSON.stringify(text)); };
  put("credentials", CREDENTIALS);
  put("config", CONFIG.replaceAll("HOME", home));
  const { privateKey } = crypto.generateKeyPairSync("ec", { namedCurve: "prime256v1", privateKeyEncoding: { type: "sec1", format: "pem" }, publicKeyEncoding: { type: "spki", format: "pem" } });
  const logins = LOGINS(privateKey);
  for (const [name, token] of Object.entries({ ...logins, "tanpa-wilayah": logins.segar })) put(`login/cache/${crypto.createHash("sha256").update(`arn:aws:sts::1:assumed-role/${name}`).digest("hex")}.json`, typeof token === "string" ? token : { clientId: "arn:aws:signin:::devtools/same-device", refreshToken: "x", idToken: "id", dpopKey: privateKey, ...token });
  put("web", "tanda-web");
  const cached = (id, token) => put(`sso/cache/${crypto.createHash("sha1").update(id).digest("hex")}.json`, token);
  for (const [name, token] of Object.entries(SESSIONS)) cached(name, token);
  cached(START, SESSIONS.kantor);
  cached("https://habis", SESSIONS.habis);
  cached("https://kosong", {});
}
/** The stored tokens, which a renewal changes. */
export const kept = (home) => ["sso", "login"].flatMap((kind) => {
  const dir = path.join(home, ".aws", kind, "cache");
  return fs.readdirSync(dir).map((name) => [name, fs.readFileSync(path.join(dir, name), "utf8")]);
});
/** Keys in the environment, and where the metadata of a machine and of a container are. */
export const surroundings = (port) => ({ AWS_ACCESS_KEY_ID: "AKIAsk-ok-env", AWS_SECRET_ACCESS_KEY: "rahasia-env", AWS_SESSION_TOKEN: "sesi-env", AWS_EC2_METADATA_SERVICE_ENDPOINT: `http://127.0.0.1:${port}`, AWS_CONTAINER_CREDENTIALS_FULL_URI: `http://127.0.0.1:${port}/wadah?x=1`, AWS_CONTAINER_AUTHORIZATION_TOKEN: "tanda-wadah" });

/** The secrets in the files, and those the made-up servers give. */
export const SECRETS = ["r", "x", "rahasia=/+x", "rahasia-cetak", "rahasia-env", ...Object.keys(HOWS).concat("kedua").map((how) => `rahasia & ${how}`)];
const good = (json) => ({ status: 200, json });
const xml = (status, json) => ({ status, json, headers: { "content-type": "text/xml" } });
const fails = (code, message) => `<ErrorResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><Error><Type>Sender</Type><Code>${code}</Code><Message>${message}</Message></Error><RequestId>r-1</RequestId></ErrorResponse>`;
/** What Amazon answers, `null` for all other calls. */
export function amazon({ method, host, url, raw, body, headers }, nth) {
  const at = url.split("?")[0];
  if (host === "mock") {
    if (at === "/latest/api/token" && method === "PUT") return good("tanda-mesin");
    if (at === "/latest/meta-data/iam/security-credentials/") return good("peran-mesin\n");
    if (at === "/latest/meta-data/iam/security-credentials/peran-mesin") return good({ Code: "Success", AccessKeyId: "AKIAsk-ok-mesin", SecretAccessKey: "r", Token: "sesi-mesin", Expiration: FAR });
    return at === "/wadah" ? good({ AccessKeyId: "AKIAsk-ok-wadah", SecretAccessKey: "r", Token: "sesi-wadah", Expiration: FAR }) : null;
  }
  if (!AMAZON.includes(host)) return null;
  const ends = { minute: new Date(Date.now() + 200e3).toISOString(), brief: new Date(Date.now() + 360e3).toISOString(), past: "2001-01-01T00:00:00Z", bare: undefined };
  const form = new URLSearchParams(raw);
  const common = (how, say, tried) => {
    if (how === "gone") return { gone: true };
    if (how === "html") return { status: 502, json: "<html>rusak</html>", headers: { "content-type": "text/html" } };
    if (how === "plain") return { status: 403, json: "", headers: {} };
    if (how === "e500") return say(500, "InternalFailure", "Gangguan");
    if (how === "busy") return say(429, "Throttling", "Pelan &amp; sabar");
    if (how === "flaky" && !tried) return say(503, "ServiceUnavailable", "Sebentar");
    return how === "denied" || how === "refused" ? say(403, "AccessDenied", "User: x is not authorized &lt;a&gt; &#x26;\n b") : null;
  };
  if (host.startsWith("sts.")) {
    if (headers.authorization) verify({ host, url, headers, raw });
    const how = form.get("RoleArn").split("/").pop();
    const answer = common(how, (status, code, message) => xml(status, fails(code, message)), nth(`sts ${how}`));
    const action = form.get("Action");
    const end = how in ends ? ends[how] : FAR;
    const keys = how === "none" ? "" : `<Credentials><AccessKeyId>${how === "keyless" ? "" : `ASIAsk-ok-${how}`}</AccessKeyId><SecretAccessKey>rahasia &amp; ${how}</SecretAccessKey><SessionToken>sesi-${how}</SessionToken>${end ? `<Expiration>${end}</Expiration>` : ""}</Credentials>`;
    return { ...(answer || xml(200, `<?xml version="1.0"?>\n<${action}Response xmlns="https://sts.amazonaws.com/doc/2011-06-15/">\n <${action}Result>\n  <AssumedRoleUser><Arn>arn:aws:sts::1:assumed-role/x/y</Arn></AssumedRoleUser>${keys}\n </${action}Result><ResponseMetadata><RequestId>r</RequestId></ResponseMetadata>\n</${action}Response>`)), form: Object.fromEntries(form) };
  }
  const says = (status, code, message) => ({ status, json: { message }, headers: { "content-type": "application/json", "x-amzn-errortype": `${code}Exception:http://x` } });
  if (host.startsWith("portal.")) {
    const how = new URLSearchParams(url.split("?")[1]).get("role_name");
    if (headers["x-amz-sso_bearer_token"] !== "masuk" && headers["x-amz-sso_bearer_token"] !== "baru") return says(401, "Unauthorized", "Session token not found or invalid");
    return common(how, says, nth(`sso ${how}`)) || good(how === "none" ? {} : { roleCredentials: { accessKeyId: how === "keyless" ? "" : `ASIAsk-ok-${how}`, secretAccessKey: "r", sessionToken: `sesi-${how}`, expiration: how === "bare" ? 0 : Date.parse(ends[how] || FAR) } });
  }
  if (host.startsWith("oidc.")) return { ok: good({ accessToken: "baru", expiresIn: 28800, refreshToken: "segar-lagi", tokenType: "Bearer" }), less: good({ accessToken: "baru" }) }[body.refreshToken.split("-")[1]] || { status: 400, json: { error: "invalid_grant", error_description: "Tidak berlaku" }, headers: { "content-type": "application/json", "x-amzn-errortype": "InvalidGrantException" } };
  // What proves that the caller has the key of the session.
  const [head, claims, signature] = (headers.dpop || "").split(".");
  const open = (x) => JSON.parse(Buffer.from(x, "base64url"));
  const right = crypto.verify("sha256", `${head}.${claims}`, { key: crypto.createPublicKey({ key: open(head).jwk, format: "jwk" }), dsaEncoding: "ieee-p1363" }, Buffer.from(signature, "base64url"));
  const { jwk, ...rest } = open(head);
  const { jti, iat, ...claimed } = open(claims);
  headers.dpop = JSON.stringify({ right, ...rest, jwk: Object.keys(jwk), ...claimed, jti: /^[0-9a-f]{8}-[0-9a-f]{4}-4/.test(jti), now: Math.abs(iat - Date.now() / 1000) < 5 });
  const how = body.refreshToken.split("-")[1];
  const denied = { expired: "TOKEN_EXPIRED", changed: "USER_CREDENTIALS_CHANGED", permission: "INSUFFICIENT_PERMISSIONS", other: "LAIN" }[how];
  if (how === "gone") return { gone: true };
  if (denied) return { status: 403, json: { error: denied, message: "Ditolak" }, headers: { "content-type": "application/json", "x-amzn-errortype": "AccessDeniedException" } };
  if (how === "invalid") return { status: 400, json: { error: "INVALID_REQUEST", message: "Salah" }, headers: { "content-type": "application/json", "x-amzn-errortype": "ValidationException" } };
  return good({ accessToken: how === "less" ? {} : { accessKeyId: "ASIAsk-ok-baru", secretAccessKey: "r", sessionToken: "sesi-baru" }, tokenType: "urn:aws:params:oauth:token-type:access_token_sigv4", ...(how === "endless" ? {} : { expiresIn: 1200 }), refreshToken: "segar-ok2" });
}

const NAMES = [
  "kerja", "sesi", "setengah", "menang", "pro fil", "bertanda", "profile bertanda", "dalam kutip", "kutip", "tanpa-awalan", "kosong", "anak", "galat", "tidak-ada", "../x", " kerja", "a".repeat(65), ...Object.keys(HOWS).flatMap((how) => [`peran-${how}`, `sso-${how}`]),
  ...["lengkap", "odd", "kata", "mfa", "hilang", "cina", "dua", "dari-program", "dari-sso", "saja", "keduanya", "kunci"].map((x) => `peran-${x}`), "putar-a", "sendiri", "lingkungan", "sumber-odd", "sumber-lewat", "sumber-saja", "mesin", "wadah", ...["ok", "denied", "none", "keyless", "hilang", "wilayah"].map((x) => `web-${x}`),
  ...Object.keys(PROGRAMS).map((x) => `program-${x}`), ...["lama", "lama-hilang", "lama-habis", "lama-kosong", "setengah", "tanpa-peran", "tanpa-sesi"].map((x) => `sso-${x}`), ...[...Object.keys(SESSIONS), "setengah"].map((x) => `sesi-${x}`), ...[...Object.keys(LOGINS()), "hilang", "tanpa-wilayah"].map((x) => `login-${x}`),
];
export { NAMES };
/** What is left of a result when only the clients differ: Amazon's library names
 *  itself, and a cut connection is tried again without the proxy. */
export function level(r) {
  // It also looks for a region in the metadata of the machine.
  const calls = r.calls.filter((c, i, all) => !(all[i + 1] || c).url.endsWith("/placement/region")).map(({ headers: h, ...c }) => {
    if (![...AMAZON, "mock"].includes(c.host)) return { ...c, headers: h };
    const headers = Object.fromEntries(Object.entries(h).filter(([k]) => !/^(amz-sdk-.*|x-amz-user-agent|x-amz-content-sha256|accept)$/.test(k)));
    if (h.authorization) headers.authorization = h.authorization.replace(/SignedHeaders=\S+/, "");
    const body = c.body?.RoleSessionName ? { ...c.body, RoleSessionName: c.body.RoleSessionName.replace(/^(aws-sdk-js|vansrouter)-/, "<name>-") } : c.body;
    return { ...c, headers, body };
  });
  const text = JSON.stringify({ ...r, calls }).replace(/\/(node|rust)\/\.aws\//g, "/<side>/.aws/").replace(/(TimeoutError: |Error: )?(socket hang up|getaddrinfo EAI_AGAIN )[^"\\]*/g, "<cut>");
  return JSON.parse(text);
}
/** `ask` makes a request, `rows` an account of Bedrock with the profile. */
export function profiles({ add, builtin, ask, model, combo }) {
  const one = (rows, name, more) => builtin(rows, "bedrock", ["ok"], { apiKey: "", providerSpecificData: { accessKeyId: undefined, profile: name, ...more } });
  for (const name of NAMES) add(`bedrock/profile/${name.replaceAll("/", "-")}`, (rows) => { one(rows, name); return [ask("openai", model)]; });
  add("bedrock/profile/stream", (rows) => { one(rows, "peran-ok", { region: "eu-west-1" }); return ["openai", "claude", "responses"].map((c) => ask(c, model, { stream: true })); });
  add("bedrock/profile/again", (rows) => { one(rows, "peran-again"); return Array.from({ length: 3 }, () => ask("openai", model)); });
  add("bedrock/profile/again-soon", (rows) => { one(rows, "peran-minute"); return Array.from({ length: 2 }, () => ask("openai", model)); });
  add("bedrock/profile/failed-again", (rows) => { one(rows, "peran-refused"); return Array.from({ length: 2 }, () => ask("openai", model)); });
  add("bedrock/profile/next", (rows) => { one(rows, "tidak-ada"); one(rows, "kerja"); return Array.from({ length: 2 }, () => ask("openai", model)); });
  add("bedrock/profile/number", (rows) => { one(rows, 5); return [ask("openai", model)]; });
  add("bedrock/profile/region", (rows) => { one(rows, "tidak-ada", { region: "x.example/" }); return [ask("openai", model)]; });
  add("bedrock/profile/model", (rows) => { one(rows, "kerja"); return [ask("openai", "bedrock/us.meta.llama4")]; });
  add("bedrock/profile/combo", (rows) => { one(rows, "tidak-ada"); combo(rows, "gabung", [model, model]); return [ask("openai", "gabung")]; });
}
