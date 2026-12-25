// Broken JSON texts and what JSON.parse says about them, for `replay`.
//   node rust/parity/json.mjs [count] > calls.jsonl
let seed = 7;
const random = (n) => (seed = (seed * 1103515245 + 12345) % 2147483648) % n;
const pick = (list) => list[random(list.length)];
const GOOD = [
  '{"a":1,"b":[true,false,null],"c":{"d":"e\\u00e9\\n"}}', '[1,-0.5,1e5,2E-3,0]', '"teks"', '{\r\n  "x": "y",\n  "z": []\n}', "12", "true", "null", "{}", "[]", ' [ {"satu" : "dua"} , 3 ] ',
  "undefined", "NaN", "Infinity", "[object Object]", "<!DOCTYPE html>\n<html><body>502 Bad Gateway</body></html>", "upstream exploded", "", "data: {\"id\":1}\n\n", '{"emoji":"😀 ok"}', "Too Many Requests",
];
const BITS = ['"', "\\", "{", "}", "[", "]", ",", ":", "-", ".", "e", "0", "7", "t", "n", "\n", "\r\n", "\t", " ", "😀", "é", "\\u12", "\\x", "\u0001", "'", "ā", "\ud83d"];
const count = Number(process.argv[2] || 20000);
for (let i = 0; i < count; i++) {
  let t = pick(GOOD);
  for (let k = random(4); k >= 0; k--) {
    const at = random(t.length + 1);
    t = pick([() => t.slice(0, at), () => t.slice(0, at) + pick(BITS) + t.slice(at), () => t.slice(0, at) + t.slice(at + 1), () => t.slice(0, at) + pick(BITS) + t.slice(at + 1), () => t + pick(GOOD)])();
  }
  let r = "";
  try { JSON.parse(t); } catch (e) { r = e.message; }
  // A lone surrogate cannot be sent to the other side.
  if (t.isWellFormed()) console.log(JSON.stringify({ f: "src/JSON.parse", a: [t], r }));
}
