<script setup lang="ts" vapor>
const legacyApps = [
  { name: "Radarr", mib: 233, role: "Movies" },
  { name: "Sonarr", mib: 207, role: "Series & anime" },
  { name: "Bazarr", mib: 200, role: "Subtitles" },
  { name: "Prowlarr", mib: 182, role: "Indexers" },
  { name: "rdt-client", mib: 117, role: "Real-Debrid" },
] as const;

const maxMib = 940;
</script>

<template>
  <section class="home-section" aria-labelledby="telemetry-title">
    <div class="section-header">
      <div>
        <p class="section-eyebrow">02 · Verified ARM64 Raspberry Pi 5 telemetry</p>
        <h2 id="telemetry-title">5 containers collapse into 1 binary</h2>
        <p class="section-lede">
          Measured on an 8 GiB Raspberry Pi 5 (Linux 6.18, XFS). Embedded SurrealDB 4.1
          (<code>surrealkv://</code>) replaces five separate runtimes and their external database without sacrificing
          graph lineage or live events.
        </p>
      </div>
      <a class="section-link" href="/docs/">Read architecture overview →</a>
    </div>

    <div class="telemetry-grid">
      <div class="panel legacy-panel">
        <div class="panel-head">
          <span class="panel-tag">Legacy *arr stack</span>
          <span class="panel-total">~940 MiB</span>
        </div>
        <p class="panel-sub">5 containers (excluding PostgreSQL) · 4 REST dialects + polling</p>

        <ul class="stack-bars">
          <li v-for="app in legacyApps" :key="app.name" class="bar-row">
            <div class="bar-label">
              <span class="bar-name">{{ app.name }}</span>
              <span class="bar-role">{{ app.role }}</span>
            </div>
            <div class="bar-track" aria-hidden="true">
              <span class="bar-fill legacy" :style="{ width: `${Math.round((app.mib / maxMib) * 100)}%` }" />
            </div>
            <span class="bar-value">~{{ app.mib }} MiB</span>
          </li>
        </ul>
      </div>

      <div class="panel rustarrr-panel">
        <div class="panel-head">
          <span class="panel-tag active">rustarrr daemon</span>
          <span class="panel-total active">64.3 MiB</span>
        </div>
        <p class="panel-sub">1 headless binary · embedded SurrealKV · LIVE SELECT events</p>

        <div class="bar-row featured">
          <div class="bar-label">
            <span class="bar-name">Live shadow RSS</span>
            <span class="bar-role">Idle VmRSS on Pi 5</span>
          </div>
          <div class="bar-track" aria-hidden="true">
            <span class="bar-fill active" :style="{ width: `${Math.max(7, Math.round((64.3 / maxMib) * 100))}%` }" />
          </div>
          <span class="bar-value active">64.3 MiB</span>
        </div>

        <dl class="instrument-metrics">
          <div>
            <dt>Peak shadow VmHWM</dt>
            <dd class="metric-val">65.3 MiB</dd>
            <dd class="metric-note">6-indexer live sync in 5.27 s</dd>
          </div>
          <div>
            <dt>Warm startup</dt>
            <dd class="metric-val">&lt;= 0.53 s</dd>
            <dd class="metric-note">Container start to listening</dd>
          </div>
          <div>
            <dt>Flash writes</dt>
            <dd class="metric-val">0.60 MB/day</dd>
            <dd class="metric-note">5-day store_bench on 30d DB</dd>
          </div>
          <div>
            <dt>Store idle RSS</dt>
            <dd class="metric-val">36.62 MiB</dd>
            <dd class="metric-note">Embedded surrealkv:// benchmark</dd>
          </div>
        </dl>
      </div>
    </div>
  </section>
</template>

<style scoped>
  .telemetry-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 1.25rem;
  }

  @media (max-width: 860px) {
    .telemetry-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  .panel {
    padding: 1.35rem 1.4rem;
    border: 1px solid color-mix(in oklch, var(--palette-brass-400) 24%, transparent);
    border-radius: var(--radius-size-m);
    background: var(--palette-ink-950);
  }

  .rustarrr-panel {
    border-color: color-mix(in oklch, var(--palette-radar-400) 42%, transparent);
    background:
      radial-gradient(ellipse 80% 50% at 100% 0%, color-mix(in oklch, var(--palette-radar-400) 7%, transparent), transparent 65%),
      var(--palette-ink-950);
  }

  .panel-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 1rem;
  }

  .panel-tag {
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.74rem;
    font-weight: 700;
    letter-spacing: var(--font-tracking-label);
    text-transform: uppercase;
  }

  .panel-tag.active {
    color: var(--palette-radar-400);
  }

  .panel-total {
    color: var(--palette-copper-300);
    font-family: var(--font-family-display);
    font-size: 1.75rem;
    font-weight: 700;
    letter-spacing: -0.025em;
  }

  .panel-total.active {
    color: var(--palette-radar-400);
  }

  .panel-sub {
    margin: 0.35rem 0 1.25rem;
    color: var(--palette-slate-400);
    font-size: 0.84rem;
  }

  .stack-bars {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 0.85rem;
  }

  .bar-row {
    display: grid;
    grid-template-columns: 9rem minmax(0, 1fr) 5.5rem;
    align-items: center;
    gap: 0.75rem;
  }

  @media (max-width: 480px) {
    .bar-row {
      grid-template-columns: 7rem minmax(0, 1fr) 4.8rem;
      gap: 0.5rem;
    }
  }

  .bar-row.featured {
    padding: 0.85rem;
    border: 1px solid color-mix(in oklch, var(--palette-radar-400) 28%, transparent);
    border-radius: var(--radius-size-s);
    background: var(--palette-ink-900);
  }

  .bar-label {
    display: flex;
    flex-direction: column;
  }

  .bar-name {
    color: var(--palette-slate-100);
    font-size: 0.86rem;
    font-weight: 500;
  }

  .bar-role {
    color: var(--palette-slate-500);
    font-size: 0.72rem;
  }

  .bar-track {
    height: 0.65rem;
    border-radius: 999px;
    background: var(--palette-ink-800);
    overflow: hidden;
  }

  .bar-fill {
    display: block;
    height: 100%;
    border-radius: 999px;
  }

  .bar-fill.legacy {
    background: linear-gradient(90deg, var(--palette-copper-700), var(--palette-copper-400));
  }

  .bar-fill.active {
    background: linear-gradient(90deg, var(--palette-radar-600), var(--palette-radar-400));
    box-shadow: 0 0 12px color-mix(in oklch, var(--palette-radar-400) 60%, transparent);
  }

  .bar-value {
    text-align: right;
    color: var(--palette-slate-300);
    font-family: var(--font-family-mono);
    font-size: 0.82rem;
    white-space: nowrap;
  }

  .bar-value.active {
    color: var(--palette-radar-200);
    font-weight: 700;
  }

  .instrument-metrics {
    margin: 1.15rem 0 0;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 0.85rem;
  }

  .instrument-metrics > div {
    padding: 0.8rem 0.9rem;
    border: 1px solid var(--palette-ink-700);
    border-radius: var(--radius-size-s);
    background: var(--palette-ink-900);
  }

  .instrument-metrics dt {
    color: var(--palette-slate-400);
    font-family: var(--font-family-label);
    font-size: 0.68rem;
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }

  .instrument-metrics dd.metric-val {
    margin: 0.25rem 0 0.15rem;
    color: var(--palette-slate-100);
    font-family: var(--font-family-display);
    font-size: 1.2rem;
    font-weight: 700;
  }

  .instrument-metrics dd.metric-note {
    margin: 0;
    color: var(--palette-slate-500);
    font-size: 0.74rem;
    line-height: 1.35;
  }
</style>
