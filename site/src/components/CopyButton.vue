<script setup lang="ts" vapor>
import { onUnmounted, ref } from "vue";

const props = defineProps<{ text: string; label: string; compact?: boolean }>();
const status = ref("");
let timer: ReturnType<typeof setTimeout> | undefined;
let mounted = true;
let attempt = 0;

async function copy() {
  const id = ++attempt;
  clearTimeout(timer);
  let nextStatus = "Copied";
  try {
    await navigator.clipboard.writeText(props.text);
  } catch {
    nextStatus = "Select and copy manually";
  }
  if (!mounted || id !== attempt) return;
  status.value = nextStatus;
  clearTimeout(timer);
  timer = setTimeout(() => {
    if (mounted && id === attempt) status.value = "";
  }, 2400);
}
onUnmounted(() => {
  mounted = false;
  clearTimeout(timer);
});
</script>

<template>
  <button type="button" class="copy-action" :class="{ compact: props.compact }" :aria-label="status || props.label" :title="status || props.label" @click="copy">
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" aria-hidden="true">
      <path v-if="status === 'Copied'" d="m4 12 5 5L20 6"/>
      <g v-else><rect x="8" y="8" width="12" height="13" rx="2"/><path d="M16 5V4a1 1 0 0 0-1-1H5a2 2 0 0 0-2 2v10a1 1 0 0 0 1 1h1"/></g>
    </svg>
    <span aria-live="polite" :class="{ 'sr-only': props.compact && !status }">{{ status || props.label }}</span>
  </button>
</template>
