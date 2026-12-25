import { mkdir, readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import sharp from "sharp";
import { ogCardPath } from "./social.ts";

export interface OgPageMeta {
  readonly path: string;
  readonly title: string;
  readonly description: string;
}

const escapeXml = (text: string): string =>
  text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");

const wrapLines = (text: string, maxChars: number, maxLines: number): string[] => {
  const words = text.trim().split(/\s+/).filter(Boolean);
  const lines: string[] = [];
  let current = "";
  for (let i = 0; i < words.length; i++) {
    const word = words[i] ?? "";
    const next = current === "" ? word : `${current} ${word}`;
    if (next.length <= maxChars) {
      current = next;
      continue;
    }
    if (lines.length === maxLines - 1) {
      lines.push(current === "" ? `${word.slice(0, maxChars - 1)}…` : `${current}…`);
      return lines;
    }
    if (current !== "") lines.push(current);
    current = word;
  }
  if (current !== "" && lines.length < maxLines) lines.push(current);
  return lines;
};

const cardOverlaySvg = (page: OgPageMeta): Buffer => {
  const isHome = page.path === "/";
  const headline = isHome ? "One binary for your media stack." : page.title;
  const description = isHome
    ? "Replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr. Embedded SurrealKV, Rego scoring, and one AcidCat catalog."
    : page.description;
  const titleLines = wrapLines(headline, isHome ? 18 : 22, 3);
  const descLines = wrapLines(description, 44, 3);
  const titleTop = isHome ? 238 : 246;
  const titleStep = 64;
  const descTop = titleTop + titleLines.length * titleStep + 26;

  const titleMarkup = titleLines
    .map(
      (line, index) =>
        `<text x="72" y="${titleTop + index * titleStep}" fill="#eef3f8" font-family="sans-serif" font-size="54" font-weight="700" letter-spacing="-1">${escapeXml(line)}</text>`,
    )
    .join("");

  const descMarkup = descLines
    .map(
      (line, index) =>
        `<text x="72" y="${descTop + index * 34}" fill="#9fb0c4" font-family="sans-serif" font-size="24" font-weight="400">${escapeXml(line)}</text>`,
    )
    .join("");

  const sectionLabel = isHome ? "HEADLESS RUST DAEMON · SURREALDB 4.1 · ACIDCAT 0.35" : `DOCUMENTATION · ${page.path.toUpperCase()}`;

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
    <defs>
      <linearGradient id="scrim" x1="0" y1="0" x2="1" y2="0">
        <stop offset="0%" stop-color="#090d14" stop-opacity="0.97" />
        <stop offset="56%" stop-color="#090d14" stop-opacity="0.90" />
        <stop offset="100%" stop-color="#090d14" stop-opacity="0.18" />
      </linearGradient>
    </defs>
    <rect width="1200" height="630" fill="url(#scrim)" />
    <rect x="28" y="28" width="1144" height="574" rx="14" fill="none" stroke="#d4a64a" stroke-opacity="0.32" stroke-width="1.5" />
    <line x1="72" y1="538" x2="660" y2="538" stroke="#ef6937" stroke-opacity="0.55" stroke-width="2" />
    <text x="148" y="102" fill="#eef3f8" font-family="sans-serif" font-size="34" font-weight="700">rustarrr</text>
    <text x="72" y="172" fill="#2ef2a2" font-family="monospace" font-size="16" font-weight="600" letter-spacing="2.2">${escapeXml(sectionLabel)}</text>
    ${titleMarkup}
    ${descMarkup}
    <text x="72" y="572" fill="#d4a64a" font-family="monospace" font-size="18" font-weight="600">64.3 MiB RSS  ·  0.60 MB/day  ·  CLI / MCP / HTTP / Cap'n Proto</text>
  </svg>`;

  return Buffer.from(svg);
};

export const writeOgCards = async (outDir: string, repositoryRoot: string, pages: readonly OgPageMeta[]): Promise<void> => {
  const keyArt = await sharp(join(repositoryRoot, "assets/key-art.png"))
    .resize(1200, 630, { fit: "cover", position: "right" })
    .toBuffer();

  const markSvg = await readFile(join(repositoryRoot, "assets/mark.svg"));
  const markPng = await sharp(markSvg).resize(56, 56).png().toBuffer();

  await Promise.all(
    pages
      .filter((page) => page.path !== "/404")
      .map(async (page) => {
        const target = join(outDir, ogCardPath(page.path).slice(1));
        await mkdir(dirname(target), { recursive: true });
        await sharp(keyArt)
          .composite([
            { input: cardOverlaySvg(page), top: 0, left: 0 },
            { input: markPng, top: 62, left: 72 },
          ])
          .png({ compressionLevel: 9 })
          .toFile(target);
      }),
  );
};
