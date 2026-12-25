export interface DocNavItem {
  readonly label: string;
  readonly href: string;
  readonly summary: string;
}

export const docsNav: readonly DocNavItem[] = [
  { label: "Overview", href: "/docs/", summary: "Single-process stack and architecture" },
  { label: "Quick start", href: "/docs/quick-start/", summary: "Container, source build, and shadow mode" },
  { label: "Capabilities & events", href: "/docs/capabilities/", summary: "All 29 capabilities and 8 live events" },
  { label: "Configuration", href: "/docs/configuration/", summary: "Layered TOML, YAML, JSON, and env keys" },
  { label: "Rego policies", href: "/docs/policies/", summary: "Scoring packs, overrides, and rejections" },
  { label: "Migrating from *arr", href: "/docs/migration/", summary: "Dry run, import, shadow mode, cutover" },
];
