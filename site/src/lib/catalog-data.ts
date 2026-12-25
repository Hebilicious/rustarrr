import { readFile } from "node:fs/promises";
import { join } from "node:path";

interface Schema {
  $ref?: string;
  properties?: Record<string, Schema>;
  required?: string[];
  enum?: string[];
  type?: string;
}

interface Entry {
  access: string;
  description: string;
  input?: Schema;
  audience: string[];
}

interface Catalog {
  capabilities: Record<string, Entry>;
  events: Record<string, Entry>;
  $defs: Record<string, Schema>;
  targets: { cli: { options: { cli: { aliases: Record<string, { capability: string; arguments?: string[] }> } } } };
}

const groups = {
  "Search & library": ["title", "library"],
  "Downloads & streams": ["download", "stream"],
  Indexers: ["indexer"],
  Subtitles: ["subtitle"],
  "Profiles & rules": ["profile", "policy"],
  System: ["daemon", "health", "migrate"],
};

export async function renderCapabilitiesMarkdown(root: string): Promise<string> {
  const file = await readFile(join(root, "catalog/rustarrr.acidcat.json"), "utf8");
  const { capabilities, events, $defs, targets } = JSON.parse(file) as Catalog;
  const aliases = Object.entries(targets.cli.options.cli.aliases);
  const resolve = (schema: Schema) => schema.$ref ? $defs[schema.$ref.slice("#/$defs/".length)] : schema;
  const inputs = (schema: Schema = {}) => {
    const { properties, required } = resolve(schema);
    return Object.entries(properties ?? {}).map(([key, property]) => {
      const field = resolve(property);
      const choices = field.enum?.map((v) => `\`${v}\``).join(", ");
      const type = choices ?? field.type;
      return `\`${key}${required?.includes(key) ? "" : "?"}\` (${type})`;
    }).join(", ");
  };
  const lines = [
    `There are ${Object.keys(capabilities).length} commands and ${Object.keys(events).length} events. Use the dotted name for MCP and HTTP. Only the CLI can start a server. Prefix each argument with \`--\` in the terminal. A question mark means the argument is optional.`,
    "",
  ];
  for (const [heading, prefixes] of Object.entries(groups)) {
    lines.push(`## ${heading}`, "", "| Name | Access | Command and arguments |", "| --- | --- | --- |");
    for (const [id, cap] of Object.entries(capabilities)) {
      if (!prefixes.includes(id.split(".")[0])) continue;
      const alias = aliases.find(([, target]) => target.capability === id);
      const command = alias ? [alias[0], ...(alias[1].arguments ?? []).map((arg) => `<${arg}>`)].join(" ") : id.replace(".", " ");
      const scope = cap.audience.includes("mcp") ? "" : " (CLI only)";
      const args = inputs(cap.input);
      lines.push(`| \`${id}\` | \`${cap.access}\`${scope} | \`rustarrr ${command}\`<br>${cap.description}${args ? "<br>" + args : ""} |`);
    }
    lines.push("");
  }
  lines.push("## Events", "", "Run \`rustarrr watch library.ready\` to listen for new files with verified subtitles. Use a filter to narrow the results.", "",
    "| Event | Access | When and filters |", "| --- | --- | --- |");
  for (const [id, event] of Object.entries(events)) {
    lines.push(`| \`${id}\` | \`${event.access}\` | ${event.description}<br>${inputs(event.input)} |`);
  }
  return lines.join("\n");
}
