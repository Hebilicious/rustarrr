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

function lines(text: string, width: number) {
  const rows = [""];
  for (const word of text.split(" ")) {
    const last = rows.length - 1;
    const next = (rows[last] + " " + word).trim();
    if (next.length > width) rows.push(word);
    else rows[last] = next;
  }
  return rows;
}

function caption(page: OgPageMeta) {
  const home = page.path === "/";
  const title = home ? ["Pick a title.", "Press play."] : lines(page.title, 16);
  const section = home ? "Self-hosted media automation" : page.path.startsWith("/guides/") ? "Guides" : "Reference";
  return Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" font-family="sans-serif">
    <text x="128" y="100" fill="#f7f3e9" font-size="40" font-weight="bold" letter-spacing="-2">rustarrr</text>
    <text x="62" y="203" fill="#ff8b5c" font-size="17" font-weight="bold" letter-spacing="2">${section.toUpperCase()}</text>
    ${title.map((row, i) => `<text x="60" y="${286+i*74}" fill="${home && i ? "#ef6937" : "#f7f3e9"}" font-size="64" font-weight="bold" letter-spacing="-3">${escapeXml(row)}</text>`).join("")}
    ${lines(page.description, 41).map((row, i) => `<text x="62" y="${288+title.length*74+i*34}" fill="#c8c5bb" font-size="24">${escapeXml(row)}</text>`).join("")}
  </svg>`);
}

export async function writeOgCards(outDir: string, repositoryRoot: string, pages: readonly OgPageMeta[]) {
  const lens = await sharp(join(repositoryRoot, "site/public/lens.webp")).resize(625).png().toBuffer();
  const mark = await sharp(await readFile(join(repositoryRoot, "assets/mark.svg"))).resize(52).png().toBuffer();
  await Promise.all(pages.filter((page) => page.path !== "/404").map(async (page) => {
    const target = join(outDir, ogCardPath(page.path).slice(1));
    await mkdir(dirname(target), { recursive: true });
    await sharp({ create: { width: 1200, height: 630, channels: 3, background: "#101010" } })
      .composite([
        { input: lens, top: 86, left: 575 },
        { input: caption(page) },
        { input: mark, top: 59, left: 60 },
      ])
      .png().toFile(target);
  }));
}
