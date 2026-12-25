import { copyCodeOnClick } from "vaporpress/behaviors";
import { openSearchOnInput } from "./search-input.ts";

let installed = false;

export const usePageBehaviors = (): void => {
  if (import.meta.env.SSR || installed) return;
  installed = true;
  openSearchOnInput();
  copyCodeOnClick({
    button: "[data-copy-code]",
    code: (button) => button.closest("figure, .copy-shell")?.querySelector("pre code, code"),
  });
};
