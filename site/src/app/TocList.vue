<script setup lang="ts" vapor>
import type { TocEntry } from "./toc.ts";

const props = defineProps<{
  headers: readonly TocEntry[];
  active: string;
  overview?: boolean;
}>();
</script>

<template>
  <ul>
    <li v-if="props.overview">
      <a href="#_top" :aria-current="props.active === '_top' ? 'true' : undefined">Overview</a>
    </li>
    <li v-for="header in props.headers" :key="header.slug">
      <a :href="`#${header.slug}`" :aria-current="props.active === header.slug ? 'true' : undefined">
        {{ header.title }}
      </a>
      <ul v-if="header.children.length > 0">
        <li v-for="child in header.children" :key="child.slug">
          <a :href="`#${child.slug}`" :aria-current="props.active === child.slug ? 'true' : undefined">
            {{ child.title }}
          </a>
        </li>
      </ul>
    </li>
  </ul>
</template>
