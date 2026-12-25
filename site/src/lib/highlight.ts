import { bundledLanguages, createHighlighter } from "shiki";
import type { LanguageRegistration } from "shiki";
import { codeTheme } from "./code-theme.ts";
import regoGrammar from "./rego.tmLanguage.json" with { type: "json" };

const customLanguages: Readonly<Record<string, LanguageRegistration>> = {
  rego: regoGrammar as unknown as LanguageRegistration,
};

const highlighter = await createHighlighter({
  themes: [codeTheme],
  langs: Object.values(customLanguages),
});

const isBundledLanguage = (language: string): language is keyof typeof bundledLanguages => language in bundledLanguages;

const languageAlias: Readonly<Record<string, string>> = {
  rego: "rego",
  sh: "shellscript",
  shell: "shellscript",
  bash: "shellscript",
  toml: "toml",
  json: "json",
  rust: "rust",
  ts: "typescript",
  http: "http",
};

export const highlightCode = async (code: string, language: string): Promise<string> => {
  const mapped = languageAlias[language] ?? language;
  let lang: string = "text";
  if (mapped in customLanguages) {
    lang = mapped;
  } else if (isBundledLanguage(mapped)) {
    await highlighter.loadLanguage(mapped);
    lang = mapped;
  }
  return highlighter
    .codeToHtml(code.replace(/\n$/, ""), { lang, theme: codeTheme.name ?? "rustarrr-radar" })
    .replace(/^<pre /, '<pre dir="ltr" ');
};
