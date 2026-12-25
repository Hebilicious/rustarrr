import { preloadSearchIndex } from "vaporpress/search";
import { openSearchOnInput } from "./search-input.ts";

openSearchOnInput(() => {
  preloadSearchIndex();
});
