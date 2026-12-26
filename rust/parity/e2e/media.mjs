// Answers of the providers behind the endpoints besides chat. Each entry says
// for which requests it is there and what a working provider answers:
//   { json } or { bytes, type } or { events: [text], type }, with { status }.
const VECTOR = [0.0125, -0.5, 1, 3e-7];
const embedding = (index) => ({ object: "embedding", index, embedding: VECTOR.map((x) => x + index) });

export const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const PNG = Buffer.from(PIXEL, "base64");
const at = (host, method = "POST", path = /./) => (r) => r.host === host && r.method === method && path.test(r.path);
const SOUND = Buffer.concat([Buffer.from("RIFF"), Buffer.alloc(3000, 7), Buffer.from("selesai")]);
const speaks = ({ script }) => ({ bytes: script === "short" ? SOUND.subarray(0, 90) : script === "small" ? SOUND.subarray(0, 800) : SOUND, type: { wav: "audio/x-wav", ogg: "audio/ogg; codecs=opus", pcm: "audio/pcm", raw: "application/octet-stream" }[script] || "audio/mpeg" });
const chat = (message, more) => ({ id: "c", object: "chat.completion", choices: [{ index: 0, message: { role: "assistant", ...message } }], ...more });
/** Pictures live on the plain HTTP side of the mock. */
const file = (port) => `http://127.0.0.1:${port}/files/pixel.png`;

const link = (i) => `${["https://www.", "http://", "https://", "ftp://www."][i % 4]}contoh${i}.example/hal/${i}?a=1&b=${i}`;
/** An answer with a list of found pages; some scripts are lists no engine should give. */
const pages = (make, item, usual = 7) => (r) => {
  const n = { many: 130, one: 1, none: 0 }[r.script] ?? usual;
  const list = r.script === "nolist" ? "rusak" : r.script === "bare" ? [{}, { url: "" }] : r.script === "hole" ? [item(1), null] : Array.from({ length: n }, (_, i) => item(i));
  return { json: r.script === "odd" ? {} : r.script === "null" ? null : r.script === "list" ? [1] : make(r, list) };
};
const PAGE = "# Judul\n\nIsi halaman ✓ 🙂 dengan **teks**.\n".repeat(20);
/** A page as text; `where` is the place of the error message. */
const page = (make, where) => (r) => {
  if (r.script === "refused") return { status: 402, json: { [where.split(".")[0]]: where.includes(".") ? { message: "Saldo habis" } : "Saldo habis" } };
  if (r.script === "refused2") return { status: 422, json: { error: { code: 5, detail: "x" } } };
  if (r.script === "strange") return { json: { data: 5, results: "x", content: 5, errors: "" } };
  return { json: r.script === "null" ? null : make(r, r.script === "empty" ? "" : PAGE) };
};
/** Questions of the search tests start with this word. */
const asks = (r) => /"(content|input)":"cari /.test(r.raw);

const ROUTES = [
  [(r) => r.path === "/files/pixel.png", () => ({ bytes: PNG, type: "image/png" })],
  // embeddings
  [/\/embeddings$/, ({ body, script }) => ({
    json: {
      object: "list", data: [].concat(body?.input ?? []).map((_, i) => embedding(i)), model: body?.model,
      ...{ nousage: {}, estimated: { usage: { prompt_tokens: 5, total_tokens: 5, estimated: true } }, odd: { usage: { prompt_tokens: 5, total_tokens: 9 } }, other: { usage: { input_tokens: 5, output_tokens: 0, total_tokens: 5 } } }[script] ?? { usage: { prompt_tokens: 5, total_tokens: 5 } },
    },
  })],
  [/:embedContent$/, ({ script }) => ({ json: script === "odd" ? { nothing: true } : { embedding: { values: VECTOR } } })],
  [/:batchEmbedContents$/, ({ body, script }) => ({ json: { embeddings: (body?.requests || []).map((_, i) => (script === "odd" ? {} : { values: embedding(i).embedding })) } })],
  // system one
  [/\/systemone$|\/ai\/run\/.*systemone/, ({ body, script }) => ({
    json: {
      id: "sys-mock1", model: body?.model, answers: Object.fromEntries(Object.keys(body?.questions || {}).map((q) => [q, true])),
      ...{ nousage: {}, other: { usage: { prompt_tokens: 12, completion_tokens: 3, total_tokens: 99 } } }[script] ?? { usage: { input_tokens: 12, output_tokens: 3 } },
    },
  })],
  // images
  [/\/images\/generations$/, ({ body, script, port }) => {
    const picture = { b64: { b64_json: PIXEL }, url: { url: file(port) }, gone: { url: file(port).replace("pixel", "gone") }, inline: { url: `data:image/png;base64,${PIXEL}` } }[script] || (body?.response_format === "url" ? { url: file(port) } : { b64_json: PIXEL });
    return { json: script === "odd" ? { note: "no pictures" } : { created: 1_760_000_000, data: Array(body?.n || 1).fill({ ...picture, revised_prompt: "lebih rinci" }), usage: { input_tokens: 5, output_tokens: 9, total_tokens: 14 } } };
  }],
  [(r) => /:generateContent$/.test(r.path) && r.body?.generationConfig?.responseModalities?.includes("IMAGE"), ({ script }) => ({
    json: script === "odd" ? { candidates: [{ content: { parts: [{ text: "Tidak bisa" }] } }] } : { candidates: [{ content: { parts: [{ text: "Ini" }, { inlineData: { mimeType: "image/png", data: PIXEL } }] }, finishReason: "STOP" }] },
  })],
  [at("queue.fal.run"), ({ path, script }) => ({ json: script === "odd" ? {} : script === "badurl" ? { status_url: "bukan alamat", response_url: null } : { request_id: "fal-1", status_url: `https://queue.fal.run${path}/requests/fal-1/status`, response_url: `https://queue.fal.run${path}/requests/fal-1` } })],
  [at("queue.fal.run", "GET", /status$/), ({ script, n }) => ({ status: script === "pollfail" ? 500 : 200, json: { failed: { status: "FAILED", error: "NSFW" }, failed2: { status: "FAILED" }, twice: { status: n ? "COMPLETED" : "IN_PROGRESS" } }[script] || { status: "COMPLETED" } })],
  [at("queue.fal.run", "GET"), ({ script, port }) => ({ json: { single: { image: { url: file(port) } }, plainlist: { images: ["https://x.example/a.png"] }, none: { seed: 1 } }[script] || { images: [{ url: file(port), width: 1 }], seed: 5 } })],
  [at("api.bfl.ai"), ({ script }) => ({ json: script === "odd" ? { id: "b" } : { id: "bfl-1", polling_url: "https://api.bfl.ai/v1/get_result?id=bfl-1" } })],
  [at("api.bfl.ai", "GET"), ({ script, port }) => ({ status: script === "pollfail" ? 503 : 200, json: { failed: { status: "Error", error: "Moderated" }, failed2: { status: "Failed" }, none: { status: "Ready", result: {} } }[script] || { id: "bfl-1", status: "Ready", result: { sample: file(port) } } })],
  [at("api.dev.runwayml.com"), ({ script }) => ({ json: script === "odd" ? {} : { id: "task 1" } })],
  [at("api.dev.runwayml.com", "GET"), ({ script, port }) => ({ status: script === "pollfail" ? 404 : 200, json: { failed: { status: "FAILED", failure: "Bad input" }, failed2: { status: "CANCELLED" }, none: { status: "SUCCEEDED" } }[script] || { id: "task 1", status: "SUCCEEDED", output: [file(port), "https://x.example/2.png"] } })],
  [at("api.nanobananaapi.ai"), ({ script }) => ({ json: { odd: { code: 200, data: {} }, refused: { code: 402, msg: "Saldo habis" }, refused2: { code: 500 } }[script] || { code: 200, msg: "success", data: { taskId: "nb/1 x" } } })],
  [at("api.nanobananaapi.ai", "GET"), ({ script, port }) => ({ status: script === "pollfail" ? 500 : 200, json: { failed: { data: { successFlag: 2, errorMessage: "Gagal" } }, failed2: { data: { successFlag: 3 } }, none: { data: { successFlag: 1 } }, single: { data: { successFlag: 1, response: { originImageUrl: file(port) } } } }[script] || { code: 200, data: { successFlag: 1, response: { resultImageUrl: file(port) } } } })],
  [/\/stable-image\/generate\//, ({ script }) => ({ json: script === "odd" ? { finish_reason: "CONTENT_FILTERED" } : { image: PIXEL, finish_reason: "SUCCESS", seed: 7 } })],
  [(r) => r.host === "router.huggingface.co" && /fal-ai|flux|diffusion/i.test(r.path), () => ({ bytes: PNG, type: "image/png" })],
  [/\/hf-own\//, () => ({ bytes: PNG, type: "image/png" })],
  [/\/ai\/run\//, ({ script, port }) => (script === "bytes" ? { bytes: PNG, type: "Image/PNG" } : {
    json: {
      odd: { result: {}, success: true }, text: { result: PIXEL }, url: { result: { data: [{ url: file(port) }] } }, inline: { result: { image: `data:image/png;base64,${PIXEL}` } }, data: { created: 5, data: [{ b64_json: PIXEL }] },
      queued: { result: { responses: [{ success: false, result: { image: "x" } }, { success: true, result: { image: PIXEL } }] } },
    }[script] || { result: { image: PIXEL }, success: true, errors: [] },
  })],
  // speech
  [/\/v1\/audio\/speech$/, (r) => {
    const { model, voice } = r.body || {};
    if (r.script === "novoice" && voice !== "default") return { status: 400, json: { error: { message: `voice "${voice}" not found` } } };
    if (r.script === "oldmodel" && model !== "phonon:kecil") return { status: 404, json: { error: `model ${model} not found` } };
    if (r.script === "newmodel" && model !== "phonon:multilingual" && model !== "phonon:latest") return { status: 404, json: { error: `model ${model} not found` } };
    if (r.script === "nomodel") return { status: 404, json: { error: `model ${model} not found` } };
    return speaks(r);
  }],
  [/\/api\/tags$/, ({ script }) => ({ json: script === "newmodel" ? { models: [{ name: "llama3" }] } : { models: [{ name: "llama3" }, { model: "phonon:kecil" }] } })],
  [/\/v1\/text-to-speech\//, speaks],
  [(r) => r.body?.modalities?.includes("audio"), ({ script }) => {
    const part = (data) => `data: ${JSON.stringify({ choices: [{ delta: { audio: { data } } }] })}\n\n`;
    const all = { odd: ['data: {"choices":[{"delta":{"content":"x"}}]}\n\n'], open: [part("UklG"), 'data: {"choices":[{"delta":{"audio":{"data":"AAAA"}}}]}'], split: [part("UklG").slice(0, 20), `${part("UklG").slice(20)}data: rusak\n`, part("AAAA")] };
    return { events: all[script] || [": mulai\n\n", part("UklGRg=="), part("AAAA"), 'data: {"choices":[]}\n\n', "data: [DONE]\n\n"] };
  }],
  [(r) => /:generateContent$/.test(r.path) && r.body?.generationConfig?.responseModalities?.includes("AUDIO"), ({ script }) => ({
    json: { odd: { candidates: [{ finishReason: "OTHER", content: {} }] }, blocked: { promptFeedback: { blockReason: "SAFETY" } }, none: {} }[script] || { candidates: [{ content: { parts: [{ text: "x" }, { inlineData: { mimeType: "audio/L16;rate=24000", data: SOUND.toString("base64") } }] }, finishReason: "STOP" }] },
  })],
  [(r) => r.host === "api.xiaomimimo.com" && r.body?.audio, ({ script }) => ({
    json: { odd: chat({ content: "x" }), refused: { error: { message: "Suara tidak dikenal" } }, mp3: chat({ audio: { data: SOUND.toString("base64"), format: "mp3" } }) }[script] || chat({ audio: { data: SOUND.toString("base64") } }),
  })],
  [/\/t2a_v2$/, ({ script }) => ({
    status: script === "refused3" ? 400 : 200,
    json: { odd: {}, refused: { base_resp: { status_code: 1004, status_msg: "login fail" } }, refused2: { baseResp: { statusCode: "7" } }, refused3: { message: "Ditolak" }, badhex: { data: { audio: "abc" } }, wav: { data: { audio: " 52494646 " }, extra_info: { audio_format: "wav" } } }[script] || { data: { audio: SOUND.toString("hex"), status: 2 }, base_resp: { status_code: 0, status_msg: "success" } },
  })],
  [/\/tts\/v1\/voice$/, ({ script }) => ({ json: script === "odd" ? {} : { audioContent: SOUND.toString("base64") } })],
  [/\/tts\/bytes$|\/tts\/stream$|\/v1\/tts$/, speaks],
  // transcription
  [/\/audio\/transcriptions$/, ({ raw, script }) => (/name="response_format"\s+text/.test(raw) ? { bytes: Buffer.from("Halo dari rekaman ✓\n"), type: "text/plain; charset=utf-8" } : script === "odd" ? { bytes: Buffer.from("bukan json"), type: "" } : { json: { text: "Halo dari rekaman ✓", task: "transcribe" } })],
  [/\/v1\/listen$/, ({ script }) => ({ json: script === "odd" ? { results: {} } : { results: { channels: [{ alternatives: [{ transcript: "Halo dari rekaman ✓", confidence: 0.9 }] }] } } })],
  [/\/v2\/upload$/, ({ script }) => ({ json: script === "odd" ? {} : { upload_url: "https://cdn.assemblyai.com/upload/1" } })],
  [(r) => /\/v2\/transcript$/.test(r.path), ({ script }) => ({ json: script === "odd" ? {} : { id: "aai-1", status: "queued" } })],
  [/\/v2\/transcript\/aai-1$/, ({ script, n }) => ({ status: script === "pollfail" && !n ? 500 : 200, json: { failed: { status: "error", error: "Rekaman rusak" }, failed2: { status: "error" }, none: { status: "completed", text: null }, twice: { status: n ? "completed" : "processing", text: "Halo" } }[script] || { status: "completed", text: "Halo dari rekaman ✓" } })],
  [/\/hf-inference\/models\//, ({ script }) => ({ json: script === "odd" ? { chunks: [] } : { text: "Halo dari rekaman ✓" } })],
  [/\/v1\/speech-to-text$/, ({ raw, script }) => {
    const extra = /\[\{"format":"(\w+)"\}\]/.exec(raw)?.[1];
    const words = { text: "Halo dari rekaman ✓", language_code: "id", language_probability: 0.98, words: [{ text: "Halo", start: 0, end: 0.4 }] };
    if (script === "odd") return { json: { words: "x", num_speakers: 2, additional_formats: extra ? [{ format: extra, content: "{rusak" }] : null } };
    return { json: extra ? { ...words, additional_formats: [{ format: "txt", content: "x" }, { format: extra, content: extra === "seg_json" ? '{"segments":[{"text":"Halo"}]}' : `1\n00:00:00,000 --> 00:00:01,000\nHalo (${extra})\n` }] } : words };
  }],
  // search engines
  [at("google.serper.dev"), pages(({ script, path }, list) => ({ searchParameters: { totalResults: script === "text" ? "99" : 1234 }, [path === "/news" ? "news" : "organic"]: list }), (i) => ({ title: `Hasil ${i}`, link: link(i), [i % 2 ? "snippet" : "description"]: "Cuplikan ✓", date: i ? "2 hari lalu" : undefined, position: i + 1 }))],
  [at("api.search.brave.com", "GET"), pages(({ script, path }, list) => (/news/.test(path) ? (script === "text" ? { news: { results: list, totalCount: 0 } } : { results: list }) : { web: { results: list, totalCount: 12 } }), (i) => ({ title: `Hasil ${i}`, url: link(i), description: "Kopi <strong>enak</strong>", ...(i % 2 ? { age: "kemarin", favicon: "f.ico" } : { page_age: "2026-01-02", meta_url: { favicon: "m.ico" } }) }))],
  [at("api.exa.ai", "POST", /search$/), (r) => (r.body?.stream ? { events: ['data: {"text":"Halo"}\n\n', ": hidup\n\n", 'data: {"text":" dunia ✓"}\n\n', "data: [DONE]\n\n"] } : pages(({ script }, list) => ({ requestId: "exa-req", ...(script === "text" ? { searchType: "neural", costDollars: { total: "0.1" } } : { resolvedSearchType: "auto", costDollars: { total: 0.012 }, output: { content: "x" } }), results: list }), (i) => ({ id: `e${i}`, title: `Hasil ${i}`, url: link(i), score: [0.5, 1.7, -2, "x"][i % 4], publishedDate: i ? "2026-01-02" : null, author: i % 2 ? "" : "Vans", text: "Isi halaman ✓ ".repeat(i * 9), ...(i % 3 ? {} : { highlights: ["Sorotan"], highlightScores: [0.4], image: "i.png", favicon: "f.ico", summary: "Ringkas", subpages: [{ id: 1 }], extras: { links: [] } }) }))(r))],
  [at("api.exa.ai", "POST", /contents$/), page(({ script }, text) => ({ odd: { results: [] }, other: { results: [{ text }] } })[script] || { results: [{ title: "Judul", url: "x", text }] }, "error")],
  [at("api.tavily.com", "POST", /search$/), pages((_, list) => ({ query: "x", results: list }), (i) => ({ title: `Hasil ${i}`, url: link(i), content: i ? "Isi" : null, score: i / 4, published_date: "Fri, 02 Jan 2026", raw_content: i % 2 ? "Isi mentah ✓" : null }))],
  [at("api.tavily.com", "POST", /extract$/), page(({ script }, text) => ({ odd: {} })[script] || { results: [{ url: "x", raw_content: text }], failed_results: [] }, "error")],
  [at("www.googleapis.com", "GET", /customsearch/), pages(({ script }, list) => ({ items: list, ...({ text: { searchInformation: { totalResults: "banyak" } }, one: { queries: { request: [{ totalResults: 7 }] } }, none: {} }[script] || { searchInformation: { totalResults: "1230" } }) }), (i) => ({ title: `Hasil ${i}`, link: link(i), snippet: "Cuplikan", pagemap: [{ cse_image: [{ src: "a.png" }] }, { cse_thumbnail: [{ src: "b.png" }] }, { metatags: [{ "og:image": "c.png" }] }, {}][i % 4] }))],
  [at("api.linkup.so"), pages((_, list) => ({ results: list }), (i) => ({ type: i ? "text" : undefined, [i % 2 ? "name" : "title"]: `Hasil ${i}`, url: link(i), [i % 3 ? "content" : "snippet"]: "Isi ✓", imageUrl: "i.png" }))],
  [at("www.searchapi.io", "GET"), pages(({ script, query }, list) => ({ [query.get("engine") === "google_news" ? "top_stories" : "organic_results"]: list, ...({ text: { search_information: { total_results: "77" } }, none: {} }[script] || { search_information: { total_results: 88 } }) }), (i) => ({ title: `Hasil ${i}`, link: link(i), [i % 2 ? "snippet" : "description"]: "Cuplikan", [i % 2 ? "date" : "published_at"]: "2 jam lalu", source: "Situs", favicon: "f.ico", thumbnail: i ? "t.png" : "" }))],
  [at("ydc-index.io", "GET"), pages((_, list) => ({ results: { web: list, news: list.slice?.(0, 1) } }), (i) => ({ title: `Hasil ${i}`, url: link(i), description: i % 2 ? "Penjelasan" : 5, snippets: [[5, "Potongan"], [], undefined][i % 3], page_age: "2026-01-02", favicon_url: "f.ico", thumbnail_url: "t.png", ...[{ markdown: "# Isi" }, { html: "<p>Isi" }, { markdown: "" }, {}][i % 4] }))],
  [at("xquik.com", "GET"), pages(({ script }, list) => ({ tweets: list, ...(script === "text" ? { has_next_page: "ya", next_cursor: 5 } : { has_next_page: true, next_cursor: "c2" }) }), (i) => ({ id: [1234567, "98 7", "", null][i % 4], text: i ? "Kopi ✓" : 5, createdAt: "Fri Jan 02", author: [{ username: "van s", name: "Vans" }, { name: "Tanpa Akun" }, undefined][i % 3], media: [[{ x: 1 }, { mediaUrl: "m.jpg" }], "x"][i % 2] }))],
  [at("api.search.tinyfish.ai", "GET"), pages((_, list) => ({ results: list, total_results: 55 }), (i) => ({ title: `Hasil ${i}`, url: link(i), snippet: "Cuplikan", date: "2026-01-02", publisher: i ? "Penerbit" : "", authors: i % 2 ? ["A", null, "B"] : "A" }), 10)],
  [at("ollama.com", "POST", /web_search$/), pages((_, list) => ({ results: list }), (i) => ({ title: `Hasil ${i}`, url: link(i), content: i ? "Isi ✓" : "" }))],
  [at("ollama.com", "POST", /web_fetch$/), page(({ script }, text) => ({ odd: {}, other: { title: "", content: text, links: "x" } })[script] || { title: "Judul", content: text, links: ["https://a.example/"] }, "message")],
  [at("api.z.ai", "POST", /web_search_prime/), (r) => {
    const list = pages((_, l) => l, (i) => ({ title: `Hasil ${i}`, [i % 2 ? "link" : "url"]: link(i), content: i ? "Isi ✓" : "", publish_time: "2026-01-02", source: "Situs", icon: "i.png" }))(r).json;
    const say = (x) => ({ jsonrpc: "2.0", id: r.body?.id, result: { content: [{ type: "text", text: typeof x === "string" ? x : JSON.stringify(x) }] } });
    return { json: { text: say("bukan json"), one: say({ items: list }), many: say(list), odd: { results: 5 }, null: null, direct: { results: list } }[r.script] ?? (r.script === "null" ? null : say({ results: list })) };
  }],
  [at("llm.kimchi.dev", "POST", /\/search$/), pages((_, list) => ({ results: list }), (i) => ({ title: `Hasil ${i}`, url: link(i) }))],
  [/^\/own(\/a%20b)?\/(search|news|extract)$/, pages(({ script, method, body, query }, list) => (script === "huge" ? { organic: list, note: "x".repeat(300_000) } : { organic: list, seen: { method, body, q: query.get("q") } }), (i) => ({ title: `Punya sendiri ${i}`, link: link(i), snippet: "Isi" }), 2)],
  [/^\/moved-(\d+)\/search$/, ({ path }) => ({ status: Number(path.slice(7, 10)), json: {}, headers: { location: "/own/search?q=pindah" } })],
  [/^\/inside\/search$/, ({ port }) => ({ status: 302, json: {}, headers: { location: `http://127.0.0.1:${port}/own/search` } })],
  // chat models that search
  [(r) => /generateContent$/.test(r.path) && r.body?.tools?.[0]?.google_search, ({ script }) => ({ json: script === "odd" ? {} : { candidates: [{ content: { parts: [{ text: "Kopi " }, { thought: true }, { text: "enak ✓" }] }, groundingMetadata: script === "none" ? undefined : { groundingChunks: [{ web: { uri: link(0), title: "Satu" } }, { web: { url: link(1) } }, { web: {} }, { maps: {} }, null] } }], ...(script === "none" ? {} : { usageMetadata: { totalTokenCount: 77 } }) } })],
  [(r) => asks(r) && /\/responses$/.test(r.path), ({ script, host }) => {
    const noted = [{ url: link(0), title: "Satu", snippet: "s", content: "isi" }, { url_citation: { url: link(1) } }, { url_citation: "https://teks.example" }, {}, null];
    const output = [{ type: "web_search_call", results: [{ url: link(2), title: "Dua", snippet: "x" }, { link: link(3) }, {}, null] }, { type: "message", content: [{ type: "output_text", text: "Kopi enak ✓", annotations: script === "other" ? null : noted }, { text: 5 }, null] }, null];
    return { json: { odd: {}, none: { output: "x", citations: [link(5), "", null, { url: link(6), title: "T" }, { x: 1 }], usage: {} }, list: [1] }[script] || { output: script === "other" && host === "api.perplexity.ai" ? output.slice(1) : output, ...(script === "other" ? { citations: [link(4)] } : {}), usage: { total_tokens: 42 } } };
  }],
  [(r) => asks(r) && r.host === "api.moonshot.cn", ({ script }) => {
    const items = [{ url: link(0), title: "Satu", snippet: "s" }, { link: link(1), summary: "ringkas" }, { title: "tanpa alamat" }, null];
    const call = (args) => ({ function: { name: "$web_search", arguments: args } });
    return { json: script === "odd" ? { choices: [] } : chat({ content: script === "none" ? null : "Kopi enak ✓", tool_calls: script === "none" ? "x" : [call(JSON.stringify({ [script === "other" ? "references" : "search_results"]: items })), call("{rusak"), call(""), call({ results: items.slice(0, 1) }), {}, null] }, { usage: { total_tokens: 21 } }) };
  }],
  [(r) => asks(r) && r.host === "api.minimaxi.com", ({ script }) => {
    const items = [{ url: link(0), title: "Satu", summary: "ringkas" }, { link: link(1), snippet: "s" }, {}, null];
    return { json: script === "odd" ? {} : script === "refused" ? { base_resp: { status_code: 1004 } } : chat({ content: [{ type: "text", text: "Kopi" }], tool_calls: [{ function: { arguments: JSON.stringify({ results: items }) } }] }, { ...(script === "other" ? {} : { web_search_results: script === "none" ? [{}] : items }), usage: { total_tokens: "banyak" } }) };
  }],
  [(r) => asks(r) && r.host === "api.perplexity.ai", ({ script }) => ({ json: script === "odd" ? {} : chat({ content: "Kopi enak ✓" }, { citations: script === "none" ? "x" : [link(0), { url: link(1), title: "T" }, null, 5], usage: { total_tokens: 12 } }) })],
  // web pages
  [at("api.fetch.tinyfish.ai"), page(({ script }, text) => ({ odd: { results: [{}] }, other: { results: [{ text }] }, failed: { errors: [{ status: 404, error: "Tidak ada" }], results: [] }, failed2: { errors: [{}] } })[script] || { errors: [], results: [{ title: "Judul", text, links: [{ href: "a" }], author: "Vans", published_date: "2026-01-02", language: "id" }] }, "error.message")],
  [at("api.firecrawl.dev"), page(({ script, body }, text) => ({ odd: { success: true }, other: { data: { html: "<p>Isi", metadata: { title: ["a"] } } } })[script] || { success: true, data: { [body?.formats?.[0]]: text, metadata: { title: "Judul" } } }, "error")],
  [at("r.jina.ai"), ({ script }) => ({ ...({ odd: "", heading: "kata\n  # Judul besar  \r\nisi", other: "\n\ttitle:  Judul  \n# Bukan ini", untitled: "tanpa judul ✓" }[script] === undefined ? { bytes: Buffer.from(`Title: Judul halaman\n\nURL Source: x\n\nMarkdown Content:\n${PAGE}`) } : { bytes: Buffer.from({ odd: "", heading: "kata\n  # Judul besar  \r\nisi", other: "\n\ttitle:  Judul  \n# Bukan ini", untitled: "tanpa judul ✓" }[script]) }), type: "text/plain; charset=utf-8" })],
  // videos
  [(r) => /\/v1\/videos(\/|$)/.test(r.path), ({ script, method, path, raw, headers }) => {
    if (script === "leak") return { status: 400, json: { error: `Bearer abcdefghij ditolak: ${headers.authorization}` } };
    if (method === "GET") return { json: { id: path.split("/").pop(), status: script === "odd" ? "pending" : "done", video: { url: "https://vid.example/1.mp4" } } };
    return script === "odd" ? { status: 202, bytes: Buffer.from("diterima ✓"), type: "" } : { status: script === "other" ? 201 : 200, json: { request_id: "vid-1", length: raw.length } };
  }],
];

/** What such a provider answers, or nothing when the request is for a chat model. */
export function media(request) {
  if (request.path.startsWith("/files/") && request.path !== "/files/pixel.png") return undefined;
  const [, answer] = ROUTES.find(([where]) => (typeof where === "function" ? where(request) : where.test(request.path))) || [];
  return answer?.(request);
}
