<script setup lang="ts" vapor>
import { useRoute } from "vue-router";
import { docsNav } from "./docs-nav.ts";

const route = useRoute();
</script>

<template>
  <div class="sidebar-group">
    <p class="sidebar-heading">Documentation</p>
    <ul class="sidebar-list">
      <li v-for="item in docsNav" :key="item.href">
        <a :href="item.href" :aria-current="route.path === item.href ? 'page' : undefined">
          {{ item.label }}
        </a>
      </li>
    </ul>
  </div>
</template>
