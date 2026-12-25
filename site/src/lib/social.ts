export const siteUrl = "https://rustarrr.hebilicious.workers.dev";
export const repositoryUrl = "https://github.com/Hebilicious/rustarrr";

export const ogCardPath = (path: string): string => {
  if (path === "/" || path === "") return "/og/index.png";
  const clean = path.replace(/^\/+|\/+$/g, "");
  return `/og/${clean}.png`;
};
