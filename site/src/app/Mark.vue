<script setup lang="ts" vapor>
const props = withDefaults(defineProps<{ size?: number }>(), { size: 32 });
</script>

<template>
  <svg
    class="brand-mark"
    :width="props.size"
    :height="props.size"
    viewBox="0 0 128 128"
    aria-hidden="true"
  >
    <circle cx="64" cy="64" r="64" fill="#090d14" />
    <g fill="none" stroke="#ef6937" stroke-width="13">
      <path d="M87 17.36a52 52 0 1 0 23.64 23.64" />
      <path d="M72 34.05a31 31 0 1 0 21.95 21.95" />
    </g>
    <path fill="#2ef2a2" d="M111 17 75 72 48 80 56 53Z" />
    <circle cx="64" cy="64" r="5" fill="#090d14" />
  </svg>
</template>
