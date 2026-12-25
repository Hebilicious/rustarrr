import assert from "node:assert/strict";
import { createServer } from "node:http";
import type { Server } from "node:http";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import type { Browser } from "playwright";
import { dist, serveDist } from "./static-server.ts";
import type { StaticServer } from "./static-server.ts";

const routes = [
  "/",
  "/docs/",
  "/docs/quick-start/",
  "/docs/capabilities/",
  "/docs/configuration/",
  "/docs/policies/",
  "/docs/migration/",
] as const;

const axeScriptPath = fileURLToPath(import.meta.resolve("axe-core/axe.min.js"));
const repositoryRoot = fileURLToPath(new URL("../../", import.meta.url));

type WorkerFetch = (request: Request, env: object, ctx: undefined) => Promise<Response>;

const isWorkerModule = (value: unknown): value is { readonly default: { readonly fetch: WorkerFetch } } =>
  typeof value === "object" &&
  value !== null &&
  "default" in value &&
  typeof (value as { default?: { fetch?: unknown } }).default?.fetch === "function";

let assets: StaticServer | undefined;
let workerServer: Server | undefined;
let workerOrigin = "";
let browser: Browser | undefined;

before(async () => {
  assets = await serveDist();
  const fromDist = (request: Request): Promise<Response> => {
    const url = new URL(request.url);
    return fetch(`${assets!.origin}${url.pathname}`, { method: request.method });
  };

  const workerEntry: unknown = await import(
    new URL("../.cloudflare/output/v1/workers/default/bundle/index.js", import.meta.url).href
  );
  if (!isWorkerModule(workerEntry)) throw new Error("Built Cloudflare Worker has no fetch handler.");

  workerServer = createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    const body = chunks.length > 0 && req.method !== "GET" && req.method !== "HEAD" ? Buffer.concat(chunks) : undefined;
    const headers = new Headers();
    for (const [key, value] of Object.entries(req.headers)) {
      if (typeof value === "string") headers.set(key, value);
      else if (Array.isArray(value)) headers.set(key, value.join(", "));
    }
    const request = new Request(`http://127.0.0.1${req.url ?? "/"}`, {
      method: req.method,
      headers,
      body,
    });
    const response = await workerEntry.default.fetch(request, { ASSETS: { fetch: fromDist } }, undefined);
    res.statusCode = response.status;
    response.headers.forEach((value, key) => res.setHeader(key, value));
    const buffer = Buffer.from(await response.arrayBuffer());
    res.end(req.method === "HEAD" ? undefined : buffer);
  });

  await new Promise<void>((resolveListen) => {
    workerServer!.listen(0, "127.0.0.1", () => resolveListen());
  });
  const addr = workerServer.address();
  if (addr === null || typeof addr === "string") throw new Error("Failed to bind worker test server.");
  workerOrigin = `http://127.0.0.1:${addr.port}`;

  browser = await chromium.launch();
});

after(async () => {
  await browser?.close();
  if (workerServer !== undefined) {
    await new Promise<void>((resolveClose) => workerServer!.close(() => resolveClose()));
  }
  await assets?.close();
});

test("site files, per-page markdown, and build-time catalog/config generation are complete", async () => {
  for (const file of ["sitemap-index.xml", "robots.txt", "llms.txt", "llms-full.txt", "og/index.png", "favicon.svg"]) {
    const response = await fetch(`${workerOrigin}/${file}`);
    assert.equal(response.status, 200, `${file} returns 200`);
  }

  const llms = await readFile(join(dist, "llms.txt"), "utf8");
  assert.match(llms, /rustarrr/);
  assert.match(llms, /\/docs\/capabilities\/index\.md/);
  assert.match(llms, /\/docs\/configuration\/index\.md/);

  const catalog = JSON.parse(await readFile(join(repositoryRoot, "catalog/rustarrr.acidcat.json"), "utf8")) as {
    capabilities: Record<string, unknown>;
    events: Record<string, unknown>;
  };
  const capsMd = await readFile(join(dist, "docs/capabilities/index.md"), "utf8");
  for (const capId of Object.keys(catalog.capabilities)) {
    assert.ok(capsMd.includes(capId), `capabilities page includes ${capId}`);
  }
  for (const eventId of Object.keys(catalog.events)) {
    assert.ok(capsMd.includes(eventId), `capabilities page includes event ${eventId}`);
  }

  const configSchema = JSON.parse(
    await readFile(join(repositoryRoot, "catalog/rustarrr.config.schema.json"), "utf8"),
  ) as { properties: Record<string, unknown> };
  const configMd = await readFile(join(dist, "docs/configuration/index.md"), "utf8");
  for (const section of Object.keys(configSchema.properties)) {
    assert.ok(configMd.includes(section), `configuration page includes ${section}`);
  }

  const missing = await fetch(`${workerOrigin}/does-not-exist/`);
  assert.equal(missing.status, 404);
});

test("Worker /mcp serves site.pages.* tools and Accept: text/markdown returns page markdown", async () => {
  const mcpRes = await fetch(`${workerOrigin}/mcp`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Accept: "application/json, text/event-stream",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
  });
  assert.equal(mcpRes.status, 200);
  const mcpText = await mcpRes.text();
  for (const tool of ["site.pages.list", "site.pages.read", "site.pages.search"]) {
    assert.ok(mcpText.includes(tool), `/mcp tools/list includes ${tool}`);
  }

  const mdRes = await fetch(`${workerOrigin}/docs/quick-start/`, {
    headers: { Accept: "text/markdown" },
  });
  assert.equal(mdRes.status, 200);
  assert.match(mdRes.headers.get("content-type") ?? "", /text\/markdown/);
  assert.match(await mdRes.text(), /^# Quick start/);
});

test("every route renders with zero console errors, zero hydration warnings, and zero overflow at desktop and mobile widths", async () => {
  const viewports = [
    { width: 1440, height: 900 },
    { width: 414, height: 896 },
    { width: 400, height: 844 },
    { width: 360, height: 800 },
  ] as const;

  for (const viewport of viewports) {
    const context = await browser!.newContext({ viewport });
    const page = await context.newPage();
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(`pageerror: ${err.message}`));
    page.on("console", (msg) => {
      const text = msg.text();
      if (msg.type() === "error" || /hydration/i.test(text)) {
        errors.push(`console.${msg.type()}: ${text}`);
      }
    });

    for (const route of routes) {
      const response = await page.goto(`${workerOrigin}${route}`, { waitUntil: "networkidle" });
      assert.equal(response?.status(), 200, `${route} at ${viewport.width}px returns 200`);
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      assert.ok(overflow <= 1, `${route} at ${viewport.width}px has horizontal overflow ${overflow}px`);
    }

    assert.deepEqual(errors, [], `zero console/hydration errors at ${viewport.width}px`);
    await context.close();
  }
});

test("search dialog, capability selector, and surface tabs work interactively", async () => {
  const context = await browser!.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  await page.goto(`${workerOrigin}/`, { waitUntil: "networkidle" });

  await page.getByRole("option", { name: /library\.remove/ }).click();
  await assert.doesNotReject(async () => {
    await page.locator(".cap-active-id").filter({ hasText: "library.remove" }).waitFor({ timeout: 3000 });
  });
  await page.getByRole("tab", { name: "MCP" }).click();
  const codeText = await page.locator(".surface-panel:not([hidden]) .surface-code").textContent();
  assert.match(codeText ?? "", /"name":\s*"library\.remove"/);

  await page.keyboard.press("/");
  const searchInput = page.locator("#search-input");
  await searchInput.waitFor({ state: "visible", timeout: 3000 });
  await searchInput.fill("regorus");
  await page.locator(".search-results .result").first().waitFor({ state: "visible", timeout: 4000 });
  const resultText = await page.locator(".search-results").textContent();
  assert.match(resultText ?? "", /Rego|policies|Overview/i);

  await context.close();
});

test("axe-core reports zero critical or serious accessibility violations on homepage and docs pages", async () => {
  const axeSource = await readFile(axeScriptPath, "utf8");
  const context = await browser!.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();

  for (const route of ["/", "/docs/", "/docs/capabilities/", "/docs/configuration/"]) {
    await page.goto(`${workerOrigin}${route}`, { waitUntil: "networkidle" });
    await page.addScriptTag({ content: axeSource });
    const violations = await page.evaluate(async () => {
      const axe = (window as unknown as { axe: { run: () => Promise<{ violations: Array<{ id: string; impact?: string; help: string }> }> } }).axe;
      const result = await axe.run();
      return result.violations
        .filter((v) => v.impact === "critical" || v.impact === "serious")
        .map((v) => `${v.impact}: ${v.id} (${v.help})`);
    });
    assert.deepEqual(violations, [], `axe-core violations on ${route}`);
  }

  await context.close();
});
