import { fileURLToPath } from "node:url";
import { defineLoader } from "vaporpress/data";
import { loadCatalogShowcase } from "../lib/catalog-data.ts";
import type { CatalogSummary } from "../lib/catalog-data.ts";

const repositoryRoot = fileURLToPath(new URL("../../../", import.meta.url));

export default defineLoader({
  watch: ["../../../catalog/rustarrr.acidcat.json"],
  load: (): Promise<CatalogSummary> => loadCatalogShowcase(repositoryRoot),
});

export declare const data: CatalogSummary;
