<script setup lang="ts" vapor>
import { ref } from "vue";
import keyArt from "../../assets/key-art.png?image";
import Mark from "../src/app/Mark.vue";
import { usePageBehaviors } from "../src/app/page-behaviors.ts";
import SearchButton from "../src/app/SearchButton.vue";
import SiteNav from "../src/app/SiteNav.vue";
import CatalogInspector from "../src/components/CatalogInspector.vue";
import RadarOverlay from "../src/components/RadarOverlay.vue";
import TelemetryPanel from "../src/components/TelemetryPanel.vue";
import { repositoryUrl } from "../src/lib/social.ts";

defineOptions({
  __page: {
    title: "rustarrr: one headless Rust daemon for your media stack",
    description:
      "Replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr with one headless Rust daemon on embedded SurrealDB 4.1, Rego policies, and AcidCat.",
    frontmatter: { layout: "home", titleTemplate: false },
    headings: [],
  },
});

const dockerCommand = [
  "docker run --rm -p 8080:8080 \\",
  "  -v rustarrr-data:/data \\",
  "  -e RUSTARRR_API_TOKEN=change-me \\",
  "  ghcr.io/hebilicious/rustarrr:latest",
].join("\n");

const copied = ref(false);
const copyDocker = async (): Promise<void> => {
  try {
    await navigator.clipboard.writeText(dockerCommand);
    copied.value = true;
    setTimeout(() => {
      copied.value = false;
    }, 1800);
  } catch {
    return;
  }
};

usePageBehaviors();
</script>

<template>
  <div class="home-page">
    <a class="skip-link" href="#main">Skip to content</a>

    <header class="home-nav">
      <div class="home-nav-inner">
        <SiteNav>
          <template #search><SearchButton /></template>
        </SiteNav>
      </div>
    </header>

    <main id="main" data-search>
      <section class="hero-band" aria-labelledby="hero-title">
        <div class="hero-stage" aria-hidden="true">
          <div class="hero-plate-wrap">
            <img
              class="hero-plate"
              v-bind="keyArt"
              alt=""
              fetchpriority="high"
            />
            <RadarOverlay />
            <div class="hero-scrim" />
          </div>
        </div>

        <div class="hero-inner">
          <div class="hero-copy">
            <p class="hero-eyebrow">
              <span class="hero-dot" aria-hidden="true" />
              Headless Rust daemon · SurrealDB 4.1 · AcidCat 0.35
            </p>
            <h1 id="hero-title">One binary for your <em>media stack</em>.</h1>
            <p class="hero-lede">
              Replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr. Embedded SurrealKV state, Rego release
              scoring, and one AcidCat catalog over CLI, MCP, HTTP, and Cap'n Proto. Jellyfin stays the player.
            </p>

            <div class="hero-actions">
              <a class="btn btn-primary" href="/docs/quick-start/">Quick start</a>
              <a class="btn btn-ghost" href="/docs/">Read the docs</a>
              <a class="btn btn-ghost" :href="repositoryUrl" target="_blank" rel="noopener noreferrer">GitHub</a>
            </div>

            <div class="hero-cmd copy-shell">
              <div class="hero-cmd-head">
                <span>Multi-arch container · amd64 | arm64</span>
                <button
                  type="button"
                  class="hero-cmd-copy"
                  :data-copied="copied ? '' : undefined"
                  @click="copyDocker"
                >
                  {{ copied ? "Copied" : "Copy" }}
                </button>
              </div>
              <pre><code>{{ dockerCommand }}</code></pre>
            </div>
          </div>

          <div class="hero-telemetry" aria-label="Measured Raspberry Pi 5 telemetry">
            <div class="telemetry-stat">
              <span class="telemetry-value accent">64.3 MiB</span>
              <span class="telemetry-label">Live Pi 5 RSS</span>
            </div>
            <div class="telemetry-stat">
              <span class="telemetry-value">&lt;= 0.53 s</span>
              <span class="telemetry-label">Warm start</span>
            </div>
            <div class="telemetry-stat">
              <span class="telemetry-value">0.60 MB/day</span>
              <span class="telemetry-label">Block-I/O writes</span>
            </div>
            <div class="telemetry-stat">
              <span class="telemetry-value">1 binary</span>
              <span class="telemetry-label">Replaces 5 *arr pods</span>
            </div>
          </div>
        </div>
      </section>

      <CatalogInspector />
      <TelemetryPanel />
    </main>

    <footer class="home-footer">
      <div class="home-footer-inner">
        <div class="footer-brand">
          <div class="footer-brand-row">
            <Mark :size="30" />
            <span>rustarrr</span>
          </div>
          <p class="footer-note">
            Clean-room MIT Rust daemon. No web UI, no transcoding. Built for people on the CLI and AI agents over MCP.
          </p>
        </div>

        <nav class="footer-cols" aria-label="Footer">
          <div>
            <p class="footer-heading">Documentation</p>
            <ul>
              <li><a href="/docs/">Overview</a></li>
              <li><a href="/docs/quick-start/">Quick start</a></li>
              <li><a href="/docs/capabilities/">Capabilities &amp; events</a></li>
              <li><a href="/docs/configuration/">Configuration</a></li>
              <li><a href="/docs/policies/">Rego policies</a></li>
              <li><a href="/docs/migration/">Migrating from *arr</a></li>
            </ul>
          </div>
          <div>
            <p class="footer-heading">Project &amp; Agents</p>
            <ul>
              <li><a :href="repositoryUrl" target="_blank" rel="noopener noreferrer">GitHub repository</a></li>
              <li><a href="/llms.txt">llms.txt</a></li>
              <li><a href="/llms-full.txt">llms-full.txt</a></li>
              <li><a href="/.well-known/mcp/server-card.json">MCP Server Card</a></li>
            </ul>
          </div>
        </nav>
      </div>
    </footer>
  </div>
</template>
