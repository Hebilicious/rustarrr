<script setup lang="ts" vapor>
import { ref } from "vue";
import type { TocEntry } from "./toc.ts";
import TocList from "./TocList.vue";

const props = defineProps<{ headers: readonly TocEntry[]; active: string }>();
const open = ref(false);
</script>

<template>
  <div v-if="props.headers.length > 0" class="mobile-toc">
    <details :open="open" @toggle="open = ($event.target as HTMLDetailsElement).open">
      <summary>
        <span>On this page</span>
      </summary>
      <div class="mobile-toc-panel" @click="open = false">
        <TocList :headers="props.headers" :active="props.active" overview />
      </div>
    </details>
  </div>
</template>
