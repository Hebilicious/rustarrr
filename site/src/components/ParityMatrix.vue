<script setup lang="ts" vapor>
import { computed, ref } from "vue";
import rawMatrix from "../../../catalog/feature-parity.json";

type ParityStatus = "improved" | "supported" | "partial" | "out_of_scope";
type FilterStatus = "all" | ParityStatus;

interface ParityItem {
  readonly feature: string;
  readonly status: ParityStatus;
  readonly details: string;
}

interface ParityApp {
  readonly id: string;
  readonly name: string;
  readonly role: string;
  readonly items: readonly ParityItem[];
}

interface ParityData {
  readonly updatedAt: string;
  readonly apps: readonly ParityApp[];
}

const statusOrder: Readonly<Record<ParityStatus, number>> = {
  improved: 0,
  supported: 1,
  partial: 2,
  out_of_scope: 3,
};

const statusMeta: Readonly<Record<ParityStatus, { label: string; short: string; glyph: string }>> = {
  improved: { label: "Improved by design", short: "Improved", glyph: "✦" },
  supported: { label: "Supported", short: "Supported", glyph: "✓" },
  partial: { label: "Partial / not yet", short: "Partial", glyph: "◐" },
  out_of_scope: { label: "Out of scope", short: "Out of scope", glyph: "—" },
};

const matrix = rawMatrix as unknown as ParityData;

const sortedApps = matrix.apps.map((app) => ({
  ...app,
  items: [...app.items].sort((a, b) => statusOrder[a.status] - statusOrder[b.status]),
  readyCount: app.items.filter((i) => i.status === "improved" || i.status === "supported").length,
  totalCount: app.items.length,
}));

const allItems = sortedApps.flatMap((app) => app.items);
const totalCount = allItems.length;

const counts: Record<ParityStatus, number> = {
  improved: allItems.filter((i) => i.status === "improved").length,
  supported: allItems.filter((i) => i.status === "supported").length,
  partial: allItems.filter((i) => i.status === "partial").length,
  out_of_scope: allItems.filter((i) => i.status === "out_of_scope").length,
};

const filter = ref<FilterStatus>("all");

const filters: ReadonlyArray<{ id: FilterStatus; label: string; count: number }> = [
  { id: "all", label: "All", count: totalCount },
  { id: "improved", label: "Improved", count: counts.improved },
  { id: "supported", label: "Supported", count: counts.supported },
  { id: "partial", label: "Partial", count: counts.partial },
  { id: "out_of_scope", label: "Out of scope", count: counts.out_of_scope },
];

const visibleApps = computed(() =>
  sortedApps
    .map((app) => ({
      ...app,
      items: filter.value === "all" ? app.items : app.items.filter((item) => item.status === filter.value),
    }))
    .filter((app) => app.items.length > 0),
);

const pct = (count: number): string => `${((count / totalCount) * 100).toFixed(2)}%`;
</script>

<template>
  <section class="parity-root not-content" aria-label="Feature parity matrix">
    <div class="parity-summary">
      <div class="parity-bar" role="img" :aria-label="`${counts.improved} improved, ${counts.supported} supported, ${counts.partial} partial, ${counts.out_of_scope} out of scope`">
        <span class="seg improved" :style="{ width: pct(counts.improved) }" />
        <span class="seg supported" :style="{ width: pct(counts.supported) }" />
        <span class="seg partial" :style="{ width: pct(counts.partial) }" />
        <span class="seg out_of_scope" :style="{ width: pct(counts.out_of_scope) }" />
      </div>

      <div class="parity-filters" role="group" aria-label="Filter by status">
        <button
          v-for="item in filters"
          :key="item.id"
          type="button"
          class="parity-filter"
          :class="item.id"
          :aria-pressed="filter === item.id"
          @click="filter = item.id"
        >
          <span class="dot" aria-hidden="true" />
          <span class="filter-label">{{ item.label }}</span>
          <span class="filter-count">{{ item.count }}</span>
        </button>
      </div>

      <nav class="parity-jumps" aria-label="Jump to app">
        <a v-for="app in visibleApps" :key="app.id" :href="`#app-${app.id}`">
          {{ app.name }}
          <span>{{ app.readyCount }}/{{ app.totalCount }}</span>
        </a>
      </nav>
    </div>

    <div class="parity-apps">
      <section v-for="app in visibleApps" :key="app.id" :id="`app-${app.id}`" class="parity-card">
        <header class="parity-card-head">
          <div>
            <h2>{{ app.name }}</h2>
            <p class="parity-role">{{ app.role }}</p>
          </div>
          <span class="parity-ratio">{{ app.readyCount }} / {{ app.totalCount }} ready</span>
        </header>

        <ul class="parity-rows">
          <li v-for="item in app.items" :key="item.feature" class="parity-row">
            <div class="parity-copy">
              <h3>{{ item.feature }}</h3>
              <p>{{ item.details }}</p>
            </div>
            <span class="parity-badge" :class="item.status">
              <span aria-hidden="true">{{ statusMeta[item.status].glyph }}</span>
              {{ statusMeta[item.status].label }}
            </span>
          </li>
        </ul>
      </section>
    </div>
  </section>
</template>

<style>
.parity-root { margin: 28px 0 40px; display: grid; gap: 26px }
.parity-summary {
  background: #171716;
  border: 1px solid var(--line);
  border-radius: 14px;
  padding: 20px;
  display: grid;
  gap: 16px;
}
.parity-bar {
  display: flex;
  height: 10px;
  border-radius: 999px;
  overflow: hidden;
  gap: 2px;
  background: #0f0f0e;
}
.parity-bar .seg { display: block; height: 100%; border-radius: 999px }
.parity-bar .seg.improved { background: #ef6937 }
.parity-bar .seg.supported { background: #2ef2a2 }
.parity-bar .seg.partial { background: #f2bd52 }
.parity-bar .seg.out_of_scope { background: #5a5853 }
.parity-filters { display: flex; flex-wrap: wrap; gap: 8px }
.parity-filter {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 7px 12px;
  border-radius: 999px;
  border: 1px solid var(--line);
  background: #121211;
  color: #cfccc4;
  font-size: 13.5px;
  font-weight: 560;
  cursor: pointer;
  transition: border-color .15s, background .15s, color .15s;
}
.parity-filter:hover { border-color: #ffffff38; color: var(--paper) }
.parity-filter[aria-pressed="true"] { background: #ffffff14; border-color: #ffffff52; color: var(--paper) }
.parity-filter .dot { width: 8px; height: 8px; border-radius: 50%; flex: none; background: #cfccc4 }
.parity-filter.improved .dot { background: #ef6937 }
.parity-filter.supported .dot { background: #2ef2a2 }
.parity-filter.partial .dot { background: #f2bd52 }
.parity-filter.out_of_scope .dot { background: #77746d }
.parity-filter .filter-count {
  font-family: var(--font-family-mono);
  font-size: 12px;
  color: #a9a69f;
}
.parity-jumps {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 14px;
  padding-top: 12px;
  border-top: 1px solid var(--line);
  font-size: 13px;
}
.parity-jumps a {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: #c8c5bd;
  text-decoration: none;
}
.parity-jumps a:hover { color: #ff956a }
.parity-jumps a span {
  font-family: var(--font-family-mono);
  font-size: 11.5px;
  color: #9b9891;
}
.parity-apps { display: grid; gap: 22px }
.parity-card {
  background: #151514;
  border: 1px solid var(--line);
  border-radius: 14px;
  overflow: hidden;
  scroll-margin-top: calc(var(--nav-height) + 20px);
}
.parity-card-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  padding: 18px 22px;
  background: #1b1a19;
  border-bottom: 1px solid var(--line);
}
.parity-card-head h2 {
  margin: 0;
  font-size: 20px;
  font-weight: 640;
  letter-spacing: -.03em;
  color: var(--paper);
}
.parity-role {
  margin: 3px 0 0;
  font-size: 13px;
  color: #a8a59e;
}
.parity-ratio {
  font-family: var(--font-family-mono);
  font-size: 12px;
  color: #b7f2d6;
  background: #2ef2a214;
  border: 1px solid #2ef2a233;
  padding: 4px 10px;
  border-radius: 999px;
  white-space: nowrap;
}
.parity-rows { list-style: none; margin: 0; padding: 0 }
.parity-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: start;
  gap: 12px 20px;
  padding: 16px 22px;
  border-top: 1px solid var(--line);
}
.parity-row:first-child { border-top: 0 }
.parity-copy h3 {
  margin: 0;
  font-size: 15.5px;
  font-weight: 600;
  line-height: 1.35;
  color: var(--paper);
}
.parity-copy p {
  margin: 5px 0 0;
  font-size: 14px;
  line-height: 1.55;
  color: #b4b1aa;
}
.parity-badge {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 11px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 640;
  letter-spacing: .01em;
  white-space: nowrap;
  border: 1px solid transparent;
}
.parity-badge.improved {
  background: #ef693722;
  color: #ffa07a;
  border-color: #ef693755;
}
.parity-badge.supported {
  background: #2ef2a216;
  color: #8bf3c5;
  border-color: #2ef2a240;
}
.parity-badge.partial {
  background: #f2bd5218;
  color: #f8cf7a;
  border-color: #f2bd5245;
}
.parity-badge.out_of_scope {
  background: #ffffff0a;
  color: #b5b2aa;
  border-color: #ffffff1f;
}
@media (max-width: 640px) {
  .parity-summary { padding: 16px }
  .parity-card-head { padding: 15px 16px; flex-wrap: wrap }
  .parity-row { grid-template-columns: 1fr; gap: 10px; padding: 15px 16px }
  .parity-badge { justify-self: start }
}
</style>
