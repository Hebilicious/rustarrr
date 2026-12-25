<script setup lang="ts" vapor>
import { computed, nextTick, ref, shallowRef, useTemplateRef, watch } from "vue";
import {
  JokiCommand,
  JokiCommandEmpty,
  JokiCommandInput,
  JokiCommandItem,
  JokiCommandList,
  JokiDialog,
  JokiDialogClose,
  JokiDialogContent,
  JokiDialogTitle,
} from "joki-ui";
import { fieldValueBeforeHydration } from "vaporpress/client";
import type * as Search from "vaporpress/search";
import type { SearchResult, SiteSearch } from "vaporpress/search";
import { readStorage, searchQueryKey } from "./search-input.ts";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ open: []; close: []; go: [path: string] }>();

interface ShownResult extends SearchResult {
  readonly label: string;
  readonly titlesHtml: readonly string[];
  readonly titleHtml: string;
}

const writeStorage = (key: string, value: string): void => {
  try {
    sessionStorage.setItem(key, value);
  } catch {
    return;
  }
};

const bar = useTemplateRef<HTMLFormElement>("bar");
const input = (): HTMLInputElement | null | undefined => bar.value?.querySelector("input");

const typedBeforeHydration = fieldValueBeforeHydration(".search-dialog[open] input");
const initial = import.meta.env.SSR ? "" : (typedBeforeHydration ?? readStorage(() => sessionStorage, searchQueryKey) ?? "");
const query = ref(initial);
const engine = shallowRef<{ readonly sections: SiteSearch; readonly tools: typeof Search }>();
const failed = ref(false);
const results = ref<readonly ShownResult[]>([]);
const searched = ref(false);
const loading = computed(() => engine.value === undefined && !failed.value);

let runId = 0;
const runSearch = (): void => {
  const current = ++runId;
  const text = query.value.trim();
  if (engine.value === undefined) return;
  const { sections, tools } = engine.value;
  const found = text === "" ? [] : sections.search(text, 12);
  if (current !== runId) return;
  results.value = found.map((result) => ({
    ...result,
    label: result.title,
    titlesHtml: result.titles.map((title) => tools.markText(title, result.terms)),
    titleHtml: tools.markText(result.title, result.terms),
  }));
  searched.value = true;
};

watch(query, () => {
  searched.value = false;
  writeStorage(searchQueryKey, query.value);
  runSearch();
});

const go = (result: ShownResult): void => emit("go", result.id);
const setOpen = (open: boolean): void => (open ? emit("open") : emit("close"));
const clear = (): void => {
  query.value = "";
  input()?.focus();
};

const loadSearchEngine = (): void => {
  failed.value = false;
  import("vaporpress/search")
    .then(async (tools) => ({ sections: await tools.loadSearch(), tools }))
    .then(
      (loaded) => {
        engine.value = loaded;
        runSearch();
      },
      () => {
        failed.value = true;
      },
    );
};

watch(
  () => props.open,
  async (open) => {
    if (!open) return;
    loadSearchEngine();
    if (bar.value?.closest("dialog")?.open === true) return;
    await nextTick();
    input()?.focus();
    input()?.select();
  },
);
</script>

<template>
  <JokiDialog :open="props.open" @update:open="setOpen">
    <JokiDialogContent class="search-dialog" has-title>
      <JokiCommand :items="results" @select="go">
        <form ref="bar" class="search-bar" @submit.prevent>
          <JokiDialogTitle as="label" for="search-input" title="Search docs">
            <svg class="search-icon" aria-hidden="true" viewBox="0 0 24 24">
              <circle cx="11" cy="11" r="7" />
              <path d="m20 20-4-4" />
            </svg>
            <span class="sr-only">Search docs</span>
          </JokiDialogTitle>
          <JokiCommandInput
            id="search-input"
            v-model="query"
            class="search-input"
            type="search"
            placeholder="Search capabilities, config keys, policies..."
            enterkeyhint="go"
            maxlength="64"
          />
          <span
            class="search-loading"
            :class="{ active: loading }"
            :role="loading ? 'status' : undefined"
            :aria-label="loading ? 'Loading search index' : undefined"
          />
          <button
            type="button"
            class="search-action"
            aria-label="Clear search"
            :disabled="query === ''"
            @click="clear"
          >
            Clear
          </button>
          <JokiDialogClose class="search-action" aria-label="Close search">Esc</JokiDialogClose>
        </form>

        <JokiCommandList as="ul" class="search-results" aria-label="Search results">
          <JokiCommandItem
            v-for="(result, index) in results"
            :key="result.id"
            as="li"
            class="result"
            :index="index"
          >
            <span class="result-titles">
              <span class="result-mark" aria-hidden="true">#</span>
              <span v-for="(title, part) in result.titlesHtml" :key="part" class="result-title">
                <span v-html="title" />
                <span class="result-sep" aria-hidden="true">/</span>
              </span>
              <span class="result-title main" v-html="result.titleHtml" />
            </span>
            <span class="result-path">{{ result.id }}</span>
          </JokiCommandItem>
        </JokiCommandList>

        <p v-if="failed" class="no-results">Search failed to load. Close and try again.</p>
        <JokiCommandEmpty v-else-if="query.trim() !== '' && searched" as="p" class="no-results">
          No matches for "<strong>{{ query }}</strong>"
        </JokiCommandEmpty>

        <div class="search-keys">
          <span><kbd>↑</kbd><kbd>↓</kbd> navigate</span>
          <span><kbd>↵</kbd> open</span>
          <span><kbd>esc</kbd> close</span>
        </div>
      </JokiCommand>
    </JokiDialogContent>
  </JokiDialog>
</template>

<style>
  :root:has(.search-dialog[open]) {
    overflow: hidden;
  }

  .search-dialog {
    flex-direction: column;
    gap: 0.75rem;
    width: min(100vw - 2rem, 42rem);
    max-width: none;
    height: min-content;
    max-height: calc(100vh - 4rem);
    margin: 4rem auto;
    padding: 0.9rem;
    overflow: visible;
    border: 1px solid color-mix(in oklch, var(--palette-brass-400) 35%, transparent);
    border-radius: var(--radius-size-l);
    background: var(--palette-ink-900);
    box-shadow: 0 24px 64px color-mix(in oklch, var(--palette-ink-950) 88%, transparent);
    color: var(--palette-slate-100);
    font-family: var(--font-family-sans);
  }

  .search-dialog[open] {
    display: flex;
  }

  .search-dialog::backdrop {
    background: color-mix(in oklch, var(--palette-ink-950) 78%, transparent);
    backdrop-filter: blur(4px);
  }

  .search-dialog :is(button, input) {
    color: inherit;
    font: inherit;
    background: none;
    border: 0;
  }

  .search-bar {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    min-height: 2.85rem;
    padding-inline: 0.75rem;
    border: 1px solid var(--palette-ink-600);
    border-radius: var(--radius-size-m);
    background: var(--palette-ink-950);
  }

  .search-bar:focus-within {
    border-color: var(--palette-radar-400);
  }

  .search-icon {
    width: 1.05rem;
    height: 1.05rem;
    fill: none;
    stroke: var(--palette-radar-400);
    stroke-width: 2;
    flex: none;
  }

  .search-input {
    flex: 1;
    min-width: 0;
    padding: 0.4rem 0.25rem;
    font-size: 0.95rem;
    outline: none;
  }

  .search-input::-webkit-search-cancel-button {
    display: none;
  }

  .search-input::placeholder {
    color: var(--palette-slate-500);
  }

  .search-action {
    padding: 0.25rem 0.5rem;
    border-radius: var(--radius-size-s);
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.72rem;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    cursor: pointer;
  }

  .search-action:not([disabled]):hover {
    color: var(--palette-slate-100);
    background: var(--palette-ink-800);
  }

  .search-action:disabled {
    opacity: 0.35;
    cursor: default;
  }

  .search-loading {
    flex: none;
    visibility: hidden;
    width: 1rem;
    height: 1rem;
    border: 2px solid var(--palette-ink-600);
    border-top-color: var(--palette-radar-400);
    border-radius: 50%;
  }

  .search-loading.active {
    visibility: visible;
    animation: rustarrr-spin 0.8s linear infinite;
  }

  @keyframes rustarrr-spin {
    to {
      transform: rotate(360deg);
    }
  }

  .search-results {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
    margin: 0;
    padding: 0;
    max-height: 24rem;
    overflow-y: auto;
    list-style: none;
  }

  .search-results:empty {
    display: none;
  }

  .result {
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
    padding: 0.65rem 0.75rem;
    border: 1px solid var(--palette-ink-700);
    border-radius: var(--radius-size-s);
    background: var(--palette-ink-800);
    cursor: pointer;
    font-size: 0.875rem;
  }

  .result[data-highlighted] {
    border-color: var(--palette-radar-400);
    background: color-mix(in oklch, var(--palette-radar-400) 10%, var(--palette-ink-800));
  }

  .result-titles {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.35rem;
  }

  .result-mark {
    color: var(--palette-copper-400);
    font-weight: 700;
  }

  .result-sep {
    color: var(--palette-slate-500);
    margin-left: 0.25rem;
  }

  .result-title.main {
    color: var(--palette-slate-100);
    font-weight: 500;
  }

  .result-path {
    color: var(--palette-slate-500);
    font-family: var(--font-family-mono);
    font-size: 0.75rem;
  }

  .search-dialog mark {
    padding-inline: 0.15rem;
    border-radius: 3px;
    background: var(--palette-radar-400);
    color: var(--palette-ink-950);
  }

  .no-results {
    margin: 0;
    padding: 1.5rem 1rem;
    border: 1px dashed var(--palette-ink-600);
    border-radius: var(--radius-size-s);
    color: var(--palette-slate-400);
    font-size: 0.875rem;
    text-align: center;
  }

  .search-keys {
    display: flex;
    flex-wrap: wrap;
    gap: 1rem;
    color: var(--palette-slate-500);
    font-size: 0.75rem;
  }

  .search-keys kbd {
    display: inline-block;
    margin-right: 0.2rem;
    padding: 0.1rem 0.35rem;
    border: 1px solid var(--palette-ink-600);
    border-radius: 4px;
    background: var(--palette-ink-800);
    color: var(--palette-slate-300);
    font-family: var(--font-family-mono);
  }

  @media (max-width: 640px) {
    .search-dialog {
      width: 100vw;
      height: 100vh;
      max-height: none;
      margin: 0;
      border: 0;
      border-radius: 0;
    }

    .search-keys {
      display: none;
    }
  }
</style>
