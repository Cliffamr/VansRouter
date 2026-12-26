#!/usr/bin/env node
// Stands in for Devin's program (`devin acp`): the model says what it does.
import fs from "node:fs";
import path from "node:path";

const say = (text) => process.stdout.write(text);
const tell = (message) => say(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const update = (params, method = "session/update") => tell({ method, params });
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const secret = process.env.DEVIN_API_KEY;

/** What it does when it is asked something: `[model]: { [method]: … }`. */
const ACTS = {
  ok: async ({ id }) => {
    for (const [type, key, text] of [["message_delta", "content", "Halo"], ["text_delta", "delta", ", dun"], ["content_delta", "text", "ia 🌏"]]) update({ type, [key]: text });
    update({ type: "tool_call", content: "diam" });
    tell({ id, result: { stopReason: "end_turn", content: "tidak dipakai" } });
  },
  // Everything it was given. Nothing of it must be the key, which is hidden in complaints only.
  mirror: ({ id }, heard) => {
    const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(PWD|SHLVL|_|OLDPWD)$/.test(k)).sort());
    const text = JSON.stringify({ args: process.argv.slice(2), env, cwd: process.cwd().replace(/-[^-]*$/, "-<x>"), empty: fs.readdirSync(".").length === 0, heard }, null, 1).replaceAll(process.cwd(), "<cwd>").replaceAll(process.env.HOME, "<home>");
    update({ type: "message_delta", content: text.replaceAll(secret, "rahasianya") }, "$/update");
    tell({ id, result: { stopReason: "end_turn" } });
  },
  "only-result": ({ id }) => tell({ id, result: { content: "Isi hasil" } }),
  "result-text": ({ id }) => tell({ id, result: { text: "Isi teks", stop_reason: "max_tokens" } }),
  "result-message": ({ id }) => tell({ id, result: { message: { content: "Isi pesan" } } }),
  "result-list": ({ id }) => tell({ id, result: { messages: [{ role: "user", content: "bukan" }, { role: "assistant", content: "satu" }, { role: "assistant" }, { role: "assistant", content: "dua" }] } }),
  nothing: ({ id }) => tell({ id, result: null }),
  nameless: () => { tell({ result: { content: "Tanpa nomor" } }); tell({ result: { stopReason: "end_turn", content: "lagi" } }); },
  stop: async () => { update({ type: "text_delta", text: "Awal" }); update({ type: "message_stop" }); await wait(30); update({ type: "text_delta", text: ", susulan" }); },
  cancelled: async ({ id }) => { update({ type: "text_delta", text: "Setengah" }); tell({ id, result: { stopReason: "cancelled" } }); await wait(30); process.exit(0); },
  // In pieces that split a line and a letter.
  pieces: async ({ id }) => {
    say("Selamat datang di Devin\n\n");
    const line = Buffer.from(`${JSON.stringify({ method: "session/update", params: { type: "message_delta", content: "séparuh — 🌏" } })}\n`);
    for (let i = 0; i < line.length; i += 40) { process.stdout.write(line.subarray(i, i + 40)); await wait(8); }
    say(`{"rusak": \n${JSON.stringify({ id, result: { stopReason: "end_turn" } })}`);
    say("\r\n");
  },
  told: () => update({ type: "error", message: `kuota habis untuk ${secret}` }),
  "told-late": () => { update({ type: "message_delta", content: "Awal" }); update({ type: "error", error: "putus" }); },
  "told-nothing": () => update({ type: "error" }),
  refused: ({ id }) => tell({ id, error: { code: -32000, message: `kunci ${secret} ditolak` } }),
  "refused-bare": ({ id }) => tell({ id, error: { code: -32000 } }),
  "refused-nameless": () => tell({ error: { code: -32600, message: "permintaan rusak" } }),
  unknown: () => tell({ id: 77, result: {} }),
  exit3: () => { process.stderr.write(`galat ${secret}\n`); process.exit(3); },
  exit0: () => process.exit(0),
  "exit-late": async () => { update({ type: "message_delta", content: "Awal" }); await wait(20); process.exit(3); },
  killed: () => process.kill(process.pid, "SIGKILL"),
  silent: async () => { await wait(20_000); },
  slow: async ({ id }) => { for (let i = 0; i < 40; i++) { update({ type: "message_delta", content: `kata ${i} ` }); await wait(25); } tell({ id, result: {} }); },
};
const START = {
  "no-session": { "session/new": ({ id }) => tell({ id, result: {} }) },
  "refused-session": { "session/new": ({ id }) => tell({ id, error: { message: "belum masuk" } }) },
};

export const MODELS = [...Object.keys(ACTS), ...Object.keys(START)];
/** Puts it where Devin's installer puts the program. */
export function install(home) {
  fs.mkdirSync(path.join(home, ".local/share/devin/bin"), { recursive: true });
  fs.symlinkSync(import.meta.filename, path.join(home, ".local/share/devin/bin/devin"));
}

if (process.argv[2] === "--version") {
  say("  devin 1.2.3 \nlainnya\n");
  process.exit(0);
}
if (process.argv[2] === "acp") {
  const heard = [];
  let model;
  let rest = "";
  process.stdin.setEncoding("utf8").on("data", (d) => {
    const lines = (rest + d).split("\n");
    rest = lines.pop();
    for (const line of lines) {
      const m = JSON.parse(line);
      heard.push(m);
      if (m.method === "session/new") model = m.params.model;
      if (START[model]?.[m.method]) START[model][m.method](m);
      else if (m.method === "initialize") tell({ id: m.id, result: { protocolVersion: "0.3" } });
      else if (m.method === "session/new") tell({ id: m.id, result: { sessionId: "sesi-1" } });
      else (ACTS[model] || ACTS.ok)(m, heard);
    }
  }).on("end", () => process.exit(0));
}
