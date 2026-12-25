<script setup lang="ts" vapor>
import { computed } from "vue";
import { useRoute } from "vue-router";
import { repositoryUrl } from "../lib/social.ts";
import Mark from "./Mark.vue";

const links = [
  { href: "/docs/", label: "Docs" },
  { href: "/docs/capabilities/", label: "Capabilities" },
  { href: repositoryUrl, label: "GitHub" },
] as const;

const route = useRoute();
const isCurrent = computed(() => (href: string) => {
  if (!href.startsWith("/")) return false;
  if (href === "/docs/") return route.path.startsWith("/docs/") && !route.path.startsWith("/docs/capabilities/");
  return route.path.startsWith(href);
});
const isExternal = (href: string): boolean => href.startsWith("http");
</script>

<template>
  <div class="site-nav">
    <a class="site-brand" href="/" aria-label="rustarrr home">
      <Mark :size="30" />
      <span class="site-brand-name">rustarrr</span>
    </a>
    <div class="site-search"><slot name="search" /></div>
    <nav class="site-links" aria-label="Primary">
      <a
        v-for="link in links"
        :key="link.href"
        :href="link.href"
        :aria-current="isCurrent(link.href) ? 'page' : undefined"
        :target="isExternal(link.href) ? '_blank' : undefined"
        :rel="isExternal(link.href) ? 'noopener noreferrer' : undefined"
      >
        <span>{{ link.label }}</span>
      </a>
    </nav>
  </div>
</template>

<style scoped>
  .site-nav {
    display: flex;
    align-items: center;
    gap: clamp(0.5rem, 2vw, 1.5rem);
    flex: 1;
    min-width: 0;
    height: 100%;
  }

  .site-brand {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 0.6rem;
    color: var(--palette-slate-100);
    text-decoration: none;
    font-family: var(--font-family-display);
    font-size: 1.15rem;
    font-weight: 700;
    letter-spacing: -0.02em;
  }

  .site-search {
    flex: 1;
    display: flex;
    justify-content: center;
    min-width: 0;
  }

  .site-links {
    display: flex;
    flex: none;
    align-items: center;
    gap: clamp(0.75rem, 2vw, 1.5rem);
    font-family: var(--font-family-label);
    font-size: 0.8125rem;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }

  .site-links a {
    position: relative;
    padding-block: 0.25rem;
    color: var(--palette-slate-400);
    text-decoration: none;
    white-space: nowrap;
    transition: color 0.16s ease;
  }

  .site-links a:hover,
  .site-links a[aria-current="page"] {
    color: var(--palette-slate-100);
  }

  .site-links a[aria-current="page"]::after {
    content: "";
    position: absolute;
    inset: auto 0 -0.25rem;
    height: 2px;
    background: var(--palette-radar-400);
    box-shadow: 0 0 10px color-mix(in oklch, var(--palette-radar-400) 70%, transparent);
  }

  @media (max-width: 640px) {
    .site-brand-name {
      font-size: 0.96rem;
    }

    .site-links {
      gap: 0.55rem;
      font-size: 0.7rem;
      letter-spacing: 0.04em;
    }

    .site-links a:last-child {
      display: none;
    }
  }
</style>
