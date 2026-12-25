import { defineSite } from "vaporpress/client";
import "virtual:cssforge.css";
import "@fontsource-variable/dm-sans";
import "@fontsource-variable/newsreader/wght-italic.css";
import "../../.fonts/fonts.css";
import "../styles/site.css";
import Layout from "./Layout.vue";

export default defineSite({
  layout: Layout,
  title: (page) =>
    page.title === ""
      ? "rustarrr"
      : page.frontmatter["titleTemplate"] === false
        ? page.title
        : `${page.title} · rustarrr`,
  head: (page) => [{ tag: "meta", attrs: { name: "description", content: page.description ?? "" } }],
});
