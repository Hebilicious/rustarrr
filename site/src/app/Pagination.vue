<script setup lang="ts" vapor>
import type { DocNavItem } from "./docs-nav.ts";

const props = defineProps<{ previous?: DocNavItem; next?: DocNavItem }>();
</script>

<template>
  <nav class="pagination-links" aria-label="Adjacent pages">
    <a v-if="props.previous" class="pagination-card prev" :href="props.previous.href">
      <span class="pagination-dir">Previous</span>
      <span class="pagination-title">{{ props.previous.label }}</span>
    </a>
    <a v-if="props.next" class="pagination-card next" :href="props.next.href">
      <span class="pagination-dir">Next</span>
      <span class="pagination-title">{{ props.next.label }}</span>
    </a>
  </nav>
</template>
