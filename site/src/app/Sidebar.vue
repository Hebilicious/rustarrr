<script setup lang="ts" vapor>
import { useRoute } from "vue-router";
import { sections } from "./docs-nav.ts";
import { repositoryUrl } from "../lib/social.ts";

const route = useRoute();
</script>

<template>
  <div v-for="section in sections" :key="section.title" class="sidebar-group">
    <p class="sidebar-heading">{{ section.title }}</p>
    <ul class="sidebar-list">
      <li v-for="item in section.pages" :key="item.href">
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
