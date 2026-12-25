import type { PageData } from "vaporpress/client";

export interface TocEntry {
  readonly slug: string;
  readonly title: string;
  readonly children: readonly TocEntry[];
}

export const tocTree = (headings: PageData["headings"]): TocEntry[] => {
  const roots: { slug: string; title: string; children: TocEntry[] }[] = [];
  for (const heading of headings) {
    if (heading.level === 2) {
      roots.push({ slug: heading.slug, title: heading.title, children: [] });
    } else if (heading.level === 3 && roots.length > 0) {
      roots[roots.length - 1]?.children.push({ slug: heading.slug, title: heading.title, children: [] });
    }
  }
  return roots;
};
