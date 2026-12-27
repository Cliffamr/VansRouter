import { describe, it, expect } from "vitest";
import fs from "node:fs";
import path from "node:path";
import { ANY_NAME } from "@/shared/constants/builtPages.js";
import { AI_PROVIDERS, MEDIA_PROVIDER_KINDS } from "@/shared/constants/providers.js";
import { CLI_TOOLS } from "@/shared/constants/cliTools.js";

// Dashboard pages are built once, at build time. What a server component hands
// to a client component ends up in the HTML: records of accounts once did so
// there, with their API keys.
const app = path.resolve(__dirname, "../../src/app");
const made = fs.readdirSync(app, { recursive: true })
  .map(String)
  .filter((f) => /(^|[\\/])(page|layout|template|loading|not-found|error)\.js$/.test(f))
  .map((f) => [f.replaceAll("\\", "/"), fs.readFileSync(path.join(app, f), "utf8")]);

describe("dashboard pages", () => {
  it("are found", () => {
    expect(made.length).toBeGreaterThan(30);
  });

  it.each(made)("%s holds nothing from the database and is built once", (_, source) => {
    expect(source).not.toMatch(/["']@\/(lib\/(localDb|db|usageDb)|models)\b/);
    expect(source).not.toMatch(/["']next\/headers["']/);
    expect(source).not.toMatch(/dynamic\s*=\s*["']force-dynamic["']/);
  });

  it("that are named after a record have one for names nobody knows yet", async () => {
    const dashboard = "../../src/app/(dashboard)/dashboard";
    const params = async (file) => (await import(`${dashboard}/${file}`)).generateStaticParams();

    const providers = (await params("providers/[id]/layout.js")).map(({ id }) => id);
    expect(providers).toEqual(expect.arrayContaining([...Object.keys(AI_PROVIDERS), ANY_NAME, `openai-compatible-${ANY_NAME}`, `anthropic-compatible-${ANY_NAME}`, `custom-embedding-${ANY_NAME}`]));

    const media = await params("media-providers/[kind]/[id]/layout.js");
    for (const { id: kind } of MEDIA_PROVIDER_KINDS) expect(media).toContainEqual({ kind, id: ANY_NAME });
    expect(media).toContainEqual({ kind: "embedding", id: `custom-embedding-${ANY_NAME}` });
    expect(await params("media-providers/combo/[id]/layout.js")).toEqual([{ id: ANY_NAME }]);

    expect((await params("cli-tools/[toolId]/page.js")).map(({ toolId }) => toolId)).toEqual([...Object.keys(CLI_TOOLS), ANY_NAME]);
    expect((await params("media-providers/[kind]/page.js")).map(({ kind }) => kind)).toEqual([...MEDIA_PROVIDER_KINDS.map(({ id }) => id), ANY_NAME]);
  });
});
