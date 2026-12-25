<script setup lang="ts" vapor>
import { JokiTabs, JokiTabsList, JokiTabsPanel, JokiTabsTab } from "joki-ui";
import { computed, ref } from "vue";
import { data as catalog } from "./catalog.data.ts";

const selectedId = ref(catalog.showcase[0]?.id ?? "title.find");
const active = computed(
  () => catalog.showcase.find((item) => item.id === selectedId.value) ?? catalog.showcase[0],
);

const surfaces = [
  { id: "cli", label: "CLI", note: "Local or forwarded via RUSTARRR_URL and RUSTARRR_TOKEN" },
  { id: "mcp", label: "MCP", note: "Stdio (rustarrr mcp) or Streamable HTTP (POST /mcp)" },
  { id: "http", label: "HTTP", note: "Bearer token auth at POST /api/capabilities/<id>" },
  { id: "capnp", label: "Cap'n Proto", note: "Binary RPC enabled with rustarrr serve --capnpPort 9000" },
] as const;

const snippetFor = (surfaceId: (typeof surfaces)[number]["id"]): string => {
  const cap = active.value;
  if (cap === undefined) return "";
  return cap.snippets[surfaceId];
};
</script>

<template>
  <section class="home-section" aria-labelledby="catalog-title">
    <div class="section-header">
      <div>
        <p class="section-eyebrow">01 · AcidCat 0.35 contract</p>
        <h2 id="catalog-title">One catalog, four interfaces</h2>
        <p class="section-lede">
          All {{ catalog.capabilityCount }} capabilities ({{ catalog.remoteCapabilityCount }} remote plus
          {{ catalog.cliOnlyCapabilityCount }} CLI-only) and {{ catalog.eventCount }} live events are generated from
          <code>catalog/rustarrr.acidcat.json</code>. Validation, scopes, and tagged failures stay identical everywhere.
        </p>
      </div>
      <a class="section-link" href="/docs/capabilities/">Inspect all {{ catalog.capabilityCount }} capabilities →</a>
    </div>

    <div class="inspector-grid">
      <div class="cap-selector" role="listbox" aria-label="Featured capabilities">
        <button
          v-for="cap in catalog.showcase"
          :key="cap.id"
          type="button"
          class="cap-item"
          role="option"
          :aria-selected="cap.id === selectedId"
          @click="selectedId = cap.id"
        >
          <span class="cap-id">{{ cap.id }}</span>
          <span class="cap-scope">{{ cap.access }}</span>
        </button>
      </div>

      <div v-if="active" class="cap-stage">
        <div class="cap-meta">
          <div class="cap-meta-top">
            <h3 class="cap-active-id">{{ active.id }}</h3>
            <div class="cap-badges">
              <span class="badge scope">{{ active.access }}</span>
              <span
                v-for="hint in active.hints"
                :key="hint"
                class="badge"
                :class="hint === 'destructive' ? 'danger' : 'radar'"
              >
                {{ hint }}
              </span>
            </div>
          </div>
          <p class="cap-desc">{{ active.description }}</p>
          <div class="cap-failures">
            <span class="cap-failures-label">Failure tags</span>
            <code v-for="tag in active.failures" :key="tag" class="failure-pill">{{ tag }}</code>
          </div>
        </div>

        <JokiTabs default-value="cli" class="surface-tabs-root">
          <JokiTabsList class="surface-tablist" aria-label="Protocol surfaces">
            <JokiTabsTab
              v-for="surface in surfaces"
              :key="surface.id"
              :value="surface.id"
              class="surface-tab"
            >
              {{ surface.label }}
            </JokiTabsTab>
          </JokiTabsList>

          <JokiTabsPanel
            v-for="surface in surfaces"
            :key="surface.id"
            :value="surface.id"
            class="surface-panel"
          >
            <p class="surface-note">{{ surface.note }}</p>
            <div class="surface-code" v-html="snippetFor(surface.id)" />
          </JokiTabsPanel>
        </JokiTabs>
      </div>
    </div>
  </section>
</template>

<style scoped>
  .inspector-grid {
    display: grid;
    grid-template-columns: 18rem minmax(0, 1fr);
    gap: 1rem;
    align-items: start;
  }

  @media (max-width: 860px) {
    .inspector-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  .cap-selector {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  @media (max-width: 860px) {
    .cap-selector {
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(min(13.5rem, 100%), 1fr));
    }
  }

  .cap-item {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.35rem 0.6rem;
    min-width: 0;
    width: 100%;
    padding: 0.72rem 0.85rem;
    border: 1px solid color-mix(in oklch, var(--palette-brass-400) 22%, transparent);
    border-radius: var(--radius-size-s);
    background: var(--palette-ink-800);
    color: var(--palette-slate-300);
    text-align: left;
    cursor: pointer;
    transition: border-color 0.14s ease, background-color 0.14s ease;
  }

  .cap-item:hover {
    border-color: color-mix(in oklch, var(--palette-brass-400) 55%, transparent);
    color: var(--palette-slate-100);
  }

  .cap-item[aria-selected="true"] {
    border-color: var(--palette-radar-400);
    background: linear-gradient(
      90deg,
      color-mix(in oklch, var(--palette-radar-400) 14%, var(--palette-ink-800)),
      var(--palette-ink-800)
    );
    color: var(--palette-slate-100);
  }

  .cap-id {
    font-family: var(--font-family-mono);
    font-size: 0.84rem;
    font-weight: 500;
  }

  .cap-scope {
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.66rem;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }

  .cap-stage {
    min-width: 0;
    border: 1px solid color-mix(in oklch, var(--palette-brass-400) 30%, transparent);
    border-radius: var(--radius-size-m);
    background: var(--palette-ink-950);
    overflow: hidden;
  }

  .cap-meta {
    padding: 1.15rem 1.25rem;
    border-bottom: 1px solid color-mix(in oklch, var(--palette-brass-400) 20%, transparent);
    background: var(--palette-ink-900);
  }

  .cap-meta-top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.6rem;
  }

  .cap-active-id {
    margin: 0;
    color: var(--palette-slate-100);
    font-family: var(--font-family-mono);
    font-size: 1.12rem;
    font-weight: 700;
  }

  .cap-badges {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
  }

  .badge {
    padding: 0.16rem 0.52rem;
    border-radius: 999px;
    font-family: var(--font-family-label);
    font-size: 0.68rem;
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }

  .badge.scope {
    border: 1px solid color-mix(in oklch, var(--palette-cyan-400) 45%, transparent);
    background: color-mix(in oklch, var(--palette-cyan-400) 12%, transparent);
    color: var(--palette-cyan-300);
  }

  .badge.radar {
    border: 1px solid color-mix(in oklch, var(--palette-radar-400) 45%, transparent);
    background: color-mix(in oklch, var(--palette-radar-400) 12%, transparent);
    color: var(--palette-radar-200);
  }

  .badge.danger {
    border: 1px solid color-mix(in oklch, var(--palette-copper-400) 55%, transparent);
    background: color-mix(in oklch, var(--palette-copper-500) 18%, transparent);
    color: var(--palette-copper-300);
  }

  .cap-desc {
    margin: 0.7rem 0 0;
    color: var(--palette-slate-300);
    font-size: 0.92rem;
    line-height: 1.55;
  }

  .cap-failures {
    margin-top: 0.85rem;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.45rem;
  }

  .cap-failures-label {
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.68rem;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .failure-pill {
    padding: 0.12rem 0.45rem;
    border: 1px solid var(--palette-ink-600);
    border-radius: 4px;
    background: var(--palette-ink-950);
    color: var(--palette-brass-200);
    font-family: var(--font-family-mono);
    font-size: 0.75rem;
  }

  .surface-tablist {
    display: flex;
    flex-wrap: wrap;
    border-bottom: 1px solid color-mix(in oklch, var(--palette-brass-400) 20%, transparent);
    background: var(--palette-ink-800);
  }

  .surface-tab {
    flex: 1 1 6rem;
    padding: 0.72rem 1rem;
    border: 0;
    border-bottom: 2px solid transparent;
    background: transparent;
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.76rem;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    cursor: pointer;
    transition: color 0.14s ease, border-color 0.14s ease, background-color 0.14s ease;
  }

  .surface-tab:hover {
    color: var(--palette-slate-100);
  }

  .surface-tab[aria-selected="true"] {
    border-bottom-color: var(--palette-radar-400);
    background: var(--palette-ink-950);
    color: var(--palette-radar-200);
  }

  .surface-panel {
    padding: 1rem 1.25rem 1.25rem;
  }

  .surface-panel[hidden] {
    display: none;
  }

  .surface-note {
    margin: 0 0 0.75rem;
    color: var(--palette-slate-400);
    font-size: 0.82rem;
  }

  .surface-code {
    overflow-x: auto;
    padding: 0.9rem 1rem;
    border: 1px solid var(--palette-ink-700);
    border-radius: var(--radius-size-s);
    background: var(--palette-ink-925);
    font-size: 0.84rem;
    line-height: 1.62;
  }
</style>
