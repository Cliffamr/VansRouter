// Starting the two servers and talking to them.
import { spawn } from "node:child_process";
import http from "node:http";
import path from "node:path";
import { session } from "./dashboard.mjs";
import { surroundings } from "./profiles.mjs";

export const arg = (name, fallback) => { const i = process.argv.indexOf(`--${name}`); return i < 0 ? fallback : process.argv[i + 1]; };
export const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export function env(dir, port, mock) {
  const keep = Object.fromEntries(["PATH", "LANG"].map((k) => [k, process.env[k]]));
  return {
    ...keep, PATH: `${dir}/programs:${keep.PATH}`, HOME: dir, DATA_DIR: dir, DATA_DIR_ALLOW_TEMP: "1", PORT: String(port), HOSTNAME: "127.0.0.1", TZ: "Asia/Jakarta", NODE_ENV: "production",
    JWT_SECRET: "e2e-secret-e2e-secret-e2e-secret", API_KEY_SECRET: "e2e-key-secret", LOG_LEVEL: process.env.E2E_LOG || "INFO", MODEL_CATALOG_SYNC: "off",
    HTTPS_PROXY: `http://127.0.0.1:${mock.port}`, NO_PROXY: "127.0.0.1,localhost", NODE_EXTRA_CA_CERTS: mock.ca,
    FETCH_CONNECT_TIMEOUT_MS: "3000", GEMINI_NATIVE_TTS_FETCH_TIMEOUT_MS: "1500", VANSROUTER_NODE_PROVIDERS: "", DEVIN_API_KEY: "kunci-devin", DEVIN_CLI_TIMEOUT_MS: "1500", ...surroundings(mock.port),
    // A short one lets Node sleep between the cases.
    ...(process.env.VANSROUTER_NODE_IDLE && { VANSROUTER_NODE_IDLE: process.env.VANSROUTER_NODE_IDLE }),
    NODE_OPTIONS: `--import=${new URL("tunnel.mjs", import.meta.url).href}`,
  };
}

const MARK = "----WebKitFormBoundaryAbCdEfGhIjKlMnOp";
/** `[name, value]` for a text, `[name, content, { name, type }]` for a file. */
const form = (fields) => Buffer.from([...fields.map(([name, value, file]) => `--${MARK}\r\nContent-Disposition: form-data; name="${name}"${file ? `; filename="${file.name}"` : ""}\r\n${file?.type !== undefined ? `Content-Type: ${file.type}\r\n` : ""}\r\n${value}\r\n`), `--${MARK}--\r\n`].join(""));
const TEXTS = /^text\/|json|event-stream|^$/;

export function call(port, step) {
  return new Promise((resolve) => {
    const body = step.form ? form(step.form) : step.raw ?? (step.body === undefined ? undefined : JSON.stringify(step.body));
    const type = step.form ? `multipart/form-data; boundary=${MARK}` : "application/json";
    const headers = { ...(body === undefined ? {} : { "content-type": type, ...(step.chunked ? { "transfer-encoding": "chunked" } : { "content-length": Buffer.byteLength(body) }) }), ...step.headers };
    const target = step.query ? `${step.path}?${new URLSearchParams(step.query)}` : step.path;
    const req = http.request({ host: "127.0.0.1", port, method: step.method, path: target, headers, agent: false }, (res) => {
      const chunks = [];
      const end = (how) => resolve({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks).toString(TEXTS.test(res.headers["content-type"] || "") ? "utf8" : "base64"), how });
      res.on("data", (c) => chunks.push(c)).on("end", () => end("end")).on("error", () => end("cut")).on("aborted", () => end("cut"));
      if (step.leave > 0) setTimeout(() => { req.destroy(); end("left"); }, step.leave);
    });
    req.on("error", (e) => resolve({ status: 0, body: e.code, headers: {} }));
    if (step.leave === 0) setTimeout(() => { req.destroy(); resolve({ status: 0, body: "left", headers: {} }); }, 120);
    req.end(body);
  });
}
/** A call of the test itself, as somebody who signed in. */
export const api = async (port, method, p, body) => {
  const r = await call(port, { method, path: p, headers: { cookie: `auth_token=${session()}` }, body });
  return { status: r.status, json: (() => { try { return JSON.parse(r.body); } catch { return null; } })() };
};

/** Starts Node (`node`, `base`), the gateway in front of Node, or the way somebody
 * starts VansRouter (`whole`), with the data in `dir`. */
export async function start(side, dir, port, mock, extra = {}) {
  const script = extra.VANSROUTER_NODE_SERVER || path.join(arg("node"), "custom-server.js");
  const [bin, args] = side === "rust" ? [arg("gateway"), []] : [process.execPath, [script]];
  const child = spawn(bin, args, { env: { ...env(dir, port, mock), VANSROUTER_NODE_SERVER: script, VANSROUTER_GATEWAY: side === "whole" ? path.resolve(arg("gateway")) : "0", ...extra }, stdio: ["ignore", "pipe", "pipe"] });
  process.on("exit", () => child.kill("SIGKILL"));
  const log = [];
  for (const from of ["stdout", "stderr"]) {
    let rest = "";
    child[from].setEncoding("utf8").on("data", (d) => { const lines = (rest + d).split("\n"); rest = lines.pop(); log.push(...lines.map((line) => ({ from, line }))); });
  }
  const ended = new Promise((r) => child.on("exit", r));
  for (let i = 0; ; i++) {
    if (i > 600 || child.exitCode !== null) throw new Error(`${side} did not start:\n${log.map((l) => l.line).join("\n")}`);
    if ((await api(port, "GET", "/api/ready")).status === 200) break;
    await wait(50);
  }
  await wait(20);
  if (child.exitCode !== null) throw new Error(`something else listens on port ${port}`);
  const reading = (on) => { for (const from of ["stdout", "stderr"]) child[from][on ? "resume" : "pause"](); };
  return { log, dir, port, pid: child.pid, ended, reading, stop: async () => { child.kill("SIGTERM"); await Promise.race([ended, wait(12000).then(() => child.kill("SIGKILL"))]); } };
}

