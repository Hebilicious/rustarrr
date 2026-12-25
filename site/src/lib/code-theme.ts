import type { ThemeRegistration } from "shiki";

const palette = {
  ink: "#05080d",
  text: "#eef3f8",
  muted: "#7c8fa6",
  brass: "#e5c470",
  copper: "#ff9a73",
  radar: "#2ef2a2",
  cyan: "#38e8ff",
  orange: "#ef6937",
} as const;

export const codeTheme: ThemeRegistration = {
  name: "rustarrr-radar",
  type: "dark",
  colors: {
    "editor.background": palette.ink,
    "editor.foreground": palette.text,
    "editor.selectionBackground": "#231a0a",
    "terminal.background": palette.ink,
    "terminal.foreground": palette.text,
  },
  tokenColors: [
    { scope: ["comment", "punctuation.definition.comment"], settings: { foreground: palette.muted, fontStyle: "italic" } },
    { scope: ["string", "string.quoted", "markup.inline.raw"], settings: { foreground: palette.radar } },
    { scope: ["constant", "constant.numeric", "constant.language", "support.constant"], settings: { foreground: palette.orange } },
    { scope: ["keyword", "storage", "storage.type", "storage.modifier", "keyword.control"], settings: { foreground: palette.brass } },
    { scope: ["entity.name.function", "support.function", "meta.function-call"], settings: { foreground: palette.cyan } },
    { scope: ["variable.parameter", "entity.name.type", "support.type", "entity.name.class"], settings: { foreground: palette.copper } },
    { scope: ["support.type.property-name", "meta.object-literal.key", "variable.other.property"], settings: { foreground: palette.text } },
    { scope: ["punctuation", "meta.brace"], settings: { foreground: palette.muted } },
    { scope: ["markup.heading", "entity.name.section"], settings: { foreground: palette.brass, fontStyle: "bold" } },
  ],
};
