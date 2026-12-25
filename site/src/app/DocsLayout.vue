<script setup lang="ts" vapor>
import { computed, ref, watch } from "vue";
import { useRoute } from "vue-router";
import { RouterView, usePage } from "vaporpress/client";
import { repositoryUrl } from "../lib/social.ts";
import { useActiveHeading } from "./active-heading.ts";
import { sectionForPath } from "./docs-nav.ts";
import MobileToc from "./MobileToc.vue";
import { usePageBehaviors } from "./page-behaviors.ts";
import MigrationPrompt from "../components/MigrationPrompt.vue";
import ParityMatrix from "../components/ParityMatrix.vue";
import Pagination from "./Pagination.vue";
import SearchButton from "./SearchButton.vue";
import Sidebar from "./Sidebar.vue";
import SiteNav from "./SiteNav.vue";
import { tocTree } from "./toc.ts";
import TocList from "./TocList.vue";

const page = usePage();
const route = useRoute();

const notFound = computed(() => page.value.frontmatter["layout"] === "not-found" || route.path === "/404");
const headers = computed(() => tocTree(page.value.headings));
const hasToc = computed(() => !notFound.value && headers.value.length > 0);
const title = computed(() => (notFound.value ? "404" : page.value.title));

const activeSection = computed(() => sectionForPath(route.path));
const sectionPages = computed(() => activeSection.value.pages);
const position = computed(() => sectionPages.value.findIndex((item) => item.href === route.path));
const previous = computed(() => (position.value > 0 ? sectionPages.value[position.value - 1] : undefined));
const next = computed(() =>
  position.value >= 0 && position.value < sectionPages.value.length - 1 ? sectionPages.value[position.value + 1] : undefined,
);

const editUrl = computed(() =>
  notFound.value || page.value.file === undefined
    ? undefined
    : `${repositoryUrl}/edit/main/site/${page.value.file}`,
);

const menuOpen = ref(false);
watch(
  () => route.path,
  () => {
    menuOpen.value = false;
  },
);

const active = useActiveHeading();
usePageBehaviors();
</script>

<template>
  <div
    class="docs-shell"
    :data-has-sidebar="!notFound ? '' : undefined"
    :data-has-toc="hasToc ? '' : undefined"
    :data-menu-open="menuOpen ? '' : undefined"
    @keydown.esc="menuOpen = false"
  >
    <a class="skip-link" href="#_top">Skip to content</a>

    <header class="docs-header">
      <SiteNav>
        <template #search><SearchButton /></template>
      </SiteNav>
      <button
        v-if="!notFound"
        type="button"
        class="menu-button"
        :aria-expanded="menuOpen"
        aria-controls="docs-sidebar"
        aria-label="Toggle navigation"
        @click="menuOpen = !menuOpen"
      >
        <svg v-if="!menuOpen" aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
          <path d="M4 7h16M4 12h16M4 17h16" />
        </svg>
        <svg v-else aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
          <path d="M6 6l12 12M18 6 6 18" />
        </svg>
      </button>
    </header>

    <aside v-if="!notFound" id="docs-sidebar" class="sidebar-pane" aria-label="Documentation" @click="menuOpen = false">
      <div class="sidebar-content">
        <Sidebar />
      </div>
    </aside>

    <div :key="route.path" class="main-frame" @click="menuOpen = false">
      <div class="main-row">
        <main class="main-pane" :data-search="notFound ? undefined : ''">
          <MobileToc v-if="hasToc" :headers="headers" :active="active" />

          <article class="doc-article">
            <header class="doc-head">
              <p v-if="!notFound" class="doc-eyebrow">{{ activeSection.title }}</p>
              <h1 id="_top">{{ title }}</h1>
              <p v-if="page.description && !notFound" class="doc-description">{{ page.description }}</p>
            </header>

            <MigrationPrompt v-if="route.path === '/guides/migrate-from-arr/'" />
            <ParityMatrix v-if="route.path === '/docs/feature-parity/'" />
            <div class="markdown-content">
              <RouterView />
            </div>

            <footer v-if="!notFound" class="page-footer" data-search-ignore>
              <div class="page-actions">
                <a v-if="editUrl" :href="editUrl" target="_blank" rel="noopener noreferrer">Edit this page on GitHub</a>
                <a :href="`${route.path}index.md`">View Markdown</a>
              </div>
              <Pagination v-if="previous || next" :previous="previous" :next="next" />
            </footer>
          </article>
        </main>

        <aside v-if="hasToc" class="toc-pane" aria-label="On this page">
          <nav class="toc" aria-labelledby="on-this-page">
            <h2 id="on-this-page">On this page</h2>
            <TocList :headers="headers" :active="active" overview />
          </nav>
        </aside>
      </div>
    </div>
  </div>
</template>
