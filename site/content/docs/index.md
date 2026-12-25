---
title: Overview
description: One headless Rust daemon replacing Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr on embedded SurrealDB 4.1.
---

`rustarrr` replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr with one headless Rust binary. It stores library state and graph lineage in embedded SurrealDB 4.1 (`surrealkv://`), evaluates release scoring in Rego (`regorus`), and exposes one AcidCat 0.35 catalog over CLI, MCP, HTTP, and Cap'n Proto.

Jellyfin stays the player. `rustarrr` has no web UI and does not transcode or remux video files.

## Single-process architecture

<svg class="arch-diagram" viewBox="0 0 940 356" role="img" aria-label="Single-process rustarrr architecture diagram">
  <defs>
    <marker id="arrow-radar" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
      <path d="M0 1 L10 5 L0 9 Z" fill="#2ef2a2" />
    </marker>
    <marker id="arrow-copper" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
      <path d="M0 1 L10 5 L0 9 Z" fill="#ef6937" />
    </marker>
  </defs>

  <rect x="20" y="34" width="168" height="284" rx="10" fill="#0f1622" stroke="#d4a64a" stroke-opacity="0.45" />
  <text x="38" y="64" fill="#e5c470" font-family="monospace" font-size="12" font-weight="700">CLIENTS</text>
  <rect x="36" y="84" width="136" height="38" rx="6" fill="#090d14" stroke="#233044" />
  <text x="48" y="108" fill="#eef3f8" font-family="monospace" font-size="12">CLI (rustarrr)</text>
  <rect x="36" y="136" width="136" height="38" rx="6" fill="#090d14" stroke="#233044" />
  <text x="48" y="160" fill="#eef3f8" font-family="monospace" font-size="12">AI Agents (MCP)</text>
  <rect x="36" y="188" width="136" height="38" rx="6" fill="#090d14" stroke="#233044" />
  <text x="48" y="212" fill="#eef3f8" font-family="monospace" font-size="12">HTTP /api</text>
  <rect x="36" y="240" width="136" height="38" rx="6" fill="#090d14" stroke="#233044" />
  <text x="48" y="264" fill="#eef3f8" font-family="monospace" font-size="12">Cap'n Proto</text>

  <line x1="188" y1="176" x2="254" y2="176" stroke="#2ef2a2" stroke-width="2" marker-end="url(#arrow-radar)" />
  <text x="194" y="163" fill="#2ef2a2" font-family="monospace" font-size="10">1 catalog</text>

  <rect x="264" y="22" width="444" height="310" rx="12" fill="#0f1622" stroke="#2ef2a2" stroke-opacity="0.65" stroke-width="1.5" />
  <text x="284" y="50" fill="#2ef2a2" font-family="monospace" font-size="13" font-weight="700">RUSTARRR DAEMON (SINGLE PROCESS)</text>

  <rect x="284" y="68" width="194" height="58" rx="6" fill="#090d14" stroke="#233044" />
  <text x="298" y="92" fill="#eef3f8" font-family="monospace" font-size="12" font-weight="700">Indexers &amp; Metadata</text>
  <text x="298" y="112" fill="#9fb0c4" font-family="monospace" font-size="11">Torznab + Cardigann v12</text>

  <rect x="494" y="68" width="194" height="58" rx="6" fill="#090d14" stroke="#233044" />
  <text x="508" y="92" fill="#eef3f8" font-family="monospace" font-size="12" font-weight="700">Parser + Rego</text>
  <text x="508" y="112" fill="#9fb0c4" font-family="monospace" font-size="11">regorus + mediaprobe</text>

  <rect x="284" y="142" width="194" height="58" rx="6" fill="#090d14" stroke="#233044" />
  <text x="298" y="166" fill="#eef3f8" font-family="monospace" font-size="12" font-weight="700">Downloads &amp; Streams</text>
  <text x="298" y="186" fill="#9fb0c4" font-family="monospace" font-size="11">RD, librqbit, qBit, addons</text>

  <rect x="494" y="142" width="194" height="58" rx="6" fill="#090d14" stroke="#233044" />
  <text x="508" y="166" fill="#eef3f8" font-family="monospace" font-size="12" font-weight="700">Import &amp; Subtitles</text>
  <text x="508" y="186" fill="#9fb0c4" font-family="monospace" font-size="11">crc-turbo + script guard</text>

  <rect x="284" y="218" width="404" height="90" rx="8" fill="#05080d" stroke="#ef6937" stroke-opacity="0.7" />
  <text x="302" y="246" fill="#ff9a73" font-family="monospace" font-size="12" font-weight="700">Embedded SurrealDB 4.1 (surrealkv://)</text>
  <text x="302" y="269" fill="#c7d3e0" font-family="monospace" font-size="11">SCHEMAFULL tables + RELATE lineage + BM25 FTS</text>
  <text x="302" y="291" fill="#2ef2a2" font-family="monospace" font-size="11">Atomic event_log commit -&gt; LIVE SELECT fanout</text>

  <line x1="708" y1="176" x2="758" y2="176" stroke="#ef6937" stroke-width="2" marker-end="url(#arrow-copper)" />

  <rect x="768" y="88" width="152" height="176" rx="10" fill="#0f1622" stroke="#d4a64a" stroke-opacity="0.45" />
  <text x="786" y="118" fill="#e5c470" font-family="monospace" font-size="12" font-weight="700">PLAYBACK</text>
  <text x="786" y="152" fill="#eef3f8" font-family="monospace" font-size="14" font-weight="700">Jellyfin</text>
  <text x="786" y="178" fill="#9fb0c4" font-family="monospace" font-size="11">Targeted rescan</text>
  <text x="786" y="198" fill="#9fb0c4" font-family="monospace" font-size="11">Item ID lookup</text>
  <text x="786" y="218" fill="#9fb0c4" font-family="monospace" font-size="11">4-place delete</text>
</svg>

## What it handles

- **Indexers and metadata:** Torznab and runtime-fetched Cardigann v12 YAML definitions with per-indexer backoff and optional external FlareSolverr. Metadata uses Radarr proxy, SkyHook, and AniList-first anime resolution with Fribb/XEM cross-IDs, or direct TMDB/TVDB/AniList keys.
- **Parsing and scoring:** Clean-room release parser verified against live Radarr and Sonarr oracles, Rego (`regorus`) scoring with built-in `native_trash` and `native_seadex_anime` packs, `mediaprobe` inspection of existing files for upgrades, and Radarr/Sonarr custom format compilation.
- **Downloads and streams:** Native Real-Debrid with pre-download payload checks and automatic DMCA (`infringing`) reroute to BitTorrent, built-in `librqbit` (move-and-clean default), optional external qBittorrent, and Stremio addon discovery via `stream.find`.
- **Import, delete, and subtitles:** Verified single-file and pack import (`crc-turbo`) with Jellyfin provider-ID folder naming and targeted rescan. `library.remove` clears database records, files on disk, Jellyfin items, and active downloads together. Subtitles check actual language scripts, repair Windows-874 encoding, extract embedded text tracks, sync by cues or audio FFT (`symphonia` and `rustfft`), translate via an LLM when missing, and emit `library.ready`.

## Measured on Raspberry Pi 5

| Measure | 5 legacy `*arr` apps (excluding PostgreSQL) | `rustarrr` |
| --- | --- | --- |
| Containers | 5 (plus PostgreSQL) | 1 |
| Idle memory | ~940 MiB | `64.3 MiB` live RSS (`36.62 MiB` `store_bench`) |
| Peak shadow sync | n/a | `65.3 MiB` `VmHWM` (`5.27 s` across 6 indexers) |
| Warm start | n/a | `<= 0.53 s` to listening |
| Block-I/O writes | n/a | `0.60 MB/day` (5-day `store_bench` on 30-day DB) |
| Interfaces | 4 REST dialects + polling | CLI, MCP, HTTP, Cap'n Proto + `LIVE SELECT` |

## Next steps

- [Quick start](/docs/quick-start/) starts the container or binary and connects your first client.
- [Capabilities & events](/docs/capabilities/) documents all 29 AcidCat capabilities and 8 events.
- [Migrating from *arr](/docs/migration/) imports existing Radarr, Sonarr, Prowlarr, and Bazarr state with shadow comparison before cutover.
