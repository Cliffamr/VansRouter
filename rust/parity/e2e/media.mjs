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
];

/** What such a provider answers, or nothing when the request is for a chat model. */
export function media(request) {
  if (request.path.startsWith("/files/") && request.path !== "/files/pixel.png") return undefined;
  const [, answer] = ROUTES.find(([where]) => (typeof where === "function" ? where(request) : where.test(request.path))) || [];
  return answer?.(request);
}
