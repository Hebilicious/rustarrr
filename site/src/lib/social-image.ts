import type { PageImage } from "vaporpress/vite";
import { ogCardPath } from "./social.ts";

const socialImage: PageImage = (page) => {
  if (page.path === "/404" || page.frontmatter["layout"] === "not-found") return undefined;
  return {
    src: ogCardPath(page.path),
    alt: page.title === "" ? "rustarrr: one headless Rust daemon for your media stack." : `${page.title}: rustarrr`,
  };
};

export default socialImage;
