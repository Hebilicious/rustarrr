import { defineHastPlugin, hastText } from "vaporpress/markdown";
import { highlightCode } from "../lib/highlight.ts";
import { codeFrame, frameTitle } from "../lib/code-frame.ts";

export const isExternal = (href: unknown): boolean =>
  typeof href === "string" && (href.startsWith("http://") || href.startsWith("https://"));

export const headingSlug = (text: string): string =>
  text
    .toLowerCase()
    .trim()
    .replace(/[`*_~]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");

export const highlightBlock = async (code: string, language: string, meta: string): Promise<string> =>
  codeFrame(await highlightCode(code, language), language, frameTitle(meta));

export const headingAnchors = defineHastPlugin({
  name: "rustarrr:heading-anchors",
  element: {
    filter: ["h2", "h3", "h4"],
    visit(node, context) {
      const id = node.properties["id"];
      if (typeof id !== "string") return;
      context.setProperty(node, "tabIndex", -1);
      context.appendChild(node, {
        type: "element",
        tagName: "a",
        properties: { className: ["header-anchor"], href: `#${id}`, ariaLabel: `Link to ${hastText(node).trim()}` },
        children: [],
      });
    },
  },
});

export const externalLinks = defineHastPlugin({
  name: "rustarrr:external-links",
  element: {
    filter: ["a"],
    visit(node, context) {
      if (!isExternal(node.properties["href"])) return;
      context.setProperty(node, "target", "_blank");
      context.setProperty(node, "rel", ["noopener", "noreferrer"]);
    },
  },
});

export const focusableTables = defineHastPlugin({
  name: "rustarrr:focusable-tables",
  element: {
    filter: ["table"],
    visit(node, context) {
      context.setProperty(node, "tabIndex", 0);
    },
  },
});
