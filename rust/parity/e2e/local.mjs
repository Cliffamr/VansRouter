// Stands in for programs people run on their own computer. Their addresses are
// fixed, so all test processes share this one. It cannot tell who calls;
// instead its answers repeat what was asked.
import http from "node:http";

const echo = (req, body) => ({ method: req.method, url: req.url, type: req.headers["content-type"] ?? null, authorization: req.headers.authorization ?? null, body });
const json = (value) => ["application/json", JSON.stringify(value)];
const sound = (value) => ["audio/wav", Buffer.concat([Buffer.alloc(200, 1), Buffer.from(JSON.stringify(value))])];

const PROGRAMS = {
  // Stable Diffusion web UI and ComfyUI
  7860: (e) => json({ images: [Buffer.from(JSON.stringify(e)).toString("base64")], info: "" }),
  8188: (e) => json({ prompt_id: "p-1", ...e }),
  // Coqui and Tortoise
  5002: sound,
  5000: sound,
  // SearXNG
  8888: ({ url, ...e }) => json({ results: [{ title: url, url: "https://www.contoh.example/?a", content: JSON.stringify(e), engines: ["a", "b"], publishedDate: null, img_src: "i.png" }, { title: "Dua", snippet: "x", engine: "c", published_date: "2026-01-02", thumbnail: "t.png" }, { category: "umum" }] }),
};
for (const [port, answer] of Object.entries(PROGRAMS)) {
  http.createServer(async (req, res) => {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const [type, body] = answer(echo(req, Buffer.concat(chunks).toString()));
    res.writeHead(200, { "content-type": type, "content-length": Buffer.byteLength(body) }).end(body);
  }).listen(Number(port), "127.0.0.1").on("error", (e) => console.error(`port ${port}: ${e.code}`));
}
