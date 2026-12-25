<script setup lang="ts" vapor>
import { computed, ref, watch } from "vue";
import { useRoute } from "vue-router";
import { repositoryUrl } from "../lib/social.ts";
import Mark from "./Mark.vue";

const links = [
  { href: "/guides/", label: "Guides" },
  { href: "/guides/migrate/", label: "Migrate" },
  { href: "/reference/", label: "Reference" },
];
const route = useRoute();
const current = computed(() => links.findLast((item) => route.path.startsWith(item.href))?.href);
const open = ref(false);
watch(() => route.path, () => { open.value = false; });
</script>

<template>
  <div class="site-nav" @keydown.esc="open = false">
    <a class="site-brand" href="/" aria-label="rustarrr home">
      <Mark :size="34" />rustarrr
    </a>
    <nav id="primary" class="site-links" aria-label="Primary" :data-open="open" @click="open = false">
      <a v-for="link in links" :key="link.href" :href="link.href" :aria-current="current === link.href ? 'page' : undefined">
        {{ link.label }}
      </a>
      <a :href="repositoryUrl" target="_blank" rel="noopener noreferrer">
        GitHub
        <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M3 13 13 3M4 3h9v9"/></svg>
      </a>
    </nav>
    <slot name="search" />
    <button class="primary-menu" type="button" aria-controls="primary" :aria-expanded="open" aria-label="Main menu" @click="open = !open">
      <svg width="22" height="22" viewBox="0 0 22 22" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path :d="open ? 'M4 4l14 14M4 18 18 4' : 'M2 7h18M2 15h18'"/></svg>
    </button>
  </div>
</template>
