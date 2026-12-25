// Shared by every recorded module inside one test worker.
import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { threadId } from "node:worker_threads";
import { encode, Unsupported } from "./codec.mjs";

const OUT = process.env.REC_OUT;
const MAX_CALLS = 3000, MAX_BYTES = 12e6, MAX_ONE = 200e3;
const g = (globalThis.__rec ??= { seen: new Map(), depth: 0, file: null });
const write = fs.appendFileSync, sha = createHash;

export function wrap(id, fn) {
  if (typeof fn !== "function" || !OUT) return fn;
  const stat = g.seen.get(id) ?? g.seen.set(id, { keys: new Set(), bytes: 0 }).get(id);
  const rec = function (...args) {
    if (stat.keys.size < MAX_CALLS && stat.bytes < MAX_BYTES) {
      try {
        const line = JSON.stringify({ f: id, a: args.map((x) => encode(x)) });
        if (line.length < MAX_ONE) {
          const key = sha("sha1").update(line).digest("base64");
          if (!stat.keys.has(key)) {
            stat.keys.add(key);
            stat.bytes += line.length;
            write(path.join(OUT, `calls-${process.pid}-${threadId}.jsonl`), `${line}\n`);
          }
        }
      } catch (e) {
        if (!(e instanceof Unsupported) && !(e instanceof TypeError) && !(e instanceof RangeError)) throw e;
      }
    }
    return new.target ? Reflect.construct(fn, args, new.target) : fn.apply(this, args);
  };
  Object.defineProperty(rec, "name", { value: fn.name });
  Object.defineProperty(rec, "length", { value: fn.length });
  return Object.assign(rec, fn);
}
