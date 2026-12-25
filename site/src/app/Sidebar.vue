<script setup lang="ts" vapor>
import { computed } from "vue";
import { useRoute } from "vue-router";
import { sectionForPath, sections } from "./docs-nav.ts";
import { repositoryUrl } from "../lib/social.ts";

const route = useRoute();
const activeSection = computed(() => sectionForPath(route.path));
</script>

<template>
  <nav class="mobile-sections" aria-label="Sections">
    <a
      v-for="section in sections"
      :key="section.id"
      :href="section.prefix"
      :aria-current="activeSection.id === section.id ? 'true' : undefined"
    >
      {{ section.title }}
    </a>
  </nav>
  <div class="sidebar-group">
    <p class="sidebar-heading">{{ activeSection.title }}</p>
    <ul class="sidebar-list">
      <li v-for="item in activeSection.pages" :key="item.href">
        <a :href="item.href" :aria-current="route.path === item.href ? 'page' : undefined">
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path :d="item.icon" />
          </svg>
          {{ item.label }}
        </a>
      </li>
    </ul>
  </div>
  <a class="mobile-repo" :href="repositoryUrl">GitHub ↗</a>
</template>
