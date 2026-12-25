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
  "/docs/indexers/",
  "/docs/parsing-and-scoring/",
  "/docs/downloads-and-imports/",
  "/docs/subtitles/",
  "/docs/feature-parity/",
  "/guides/",
  "/guides/follow-weekly-anime/",
  "/guides/real-debrid-and-streams/",
  "/guides/use-with-ai-agents/",
  "/guides/migrate-from-arr/",
  "/reference/",
  "/reference/configuration/",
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
  assert.match(llms, /\/reference\/index\.md/);
  assert.match(llms, /\/reference\/configuration\/index\.md/);

  const escapeRe = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

  const catalog = JSON.parse(await readFile(join(repositoryRoot, "catalog/rustarrr.acidcat.json"), "utf8")) as {
    capabilities: Record<string, { access: string; description: string }>;
    events: Record<string, { access: string; description: string }>;
  };
  const capsMd = await readFile(join(dist, "reference/index.md"), "utf8");
  assert.equal(Object.keys(catalog.capabilities).length, 29);
  assert.equal(Object.keys(catalog.events).length, 8);
  assert.doesNotMatch(capsMd, /shadow\.diff/);
  for (const [capId, cap] of Object.entries(catalog.capabilities)) {
    const rowRe = new RegExp(`^\\|\\s*\`${escapeRe(capId)}\`\\s*\\|\\s*\`${escapeRe(cap.access)}\``, "m");
    assert.match(capsMd, rowRe, `capabilities table has row for ${capId} with scope ${cap.access}`);
  }
  for (const [eventId, ev] of Object.entries(catalog.events)) {
    const rowRe = new RegExp(`^\\|\\s*\`${escapeRe(eventId)}\`\\s*\\|\\s*\`${escapeRe(ev.access)}\`\\s*\\|`, "m");
    assert.match(capsMd, rowRe, `events table has row for ${eventId} with scope ${ev.access}`);
  }

  const [configSchemaRaw, configRs] = await Promise.all([
    readFile(join(repositoryRoot, "catalog/rustarrr.config.schema.json"), "utf8"),
    readFile(join(repositoryRoot, "crates/rustarrr-app/src/config.rs"), "utf8"),
  ]);
  const configSchema = JSON.parse(configSchemaRaw) as {
    properties: Record<string, { $ref?: string }>;
    definitions: Record<string, { properties?: Record<string, { $ref?: string }> }>;
  };
  const envMap = new Map<string, string>();
  for (const structMatch of configRs.matchAll(/pub struct (\w+)\s*\{([\s\S]*?)\n\}/g)) {
    const structName = structMatch[1];
    const body = structMatch[2] ?? "";
    if (structName === undefined) continue;
    for (const fieldMatch of body.matchAll(/#\[setting\(([\s\S]*?)\)\]\s*pub\s+(\w+)\s*:/g)) {
      const envMatch = /env\s*=\s*"([^"]+)"/.exec(fieldMatch[1] ?? "");
      if (fieldMatch[2] !== undefined && envMatch?.[1] !== undefined) {
        envMap.set(`${structName}.${fieldMatch[2]}`, envMatch[1]);
      }
    }
  }

  const configMd = await readFile(join(dist, "reference/configuration/index.md"), "utf8");
  const sectionsByHeading = new Map<string, string>();
  const sectionParts = configMd.split(/^### /m);
  for (const part of sectionParts.slice(1)) {
    const newline = part.indexOf("\n");
    const heading = (newline === -1 ? part : part.slice(0, newline)).trim();
    const body = newline === -1 ? "" : part.slice(newline + 1);
    sectionsByHeading.set(heading, body);
  }

  const topLevelBody = sectionsByHeading.get("Top-level keys") ?? "";
  for (const [section, node] of Object.entries(configSchema.properties)) {
    const defName = node.$ref?.split("/").pop();
    if (defName === undefined) {
      const env = envMap.get(`RustarrrConfig.${section}`) ?? "";
      assert.match(
        topLevelBody,
        new RegExp(`^\\|\\s*\`${escapeRe(section)}\`\\s*\\|\\s*\`${escapeRe(env)}\`\\s*\\|`, "m"),
        `Top-level keys maps ${section} -> ${env}`,
      );
      continue;
    }
    const sectionBody = sectionsByHeading.get(`\`[${section}]\``) ?? "";
    assert.ok(sectionBody.length > 0, `configuration page has section [${section}]`);
    const defProps = configSchema.definitions[defName]?.properties ?? {};
    if (section === "legacy") {
      for (const [nestedKey, nestedNode] of Object.entries(defProps)) {
        const nestedDef = nestedNode.$ref?.split("/").pop() ?? "";
        const urlEnv = envMap.get(`${nestedDef}.url`) ?? "";
        const keyEnv = envMap.get(`${nestedDef}.api_key`) ?? "";
        assert.match(
          sectionBody,
          new RegExp(
            `^\\|\\s*\`\\[legacy\\.${escapeRe(nestedKey)}\\]\`\\s*\\|[^\\n]*\`${escapeRe(urlEnv)}\`[^\\n]*\`${escapeRe(keyEnv)}\``,
            "m",
          ),
          `[legacy] maps [legacy.${nestedKey}] -> ${urlEnv}, ${keyEnv}`,
        );
      }
      continue;
    }
    for (const field of Object.keys(defProps)) {
      const env = envMap.get(`${defName}.${field}`) ?? "";
      assert.match(
        sectionBody,
        new RegExp(`^\\|\\s*\`${escapeRe(field)}\`\\s*\\|\\s*\`${escapeRe(env)}\`\\s*\\|`, "m"),
        `[${section}] maps ${field} -> ${env}`,
      );
    }
  }

  const parityMatrix = JSON.parse(await readFile(join(repositoryRoot, "catalog/feature-parity.json"), "utf8")) as {
    apps: Array<{ name: string; items: Array<{ feature: string }> }>;
  };
  const parityMd = (await readFile(join(dist, "docs/feature-parity/index.md"), "utf8")).replaceAll("\\*", "*");
  for (const app of parityMatrix.apps) {
    assert.ok(parityMd.includes(app.name), `feature parity includes ${app.name}`);
    for (const item of app.items) {
      assert.ok(parityMd.includes(item.feature), `feature parity includes ${item.feature}`);
    }
  }

  const scoringHtml = await readFile(join(dist, "docs/parsing-and-scoring/index.html"), "utf8");
  const regoMatch = /data-language="rego"[\s\S]*?<pre[^>]*><code>([\s\S]*?)<\/code><\/pre>/.exec(scoringHtml);
  assert.ok(regoMatch?.[1], "parsing-and-scoring renders a rego code block");
  const keywordColor = /<span style="color:(#[0-9A-Fa-f]{6});?">package<\/span>/.exec(regoMatch[1])?.[1];
  const identColor = /<span style="color:(#[0-9A-Fa-f]{6});?">\s*rustarrr\.rules<\/span>/.exec(regoMatch[1])?.[1];
  assert.ok(keywordColor && identColor, "rego block styles both keywords and identifiers");
  assert.notEqual(keywordColor, identColor, "rego keyword color differs from ordinary identifier text");

  const redirects = await readFile(join(dist, "_redirects"), "utf8");
  for (const [from, to] of [
    ["/docs/quick-start/", "/guides/"],
    ["/docs/capabilities/", "/reference/"],
    ["/docs/configuration/", "/reference/configuration/"],
    ["/docs/policies/", "/docs/parsing-and-scoring/"],
    ["/docs/migration/", "/guides/migrate-from-arr/"],
    ["/reference/scoring/", "/docs/parsing-and-scoring/"],
    ["/guides/downloading/", "/guides/follow-weekly-anime/"],
    ["/guides/indexers/", "/docs/indexers/"],
    ["/guides/subtitles/", "/docs/subtitles/"],
    ["/guides/agents/", "/guides/use-with-ai-agents/"],
    ["/guides/migrate/", "/guides/migrate-from-arr/"],
  ]) {
    assert.match(redirects, new RegExp(`^${from}\\s+${to}\\s+301$`, "m"));
  }

  const migrateMd = await readFile(join(dist, "guides/migrate-from-arr/index.md"), "utf8");
  assert.match(migrateMd, /Migration prompt[\s\S]*migrate import --dryRun=false/);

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

  const mdRes = await fetch(`${workerOrigin}/guides/`, {
    headers: { Accept: "text/markdown" },
  });
  assert.equal(mdRes.status, 200);
  assert.match(mdRes.headers.get("content-type") ?? "", /text\/markdown/);
  const expectedGuideMd = await readFile(join(dist, "guides/index.md"), "utf8");
  assert.equal(await mdRes.text(), expectedGuideMd);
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
    await context.addInitScript(() => {
      let maxSession = 0;
      let sessionValue = 0;
      let sessionStart = 0;
      let prevTime = 0;
      const win = window as unknown as { __rustarrrCls?: () => number; __rustarrrClsReady?: boolean };
      win.__rustarrrClsReady = false;
      const observer = new PerformanceObserver((list) => {
        for (const raw of list.getEntries()) {
          const entry = raw as PerformanceEntry & { value?: number; hadRecentInput?: boolean };
          if (entry.hadRecentInput) continue;
          const val = entry.value ?? 0;
          if (sessionValue > 0 && entry.startTime - prevTime < 1000 && entry.startTime - sessionStart < 5000) {
            sessionValue += val;
          } else {
            sessionValue = val;
            sessionStart = entry.startTime;
          }
          prevTime = entry.startTime;
          if (sessionValue > maxSession) maxSession = sessionValue;
        }
      });
      if (Array.isArray(PerformanceObserver.supportedEntryTypes) && PerformanceObserver.supportedEntryTypes.includes("layout-shift")) {
        observer.observe({ type: "layout-shift", buffered: true });
        win.__rustarrrClsReady = true;
      }
      win.__rustarrrCls = () => maxSession;
    });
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
      const response = await page.goto(`${workerOrigin}${route}`);
      assert.equal(response?.status(), 200, `${route} at ${viewport.width}px returns 200`);
      await page.locator("[data-v-app]").waitFor({ state: "attached" });
      await page.evaluate(async () => {
        await document.fonts.ready;
        await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      });
      const { overflow, cls, clsReady } = await page.evaluate(() => {
        const win = window as unknown as { __rustarrrCls?: () => number; __rustarrrClsReady?: boolean };
        return {
          overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
          cls: win.__rustarrrCls?.() ?? -1,
          clsReady: win.__rustarrrClsReady === true,
        };
      });
      assert.equal(clsReady, true, `CLS observer active on ${route}`);
      assert.ok(overflow === 0, `${route} at ${viewport.width}px has horizontal overflow ${overflow}px`);
      assert.ok(cls >= 0 && cls < 0.05, `${route} at ${viewport.width}px has CLS ${cls.toFixed(4)} >= 0.05`);
    }

    assert.deepEqual(errors, [], `zero console/hydration errors at ${viewport.width}px`);
    await context.close();
  }
});

test("the live lens can be paused and yields to a static frame when motion is reduced", async () => {
  const page = await browser!.newPage({ reducedMotion: "no-preference" });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  await page.goto(workerOrigin);
  const pause = page.getByRole("button", { name: "Pause animation" });
  await pause.click();
  await page.getByRole("button", { name: "Play animation" }).click();
  await pause.waitFor();
  await page.emulateMedia({ reducedMotion: "reduce" });
  const still = page.locator("figure img").first();
  await still.waitFor();
  await still.evaluate((image: HTMLImageElement) => image.decode());
  assert.equal(await page.locator("canvas").isVisible(), false);
  assert.deepEqual(errors, []);
  await page.close();
});

test("visitors can explore a download, ask an agent, find a stream and search the guides", async () => {
  const context = await browser!.newContext({ permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  await page.goto(workerOrigin);
  await page.locator("[data-v-app]").waitFor({ state: "attached" });
  const topNavHrefs = await page.locator("#primary a").evaluateAll((els) =>
    els.map((el) => el.getAttribute("href") ?? ""),
  );
  const internalNav = new Set(topNavHrefs.filter((href) => href.startsWith("/")));
  const externalNav = topNavHrefs.filter((href) => !href.startsWith("/"));
  assert.deepEqual(internalNav, new Set(["/docs/", "/guides/", "/reference/"]));
  assert.equal(externalNav.length, 1);
  assert.match(externalNav[0] ?? "", /^https:\/\/github\.com\//);

  await page.waitForFunction(() => {
    const imgs = Array.from(document.querySelectorAll<HTMLImageElement>(".still-art"));
    return imgs.length === 4 && imgs.every((img) => img.complete && img.naturalWidth > 0);
  });
  const imageRequestsOnSwitch: string[] = [];
  page.on("request", (req) => {
    if (req.url().endsWith(".webp")) imageRequestsOnSwitch.push(req.url());
  });

  await page.getByRole("button", { name: "Copy Docker command" }).click();
  await page.getByRole("button", { name: "Copied" }).waitFor();
  assert.match(await page.evaluate(() => navigator.clipboard.readText()), /docker run .*ghcr.io\/hebilicious\/rustarrr/s);
  const example = page.getByRole("region", { name: "Example" });
  for (const [name, output, art] of [
    [/weekly anime/i, /--kind anime/, "/sunset.webp"],
    [/Claude or Codex/, /title\.find/, "/orbit.webp"],
    [/debrid stream/i, /stream find --titleId/, "/sea.webp"],
    [/grab a movie/i, /download grab/, "/dunes.webp"],
  ] as const) {
    await page.getByRole("button", { name }).click();
    assert.match(await example.innerText(), output);
    const activeSrc = await page.locator(".still-art.active").getAttribute("src");
    assert.equal(activeSrc, art);
  }
  assert.deepEqual(imageRequestsOnSwitch, [], "switching How It Works tabs triggers zero image fetches");

  for (const [path, heading, expectedPrefix] of [
    ["/docs/", "Docs", "/docs/"],
    ["/guides/", "Guides", "/guides/"],
    ["/reference/", "Reference", "/reference/"],
  ] as const) {
    await page.goto(workerOrigin + path);
    await page.locator("[data-v-app]").waitFor({ state: "attached" });
    assert.equal(await page.locator(".sidebar-heading").innerText(), heading.toUpperCase());
    const sidebarHrefs = await page.locator(".sidebar-list a").evaluateAll((els) =>
      els.map((el) => el.getAttribute("href") ?? ""),
    );
    assert.ok(sidebarHrefs.length >= 2);
    for (const href of sidebarHrefs) {
      assert.ok(href.startsWith(expectedPrefix), `${path} sidebar link ${href} stays inside ${expectedPrefix}`);
    }
  }

  await page.goto(workerOrigin);
  await page.locator("[data-v-app]").waitFor({ state: "attached" });
  await page.keyboard.press("/");
  const search = page.getByRole("combobox", { name: "Search docs" });
  await search.fill("subtitles");
  await page.locator(".search-results .result").first().waitFor();
  assert.match(await page.locator(".search-results").innerText(), /subtitles/i);
  await context.close();
});

test("feature parity matrix orders statuses and keeps ratios and jump targets valid when filtered", async () => {
  const page = await browser!.newPage({ viewport: { width: 1440, height: 900 } });
  await page.goto(`${workerOrigin}/docs/feature-parity/`);
  await page.locator("[data-v-app]").waitFor({ state: "attached" });

  const statusRank: Record<string, number> = {
    "Improved by design": 0,
    Supported: 1,
    "Partial / not yet": 2,
    "Out of scope": 3,
  };
  const cardBadgeLists = await page.locator(".parity-card").evaluateAll((cards) =>
    cards.map((card) =>
      Array.from(card.querySelectorAll(".parity-badge")).map((el) =>
        (el.textContent ?? "").replace(/^[✦✓◐—]\s*/, "").trim(),
      ),
    ),
  );
  assert.ok(cardBadgeLists.length >= 5);
  for (const badges of cardBadgeLists) {
    assert.ok(badges.length > 0, "every parity card renders at least one badge");
    const ranks = badges.map((label) => {
      const rank = statusRank[label];
      assert.notEqual(rank, undefined, `unexpected parity status label: ${label}`);
      return rank;
    });
    for (let i = 1; i < ranks.length; i += 1) {
      assert.ok(ranks[i]! >= ranks[i - 1]!, `parity badges sorted by priority: ${badges.join(", ")}`);
    }
  }

  await page.locator(".parity-filter.partial").click();
  const filteredBadges = await page.locator(".parity-badge").evaluateAll((els) =>
    els.map((el) => (el.textContent ?? "").replace(/^[✦✓◐—]\s*/, "").trim()),
  );
  assert.ok(filteredBadges.length > 0 && filteredBadges.every((label) => label === "Partial / not yet"));

  const ratios = await page.locator(".parity-ratio").evaluateAll((els) => els.map((el) => el.textContent?.trim() ?? ""));
  for (const ratio of ratios) {
    const match = /^(\d+)\s*\/\s*(\d+)\s*ready$/.exec(ratio);
    assert.ok(match, `valid ratio text: ${ratio}`);
    assert.ok(Number(match[1]) <= Number(match[2]), `ready count never exceeds total in ${ratio}`);
  }

  const jumpHrefs = await page.locator(".parity-jumps a").evaluateAll((els) =>
    els.map((el) => el.getAttribute("href") ?? ""),
  );
  const cardIds = new Set(
    await page.locator(".parity-card").evaluateAll((els) => els.map((el) => `#${el.id}`)),
  );
  assert.equal(jumpHrefs.length, cardIds.size, "jump links match visible parity cards");
  for (const href of jumpHrefs) {
    assert.ok(cardIds.has(href), `jump link ${href} targets a visible card`);
  }

  await page.close();
});

test("both migration buttons copy the displayed plan, with a count check before import", async () => {
  const context = await browser!.newContext({ permissions: ["clipboard-read", "clipboard-write"], reducedMotion: "reduce" });
  const page = await context.newPage();
  for (const path of ["/", "/guides/migrate-from-arr/"]) {
    await page.goto(workerOrigin + path);
    await page.locator("[data-v-app]").waitFor({ state: "attached" });
    const prompt = await page.getByRole("region", { name: "Migration prompt" }).innerText();
    assert.match(
      prompt,
      /RUSTARRR_CONFIG.*migrate import --dryRun\b.*zeroLoss.*Pause automatic grabs.*migrate import --dryRun=false.*rustarrr serve.*rustarrr health/s,
    );
    await page.getByRole("button", { name: "Copy migration prompt" }).click();
    await page.getByRole("button", { name: "Copied" }).waitFor();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), prompt);
  }
  await context.close();
});

test("axe-core reports zero critical or serious accessibility violations on homepage and docs pages", async () => {
  const axeSource = await readFile(axeScriptPath, "utf8");
  const context = await browser!.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();

  for (const route of routes) {
    await page.goto(`${workerOrigin}${route}`);
    await page.locator("[data-v-app]").waitFor({ state: "attached" });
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
