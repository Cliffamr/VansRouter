// Resolve hooks shared by the export script and the parity tools:
//  - "@/..." and "open-sse/..." aliases, same as jsconfig.json / vitest.config.js
//  - PRIVATE: top-level consts a module does not export, exposed as __rs_<name>
//    so tables stay generated from the JS source instead of being copied by hand.
import { registerHooks } from "node:module";
import { fileURLToPath, pathToFileURL } from "node:url";
import fs from "node:fs";
import path from "node:path";

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const PRIVATE = new Map();
/** Import specifier → file used instead (parity tools only). */
export const STUBS = new Map();
export function exposePrivate(relFile, names) { PRIVATE.set(path.join(ROOT, relFile), names); }

function onDisk(p) {
  for (const c of [p, `${p}.js`, `${p}.mjs`, path.join(p, "index.js")]) {
    try { if (fs.statSync(c).isFile()) return c; } catch {}
  }
  return null;
}

registerHooks({
  resolve(spec, ctx, next) {
    let target = null;
    if (STUBS.has(spec)) target = STUBS.get(spec);
    else if (spec.startsWith("@/")) target = onDisk(path.join(ROOT, "src", spec.slice(2)));
    else if (spec === "open-sse") target = onDisk(path.join(ROOT, "open-sse/index.js"));
    else if (spec.startsWith("open-sse/")) target = onDisk(path.join(ROOT, spec));
    else if (spec.startsWith(".") && ctx.parentURL?.startsWith("file:")) {
      target = onDisk(path.resolve(path.dirname(fileURLToPath(ctx.parentURL)), spec));
    }
    if (target) return { url: pathToFileURL(target).href, shortCircuit: true, format: target.endsWith(".json") ? "json" : undefined };
    return next(spec, ctx);
  },
  load(url, ctx, next) {
    if (url.startsWith("file:")) {
      const file = fileURLToPath(url);
      const names = PRIVATE.get(file);
      if (names || (file.startsWith(ROOT) && file.endsWith(".js") && !file.includes("node_modules"))) {
        let source = fs.readFileSync(file, "utf8");
        if (names) source += `\nexport { ${names.map((n) => `${n} as __rs_${n}`).join(", ")} };\n`;
        return { format: "module", source, shortCircuit: true };
      }
    }
    return next(url, ctx);
  },
});
export const load = (relFile) => import(pathToFileURL(path.join(ROOT, relFile)).href);
