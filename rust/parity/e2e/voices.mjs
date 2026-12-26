// The voices providers offer, and the program that reads aloud on this computer:
// what they answer, and the cases.
//
// A key is `sk-w<how>-…`: a status, a word, or `j<n>` for the n-th answer of the
// provider's own list.
import fs from "node:fs";
import path from "node:path";

const says = (json, status = 200) => ({ status, json, headers: { "content-type": "application/json" } });
const WORDS = { gone: { gone: true }, text: says("bukan json"), nothing: says({}), null: says("null"), quiet: { status: 500, json: "" } };
const deepgram = [
  { stt: [{ name: "x" }], tts: [
    { name: "asteria", canonical_name: "aura-asteria-en", languages: ["en", "en-us"], metadata: { tags: ["warm", "feminine"] } }, { name: "zeus", canonical_name: "aura-2-zeus-en-US", metadata: { tags: ["masculine", "feminine"] } }, { name: "sirio", canonical_name: "aura-2-sirio-es", languages: ["es", "es-419", "es-MX"] },
    { name: "asteria", canonical_name: "aura-asteria-en", languages: ["en"] }, { canonical_name: "tanpa-nama-de", languages: [] }, { name: "polos" }, { name: "", canonical_name: "x-" }, { name: "h", canonical_name: "h", languages: ["zh-Hans-CN", "sr-Latn", "pt-BR", "multi", "en_US", "iw", "x", "zh-HK", "my-MM", "en-UK", "und", "yue"] },
  ] },
  { tts: [] },
];
const inworld = [
  { voices: [{ voiceId: "Alex", displayName: "Alex", gender: "male", languages: ["en"] }, { voiceId: "Budi", languages: ["id", "en", "id"] }, { voiceId: "Budi", displayName: "Dua", languages: ["id"] }, { voiceId: "Tanpa" }, { voiceId: "Kosong", displayName: "", gender: null, languages: [] }, { displayName: "Tanpa id" }] },
  { voices: [] },
];
const elevenlabs = [
  { voices: [
    { voice_id: "v1", name: "Rachel", category: "premade", labels: { language: "en", gender: "female" }, verified_languages: [{ language: "id" }, { language: "en" }, { language: "id" }, { locale: "x" }, { language: "fr-CA" }] },
    { voice_id: "v2", name: "Punya", category: "cloned", is_owner: true, labels: {} }, { voice_id: "v3", name: "Lain", category: "professional", is_owner: "ya", labels: { language: "zh-CN" } }, { voice_id: "v1", name: "Dua kali" }, { name: "Tanpa id" }, { voice_id: "v4", verified_languages: [{ language: "zh-TW" }, { language: "" }] },
  ] },
  { voices: [] }, { voices: null },
];
const minimax = [
  { system_voice: [{ voice_id: "English_Zed", voice_name: "zed" }, { voice_id: "English_amy", voice_name: "Émile" }, { voice_id: "English_bob", voice_name: "Bob" }, { voice_id: "English_amy", voice_name: "Lagi" }, { voice_id: "Chinese (Mandarin)_Sweet", voice_name: "甜美" }, { voice_id: "Chinese (Mandarin)_News", voice_name: "新闻" }, { voice_id: "presenter" }, { voice_id: "_aneh" }, { voiceId: "Arabic_x", voiceName: "ق" }, {}, null], voice_cloning: [{ voice_id: "ku_1", voice_name: "Suaraku" }, { voice_id: "ku_0" }], voice_generation: [{ voice_id: "gen_1" }], music_generation: [{ voice_id: "mus_1" }], base_resp: { status_code: 0, status_msg: "success" } },
  { system_voice: null, voice_cloning: "x" }, { base_resp: { status_code: 1004, status_msg: "login fail" } }, { baseResp: { statusCode: "5" } }, { message: "Isi", base_resp: { status_code: 7 } }, { base_resp: { status_code: "x" } },
];
const LISTS = { "api.deepgram.com/v1/models": deepgram, "api.inworld.ai/tts/v1/voices": inworld, "api.elevenlabs.io/v1/voices": elevenlabs, "api.minimax.io/v1/get_voice": minimax, "api.minimaxi.com/v1/get_voice": minimax };
export const PLACES = Object.keys(LISTS).map((at) => at.split("/")[0]);

export function voiced({ host, url, key }) {
  const how = /^sk-w(\d{3}|j\d+|[a-z]+)(?:-|$)/.exec(key)?.[1];
  const list = LISTS[`${host}${url}`];
  if (!how || !list) return null;
  if (/^\d/.test(how)) return says({ message: `Ditolak ${how}` }, Number(how));
  return WORDS[how] || says(list[how.slice(1)]);
}

const SAY = String.raw`#!/bin/sh
if [ "$1 $2" = "-v ?" ]; then
  printf 'Alex                en_US    # Most people recognize me by my voice.\nBad News            en_US    # The light\nDamayanti           id_ID    # Halo, nama saya Damayanti.\nTanpa bahasa\n  Menjorok          en_US    # x\nTing-Ting           zh_CN    # 您好\nKathy (Enhanced)    en_GB    # x\nAmélie              fr_CA    # x\nMajed               ar_001   # x\n'
  exit 0
fi
voice=bawaan
if [ "$1" = -v ]; then voice=$2; shift 2; fi
if [ "$voice" = rusak ]; then echo "suara tidak ada" >&2; exit 3; fi
printf 'AIFF %s|%s' "$voice" "$3" > "$2"
`;
const FFMPEG = String.raw`#!/bin/sh
case "$(cat "$3")" in *bisu) echo "tidak bisa" >&2; exit 1 ;; esac
{ printf 'MP3 %s %s %s|' "$5" "$6" "$7"; cat "$3"; } > "$8"
`;
/** Puts the two programs of a Mac into somebody's home. */
export function speak(home) {
  const dir = path.join(home, "programs");
  fs.mkdirSync(dir, { recursive: true });
  for (const [name, text] of [["say", SAY], ["ffmpeg", FFMPEG]]) fs.writeFileSync(path.join(dir, name), text, { mode: 0o755 });
}

/** `make` holds what `cases.mjs` builds cases with. */
export function voices({ add, account, get, post, session, FAR }) {
  const node = (step) => ({ ...step, node: true });
  const ALL = "/api/media-providers/tts/voices";
  let n = 0;
  const unlike = (how) => `sk-w${how}-${process.pid}-${++n}`;
  const HOW = ["401", "500", ...Object.keys(WORDS)];
  for (const [id, list] of Object.entries({ deepgram, inworld, elevenlabs, minimax, "minimax-cn": minimax })) {
    const at = `/api/media-providers/tts/${id.replace("-cn", "")}/voices`;
    const query = id === "minimax-cn" ? "?provider=minimax-cn" : "";
    for (const how of [...HOW, ...list.map((_, i) => `j${i}`)]) {
      add(`dashboard/voices/${id}/${how}`, (rows) => {
        rows.connections.push(account(id, "", { apiKey: unlike(how) }));
        const langs = how === "j0" ? ["en", "id", "xx", "Custom", "English", "en-US"] : ["en"];
        const pages = [get(`${at}${query}`), ...langs.map((l) => get(`${at}${query}${query ? "&" : "?"}lang=${l}`))];
        return [...pages, ...(id.startsWith("minimax") ? [get(`${at}?voice_type=system&provider=${id}`)] : ["", "&lang=id", "&lang=en", "&lang="].map((l) => get(`/v1/audio/voices?provider=${id}${l}`)))];
      });
    }
  }
  add("dashboard/voices/without", (rows) => {
    rows.connections.push(account("deepgram", "", { apiKey: "sk-wj0-x", isActive: 0 }), account("inworld", "", { apiKey: "" }), account("elevenlabs", "", { apiKey: undefined, authType: "oauth" }));
    return [...["deepgram", "inworld", "elevenlabs", "minimax", "tidak-ada", "voices"].map((id) => (/^(tidak|voices)/.test(id) ? node : (x) => x)(get(`/api/media-providers/tts/${id}/voices`))), get("/api/media-providers/tts/minimax/voices?provider=minimax-cn"), ...["deepgram", "inworld", "elevenlabs"].map((id) => get(`/v1/audio/voices?provider=${id}`))];
  });
  add("dashboard/voices/first-of-several", (rows) => { for (const [how, priority] of [["j1", 2], ["j0", 1]]) rows.connections.push(account("deepgram", "", { apiKey: unlike(how), priority })); return [get("/api/media-providers/tts/deepgram/voices")]; });
  add("dashboard/voices/listed", () => {
    const [own, broken] = [unlike("j0"), unlike("401")];
    return [...["provider=gemini", "provider=gemini&lang=en", "provider=gemini&lang=id", "provider=local-device", "provider=local-device&lang=en", "provider=local-device&lang=", "provider=openai", "provider=__proto", "provider=elevenlabs", `provider=elevenlabs&apiKey=${own}`, `provider=elevenlabs&apiKey=${own}&lang=zh`, `provider=elevenlabs&apiKey=${broken}`].map((q) => get(`${ALL}?${q}`)), { method: "OPTIONS", path: `${ALL}?provider=gemini`, node: true }];
  });
  add("dashboard/voices/public", () => [
    ...["", "?provider=", "?provider=openai", "?provider=gemini", "?provider=local-device", "?provider=local-device&lang=id", "?provider=local-device&lang=xx", "?provider=local-device&provider=openai"].map((q) => get(`/v1/audio/voices${q}`)), get("/api/v1/audio/voices?provider=local-device"), node(post("/v1/audio/voices", {})),
  ]);
  // Behind a login Node asks itself as a stranger.
  add("dashboard/voices/login", (rows) => { rows.connections.push(account("deepgram", "", { apiKey: unlike("j0") })); return { settings: { requireLogin: true }, steps: [node(get(ALL)), node(get("/api/media-providers/tts/deepgram/voices")), get("/api/media-providers/tts/deepgram/voices", { cookie: `auth_token=${session()}` }), get("/v1/audio/voices?provider=local-device")] }; });
  add("dashboard/voices/login-public", (rows) => { rows.connections.push(account("deepgram", "", { apiKey: unlike("j0") })); return { settings: { requireLogin: true }, steps: [get("/v1/audio/voices?provider=deepgram")] }; });
  add("dashboard/voices/far", (rows) => { rows.connections.push(account("deepgram", "", { apiKey: unlike("j0") })); return { settings: { requireApiKey: true }, steps: ["deepgram", "local-device"].map((id) => node(get(`/v1/audio/voices?provider=${id}`, FAR))) }; });

  // ── reading aloud ─────────────────────────────────────────────────────────
  const aloud = (model, more, query = "") => post(`/v1/audio/speech${query}`, { model, input: " Halo dunia ", ...more });
  add("speech/local/usual", () => [aloud("local-device/Alex"), aloud("local-device/Bad News"), aloud("local-device/"), aloud("local-device/default"), aloud("local-device"), aloud("local-device/Alex", {}, "?response_format=json"), aloud("local-device/Alex", { response_format: "wav" }), aloud("local-device/a/b", { input: "Halo \"dunia\" $HOME 🌏\nbaris" })]);
  add("speech/local/broken", () => [aloud("local-device/rusak"), aloud("local-device/Alex", { input: "tetap bisu" }), aloud("local-device/Alex", { input: "" })]);
}
