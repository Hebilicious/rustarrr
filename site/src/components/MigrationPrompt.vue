<script setup lang="ts" vapor>
import CopyButton from "./CopyButton.vue";

const prompt = `Migrate my media stack to rustarrr safely. Do not change live services or delete data until I approve each gate.

1. Discover my setup (read-only)
- Detect how Radarr, Sonarr, Prowlarr, Bazarr, download clients (qBittorrent, Real-Debrid/rdt-client), FlareSolverr and Jellyfin run here: Docker / Compose, Kubernetes / Helm / Flux / ArgoCD (GitOps), systemd, VM / LXC, Unraid / TrueNAS or bare metal.
- Check for edge cases before planning: reverse proxies and URLBase path prefixes (e.g. /radarr), multiple instances of the same app (e.g. Radarr + Radarr 4K), container-vs-host mount paths, remote path mappings, UID/GID ownership, and whether downloads and media share one filesystem.
- Note importer limits up front: migrate import connects to one endpoint per app (stop and ask how to split or consolidate if I run duplicate Radarr/Sonarr instances), stores original media paths verbatim (so rustarrr must see those exact paths via matching mounts), and does not cover Usenet or Plex/Emby sync yet.
- Keep all API keys in local env vars or my existing secret manager; never print or commit secrets.

2. Back up & dry-run
- Back up every *arr config and database first. If this host or cluster is GitOps-managed, prepare declarative manifests rather than mutating live state imperatively.
- Create rustarrr.toml with matching mount paths, a fresh persistent database (RUSTARRR_DB_PATH), and each source URL including any URLBase. Export RUSTARRR_CONFIG (or pass --config) and unset RUSTARRR_URL.
- Run rustarrr migrate import --dryRun from the network, container or pod that can reach the old APIs.
- Compare movie, series, profile, custom format and indexer counts against every running app, verify imported paths resolve inside rustarrr's target runtime, and list all warnings or unmapped trackers/cookies. Stop unless zeroLoss is true, nothing is missing and I approve.

3. Import, cut over & verify
- Pause automatic grabs in the old apps while keeping their APIs up, run rustarrr migrate import --dryRun=false with the same RUSTARRR_CONFIG and RUSTARRR_DB_PATH, and verify counts with rustarrr library list, profile list and indexer list.
- Ask before switching servers. Then stop (do not delete) the old apps, start rustarrr serve with the same RUSTARRR_CONFIG (or --config), imported database, mounts and UID/GID, and point a separate CLI at it with RUSTARRR_URL and RUSTARRR_TOKEN (with RUSTARRR_DB_PATH unset).
- Run rustarrr health, test every indexer, run one search lookup and confirm Jellyfin connectivity. Keep old configs, volumes and databases intact for rollback.`;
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
