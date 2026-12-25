import { openDialogOnInput } from "joki-ui/early";
import { isSearchShortcut } from "vaporpress/behaviors";

export const searchQueryKey = "rustarrr:search-query";

export const readStorage = (storage: () => Storage, key: string): string | null => {
  try {
    return storage().getItem(key);
  } catch {
    return null;
  }
};

const focusField = (dialog: HTMLDialogElement): void => {
  const input = dialog.querySelector("input");
  if (input === null) return;
  if (input.value === "") input.value = readStorage(() => sessionStorage, searchQueryKey) ?? "";
  input.focus();
  input.select();
};

export const openSearchOnInput = (loadAhead?: () => void): void =>
  openDialogOnInput({
    control: ".search-button",
    dialog: ".search-dialog",
    shortcut: isSearchShortcut,
    opened: (dialog) => {
      focusField(dialog);
      loadAhead?.();
    },
  });
