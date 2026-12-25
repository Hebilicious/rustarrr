export interface DocNavItem {
  readonly label: string;
  readonly href: string;
}

export const sections = [
  { title: "Guides", pages: [
    { label: "Getting started", href: "/guides/", icon: "M4 5a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v16H6a2 2 0 0 1-2-2zm0 14a2 2 0 0 1 2-2h14M9 8h6M9 12h4" },
    { label: "Movies, shows & anime", href: "/guides/downloading/", icon: "M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1ZM7 4v16M17 4v16M3 9h4m10 0h4M3 15h4m10 0h4" },
    { label: "Indexers", href: "/guides/indexers/", icon: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0zm-2 5 6 6" },
    { label: "Subtitles", href: "/guides/subtitles/", icon: "M5 5h14a3 3 0 0 1 3 3v8a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3V8a3 3 0 0 1 3-3ZM6 12h3m3 0h6M6 15h8m3 0h1" },
    { label: "AI agents (MCP)", href: "/guides/agents/", icon: "M12 2c0 6-3 10-9 10 6 0 9 4 9 10 0-6 3-10 9-10-6 0-9-4-9-10ZM19 2v5m-2.5-2.5h5" },
    { label: "Migrate from *arr", href: "/guides/migrate/", icon: "M4 7h16l-4-4m4 14H4l4 4" },
  ] },
  { title: "Reference", pages: [
    { label: "Commands & API", href: "/reference/", icon: "M4 6l6 6-6 6m9 0h7" },
    { label: "Configuration", href: "/reference/configuration/", icon: "M3 6h5m4 0h9M3 18h9m4 0h5M12 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0zm4 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z" },
    { label: "Quality & scoring rules", href: "/reference/scoring/", icon: "M3 18h5m-5-6h11M3 6h17m-7 12 2 2 6-7" },
  ] },
];

export const docsNav = sections.flatMap((section) => section.pages);
