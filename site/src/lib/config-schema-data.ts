import { readFile } from "node:fs/promises";
import { join } from "node:path";

interface SchemaNode {
  readonly type?: string;
  readonly format?: string;
  readonly default?: unknown;
  readonly description?: string;
  readonly $ref?: string;
  readonly items?: SchemaNode;
  readonly anyOf?: readonly SchemaNode[];
  readonly properties?: Readonly<Record<string, SchemaNode>>;
}

interface ConfigSchema {
  readonly definitions: Readonly<Record<string, SchemaNode>>;
  readonly properties: Readonly<Record<string, SchemaNode>>;
}

const parseEnvMap = (configRs: string): Map<string, string> => {
  const map = new Map<string, string>();
  const structRegex = /pub struct (\w+)\s*\{([\s\S]*?)\n\}/g;
  for (const structMatch of configRs.matchAll(structRegex)) {
    const structName = structMatch[1];
    const body = structMatch[2];
    if (structName === undefined || body === undefined) continue;
    const fieldRegex = /#\[setting\(([\s\S]*?)\)\]\s*pub\s+(\w+)\s*:/g;
    for (const fieldMatch of body.matchAll(fieldRegex)) {
      const attr = fieldMatch[1] ?? "";
      const field = fieldMatch[2];
      const envMatch = /env\s*=\s*"([^"]+)"/.exec(attr);
      if (field !== undefined && envMatch?.[1] !== undefined) {
        map.set(`${structName}.${field}`, envMatch[1]);
      }
    }
  }
  return map;
};

const formatType = (node: SchemaNode): string => {
  if (node.anyOf !== undefined) {
    const nonNull = node.anyOf.filter((entry) => entry.type !== "null");
    const base = nonNull.map((entry) => formatType(entry)).join(" | ");
    return `${base} (optional)`;
  }
  if (node.type === "array" && node.items !== undefined) return `${formatType(node.items)}[]`;
  if (node.format === "path") return "path";
  return node.type ?? "object";
};

const formatDefault = (node: SchemaNode): string => {
  if (node.default === undefined) return "none";
  return `\`${JSON.stringify(node.default)}\``;
};

const escapeCell = (text: string): string => text.replaceAll("|", "\\|");

const sectionOrder = [
  "database",
  "import",
  "jellyfin",
  "metadata",
  "indexers",
  "downloads",
  "subtitles",
  "streams",
  "daemon",
  "legacy",
] as const;

export const renderConfigurationMarkdown = async (repositoryRoot: string): Promise<string> => {
  const [schemaRaw, configRs] = await Promise.all([
    readFile(join(repositoryRoot, "catalog/rustarrr.config.schema.json"), "utf8"),
    readFile(join(repositoryRoot, "crates/rustarrr-app/src/config.rs"), "utf8"),
  ]);

  const schema = JSON.parse(schemaRaw) as ConfigSchema;
  const envMap = parseEnvMap(configRs);

  const lines: string[] = [
    "Every key below is generated at build time from [`catalog/rustarrr.config.schema.json`](https://github.com/Hebilicious/rustarrr/blob/main/catalog/rustarrr.config.schema.json) and `crates/rustarrr-app/src/config.rs`.",
    "",
    "### Top-level keys",
    "",
    "| Key | Environment variable | Type | Default | Description |",
    "| --- | --- | --- | --- | --- |",
  ];

  for (const key of ["shadow_mode", "api_token"]) {
    const prop = schema.properties[key];
    if (prop === undefined) continue;
    const env = envMap.get(`RustarrrConfig.${key}`);
    lines.push(
      `| \`${key}\` | ${env === undefined ? "none" : `\`${env}\``} | ${formatType(prop)} | ${formatDefault(prop)} | ${escapeCell(prop.description ?? "")} |`,
    );
  }

  lines.push("");

  for (const section of sectionOrder) {
    const ref = schema.properties[section]?.$ref;
    const defName = ref?.split("/").pop();
    const def = defName === undefined ? undefined : schema.definitions[defName];
    if (def === undefined || defName === undefined || def.properties === undefined) continue;

    lines.push(`### \`[${section}]\``, "");
    if (def.description !== undefined) lines.push(def.description, "");

    if (section === "legacy") {
      lines.push("| Nested section | Keys | Environment variables | Description |");
      lines.push("| --- | --- | --- | --- |");
      for (const [nestedKey, nestedNode] of Object.entries(def.properties)) {
        const nestedDefName = nestedNode.$ref?.split("/").pop();
        const nestedDef = nestedDefName === undefined ? undefined : schema.definitions[nestedDefName];
        if (nestedDef === undefined || nestedDefName === undefined) continue;
        const urlEnv = envMap.get(`${nestedDefName}.url`);
        const keyEnv = envMap.get(`${nestedDefName}.api_key`);
        lines.push(
          `| \`[legacy.${nestedKey}]\` | \`url\`, \`api_key\` | \`${urlEnv ?? ""}\`, \`${keyEnv ?? ""}\` | ${escapeCell(nestedDef.description ?? "")} |`,
        );
      }
      lines.push("");
      continue;
    }

    lines.push("| Key | Environment variable | Type | Default | Description |");
    lines.push("| --- | --- | --- | --- | --- |");

    for (const [propKey, propNode] of Object.entries(def.properties)) {
      const env = envMap.get(`${defName}.${propKey}`);
      lines.push(
        `| \`${propKey}\` | ${env === undefined ? "none" : `\`${env}\``} | ${formatType(propNode)} | ${formatDefault(propNode)} | ${escapeCell(propNode.description ?? "")} |`,
      );
    }
    lines.push("");
  }

  return lines.join("\n");
};
