<script setup lang="ts" vapor>
import { onMounted, onUnmounted, ref } from "vue";

const canvasRef = ref<HTMLCanvasElement>();

const IMAGE_W = 2400;
const IMAGE_H = 1120;
const DIAL_CX_NORM = 0.700;
const DIAL_CY_NORM = 0.435;
const DIAL_R_NORM = 0.372;

const blips = [
  { r: 0.34, angle: -0.62, phase: 0.0, warm: false },
  { r: 0.62, angle: -0.58, phase: 0.3, warm: false },
  { r: 0.56, angle: 0.42, phase: 1.8, warm: false },
  { r: 0.66, angle: 2.38, phase: 3.6, warm: true },
  { r: 0.78, angle: -0.05, phase: 5.1, warm: true },
  { r: 0.49, angle: 3.05, phase: 4.4, warm: false },
] as const;

let frameId = 0;
let observer: IntersectionObserver | undefined;
let resizeObserver: ResizeObserver | undefined;

onMounted(() => {
  const canvas = canvasRef.value;
  if (canvas === undefined) return;
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

  const ctx = canvas.getContext("2d");
  if (ctx === null) return;

  let width = 0;
  let height = 0;
  let dpr = 1;
  let visible = true;

  const syncSize = (): void => {
    const rect = canvas.getBoundingClientRect();
    width = rect.width;
    height = rect.height;
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.max(1, Math.round(width * dpr));
    canvas.height = Math.max(1, Math.round(height * dpr));
  };

  syncSize();
  resizeObserver = new ResizeObserver(syncSize);
  resizeObserver.observe(canvas);

  observer = new IntersectionObserver(
    (entries) => {
      visible = entries.some((entry) => entry.isIntersecting);
      if (visible && frameId === 0) frameId = requestAnimationFrame(draw);
    },
    { threshold: 0.01 },
  );
  observer.observe(canvas);

  const start = performance.now();

  const draw = (now: number): void => {
    frameId = 0;
    if (!visible || width === 0 || height === 0) return;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);

    const posX = width <= 960 ? 0.68 : 0.78;
    const posY = width <= 960 ? 0.35 : 0.5;
    const scale = Math.max(width / IMAGE_W, height / IMAGE_H);
    const drawnW = IMAGE_W * scale;
    const drawnH = IMAGE_H * scale;
    const offsetX = (width - drawnW) * posX;
    const offsetY = (height - drawnH) * posY;

    const cx = offsetX + DIAL_CX_NORM * drawnW;
    const cy = offsetY + DIAL_CY_NORM * drawnH;
    const radius = DIAL_R_NORM * drawnH;

    if (cx + radius < 0 || cx - radius > width) {
      frameId = requestAnimationFrame(draw);
      return;
    }

    const elapsed = Math.max(0, (now - start) / 1000);
    const sweepAngle = (elapsed * 0.42 - 0.58) % (Math.PI * 2);

    ctx.save();
    ctx.beginPath();
    ctx.arc(cx, cy, radius, 0, Math.PI * 2);
    ctx.clip();

    const sectorSpan = 0.72;
    const slices = 18;
    for (let i = 0; i < slices; i++) {
      const t0 = i / slices;
      const t1 = (i + 1) / slices;
      const a0 = sweepAngle - sectorSpan * (1 - t0);
      const a1 = sweepAngle - sectorSpan * (1 - t1);
      const alpha = Math.pow(t1, 2.2) * 0.16;
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.arc(cx, cy, radius, a0, a1);
      ctx.closePath();
      ctx.fillStyle = `rgba(46, 242, 162, ${alpha.toFixed(4)})`;
      ctx.fill();
    }

    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.lineTo(cx + Math.cos(sweepAngle) * radius, cy + Math.sin(sweepAngle) * radius);
    ctx.strokeStyle = "rgba(184, 255, 226, 0.42)";
    ctx.lineWidth = 1.5;
    ctx.stroke();

    const pulse = (elapsed * 0.22) % 1;
    ctx.beginPath();
    ctx.arc(cx, cy, radius * pulse, 0, Math.PI * 2);
    ctx.strokeStyle = `rgba(46, 242, 162, ${((1 - pulse) * 0.2).toFixed(4)})`;
    ctx.lineWidth = 1;
    ctx.stroke();

    for (const blip of blips) {
      const bx = cx + Math.cos(blip.angle) * radius * blip.r;
      const by = cy + Math.sin(blip.angle) * radius * blip.r;
      let delta = (sweepAngle - blip.angle) % (Math.PI * 2);
      if (delta < 0) delta += Math.PI * 2;
      const decay = Math.exp(-delta * 1.45);
      const breath = 0.25 + 0.15 * Math.sin(elapsed * 1.8 + blip.phase);
      const intensity = Math.min(1, breath + decay * 0.75);

      const grad = ctx.createRadialGradient(bx, by, 0, bx, by, 12);
      const rgb = blip.warm ? "239, 105, 55" : "46, 242, 162";
      grad.addColorStop(0, `rgba(${rgb}, ${(intensity * 0.75).toFixed(3)})`);
      grad.addColorStop(1, `rgba(${rgb}, 0)`);
      ctx.fillStyle = grad;
      ctx.beginPath();
      ctx.arc(bx, by, 12, 0, Math.PI * 2);
      ctx.fill();
    }

    ctx.restore();
    frameId = requestAnimationFrame(draw);
  };

  frameId = requestAnimationFrame(draw);
});

onUnmounted(() => {
  if (frameId !== 0) cancelAnimationFrame(frameId);
  observer?.disconnect();
  resizeObserver?.disconnect();
});
</script>

<template>
  <canvas ref="canvasRef" class="hero-radar-canvas" aria-hidden="true" />
</template>
