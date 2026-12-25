import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import subsetFont from "subset-font";

type CodeRange = readonly [number, number];

export const coreRanges: readonly CodeRange[] = [
  [0x0000, 0x007f],
  [0x00a0, 0x00a0],
  [0x00b7, 0x00b7],
  [0x00d7, 0x00d7],
  [0x2013, 0x2014],
  [0x2018, 0x2019],
  [0x201c, 0x201d],
  [0x2022, 0x2022],
  [0x2026, 0x2026],
  [0x2190, 0x2199],
  [0x2264, 0x2265],
];

const lastCodePoint = 0x10ffff;

const complement = (ranges: readonly CodeRange[]): CodeRange[] => {
  const gaps: CodeRange[] = [];
  let next = 0;
  for (const [first, last] of ranges) {
    if (first > next) gaps.push([next, first - 1]);
    next = last + 1;
  }
  if (next <= lastCodePoint) gaps.push([next, lastCodePoint]);
  return gaps;
};

const hex = (codePoint: number): string => codePoint.toString(16).toUpperCase().padStart(4, "0");

const unicodeRange = (ranges: readonly CodeRange[]): string =>
  ranges.map(([first, last]) => (first === last ? `U+${hex(first)}` : `U+${hex(first)}-${hex(last)}`)).join(", ");

const coreText = (): string =>
  coreRanges
    .flatMap(([first, last]) => Array.from({ length: last - first + 1 }, (_, index) => first + index))
    .filter((codePoint) => codePoint >= 0x20 && codePoint !== 0x7f)
    .map((codePoint) => String.fromCodePoint(codePoint))
    .join("");

const mono = "monaspace-neon-400";

const fontFace = (part: "core" | "rest", ranges: readonly CodeRange[]): string => `@font-face {
  font-family: "Monaspace Neon";
  font-style: normal;
  font-display: swap;
  font-weight: 400;
  src: url("./${mono}-${part}.woff2") format("woff2");
  unicode-range: ${unicodeRange(ranges)};
}
`;

export const writeFonts = async (directory: string): Promise<void> => {
  await mkdir(directory, { recursive: true });
  const source = fileURLToPath(import.meta.resolve("@fontsource/monaspace-neon/files/monaspace-neon-latin-400-normal.woff2"));
  const options = {
    targetFormat: "woff2" as const,
    keepFeatures: ["calt", "liga", "clig", "kern", "ccmp", "locl", "mark", "mkmk", "rlig"],
  };
  const core = await subsetFont(await readFile(source), coreText(), options);
  await writeFile(join(directory, `${mono}-core.woff2`), core);
  await copyFile(source, join(directory, `${mono}-rest.woff2`));
  await writeFile(join(directory, "fonts.css"), fontFace("core", coreRanges) + fontFace("rest", complement(coreRanges)));
};

export const fontPreloadHtml = (page: "home" | "docs", assets: readonly string[]): string =>
  ["dm-sans-latin-wght-normal", ...(page === "home" ? ["newsreader-latin-wght-italic"] : []), `${mono}-core`]
    .map((stem) => {
      const href = assets.find((asset) => {
        const name = asset.split("/").pop() ?? "";
        return asset.endsWith(".woff2") && (name.startsWith(`${stem}-`) || name.startsWith(`${stem}.`));
      });
      if (href === undefined) throw new Error(`Missing built font asset for ${stem}.woff2.`);
      return `<link rel="preload" as="font" type="font/woff2" href="${href}" crossorigin>`;
    })
    .join("");
