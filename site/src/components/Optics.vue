<script setup lang="ts" vapor>
import { onMounted, onUnmounted, ref, useTemplateRef, watch } from "vue";

type Lens = ReturnType<typeof import("../lib/optics.ts").createLens>;
type MachineState = "idle" | "loading" | "running" | "paused" | "context_lost" | "failed" | "disposed";

const canvas = useTemplateRef<HTMLCanvasElement>("optic");
const stage = ref(3);
const live = ref(false);
const paused = ref(false);
const steps = ["Searching", "Scoring", "Downloading", "Ready"];
let cleanup: (() => void) | undefined;

onMounted(() => {
  const element = canvas.value!;
  const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
  let state: MachineState = "idle";
  let lens: Lens | undefined;
  let frame = 0, seconds = 0, last = 0, x = 0, y = 0;
  let visible = false;

  function stopFrame() {
    cancelAnimationFrame(frame);
    frame = 0;
  }

  function point(event: PointerEvent) {
    if (state !== "running" || !live.value) return;
    const rect = element.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    x = Math.max(-1, Math.min(1, 2 * (event.clientX - rect.left) / rect.width - 1));
    y = Math.max(-1, Math.min(1, 2 * (event.clientY - rect.top) / rect.height - 1));
  }

  function animate(timestamp: number) {
    if (state !== "running" || !lens) return;
    if (timestamp - last >= 1000 / 45) {
      seconds += Math.min(.08, (timestamp - last) / 1000);
      last = timestamp;
      stage.value = lens.draw(seconds, x, y);
      live.value = true;
    }
    frame = requestAnimationFrame(animate);
  }

  function canRun() {
    return visible && !motion.matches && !document.hidden && !paused.value;
  }

  async function sync() {
    if (state === "disposed" || state === "failed" || state === "context_lost") return;

    if (motion.matches) {
      stopFrame();
      state = "idle";
      live.value = false;
      paused.value = false;
      stage.value = 3;
      return;
    }

    if (!visible || document.hidden) {
      stopFrame();
      if (state === "running") state = "idle";
      return;
    }

    if (paused.value) {
      stopFrame();
      if (state === "running" || state === "idle") state = "paused";
      return;
    }

    if (lens) {
      if (state !== "running") {
        state = "running";
        frame = requestAnimationFrame(animate);
      }
      return;
    }

    if (state === "loading") return;
    state = "loading";
    try {
      const { createLens } = await import("../lib/optics.ts");
      if (state !== "loading") return;
      const gl = element.getContext("webgl2", { alpha: true, antialias: true });
      if (!gl) {
        state = "failed";
        return;
      }
      lens = createLens(element, gl);
    } catch {
      if (state === "loading") {
        state = "failed";
        live.value = false;
        paused.value = false;
        stage.value = 3;
      }
      return;
    }

    if (!canRun()) {
      state = paused.value ? "paused" : "idle";
      return;
    }
    state = "running";
    frame = requestAnimationFrame(animate);
  }

  function contextLost(event: Event) {
    event.preventDefault();
    stopFrame();
    lens?.dispose();
    lens = undefined;
    if (state !== "disposed" && state !== "failed") state = "context_lost";
    live.value = false;
    paused.value = false;
    stage.value = 3;
  }

  function contextRestored() {
    if (state !== "context_lost") return;
    state = "idle";
    void sync();
  }

  watch(paused, () => void sync());
  element.addEventListener("webglcontextlost", contextLost);
  element.addEventListener("webglcontextrestored", contextRestored);
  const observer = new IntersectionObserver(([entry]) => {
    visible = entry?.isIntersecting ?? false;
    void sync();
  });
  observer.observe(element);
  document.addEventListener("pointermove", point);
  document.addEventListener("visibilitychange", sync);
  motion.addEventListener("change", sync);

  cleanup = () => {
    state = "disposed";
    stopFrame();
    observer.disconnect();
    element.removeEventListener("webglcontextlost", contextLost);
    element.removeEventListener("webglcontextrestored", contextRestored);
    document.removeEventListener("pointermove", point);
    document.removeEventListener("visibilitychange", sync);
    motion.removeEventListener("change", sync);
    lens?.dispose();
    lens = undefined;
  };
});
onUnmounted(() => cleanup?.());
</script>

<template>
  <figure class="optic" :class="{ live }" aria-label="From search to playback">
    <div class="projection" aria-hidden="true">
      <svg class="blueprint" viewBox="0 0 750 550" fill="none" stroke="currentColor" stroke-width=".7">
        <g transform="rotate(-20 375 275)">
          <path d="M0 275h750M120 85h500M120 465h500" stroke-dasharray="4 5"/>
          <ellipse cx="214" cy="275" rx="140" ry="208"/>
          <ellipse cx="214" cy="275" rx="149" ry="220" stroke-dasharray="1 7" stroke-width="5"/>
          <ellipse cx="549" cy="275" rx="123" ry="184" stroke-dasharray="3 5"/>
          <path d="M214 40v470M550 65v410" stroke-dasharray="4 6"/>
        </g>
        <path d="M136 104h66l49 49M519 405l48 48h79"/>
        <g fill="#ef6937" stroke="none"><circle cx="136" cy="104" r="2.6"/><circle cx="646" cy="453" r="2.6"/></g>
      </svg>
      <img src="/lens.webp" alt="" width="1500" height="1100" fetchpriority="high"/>
      <canvas ref="optic" width="1500" height="1100"/>
    </div>
    <figcaption class="signal-line">
      <span v-for="(name, index) in steps" :key="name" :class="{ active: stage === index }">{{ name }}</span>
      <button type="button" :aria-label="paused ? 'Play animation' : 'Pause animation'" :disabled="!live" @click="paused = !paused">
        <svg width="15" height="15" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
          <path :d="paused ? 'M4 2l10 6L4 14Z' : 'M4 3h3v10H4zm5 0h3v10H9z'"/>
        </svg>
      </button>
    </figcaption>
  </figure>
</template>
