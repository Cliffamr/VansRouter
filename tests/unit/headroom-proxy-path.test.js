import { beforeEach, afterEach, expect, it, vi } from "vitest";
const mocks = vi.hoisted(() => ({getSettings: vi.fn()}));
vi.mock("next/server", () => ({NextResponse: class extends Response {
  static json(body, init) { return new Response(JSON.stringify(body), init); }
}}));
vi.mock("@/lib/localDb", () => ({getSettings: mocks.getSettings}));
vi.mock("@/lib/headroom/detect", () => ({DEFAULT_HEADROOM_URL: "http://127.0.0.1:8787"}));
const { GET } = await import("../../src/app/api/headroom/proxy/[...path]/route.js");
beforeEach(() => {
  mocks.getSettings.mockResolvedValue({headroomUrl: "http://127.0.0.1:8787"});
  vi.stubGlobal("fetch", vi.fn(async () => new Response("ok")));
});
afterEach(() => vi.unstubAllGlobals());
it.each([
  ["dashboard", "static", "../../config"],
  ["dashboard", "static", "%2e%2e%2fconfig"],
  ["dashboard", "static", "..\\config"],
  ["dashboard", "static", "..", "..", "config"],
])("rejects ambiguous catch-all path %j before forwarding", async (...segments) => {
  const response = await GET(new Request("http://localhost/api/headroom/proxy/dashboard/static/x"), {params: Promise.resolve({path: segments})});
  expect(response.status).toBe(400);
  expect(fetch).not.toHaveBeenCalled();
});
it("forwards an ordinary static asset", async () => {
  const response = await GET(new Request("http://localhost/api/headroom/proxy/dashboard/static/main.js"), {params: Promise.resolve({path:["dashboard", "static", "main.js"]})});
  expect(response.status).toBe(200);
  expect(String(fetch.mock.calls[0][0])).toBe("http://127.0.0.1:8787/dashboard/static/main.js");
});
