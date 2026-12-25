export interface DocNavItem {
  readonly label: string;
  readonly href: string;
  readonly icon: string;
}

export interface DocSection {
  readonly id: "docs" | "guides" | "reference";
  readonly title: string;
  readonly prefix: string;
  readonly pages: readonly DocNavItem[];
}

export const sections: readonly DocSection[] = [
  {
    id: "docs",
    title: "Docs",
    prefix: "/docs/",
    pages: [
      { label: "How rustarrr works", href: "/docs/", icon: "M4 5a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Zm4 3h8M8 12h8M8 16h5" },
      { label: "Parsing & Rego scoring", href: "/docs/parsing-and-scoring/", icon: "M3 18h5m-5-6h11M3 6h17m-7 12 2 2 6-7" },
      { label: "Downloads & imports", href: "/docs/downloads-and-imports/", icon: "M12 3v12m0 0-4-4m4 4 4-4M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2" },
      { label: "Subtitles & guard", href: "/docs/subtitles/", icon: "M12 3 4 7v5c0 5 3.5 8.5 8 9 4.5-.5 8-4 8-9V7l-8-4Zm-2.5 9.5 2 2 3.5-4" },
      { label: "Feature parity with *arr", href: "/docs/feature-parity/", icon: "M4 6h16M4 12h16M4 18h10m4-1 2 2 3-4" },
    ],
  },
  {
    id: "guides",
    title: "Guides",
    prefix: "/guides/",
    pages: [
      { label: "Getting started", href: "/guides/", icon: "M4 5a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v16H6a2 2 0 0 1-2-2zm0 14a2 2 0 0 1 2-2h14M9 8h6M9 12h4" },
      { label: "Movies, shows & anime", href: "/guides/downloading/", icon: "M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1ZM7 4v16M17 4v16M3 9h4m10 0h4M3 15h4m10 0h4" },
      { label: "Indexers", href: "/guides/indexers/", icon: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0zm-2 5 6 6" },
      { label: "Subtitles", href: "/guides/subtitles/", icon: "M5 5h14a3 3 0 0 1 3 3v8a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3V8a3 3 0 0 1 3-3ZM6 12h3m3 0h6M6 15h8m3 0h1" },
      { label: "AI agents (MCP)", href: "/guides/agents/", icon: "M12 2c0 6-3 10-9 10 6 0 9 4 9 10 0-6 3-10 9-10-6 0-9-4-9-10ZM19 2v5m-2.5-2.5h5" },
      { label: "Migrate from *arr", href: "/guides/migrate/", icon: "M4 7h16l-4-4m4 14H4l4 4" },
    ],
  },
  {
    id: "reference",
    title: "Reference",
    prefix: "/reference/",
    pages: [
      { label: "Commands & API", href: "/reference/", icon: "M4 6l6 6-6 6m9 0h7" },
      { label: "Configuration", href: "/reference/configuration/", icon: "M3 6h5m4 0h9M3 18h9m4 0h5M12 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0zm4 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z" },
    ],
  },
];

export const sectionForPath = (path: string): DocSection =>
  sections.find((section) => path.startsWith(section.prefix)) ?? sections[0]!;
