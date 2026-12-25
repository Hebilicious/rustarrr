const terminalLanguages: ReadonlySet<string> = new Set(["sh", "bash", "shell", "shellscript", "zsh", "console"]);

const escapeHtml = (text: string): string =>
  text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");

const titleAttribute = /(?:^|\s)title="([^"]*)"/;

export const frameTitle = (meta: string): string | undefined => titleAttribute.exec(meta)?.[1];

export const codeFrame = (code: string, language: string, title: string | undefined): string => {
  const terminal = terminalLanguages.has(language);
  const classes = ["frame", ...(title === undefined ? [] : ["has-title"]), ...(terminal ? ["is-terminal"] : [])].join(" ");
  const label = title ?? (terminal ? "shell" : undefined);
  const header = label !== undefined ? `<figcaption class="header"><span class="title">${escapeHtml(label)}</span></figcaption>` : "";
  const copy = '<div class="copy"><button type="button" title="Copy to clipboard" data-copy-code><span class="sr-only">Copy to clipboard</span></button></div>';
  return `<div class="code-block not-content"><figure class="${classes}" data-language="${escapeHtml(language)}">${header}${code}${copy}</figure></div>`;
};
