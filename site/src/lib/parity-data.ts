import { readFile } from "node:fs/promises";
import { join } from "node:path";

type ParityStatus = "supported" | "improved" | "partial" | "out_of_scope";

interface ParityItem {
  readonly feature: string;
  readonly status: ParityStatus;
  readonly details: string;
}

interface ParityApp {
  readonly id: string;
  readonly name: string;
  readonly role: string;
  readonly items: readonly ParityItem[];
}

interface ParityMatrix {
  readonly schemaVersion: number;
  readonly updatedAt: string;
  readonly oracles: {
    readonly radarr: string;
    readonly sonarr: string;
    readonly prowlarr: string;
    readonly bazarr: string;
  };
  readonly apps: readonly ParityApp[];
}

const statusLabel: Readonly<Record<ParityStatus, string>> = {
  supported: "Supported",
  improved: "Improved by design",
  partial: "Partial / not yet",
  out_of_scope: "Out of scope",
};

const escapeCell = (text: string): string => text.replaceAll("|", "\\|");

export const renderParityMarkdown = async (repositoryRoot: string): Promise<string> => {
  const raw = await readFile(join(repositoryRoot, "catalog/feature-parity.json"), "utf8");
  const matrix = JSON.parse(raw) as ParityMatrix;

  const counts: Record<ParityStatus, number> = {
    supported: 0,
    improved: 0,
    partial: 0,
    out_of_scope: 0,
  };
  for (const app of matrix.apps) {
    for (const item of app.items) counts[item.status] += 1;
  }

  const sections: string[] = [
    [
      "| Status | Count | Meaning |",
      "| --- | ---: | --- |",
      `| **Supported** | ${counts.supported} | Works out of the box with equivalent behavior |`,
      `| **Improved by design** | ${counts.improved} | Supported, with deliberate fixes over legacy \`*arr\` quirks |`,
      `| **Partial / not yet** | ${counts.partial} | Subset works today; additional adapters not built yet |`,
      `| **Out of scope** | ${counts.out_of_scope} | Intentionally omitted by the headless single-binary design |`,
    ].join("\n"),
  ];

  for (const app of matrix.apps) {
    const rows = app.items.map(
      (item) => `| ${escapeCell(item.feature)} | **${statusLabel[item.status]}** | ${escapeCell(item.details)} |`,
    );
    sections.push(
      [
        `## ${app.name} (${app.role})`,
        "",
        "| Feature | Status | Details |",
        "| --- | --- | --- |",
        ...rows,
      ].join("\n"),
    );
  }

  return sections.join("\n\n");
};
