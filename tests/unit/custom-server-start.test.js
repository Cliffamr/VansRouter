import { afterEach, describe, expect, it } from "vitest";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

// Applying the saved outbound proxy and resuming tunnels once hung on the
// layout of the pages, and stopped when the pages became files. Now
// custom-server.js asks for /api/init after every start.
const root = path.resolve(__dirname, "../..");
let dir;
let child;

afterEach(() => {
  child?.kill("SIGKILL");
  if (dir) fs.rmSync(dir, { recursive: true, force: true });
});

// In place of the server Next builds: writes down who asks for what.
const SERVER = `
const http = require("http");
const seen = (name) => (req, res) => { console.log(name + " " + req.method + " " + req.url); res.end("ok"); };
const first = http.createServer(seen("first"));
first.listen(0, process.env.HOSTNAME, () => http.createServer(seen("second")).listen(0, "127.0.0.1"));
`;

async function linesOf(hostname) {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "custom-server-"));
  for (const file of ["custom-server.js", "runtime-secrets.cjs"]) fs.copyFileSync(path.join(root, file), path.join(dir, file));
  fs.writeFileSync(path.join(dir, "server.js"), SERVER);
  let out = "";
  child = spawn(process.execPath, ["custom-server.js"], { cwd: dir, env: { PATH: process.env.PATH, HOSTNAME: hostname, VANSROUTER_GATEWAY: "0" } });
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk) => { out += chunk; });
  await expect.poll(() => out, { timeout: 5000 }).toContain("/api/init");
  await new Promise((resolve) => setTimeout(resolve, 200));
  return out.trim().split("\n");
}

describe("the start of custom-server.js", () => {
  it.each(["127.0.0.1", "0.0.0.0"])("asks the server on %s for /api/init, once", async (hostname) => {
    expect(await linesOf(hostname)).toEqual(["first GET /api/init"]);
  });

  it("reaches the work that has to be done", () => {
    const route = fs.readFileSync(path.join(root, "src/app/api/init/route.js"), "utf8");
    expect(route).toMatch(/import "@\/shared\/services\/bootstrap"/);
    expect(route).toMatch(/await ensureOutboundProxyInitialized\(\)/);
    expect(route).toMatch(/dynamic = "force-dynamic"/);
  });
});
