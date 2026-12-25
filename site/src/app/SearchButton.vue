<script setup lang="ts" vapor>
import { computed, onMounted, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";
import type { LocationQuery } from "vue-router";
import SearchDialog from "./SearchDialog.vue";

const route = useRoute();
const router = useRouter();

const searchKey = "search";
const mounted = ref(false);
const open = computed(() => mounted.value && route.query[searchKey] !== undefined);
let pushed = false;

watch(open, (isOpen) => {
  if (!isOpen) pushed = false;
});

const withoutSearch = (query: LocationQuery): LocationQuery =>
  Object.fromEntries(Object.entries(query).filter(([key]) => key !== searchKey));

const show = (): void => {
  if (open.value) return;
  pushed = true;
  void router.push({ path: route.path, query: { ...route.query, [searchKey]: null }, hash: route.hash });
};

const close = (): void => {
  if (pushed) router.back();
  else void router.replace({ path: route.path, query: withoutSearch(route.query), hash: route.hash });
};

const go = (path: string): void => {
  pushed = false;
  void router.replace(path);
};

onMounted(() => {
  mounted.value = true;
});
</script>

<template>
  <button type="button" class="search-button" aria-label="Search docs" aria-keyshortcuts="Control+K /">
    <svg aria-hidden="true" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-4-4" />
    </svg>
    <span class="search-label">Search docs</span>
    <kbd class="search-kbd">/</kbd>
  </button>
  <SearchDialog :open="open" @open="show" @close="close" @go="go" />
</template>
