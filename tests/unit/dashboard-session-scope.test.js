import { describe, expect, it, vi } from "vitest";

vi.mock("@/lib/localDb", () => ({ getSettings: vi.fn(async () => ({})) }));
process.env.JWT_SECRET = "secret-of-this-test";

const session = await import("../../src/lib/auth/dashboardSession.js");

/** The token a login or a password-change grant puts into its cookie. */
async function given(set) {
  const jar = {};
  await set({ set: (name, value) => { jar[name] = value; } }, new Request("https://router.example/"));
  return jar;
}

describe("what a token of the dashboard is good for", () => {
  it("takes the token of a login as a session, with its claims", async () => {
    const { auth_token: token } = await given((jar, request) => session.setDashboardAuthCookie(jar, request, { oidc: true }));

    expect(await session.verifyDashboardAuthToken(token)).toBe(true);
    expect(await session.getDashboardAuthSession(token)).toMatchObject({ authenticated: true, oidc: true });
    expect(await session.verifyPasswordChangeToken(token)).toBe(false);
  });

  it("does not take a password-change grant as a session", async () => {
    const { password_change: token } = await given(session.setPasswordChangeCookie);

    expect(await session.verifyPasswordChangeToken(token)).toBe(true);
    expect(await session.verifyDashboardAuthToken(token)).toBe(false);
    expect(await session.getDashboardAuthSession(token)).toBe(null);
  });
});
