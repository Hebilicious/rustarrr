<script setup lang="ts" vapor>
import { computed, ref } from "vue";
import Mark from "../src/app/Mark.vue";
import { usePageBehaviors } from "../src/app/page-behaviors.ts";
import SearchButton from "../src/app/SearchButton.vue";
import SiteNav from "../src/app/SiteNav.vue";
import CopyButton from "../src/components/CopyButton.vue";
import MigrationPrompt from "../src/components/MigrationPrompt.vue";
import Optics from "../src/components/Optics.vue";
import { repositoryUrl } from "../src/lib/social.ts";

defineOptions({
  __page: {
    title: "rustarrr · Pick a title. Press play.",
    description: "Download movies, follow shows and get subtitles for anime from your terminal or AI assistant.",
    frontmatter: { layout: "home", titleTemplate: false },
    headings: [],
  },
});

const docker = `export RUSTARRR_API_TOKEN
[ -n "\${RUSTARRR_API_TOKEN:-}" ] ||
  RUSTARRR_API_TOKEN=$(openssl rand -hex 32)
mkdir -p media downloads data
docker run -d --name rustarrr \\
  -p 127.0.0.1:8080:8080 \\
  --user "$(id -u):$(id -g)" \\
  -v "$PWD/data:/data" \\
  -v "$PWD/media:/media" \\
  -v "$PWD/downloads:/downloads" \\
  -e RUSTARRR_DB_PATH=/data/rustarrr.db \\
  -e RUSTARRR_API_TOKEN \\
  -e RUSTARRR_LIBRARY_ROOT=/media \\
  -e RUSTARRR_DOWNLOAD_ROOT=/downloads \\
  -e RUSTARRR_META_PROXY=true \\
  -e RUSTARRR_BITTORRENT_ENABLED=true \\
  ghcr.io/hebilicious/rustarrr:latest`;
const journeys = [
  {
    title: "Find & grab a movie", art: "dunes", label: "Movie", guide: "/guides/downloading/",
    command: 'rustarrr find "Dune" --year 2021',
    detail: "Add the movie, compare releases and use rustarrr download grab to start the transfer.",
    result: "File verified · Jellyfin library refreshed",
  },
  {
    title: "Track a weekly anime", art: "sunset", label: "Anime", guide: "/guides/downloading/#follow-a-weekly-show",
    command: 'rustarrr library add --kind anime --titleId anilist:21 --name "One Piece" --profileId native-anime --monitored',
    detail: "Follow the series once. When a new episode airs, rustarrr looks for a release that meets your quality rules.",
    result: "Episode imported · English subtitles verified",
  },
  {
    title: "Ask Claude or Codex", art: "orbit", label: "AI assistant", guide: "/guides/agents/",
    command: "Find Dune from 2021, add it unmonitored and show me the best 1080p copy. Ask before downloading.",
    detail: "I looked it up with title.find, added it unmonitored via library.add and compared copies with download.releases. Grab the 1080p Blu-ray?",
    result: "1080p Blu-ray · Waiting for your approval",
  },
  {
    title: "Instant debrid stream", art: "sea", label: "Stream", guide: "/guides/downloading/#stream-without-importing",
    command: "rustarrr stream find --titleId tt1160419",
    detail: "Check your Stremio addons for a cached link. Open it in your player without waiting for a local download.",
    result: "Cached stream found · Ready to play",
  },
];
const selected = ref(0);
const journey = computed(() => journeys[selected.value]);
usePageBehaviors();
</script>

<template>
  <div class="home-page">
    <a class="skip-link" href="#main">Skip to content</a>
    <header class="home-nav">
      <SiteNav><template #search><SearchButton /></template></SiteNav>
    </header>
    <main id="main" data-search>
      <section class="hero" aria-labelledby="hero-title">
        <div class="wrap hero-inner">
          <div class="hero-copy">
            <p class="eyebrow"><i aria-hidden="true"></i>Self-hosted media automation</p>
            <h1 id="hero-title">Pick a title.<br><em>Press play.</em></h1>
            <p class="hero-lede">
              Download movies, shows and anime from your terminal or AI assistant with one small headless app that replaces Radarr, Sonarr, Prowlarr, Bazarr and rdt-client.
            </p>
            <div class="hero-actions">
              <a class="btn primary" href="/guides/">Get started <span aria-hidden="true">→</span></a>
              <a class="btn secondary" href="/guides/migrate/">Migrate from *arr</a>
            </div>
            <div class="docker-command">
              <span aria-hidden="true">$</span>
              <code>docker run <span>…</span> ghcr.io/hebilicious/rustarrr</code>
              <CopyButton :text="docker" label="Copy Docker command" compact />
            </div>
          </div>
          <Optics />
        </div>
      </section>

      <div class="spec">
        <div class="wrap spec-inner">
          <div>
            <svg viewBox="0 0 36 36" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
              <rect x="7" y="7" width="22" height="22" rx="3"/><path d="M13 13h10v10H13zM12 3v4m6-4v4m6-4v4M12 29v4m6-4v4m6-4v4M3 12h4m-4 6h4m-4 6h4m22-12h4m-4 6h4m-4 6h4"/>
            </svg>
            <p><strong>~65 MB RAM</strong>vs. ~1 GB across five apps</p>
          </div>
          <div>
            <svg viewBox="0 0 36 36" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
              <path d="M6 27a14 14 0 1 1 24 0M7 19H4m6-8L8 9m10 0V6m11 13h3M18 22l9-10"/><circle cx="18" cy="22" r="2.5"/>
            </svg>
            <p><strong>Sub-second startup</strong>Warm start on a Raspberry Pi 5</p>
          </div>
          <div>
            <svg viewBox="0 0 36 36" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
              <rect x="3" y="6" width="30" height="24" rx="4"/><path d="m9 13 5 5-5 5m9 0h8"/>
            </svg>
            <p><strong>CLI &amp; AI agents</strong>Works with Claude and Codex via MCP</p>
          </div>
        </div>
      </div>

      <section id="how-it-works" class="wrap feature">
        <div>
          <p class="eyebrow"><i aria-hidden="true"></i>How it works</p>
          <h2>Choose what <br>to <em>watch.</em></h2>
          <div class="choices">
            <button v-for="(item, index) in journeys" :key="item.title" :aria-pressed="selected === index" @click="selected = index">
              <small aria-hidden="true">0{{ index + 1 }}</small>{{ item.title }}<span aria-hidden="true">→</span>
            </button>
          </div>
        </div>
        <section class="sample" aria-label="Example" aria-live="polite">
          <div class="still">
            <img
              v-for="(item, index) in journeys"
              :key="item.art"
              :src="'/' + item.art + '.webp'"
              alt=""
              loading="eager"
              decoding="async"
              :class="['still-art', { active: selected === index }]"
            />
            <span>{{ journey.label }}</span><span>0{{ selected + 1 }} / 04</span>
          </div>
          <div class="example-text">
            <div class="example-line">
              <code v-if="selected !== 2"><span>$</span> {{ journey.command }}</code>
              <q v-else>{{ journey.command }}</q>
              <CopyButton :text="journey.command" label="Copy example" compact/>
            </div>
            <p>{{ journey.detail }}</p>
            <div class="example-result"><span>{{ journey.result }}</span><a :href="journey.guide">Guide ↗</a></div>
          </div>
        </section>
      </section>

      <section id="migration">
        <div class="wrap feature">
          <div>
            <p class="eyebrow"><i aria-hidden="true"></i>Migrate from *arr</p>
            <h2>Keep your <br><em>library.</em></h2>
            <p class="migration-copy">Paste the prompt into Claude Code, Codex or Cursor. Check your titles, profiles and indexers before you switch.</p>
            <a class="manual" href="/guides/migrate/">Follow the manual guide <span aria-hidden="true">→</span></a>
          </div>
          <MigrationPrompt/>
        </div>
      </section>
    </main>
    <footer class="wrap home-footer">
      <a class="site-brand" href="/"><Mark :size="28"/>rustarrr</a>
      <a href="/docs/">Docs</a>
      <a href="/guides/">Guides</a>
      <a href="/reference/">Reference</a>
      <a href="/llms.txt">llms.txt</a>
      <a :href="repositoryUrl">GitHub ↗</a>
    </footer>
  </div>
</template>
