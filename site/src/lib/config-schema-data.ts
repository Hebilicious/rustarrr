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

const escapeCell = (text: string): string => text.replaceAll("|", "\\|");

export const renderConfigurationMarkdown = async (repositoryRoot: string): Promise<string> => {
  const [schemaRaw, configRs] = await Promise.all([
    readFile(join(repositoryRoot, "catalog/rustarrr.config.schema.json"), "utf8"),
    readFile(join(repositoryRoot, "crates/rustarrr-app/src/config.rs"), "utf8"),
  ]);

  const schema = JSON.parse(schemaRaw) as ConfigSchema;
  const envMap = parseEnvMap(configRs);

  const lines: string[] = ["### Top-level keys", ""];
  const settings = (name: string, properties: Readonly<Record<string, SchemaNode>>) => {
    lines.push("| Key | Environment variable | Description |", "| --- | --- | --- |");
    for (const [key, node] of Object.entries(properties)) {
      if (node.$ref) continue;
      const env = envMap.get(`${name}.${key}`);
      const description = escapeCell(node.description ?? "");
      const fallback = node.default === undefined ? "" : `, default \`${JSON.stringify(node.default)}\``;
      lines.push(
        `| \`${key}\` | ${env ? `\`${env}\`` : "none"} | ${description}<br>${formatType(node)}${fallback} |`,
      );
    }
    lines.push("");
  };

  settings("RustarrrConfig", schema.properties);

  for (const section of Object.keys(schema.properties)) {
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

    settings(defName, def.properties);
  }

  return lines.join("\n");
};
