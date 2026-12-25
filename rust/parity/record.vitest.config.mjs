// Runs the existing JS test-suite and records every call into the modules that
// have a Rust port. Only the arguments are kept; golden.mjs computes the results.
//   REC_OUT=/dir npx vitest run --config rust/parity/record.vitest.config.mjs
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import base from "../../tests/vitest.config.js";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const RT = pathToFileURL(path.join(ROOT, "rust/parity/recorder.mjs")).href;
const TARGET = /^(open-sse\/(translator|rtk|config|providers|services|utils|executors|handlers\/chatCore)\/|src\/sse\/(services|utils)\/|src\/lib\/db\/).*\.js$/;
const SKIP = /registry\/index\.js$|providers\/(registry|models)\/|translator\/registry\.js$/;

const plugin = {
  name: "record-calls",
  enforce: "pre",
  transform(code, id) {
    const file = path.relative(ROOT, id.split("?")[0]);
    if (!TARGET.test(file) || SKIP.test(file)) return null;
    const names = [];
    let out = code.replace(/^export (async function\*?|function\*?) ([A-Za-z_$][\w$]*)/gm, (m, kw, name) => {
      if (kw.includes("*")) return m;
      names.push(name);
      return `${kw} ${name}`;
    });
    out = out.replace(/^export const ([A-Za-z_$][\w$]*)(\s*=\s*(?:async\s*)?(?:\([^()]*\)|[A-Za-z_$][\w$]*)\s*=>)/gm, (m, name, rest) => {
      names.push(name);
      return `const ${name}${rest}`;
    });
    if (!names.length) return null;
    const wraps = names.map((n) => `const __rec_${n} = __recWrap(${JSON.stringify(`${file}#${n}`)}, ${n});`).join("\n");
    return { code: `import { wrap as __recWrap } from ${JSON.stringify(RT)};\n${out}\n${wraps}\nexport { ${names.map((n) => `__rec_${n} as ${n}`).join(", ")} };\n`, map: null };
  },
};

export default {
  ...base,
  root: path.join(ROOT, "tests"),
  plugins: [plugin],
  test: { ...base.test, server: { deps: { external: [/rust\/parity\/recorder\.mjs/] } } },
};
