import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { highlightCode } from "./highlight.ts";

interface JsonSchemaProperty {
  readonly type?: string;
  readonly $ref?: string;
  readonly items?: JsonSchemaProperty;
  readonly enum?: readonly string[];
  readonly minimum?: number;
  readonly maximum?: number;
  readonly description?: string;
}

interface JsonSchemaObject {
  readonly properties?: Readonly<Record<string, JsonSchemaProperty>>;
  readonly required?: readonly string[];
  readonly $ref?: string;
}

interface RawCapability {
  readonly description: string;
  readonly audience: readonly string[];
  readonly access: string;
  readonly input?: JsonSchemaObject | null;
  readonly output?: JsonSchemaObject | null;
  readonly failures?: Readonly<Record<string, unknown>>;
  readonly readOnly?: boolean;
  readonly destructive?: boolean;
  readonly idempotent?: boolean;
}

interface RawEvent {
  readonly description: string;
  readonly audience: readonly string[];
  readonly access: string;
  readonly input?: JsonSchemaObject | null;
  readonly payload?: JsonSchemaObject | null;
}

interface RawCliAlias {
  readonly capability: string;
  readonly arguments?: readonly string[];
}

interface RawTarget {
  readonly description: string;
  readonly surfaces: readonly string[];
  readonly options?: {
    readonly cli?: {
      readonly aliases?: Readonly<Record<string, RawCliAlias>>;
    };
  };
}

interface RawCatalog {
  readonly acidcat: string;
  readonly title: string;
  readonly description: string;
  readonly scopes: readonly string[];
  readonly targets: Readonly<Record<string, RawTarget>>;
  readonly capabilities: Readonly<Record<string, RawCapability>>;
  readonly events: Readonly<Record<string, RawEvent>>;
  readonly $defs?: Readonly<Record<string, JsonSchemaProperty & JsonSchemaObject>>;
}

export interface ShowcaseCapability {
  readonly id: string;
  readonly description: string;
  readonly access: string;
  readonly audience: readonly string[];
  readonly hints: readonly string[];
  readonly failures: readonly string[];
  readonly snippets: {
    readonly cli: string;
    readonly mcp: string;
    readonly http: string;
    readonly capnp: string;
  };
}

export interface CatalogSummary {
  readonly capabilityCount: number;
  readonly remoteCapabilityCount: number;
  readonly cliOnlyCapabilityCount: number;
  readonly eventCount: number;
  readonly showcase: readonly ShowcaseCapability[];
}

const readCatalog = async (repositoryRoot: string): Promise<RawCatalog> => {
  const raw = await readFile(join(repositoryRoot, "catalog/rustarrr.acidcat.json"), "utf8");
  return JSON.parse(raw) as RawCatalog;
};

const capabilityHints = (cap: RawCapability): string[] => {
  const hints: string[] = [];
  if (cap.readOnly === true) hints.push("readOnly");
  if (cap.destructive === true) hints.push("destructive");
  if (cap.idempotent === true) hints.push("idempotent");
  return hints;
};

const formatSchemaType = (prop: JsonSchemaProperty): string => {
  if (prop.$ref !== undefined) return prop.$ref.split("/").pop() ?? "object";
  if (prop.type === "array" && prop.items !== undefined) return `${formatSchemaType(prop.items)}[]`;
  return prop.type ?? "any";
};

const summarizeInputs = (schema: JsonSchemaObject | null | undefined, defs: RawCatalog["$defs"]): string => {
  if (schema === null || schema === undefined) return "none";
  const resolved = schema.$ref !== undefined ? defs?.[schema.$ref.split("/").pop() ?? ""] : schema;
  const props = resolved?.properties;
  if (props === undefined || Object.keys(props).length === 0) return "none";
  const required = new Set(resolved?.required ?? []);
  return Object.entries(props)
    .map(([name, prop]) => `\`${name}${required.has(name) ? "" : "?"}\`: ${formatSchemaType(prop)}`)
    .join(", ");
};

interface ShowcaseTemplate {
  readonly id: string;
  readonly cli: string;
  readonly mcpArgs: Record<string, unknown>;
  readonly httpBody: Record<string, unknown>;
  readonly capnpRust: string;
}

const showcaseTemplates: readonly ShowcaseTemplate[] = [
  {
    id: "title.find",
    cli: 'rustarrr find "Dune" --year 2021',
    mcpArgs: { query: "Dune", year: 2021, kind: "movie" },
    httpBody: { query: "Dune", year: 2021, kind: "movie" },
    capnpRust: 'client.invoke("title.find", &json!({ "query": "Dune", "year": 2021 })).await?',
  },
  {
    id: "download.releases",
    cli: "rustarrr download releases --titleId title:dune-2021 --includeRejected",
    mcpArgs: { titleId: "title:dune-2021", includeRejected: true },
    httpBody: { titleId: "title:dune-2021", includeRejected: true },
    capnpRust: 'client.invoke("download.releases", &json!({ "titleId": "title:dune-2021" })).await?',
  },
  {
    id: "library.remove",
    cli: "rustarrr library remove --titleId title:dune-2021 --deleteFiles --cancelDownloads",
    mcpArgs: { titleId: "title:dune-2021", deleteFiles: true, cancelDownloads: true },
    httpBody: { titleId: "title:dune-2021", deleteFiles: true, cancelDownloads: true },
    capnpRust:
      'client.invoke("library.remove", &json!({ "titleId": "title:dune-2021", "deleteFiles": true, "cancelDownloads": true })).await?',
  },
  {
    id: "stream.find",
    cli: "rustarrr stream find --titleId imdb:tt1160419",
    mcpArgs: { titleId: "imdb:tt1160419" },
    httpBody: { titleId: "imdb:tt1160419" },
    capnpRust: 'client.invoke("stream.find", &json!({ "titleId": "imdb:tt1160419" })).await?',
  },
  {
    id: "shadow.diff",
    cli: "rustarrr shadow diff --app sonarr --limit 25",
    mcpArgs: { app: "sonarr", limit: 25 },
    httpBody: { app: "sonarr", limit: 25 },
    capnpRust: 'client.invoke("shadow.diff", &json!({ "app": "sonarr", "limit": 25 })).await?',
  },
  {
    id: "migrate.import",
    cli: "rustarrr migrate import --dryRun",
    mcpArgs: { dryRun: true },
    httpBody: { dryRun: true },
    capnpRust: 'client.invoke("migrate.import", &json!({ "dryRun": true })).await?',
  },
];

export const loadCatalogShowcase = async (repositoryRoot: string): Promise<CatalogSummary> => {
  const catalog = await readCatalog(repositoryRoot);
  const allCaps = Object.entries(catalog.capabilities);
  const cliOnly = allCaps.filter(([, cap]) => cap.audience.length === 1 && cap.audience[0] === "cli");

  const showcase: ShowcaseCapability[] = await Promise.all(
    showcaseTemplates.map(async (template) => {
      const cap = catalog.capabilities[template.id];
      if (cap === undefined) throw new Error(`Catalog is missing showcase capability ${template.id}.`);

      const mcpPayload = JSON.stringify(
        {
          jsonrpc: "2.0",
          id: 1,
          method: "tools/call",
          params: { name: template.id, arguments: template.mcpArgs },
        },
        null,
        2,
      );

      const httpPayload = [
        `curl -sS -X POST http://127.0.0.1:8080/api/capabilities/${template.id} \\`,
        `  -H "Authorization: Bearer $RUSTARRR_API_TOKEN" \\`,
        `  -H "Content-Type: application/json" \\`,
        `  -d '${JSON.stringify(template.httpBody)}'`,
      ].join("\n");

      const capnpSnippet = [
        "// rustarrr serve --capnpPort 9000",
        "let outcome = " + template.capnpRust,
      ].join("\n");

      const [cli, mcp, http, capnp] = await Promise.all([
        highlightCode(template.cli, "sh"),
        highlightCode(mcpPayload, "json"),
        highlightCode(httpPayload, "sh"),
        highlightCode(capnpSnippet, "rust"),
      ]);

      return {
        id: template.id,
        description: cap.description,
        access: cap.access,
        audience: cap.audience,
        hints: capabilityHints(cap),
        failures: Object.keys(cap.failures ?? {}).sort(),
        snippets: { cli, mcp, http, capnp },
      };
    }),
  );

  return {
    capabilityCount: allCaps.length,
    remoteCapabilityCount: allCaps.length - cliOnly.length,
    cliOnlyCapabilityCount: cliOnly.length,
    eventCount: Object.keys(catalog.events).length,
    showcase,
  };
};

const groupOrder = [
  "title",
  "library",
  "download",
  "stream",
  "indexer",
  "subtitle",
  "profile",
  "policy",
  "migrate",
  "shadow",
  "health",
  "daemon",
] as const;

const groupTitle: Readonly<Record<string, string>> = {
  title: "Titles",
  library: "Library",
  download: "Downloads",
  stream: "Streams",
  indexer: "Indexers",
  subtitle: "Subtitles",
  profile: "Profiles",
  policy: "Policies",
  migrate: "Migration",
  shadow: "Shadow mode",
  health: "Health",
  daemon: "Daemon (CLI only)",
};

const escapeCell = (text: string): string => text.replaceAll("|", "\\|");

const scopeSummary: Readonly<Record<string, string>> = {
  "media.read": "Read titles, library status, release scores, streams, health, and live events.",
  "media.write": "Add or remove titles, grab releases, import files, and sync subtitles.",
  admin: "Configure indexers, profiles, Rego policies, migrations, and daemon surfaces.",
};

export const renderCapabilitiesMarkdown = async (repositoryRoot: string): Promise<string> => {
  const catalog = await readCatalog(repositoryRoot);
  const allCaps = Object.entries(catalog.capabilities);
  const cliOnlyCount = allCaps.filter(([, cap]) => cap.audience.length === 1 && cap.audience[0] === "cli").length;
  const remoteCount = allCaps.length - cliOnlyCount;
  const events = Object.entries(catalog.events).sort(([a], [b]) => a.localeCompare(b));
  const aliases = Object.entries(catalog.targets["cli"]?.options?.cli?.aliases ?? {}).sort(([a], [b]) =>
    a.localeCompare(b),
  );

  const lines: string[] = [
    `Generated from [\`catalog/rustarrr.acidcat.json\`](https://github.com/Hebilicious/rustarrr/blob/main/catalog/rustarrr.acidcat.json): **${allCaps.length} capabilities** (${remoteCount} over CLI, MCP, HTTP, and Cap'n Proto; ${cliOnlyCount} CLI-only) and **${events.length} durable \`LIVE SELECT\` events**.`,
    "",
    "## Access scopes",
    "",
    "| Scope | Grants |",
    "| --- | --- |",
    ...catalog.scopes.map((scope) => `| \`${scope}\` | ${escapeCell(scopeSummary[scope] ?? scope)} |`),
    "",
    "## CLI shortcuts",
    "",
    "Every capability maps to `rustarrr <group> <action>` with camelCase flags matching its input schema (for example `rustarrr library remove --titleId <id> --deleteFiles`). These aliases are declared on the CLI target:",
    "",
    "| Shortcut | Capability |",
    "| --- | --- |",
    ...aliases.map(([name, alias]) => {
      const args = (alias.arguments ?? []).map((arg) => ` <${arg}>`).join("");
      return `| \`rustarrr ${name}${args}\` | \`${alias.capability}\` |`;
    }),
    "",
    "## Capabilities",
    "",
  ];

  for (const prefix of groupOrder) {
    const entries = allCaps
      .filter(([id]) => id.startsWith(`${prefix}.`))
      .sort(([a], [b]) => a.localeCompare(b));
    if (entries.length === 0) continue;

    lines.push(`### ${groupTitle[prefix] ?? prefix}`, "");
    lines.push("| Capability | Scope & hints | Inputs | Failures | Description |");
    lines.push("| --- | --- | --- | --- | --- |");

    for (const [id, cap] of entries) {
      const hints = capabilityHints(cap);
      const scopeAndHints = [`\`${cap.access}\``, ...hints.map((hint) => `\`${hint}\``)].join(" · ");
      const inputs = summarizeInputs(cap.input, catalog.$defs);
      const failures = Object.keys(cap.failures ?? {}).sort();
      const failureText = failures.length === 0 ? "none" : failures.map((tag) => `\`${tag}\``).join(", ");
      lines.push(
        `| \`${id}\` | ${scopeAndHints} | ${escapeCell(inputs)} | ${failureText} | ${escapeCell(cap.description)} |`,
      );
    }
    lines.push("");
  }

  lines.push("## Events", "");
  lines.push(
    "State changes and `event_log` rows commit atomically in SurrealDB before `LIVE SELECT` fans them out. Subscribe over CLI with `rustarrr watch <event>`, or through MCP, HTTP SSE, and Cap'n Proto.",
    "",
  );
  lines.push("| Event | Scope | Filter | Payload fields | When |");
  lines.push("| --- | --- | --- | --- | --- |");

  for (const [id, event] of events) {
    const filter = summarizeInputs(event.input, catalog.$defs);
    const payload = summarizeInputs(event.payload, catalog.$defs);
    lines.push(
      `| \`${id}\` | \`${event.access}\` | ${escapeCell(filter)} | ${escapeCell(payload)} | ${escapeCell(event.description)} |`,
    );
  }

  return lines.join("\n");
};
