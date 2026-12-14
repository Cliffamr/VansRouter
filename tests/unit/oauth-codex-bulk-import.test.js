import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  createProviderConnection: vi.fn(),
  extractCodexAccountInfo: vi.fn(),
}));

vi.mock("@/models", () => ({
  createProviderConnection: mocks.createProviderConnection,
}));

vi.mock("@/lib/oauth/providers", () => ({
  extractCodexAccountInfo: mocks.extractCodexAccountInfo,
}));

vi.mock("next/server", () => ({
  NextResponse: {
    json(body, init = {}) {
      return new Response(JSON.stringify(body), {
        status: init.status || 200,
        headers: { "Content-Type": "application/json" },
      });
    },
  },
}));

function request(body) {
  return new Request("http://localhost/api/oauth/codex/bulk-import", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
}

describe("codex bulk import", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.extractCodexAccountInfo.mockReturnValue({
      email: "codex@example.com",
      chatgptAccountId: "acct_123",
      chatgptPlanType: "plus",
    });
    mocks.createProviderConnection.mockImplementation(async (data) => ({
      id: "conn-1",
      email: data.email,
    }));
  });

  it("accepts Codex CLI auth.json tokens.access_token format", async () => {
    const { POST } = await import("../../src/app/api/oauth/codex/bulk-import/route.js");
    const response = await POST(request({
      auth_mode: "chatgpt",
      last_refresh: "2026-09-09T00:00:00Z",
      tokens: {
        access_token: "codex-access-token",
        refresh_token: "codex-refresh-token",
        id_token: "codex-id-token",
      },
    }));

    expect(response.status).toBe(200);
    const responseBody = await response.json();
    expect(responseBody).toMatchObject({ success: 1, failed: 0 });
    expect(mocks.createProviderConnection).toHaveBeenCalledWith(expect.objectContaining({
      provider: "codex",
      authType: "oauth",
      accessToken: "codex-access-token",
      refreshToken: "codex-refresh-token",
      idToken: "codex-id-token",
      email: "codex@example.com",
      providerSpecificData: {
        chatgptAccountId: "acct_123",
        chatgptPlanType: "plus",
      },
    }));

    const responseText = JSON.stringify(responseBody);
    expect(responseText).not.toContain("codex-access-token");
    expect(responseText).not.toContain("codex-refresh-token");
  });

  it("still accepts the existing camelCase format", async () => {
    const { POST } = await import("../../src/app/api/oauth/codex/bulk-import/route.js");
    const response = await POST(request({ accessToken: "camel-case-token" }));

    expect(response.status).toBe(200);
    expect(mocks.createProviderConnection).toHaveBeenCalledWith(expect.objectContaining({
      accessToken: "camel-case-token",
    }));
  });

  it("reports missing access token for unsupported input", async () => {
    const { POST } = await import("../../src/app/api/oauth/codex/bulk-import/route.js");
    const response = await POST(request({ auth_mode: "chatgpt", tokens: {} }));
    const body = await response.json();

    expect(response.status).toBe(200);
    expect(body).toMatchObject({ success: 0, failed: 1 });
    expect(body.results[0].error).toBe("Missing accessToken");
    expect(mocks.createProviderConnection).not.toHaveBeenCalled();
  });
});
