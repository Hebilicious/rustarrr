<script setup lang="ts" vapor>
import CopyButton from "./CopyButton.vue";

const prompt = `Migrate my library to rustarrr. Inspect running Radarr, Sonarr, Prowlarr and Bazarr instances read-only. Confirm which apps I use. Keep keys in local environment variables and never print secrets.

Back up settings. Create rustarrr.toml with the source URLs, existing media paths and a new persistent database. Set RUSTARRR_CONFIG and RUSTARRR_DB_PATH, unset RUSTARRR_URL and run rustarrr migrate import --dryRun.

Compare movie, series, profile and indexer counts with each app. Show warnings. Stop unless zeroLoss is true, nothing is missing and I approve.

Pause automatic grabs in the old apps, run rustarrr migrate import --dryRun=false and recheck counts. Ask before switching over. Then stop the old apps, start rustarrr with the same database and config, point a separate CLI at it with RUSTARRR_URL and RUSTARRR_TOKEN, run rustarrr health and test each indexer. Keep my old data for rollback.`;
</script>

<template>
  <div class="prompt-box">
    <div class="prompt-header">
      <svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
        <path d="M3 5l7 7-7 7M12 19h9"/>
      </svg>
      Migration prompt
    </div>
    <div class="prompt-text" tabindex="0" role="region" aria-label="Migration prompt">{{ prompt }}</div>
    <div class="prompt-footer">
      <CopyButton :text="prompt" label="Copy migration prompt" />
      <span>Review before import</span>
    </div>
  </div>
</template>

<style>
.prompt-box {
  min-width: 0;
  background: linear-gradient(120deg, #242321, #191918);
  box-shadow: 0 18px 60px #0003, inset 0 0 0 1px #ffffff24;
  border-radius: 14px;
  font-size: 16px;
  line-height: 1.55;
  overflow: hidden;
  --inset: clamp(18px, 3vw, 30px);
}
.prompt-header, .prompt-footer { display: flex; align-items: center; padding: 18px var(--inset); gap: 12px }
.prompt-header { font-weight: 600; border-bottom: 1px solid var(--line) }
.prompt-header svg { color: #ff8858 }
.prompt-text { color: #dad7d0; white-space: pre-line; padding: 22px var(--inset); max-height: 29rem; overflow: auto; scrollbar-color: #726d65 transparent; scrollbar-width: thin; outline-offset: -3px }
.prompt-footer { justify-content: space-between; border-top: 1px solid var(--line) }
.prompt-footer > span { font-size: 13px; color: var(--muted) }
.copy-action { position: relative; display: inline-flex; align-items: center; justify-content: center; gap: 10px; font-weight: 660 }
.copy-action:not(.compact) { min-height: 46px; min-width: 230px; border-radius: 7px; background: var(--orange); color: #17110b; padding: 10px 16px; font-size: 15px }
.copy-action:not(.compact):hover { background: #ff8e5f }
.copy-action[aria-label=Copied]:not(.compact) { background: var(--signal) }
.copy-action.compact { padding: 10px; color: #ccc9c1 }
.copy-action.compact:hover { color: var(--paper) }
.copy-action.compact span:not(.sr-only) { position: absolute; bottom: 100%; right: 0; color: #101010; background: var(--signal); padding: 4px 7px; border-radius: 5px; font-size: 13px; white-space: nowrap }
@media (max-width: 590px) {
  .prompt-text { max-height: 16rem }
  .prompt-footer > span { display: none }
  .prompt-footer button { width: 100% }
}
</style>
