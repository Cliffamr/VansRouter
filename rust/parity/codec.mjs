// Lossless JSON encoding for call arguments and results.
//   undefined -> {"$u":1}   Map -> {"$map":[[k,v]]}   Set -> {"$set":[..]}
//   function  -> {"$fn":1}  bytes -> {"$bytes":"base64"}   NaN/Infinity -> {"$num":".."}
// Anything else that is not plain data makes the call unrecordable.
export class Unsupported extends Error {}

export function encode(v, depth = 0, inObject = false) {
  if (depth > 60) throw new Unsupported("too deep");
  switch (typeof v) {
    case "undefined": return { $u: 1 };
    case "function": return { $fn: 1 };
    case "string": case "boolean": return v;
    case "number": return Number.isFinite(v) ? v : { $num: String(v) };
    case "object": break;
    default: throw new Unsupported(typeof v);
  }
  if (v === null) return null;
  if (Array.isArray(v)) return Array.from(v, (x) => encode(x, depth + 1));
  if (v instanceof Map) return { $map: [...v].map(([k, x]) => [encode(k, depth + 1), encode(x, depth + 1)]) };
  if (v instanceof Set) return { $set: [...v].map((x) => encode(x, depth + 1)) };
  if (v instanceof Uint8Array) return { $bytes: Buffer.from(v).toString("base64") };
  const proto = Object.getPrototypeOf(v);
  if (proto !== null && Object.getPrototypeOf(proto) !== null) throw new Unsupported(v.constructor?.name || "class");
  const out = {};
  for (const k of Object.keys(v)) {
    if (v[k] === undefined) continue; // same as a missing key in JSON
    out[k] = encode(v[k], depth + 1, true);
  }
  return out;
}

export function decode(v) {
  if (v === null || typeof v !== "object") return v;
  if (Array.isArray(v)) return v.map(decode);
  const keys = Object.keys(v);
  if (keys.length === 1) {
    const x = v[keys[0]];
    switch (keys[0]) {
      case "$u": return undefined;
      case "$fn": return () => {};
      case "$num": return Number(x);
      case "$map": return new Map(x.map(([k, y]) => [decode(k), decode(y)]));
      case "$set": return new Set(x.map(decode));
      case "$bytes": return new Uint8Array(Buffer.from(x, "base64"));
    }
  }
  const out = {};
  for (const k of keys) out[k] = decode(v[k]);
  return out;
}
