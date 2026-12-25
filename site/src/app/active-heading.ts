import { observeActiveHeading } from "vaporpress/behaviors";
import { onPageUpdated } from "vaporpress/client";
import { onUnmounted, ref } from "vue";
import type { Ref } from "vue";

export const useActiveHeading = (): Ref<string> => {
  const active = ref("_top");
  let stop: (() => void) | undefined;

  if (!import.meta.env.SSR) {
    onPageUpdated(() => {
      stop?.();
      active.value = "_top";
      const headings = Array.from(document.querySelectorAll<HTMLElement>(".markdown-content :is(h2, h3)[id]"));
      if (headings.length === 0) return;
      stop = observeActiveHeading(headings, 110, (id) => {
        active.value = id === undefined || id === "" ? "_top" : id;
      });
    });
    onUnmounted(() => stop?.());
  }

  return active;
};
