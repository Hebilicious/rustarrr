import { copyFile, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import cssforge from "@hebilicious/cssforge-unplugin/vite";
import { cloudflare } from "@vaporpress/cloudflare";
import { defineConfig } from "vite";
import { acidcat, inlineScript, readSkills, siteFiles, vaporpress } from "vaporpress/vite";
import { externalLinks, focusableTables, headingAnchors, headingSlug, highlightBlock } from "./src/app/markdown.ts";
import { renderCapabilitiesMarkdown } from "./src/lib/catalog-data.ts";
import { renderConfigurationMarkdown } from "./src/lib/config-schema-data.ts";
import { fontPreloadHtml } from "./src/lib/fonts.ts";
import { writeOgCards } from "./src/lib/og-cards.ts";
import type { OgPageMeta } from "./src/lib/og-cards.ts";
import { renderParityMarkdown } from "./src/lib/parity-data.ts";
import { siteUrl } from "./src/lib/social.ts";

const root = fileURLToPath(new URL(".", import.meta.url));
const repositoryRoot = fileURLToPath(new URL("..", import.meta.url));
const outDir = fileURLToPath(new URL("dist", import.meta.url));
const capabilitiesFile = fileURLToPath(new URL("content/reference/index.md", import.meta.url));
const configurationFile = fileURLToPath(new URL("content/reference/configuration.md", import.meta.url));
const parityFile = fileURLToPath(new URL("content/docs/feature-parity.md", import.meta.url));

const [capabilitiesBody, configurationBody, parityBody, skills, searchInputScript] = await Promise.all([
  renderCapabilitiesMarkdown(repositoryRoot),
  renderConfigurationMarkdown(repositoryRoot),
  renderParityMarkdown(repositoryRoot),
  readSkills(new URL("../skills/", import.meta.url)),
  inlineScript(fileURLToPath(new URL("src/app/page-input.ts", import.meta.url))),
]);

const builtPages = new Map<string, OgPageMeta>();

export default defineConfig({
  build: {
    outDir,
    cssCodeSplit: false,
  },
  server: {
    fs: { allow: [repositoryRoot] },
  },
  plugins: [
    cssforge({ config: fileURLToPath(new URL("cssforge.config.ts", import.meta.url)) }),
    vaporpress({
      root,
      app: "src/app/app.ts",
      pages: "content",
      pageMarkdownFiles: { "/": "src/lib/home.md" },
      site: siteUrl,
      search: true,
      scripts: "after-paint",
      headHtml: [
        '<meta name="theme-color" content="#101010">',
        '<link rel="icon" type="image/svg+xml" href="/favicon.svg">',
        searchInputScript,
      ].join(""),
      preload: (page) => (page.frontmatter["layout"] === "home" ? [] : ["src/app/DocsLayout.vue"]),
      markdown: {
        transformSource: (source, file) => {
          if (file === capabilitiesFile) {
            return source.replace("<!-- GENERATED:CAPABILITIES -->", capabilitiesBody);
          }
          if (file === configurationFile) {
            return source.replace("<!-- GENERATED:CONFIGURATION -->", configurationBody);
          }
          if (file === parityFile) {
            return source.replace("<!-- GENERATED:PARITY -->", parityBody);
          }
          return source;
        },
        slugify: headingSlug,
        highlight: highlightBlock,
        hastPlugins: [headingAnchors, externalLinks, focusableTables],
      },
      transformHtml: (html, page, { files }) => {
        builtPages.set(page.path, {
          path: page.path,
          title: page.title,
          description: page.description ?? "",
        });
        const preloadFonts = fontPreloadHtml(page.path === "/" ? "home" : "docs", files);
        return html.replace("</head>", `${preloadFonts}</head>`);
      },
      afterBuild: async (dir) => {
        await mkdir(dir, { recursive: true });
        await copyFile(join(repositoryRoot, "assets/favicon.svg"), join(dir, "favicon.svg"));
        await writeOgCards(dir, repositoryRoot, Array.from(builtPages.values()));
      },
      plugins: [
        siteFiles({
          strict: true,
          image: "src/lib/social-image.ts",
          cards: false,
          llmsSections: { "/docs/": "Docs", "/guides/": "Guides", "/reference/": "Reference" },
        }),
        acidcat({
          name: "rustarrr-docs",
          version: "0.1.0",
          skills,
          serviceDocs: {
            site: "/docs/",
            http: "/reference/",
            mcp: "/reference/",
          },
          aiCatalog: {
            host: "rustarrr",
            server: {
              displayName: "rustarrr docs",
              description: "Download movies, follow shows and find subtitles with rustarrr.",
              representativeQueries: [
                "How do I migrate from Radarr and Sonarr into rustarrr?",
                "How do I point rustarrr at my media folder?",
                "How do I follow a weekly anime series?",
              ],
            },
            skills: {
              rustarrr: {
                displayName: "rustarrr",
                representativeQueries: [
                  "Search for a movie and inspect release scores",
                  "Remove a title across the database, disk, Jellyfin, and active downloads",
                ],
              },
            },
          },
        }),
        cloudflare({
          worker: {
            name: "rustarrr",
            compatibilityDate: "2026-11-01",
            workersDev: true,
          },
        }),
      ],
    }),
  ],
});
