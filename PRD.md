# PRD: rustarrr

Status: ready for implementation, started 2026-11-14, updated 2026-12-24; standalone repository `Hebilicious/rustarrr` (starts private, published later). Owner: the user. Kept up to date as decisions are made: findings in "Background", choices in "Decisions", what is still unknown in "Open questions".

rustarrr is one headless Rust program that replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr. It is built natively on SurrealDB 4.1 (embedded `surrealkv://` by default, or server `ws://`), evaluates release scoring and lifecycle policies with Rego (`regorus`), has no web UI, and is driven by agents and people through a CLI, HTTP, Cap'n Proto, and MCP server made from one AcidCat catalog. It tells a media server (Jellyfin) about what it files; it does not play anything.

## Problem

A traditional `*arr` media stack runs five to six programs in separate containers, each with its own runtime, web UI, and database (~940 MiB working set combined on an 8 GiB Raspberry Pi 5: Radarr ~233 MiB, Sonarr ~207 MiB, Prowlarr ~182 MiB, Bazarr ~200 MiB, rdt-client ~117 MiB, plus a shared PostgreSQL instance). When media is driven primarily by AI agents and CLI rather than browser UIs, those apps also force an integration layer to paper over four API dialects, polling loops, release-push workarounds, subtitle quality failures, and Real-Debrid DMCA fallbacks.

## Goals

1. **One program.** One Rust binary and one pod replace Radarr, Sonarr, Prowlarr, Bazarr, and rdt-client, plus the media-automation glue usually built around them.
2. **Small.** Under 80 MiB idle and 200 MiB while searching and importing on an ARM64 SBC (Raspberry Pi 5 target).
3. **Agent first.** Every action is a typed capability with a schema, served as MCP tools, CLI commands, HTTP, and Cap'n Proto from one AcidCat catalog; every change of state is a durable event an agent can subscribe to. No polling.
4. **As good at choosing as the apps it replaces.** The same release picked as Sonarr and Radarr would pick, for the same profiles, on real feeds (Quality bar).
5. **A media server stays the player.** rustarrr files and names media the way Jellyfin reads it, and tells Jellyfin to rescan; Jellyfin and TV/Kodi/native players keep serving and playing it.
6. **Fits hybrid streaming.** Exposes unified search and stream discovery (`title.find` with `inLibrary`, `monitored`, and `streamable`; `stream.find`; `library.*`; `download.*`) for native streaming clients.

## Non-goals

- A web UI. Media servers are where people browse; agents and the CLI are where things are asked for. AcidCat's WebMCP binding can be added later if a page is ever wanted.
- Playing media, transcoding, or replacing Jellyfin or Kodi.
- MP4-to-Matroska remuxing on import.
- Usenet in v1. Music (Lidarr) and books.
- Solving Cloudflare in-process. Browser solvers peak near 1 GiB; rustarrr calls an optional external FlareSolverr-compatible solver only for indexers configured to require one, and prefers indexers that don't.
- A runtime WASM plugin host in v1. Extension traits stay narrow and pure-DTO so an optional `wasmtime` host can be added post-public without a core rewrite.

## Background

### Prior art (updated 2026-12-20)

- **[Scryer](https://github.com/scryer-media/scryer)** (Rust, GPL-3.0, 621★, v0.23.3): single Rust binary replacing Sonarr, Radarr, Seerr, and Bazarr, with SQLite/PostgreSQL, embedded web UI, GraphQL, built-in MCP, WASM plugins (`wasmtime`), Rego scoring/lifecycle rules (`regorus`), first-party Cardigann v12 plugin, multi-source anime (AniDB/AniList/MAL + filler/canon), and pure-Rust media probing. Doesn't fit as a drop-in (GPL-3.0, web UI/GraphQL rather than AcidCat, no SurrealDB, no native Real-Debrid, no R7c plays cache, no `stream.find`, no Thai subtitle guard/translation or RD DMCA fallback), but we adopt its best ideas cleanly plus its Apache-2.0 **[`mediaprobe`](https://github.com/scryer-media/mediaprobe)** crate.
- **[HolyArrs](https://github.com/HolyArrs/HolyArrs)** (Go + Svelte, SQLite, AGPL-3.0, 3,776★, v1.4.9): single ~16 MB container replacing Sonarr, Radarr, Lidarr, Bazarr, Prowlarr, and Seerr, with 11 custom indexers and old-app import. Still Go + web UI, no Cardigann YAML engine, no Real-Debrid, no built-in BitTorrent, no MCP/AcidCat.
- **[cellarr](https://github.com/poiley/cellarr)** (Rust, SQLite, ~29k LOC): clean-room differential-oracle rewrite of Radarr + Sonarr in Rust. Its parity docs catalogue concrete Sonarr/Radarr oracle traps we design for from day 1: app-specific `QualitySource` enum indices (e.g., index 7 is `blurayRaw` in Sonarr vs `WEB-DL` in Radarr), implementation-grouped Custom Format boolean algebra (OR within an implementation for non-required conditions, AND across implementations; required conditions pure AND), case-insensitive regex `ReleaseGroupSpecification`, first-class `ReleaseType` (`Single Episode` / `Season Pack` / `Multi-Episode`), resolution-only anime quality (`[1080p]` → `HDTV-1080p`), and Torznab 301 → `magnet:` redirects.
- **Other 2026 unified stacks:** [Cinephage](https://github.com/Cinephage/Cinephage) (TypeScript/SvelteKit, GPL-3.0, 988★), [Mydia](https://github.com/getmydia/mydia) (Elixir, AGPL-3.0, 823★), [Replacearr](https://github.com/replacearr/replacearr) (Go, MIT, native Cardigann YAML), [Decypharr](https://github.com/sirrobot01/decypharr) (Go, MIT, 956★, multi-debrid gateway).
- **Live oracles:** Running Radarr 7.0.3, Sonarr 4.0.20, Prowlarr 3.1.0, and Bazarr act as black-box API oracles (configured via environment variables at collection time). rustarrr is written fresh against their behaviour, never ported from their code. Prowlarr's indexer definitions (Cardigann YAML, [Prowlarr/Indexers](https://github.com/Prowlarr/Indexers)) describe ~500 sites declaratively and are fetched as data, never bundled.
- **Permissive Rust building blocks (verified 2026-12-23):** `acid-cat-core` 0.35.0 (MIT), `surrealdb` 4.1.2 (BSL 1.1, pure-Rust `kv-surrealkv`), `regorus` 0.15.0 (Apache-2.0, Rego policy engine), `schematic` 0.21.3 (MIT, typed layered TOML/YAML/JSON + env config and deterministic JSON Schema export), `mediaprobe` 0.4.1 (Apache-2.0, pure-Rust media container/HDR/DV/track prober), `librqbit` 9.1.0 (Apache-2.0, BitTorrent client library), `crc-turbo` (verified moves), `symphonia` + `rustfft` (audio/VAD subtitle sync, replacing unmaintained 2019 `alass-core`).

### AcidCat in Rust

Done (`acid-cat-core` 0.35.0 on crates.io): AcidCat's Rust core serves CLI, MCP, HTTP, and Cap'n Proto bindings, events, access scopes, and output views, and passes `acid-cat conform` in the AcidCat repository. Milestone 1 is done; rustarrr builds directly on `acid-cat-core` 0.35.0.

## Architecture

```
 AI Agents (MCP) ──┐                        Single process, one Tokio runtime
 People (CLI) ─────┤  MCP/CLI/HTTP/Cap'nP   ┌──────────────────────────────────────────────────────┐
 TV Concierge ─────┤  from one catalog ───▶ │ rustarrr                                             │
 Streaming App ────┘                        │  catalog: titles, seasons, episodes, anime mappings  │
                                            │  indexers: Torznab + Cardigann v12 engine ──▶ sites  │
                                            │     └─ optional FlareSolverr-compatible solver       │
                                            │  parser + Rego policy engine (regorus):              │
                                            │     scoring (CFs/TRaSH/SeaDex) + lifecycle rules     │
                                            │  downloads: Real-Debrid (+ DMCA→BT fallback),        │
                                            │     librqbit built-in (+ plays cache), or qBittorrent│
                                            │  import: mediaprobe + crc-turbo stage/verify/commit  │
                                            │     ──▶ media library (move+clean default / hardlink)│
                                            │  subtitles: providers, script/encoding guard,        │
                                            │     embedded extract, cue/audio sync, LLM translate  │
                                            │  streams: addons + debrid cache                      │
                                            │  storage: SurrealDB 4.1 (surrealkv:// or ws://)      │
                                            │     graph RELATE + DEFINE EVENT + LIVE SELECT ──▶    │
                                            │     AcidCat events (durable state precedes fanout)   │
                                            └───────────────┬──────────────────────────────────────┘
                                                            │ rescan, item lookup, delete
                                                            ▼
                                                        Jellyfin ──▶ TVs, Kodis, native players
```

Dependencies point inward toward domain and policy: pure crates (`rustarrr-domain`, `rustarrr-parse`, `rustarrr-policy`, subtitle-check) have zero I/O or database dependencies so unit, property, and oracle tests run in seconds. Extension boundaries (`Indexer`, `DownloadClient`, `SubtitleProvider`, `MetadataSource`, `MediaServer`) are narrow, serializable DTO traits so an optional `wasmtime` plugin host can plug in post-public without changing the core.

### Storage

`rustarrr-store` ships **SurrealDB 4.1** (`surrealdb::engine::any`, pure-Rust `kv-surrealkv` — no C++ RocksDB) as its unified data and event layer, passing both ARM64 Raspberry Pi 5 storage gates after the Milestone 3/Wave 4 SurrealKV and binary-size optimizations:

- **Schemaful core + nested documents:** `SCHEMAFULL` tables (`title`, `season`, `episode`, `release`, `download`, `media_file`, `subtitle_file`, `indexer`, `profile`, `rule_pack`, `event_log`) store rich nested structures (parsed release fields, per-rule Rego score breakdowns, rejection reasons, `mediaprobe` stream maps) directly.
- **Lineage & provenance queries:**
  - `title -> has_season -> season -> has_episode -> episode -> backed_by -> media_file -> has_subtitle -> subtitle_file`
  - `release -> evaluated_for { score, matched_rules, rejections } -> title|episode`
  - `release -> grabbed_as -> download -> imported_as -> media_file`
  - "Why did this release win?", "which subtitles are missing or failed for aired episodes?", and "what 4 places must `library.remove` clean?" stay encapsulated behind `rustarrr-store`'s public methods (`grab_provenance`, `missing_subtitles_for_aired_episodes`, `delete_targets`).
- **Durable state precedes live fanout:** State mutations and their durable `event_log` records commit atomically before `LIVE SELECT` + `DEFINE EVENT` fanout into AcidCat's event subscriptions with cursor recovery across restarts.
- **Full-Text Search:** `DEFINE ANALYZER` + `FULLTEXT ... BM25` indexes over titles, aliases, anime synonyms, and history.
- **Target storage backend:** Embedded `surrealkv://` is the production default on Raspberry Pi 5 (`block_cache_capacity=16M`, `max_memtable_size=8M`, `vlog_max_file_size=16M`, `wal_preallocation=false`, lean `surrealdb-engine-local` features `fulltext` + `search`, `protocol-ws` opt-in, and `[profile.release]` `opt-level = "z"` + `lto = "thin"` + `strip = "symbols"`). Measured with `store_bench` (using `record_release_evaluations_batch`), this configuration achieves **36.62 MiB** idle RSS and **0.60 MB/day** kernel block-I/O writes (see [Storage benchmark (ARM64 Pi 5)](#storage-benchmark-arm64-pi-5)). Remote `ws://` remains supported behind the optional `protocol-ws` feature.

## Decisions

| Date | Decision | Why |
|---|---|---|
| 2026-11-14 | One Rust program for the whole stack, headless | Memory, one pod, no unused web UIs |
| 2026-11-14 | CLI, MCP, HTTP, and Cap'n Proto from one AcidCat catalog | Single typed contract via `acid-cat-core` 0.35.0 |
| 2026-11-14 | Connects to Jellyfin, doesn't replace it | Media server stays the player |
| 2026-11-14 | Written fresh and hill-climbed against live apps; no code ported | Clean-room Rust; live apps are black-box oracles, never GPL source |
| 2026-11-14 | Metadata sources configurable; proxy default | No TVDB subscriber key required by default |
| 2026-11-14 | BitTorrent built in (`librqbit`), external qBittorrent optional | One fewer pod by default; qBittorrent remains supported |
| 2026-11-14 | SurrealDB's BSL 1.1 accepted | Only restricts offering SurrealDB as a hosted database service |
| 2026-11-14 | Optional external Cloudflare solver only | Browser solvers peak near 1 GiB; disabled by default |
| 2026-12-20 | Standalone repository (`Hebilicious/rustarrr`, starts private, public later) | Clean `main`/PR workflow, zero Copybara ceremony, strict privacy boundary; private cluster manifests/secrets stay in the homelab repo |
| 2026-12-20 | Embrace SurrealDB 4.1 natively; drop upfront SQLite backend | Leverage graph `RELATE`, `LIVE SELECT`, `DEFINE EVENT`, full-text search, and embedded→server parity; keep Milestone 3 Pi benchmark as the validation gate |
| 2026-12-20 | Rego (`regorus`, Apache-2.0) for scoring & lifecycle policies | Unifies release scoring (Sonarr/Radarr CFs + TRaSH/SeaDex compiled to Rego) and lifecycle policies (plays-cache eviction, cleanup) in one inspectable language |
| 2026-12-20 | DTO-clean native Rust traits in v1; optional `wasmtime` plugin host post-public | Keeps Pi binary/RAM/startup lean while Cardigann YAML and Rego already handle the volatile parts; leaves a zero-rewrite seam for third-party WASM plugins later |
| 2026-12-20 | Adopt Scryer's best ideas cleanly (`mediaprobe`, multi-source anime, crash-safe `crc-turbo` ops, durable-before-fanout, modern audio sync) | Pure-Rust bounded-I/O probing, stronger anime accuracy, crash safety, and drops unmaintained 2019 `alass-core`; strictly clean-room / Apache-2.0 crates only |
| 2026-12-20 | Include production hardening (configurable move/no-seed default, subtitle guard/extract/translate, RD DMCA→BT fallback, anime guards, 4-place delete, readiness event); skip MP4→MKV remux | Covers real-world failure modes proven in daily use without legacy player workarounds |
| 2026-12-20 | Trigger SQLite WAL + FTS5 storage fallback for Raspberry Pi 5 target after SurrealDB 4.1.2 ARM64 benchmark failed both gates | Both embedded `surrealkv://` (76.4 MiB idle RSS, 185.6 MB/day kernel block-I/O writes) and `ws://` server (227.6 MiB combined idle RSS, 187.7 MB/day writes) missed the `< 40 MiB` RSS and `< 50 MB/day` write targets on Raspberry Pi 5 XFS storage (see Storage benchmark below) |
| 2026-12-20 | Keep native embedded SurrealDB 4.1.2 (`surrealkv://`) as production Pi 5 storage; cancel SQLite fallback | After exposing `wal_preallocation=false` in `surrealdb-kvs-surrealkv`, gating unused `surrealdb-engine-local` features and `protocol-ws`, bounding default SurrealKV caches (`16M/8M/16M`), adding `record_release_evaluations_batch` (used in `store_bench`), and tuning `[profile.release]` (`opt-level = "z"`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`), the ARM64 Pi 5 XFS `store_bench` re-benchmark measured **36.62 MiB** idle RSS (< 40 MiB), **0.60 MB/day** `write_bytes` (< 50 MB/day; 308× reduction), and **27.36 MiB** binary size (down from 104 MiB) |
| 2026-12-21 | Shift left from legacy `*arr` quirks to outcome-based native parsing and dialect-free Rego scoring (`RARR-25`) | Stop fabricating `HDTV-1080p` / `SDTV` for unknown sources or resolutions (`QualitySource::Unknown` / `Resolution::Unknown`), resolve trusted anime simulcast groups to `web_dl` via Rego `source_overrides`, unify scoring onto dialect-free canonical vocabulary (`NativeQualityProfile`, `ScoringMode::NativeAttributeWeighted`, `ProperUpgradePolicy::SameGroupOrHigherScore`, `MultiSeasonPolicy`), replace `-10000` CF hacks with named `custom_rejections` in built-in `native_trash` / `native_seadex_anime` packs, and classify intentional outcome deviations separately from regressions in oracle and shadow diffs |
| 2026-12-21 | Enforce pre-download payload verification, AniList-first anime metadata, `mediaprobe` ground-truth upgrades, and batched evaluation writes (`RARR-26`, `RARR-27`) | Reject malware traps, archive-only torrents, zero-video samples, and mismatched season packs before download (`DownloadFailureCause::InvalidPayload`, terminal without RD→BT reroute); resolve `MediaKind::Anime` AniList-first with SkyHook fallback and Fribb/XEM cross-ID preservation; derive `ExistingRelease` from persisted `MediaFile` + `MediaProbeSummary` ground truth; and wire `Store::record_release_evaluations_batch` across `rustarrr-app` (`shadow.rs`, `download.releases`, `download.grab`) |
| 2026-12-23 | Adopt `schematic` 0.21.3 layered config + schema, external qBittorrent payload verification, batch pack import + Jellyfin provider-ID/TVDB naming, 4K/UHD + audio-vs-subtitle parsing, and autonomous daemon loops (`RARR-28`, `RARR-29`, `RARR-30`, `RARR-31`) | Replace ad-hoc env parsing with typed, strictly validated layered TOML/YAML/JSON + env config (`RUSTARRR_CONFIG` / `--config`) with redacted secret `Debug` and deterministic `catalog/rustarrr.config.schema.json`; verify external qBittorrent `.torrent` and paused magnet payloads before starting transfer; import season/multi-season packs cleanly with Jellyfin `[tvdbid-X]`/`[tmdbid-Y]` tags and AniList→TVDB cour mapping; separate audio vs subtitle languages and preserve movie UHD/BR-DISK resolutions; and run cancellable state-machine background loops in `daemon.serve` (RSS/shadow sync, auto-import, auto-subtitles → `library.ready`, deduped `episode.aired`) |
| 2026-12-24 | Replace the fixed two-week shadow window with outcome-driven verification on newly aired weekly episodes plus manual download and 4-place delete tests; skip redundant DDL migrations on warm boot (`RARR-34`) | Shadow parity is proven faster and more directly by checking newly aired episodes of active weekly series and exercising manual download + 4-place delete end to end; persisting `schema_migration:current` and hydrating indexers concurrently avoids re-running applied DDL scripts and serial indexer setup on warm boot |

## Requirements

### Capabilities (the catalog)

| Capability | Does |
|---|---|
| `title.find` | One search over films and series; each match says `inLibrary`, `monitored`, and `streamable` |
| `title.get` | A title with its seasons, episodes, files, subtitles, canon/filler flags, and history |
| `library.add` | Keep it: monitor a title (film, series, or selected seasons) with a profile; search now or on the next feed |
| `library.list`, `library.status`, `library.remove`, `library.import` | The library; detailed per-file subtitle/audio status; 4-place delete (DB, file, Jellyfin, active/unimported download); manual import |
| `download.list`, `download.releases`, `download.grab`, `download.magnet`, `download.cancel` | Downloads, releases found for a title/season/episode with scores and rejections, grab one, add a magnet |
| `stream.find` | Cached debrid links for a title or episode, with quality, audio, and size |
| `indexer.add`, `indexer.list`, `indexer.test`, `indexer.search` | Indexers by definition name; raw search |
| `subtitle.find`, `subtitle.get`, `subtitle.sync`, `subtitle.check` | Subtitles for a file, per language; sync, verify script/timing, extract embedded, or translate |
| `profile.list`, `profile.set`, `policy.list`, `policy.set` | Quality profiles, custom formats, and Rego scoring/lifecycle rules |
| `health.get` | What is wrong, each with its cause (indexer backed off, solver down, RD refusal, full disk) |

| Event | When |
|---|---|
| `release.grabbed` | A release was sent to a download client, with its Rego/CF score breakdown and why it won |
| `download.progressed`, `download.completed`, `download.failed` | A download moved, finished, failed, or fell back from Real-Debrid to BitTorrent |
| `library.imported` | A file was verified and filed in the library |
| `library.ready` | A newly imported file's required subtitles passed the subtitle guard (drives readiness notification) |
| `episode.aired` | A monitored episode aired; `searchStarted` is `true` only when the monitor holds the target reservation and attempts a live indexer search (`false` in shadow mode, without indexers or a download backend, when all indexers are backed off, when a download or concurrent acquisition is pending, or if search setup fails) |
| `health.changed` | A health check changed |

### Behaviour

| # | Requirement |
|---|---|
| R1 | Release parsing gives accurate title, year, season(s), episodes, `ReleaseType` (`Single Episode` / `Season Pack` / `Multi-Episode`), quality, source, codec, HDR/DV, audio, group, and separated audio vs subtitle languages across real feeds and generated variants — parsing 4K/UHD tokens, preserving movie UHD BR-DISK resolution, parsing unknown sources/resolutions honestly (`Unknown` rather than fabricating `HDTV-1080p` / `SDTV`), and supporting multi-season packs (`S01-S03`), while tracking intentional outcome-based deviations separately from regressions against Radarr/Sonarr oracles |
| R2 | Quality profiles, cutoffs, upgrades, custom formats, and lifecycle policies evaluate through `regorus` (Rego) on a dialect-free canonical vocabulary (`NativeQualityProfile` with `NativeAttributeWeighted` scoring, `SameGroupOrHigherScore` PROPER upgrades, `MultiSeasonPolicy`, built-in `native_trash` / `native_seadex_anime` packs with named `custom_rejections` and trusted anime `source_overrides`, plus `mediaprobe` ground-truth `ExistingRelease` upgrades). Imported legacy Radarr/Sonarr CFs remain supported faithfully; each grab and shadow cycle persists candidate evaluations atomically in SurrealDB via `record_release_evaluations_batch` |
| R3 | Autonomous `daemon.serve` background loops modeled as explicit cancellable state machines: periodic RSS feed sync (default 15m, one request per indexer shared across films/series/anime, evaluating and grabbing best accepted upgrades) or periodic read-only shadow cycles when `shadow_mode` is enabled; single-flight auto-import on `download.completed` (single file + batch pack); reactive auto-subtitles on `library.imported` (plus startup/truncation reconciliation) driving `library.ready`; and periodic aired-episode monitoring (default 30m) emitting durably deduped `episode.aired` events (with `searchStarted` reflecting whether search ran) and triggering search/grab in non-shadow mode when acquisition prerequisites (indexers and a download backend) are met and the aired episode remains unbacked and unqueued |
| R4 | Cardigann v12 definitions from Prowlarr/Indexers run unchanged as fetched data: search paths, CSS selectors, filters, login, categories; Torznab for anything else, handling `/download` 301 → `magnet:` redirects and `<guid>`/`infohash` magnets |
| R5 | A failing indexer backs off exponentially and reports why; one slow or blocked indexer never delays the others |
| R6 | An indexer can name a FlareSolverr-compatible solver; it is never called for others, and its clearance cookie is reused until refused |
| R7 | Real-Debrid natively: add a magnet or `.torrent`, verify torrent/RD file lists pre-download against `PayloadExpectation` (rejecting malware traps, archive-only, zero-video, and mismatched packs as terminal `InvalidPayload` without rerouting), pick playable video files, wait for cache, and download over HTTPS. On DMCA refusal (`infringing`), automatically reroute that exact release to BitTorrent, while never rerouting stalled `magnet_conversion` or `InvalidPayload` |
| R7b | BitTorrent built in (`librqbit`): magnets and `.torrent` files, configurable listen port and speed limits. Seeding policy is configurable: **move-and-remove at ratio 0 by default**, or hardlink + seed to a target ratio when configured. External qBittorrent remains supported via its Web API with pre-download payload verification for `.torrent` files and paused magnets (deselecting non-matching files and deleting rejected payloads before transfer) |
| R7c | Watch while it downloads from `librqbit`: sequential piece priority for the file being played, bandwidth priority over background downloads, and a capped plays folder (20 GiB default) managed by Rego lifecycle policy (oldest-watched evicted first, never the last-watched play or a kept title; from [torrential](https://github.com/nexxeln/torrential)) |
| R8 | Crash-safe single-file and batch season/multi-season pack import (stage → `crc-turbo` verify → atomic commit → durable log → consolidated Jellyfin rescan → source cleanup), moving and removing downloads by default or hardlinking when configured; Jellyfin naming with optional provider-ID folder tags enabled by default (`Title (Year) [tmdbid-X]/Title (Year).ext`, `Show [tvdbid-Y]/Season 01/Show - S01E01.ext`) and AniList→TVDB cour mapping via Fribb/XEM; pure-Rust `mediaprobe` (bounded byte/I/O budget) for container/codec/HDR/DV/track probing |
| R9 | After import, Jellyfin rescans that path only and rustarrr records Jellyfin's item IDs. `library.remove --deleteFiles` cleans all 4 places (DB, library file, Jellyfin entry, active/unimported download). Once subtitles pass the guard, `library.ready` fires for notifications |
| R10 | Subtitles: configurable wanted languages (e.g., English and Thai, plus Japanese for anime) saved as `.<lang>.srt` beside the file. Full subtitle guard pipeline: verify actual script share (never trust upload language tags), repair mis-decoded codepages (e.g., Windows-874 read as Windows-1252), validate English against the video's embedded English text track (cached on disk to avoid repeated network-share scans), extract full-dialogue embedded text tracks (never forced, signs/songs, commentary, or PGS/VobSub) as fallback, align cues (cue-to-cue plus pure-Rust audio/VAD FFT sync via `symphonia` + `rustfft` when no reference track exists), and translate missing wanted languages from English line-by-line via configurable LLM fallback |
| R11 | Anime: AniList-first multi-source metadata and mapping (AniList primary with SkyHook/TVDB fallback + AniDB/MAL/TMDB via XEM/Fribb `anime-lists`), split-cours, multi-season packs, absolute numbering, canon/filler flags, **aired-count guard** (refuse releases numbered past metadata `aired` count), and native Rego rejection of Japanese-subtitle-only (`japanese_sub_only`) releases |
| R11b | Configurable metadata sources cached in SurrealDB: proxy default (Radarr proxy for movies, SkyHook for series, AniList-first with SkyHook fallback + Fribb/XEM for anime), or TVDB/TMDB/AniList/AniDB directly with keys; one source chain per kind with fallback |
| R12 | Imports current state from Radarr 7.x, Sonarr 4.x, Prowlarr 3.x, and Bazarr through their APIs: titles, profiles, custom formats (compiled to Rego), indexers, history, blocklist |
| R13 | Shadow mode: runs beside existing apps, evaluates real feeds with `mediaprobe` ground-truth `ExistingRelease` and decides without grabbing, persisting evaluations via `record_release_evaluations_batch` and classifying intentional outcome improvements (`honest_anime_source`, `multi_season_pack`, `mediaprobe_ground_truth`, `clean_rego_rejection`, `payload_rejected`, `aired_guard_rejected`) separately from regressions |
| R14 | Restarts lose nothing and configuration fails fast: durable state commits before live event fanout; grabs, downloads, imports, subtitle jobs, and deduped `episode.aired` tracking resume cleanly from SurrealDB; layered TOML/YAML/JSON (`RUSTARRR_CONFIG` / `--config`) + env config powered by `schematic` 0.21.3 enforces strict validation, redacted secret `Debug`, and a deterministic committed JSON Schema (`catalog/rustarrr.config.schema.json`, printable via `--print-config-schema`) |

### Packaging & Deployment

Publishes multi-arch (`linux/arm64` + `linux/amd64`) container images built in CI and pinned by digest, with all environment-specific paths, ports, volumes, and secrets injected by the deployment repo (e.g., Kubernetes manifests + OpenBao in the operator's homelab repository).

## Quality bar

| Measure | Target |
|---|---|
| Parser parity | ≥ 99.5% of the corpus parses as live Radarr 7.0.3 or Sonarr 4.0.20 `parse` API answers; every remaining difference listed and accepted |
| Decision parity | Outcome-driven shadow verification across newly aired episodes of active weekly series plus manual download and 4-place delete verification: the same pick as Sonarr or Radarr, or an intentional outcome-based improvement the user prefers |
| Memory (ARM64 Pi 5) | Under 80 MiB idle, under 200 MiB during a feed sync with an import and a subtitle search |
| Start | Serving in under 2 s, no Chrome, no runtime warm-up |
| Feed sync | All configured indexers in under 60 s; host I/O pressure unchanged while it runs |
| Agents | Catalog passes `acid-cat check --strict` with deterministic code-to-JSON parity; every capability and event passes `Session`, CLI, MCP (`checkMcpSkills`), HTTP, and Cap'n Proto client tests |
| Data | No title, file, or history lost in the import from existing apps (counts compared) |
| Storage | With a realistic library and a month of history: SurrealDB embedded (`surrealkv://`) under 40 MiB RSS and under 50 MB/day written to flash/SD. Above either, measure SurrealDB server (`ws://`); build a SQLite fallback only if both fail |

### Storage benchmark (ARM64 Pi 5)

**Verdict:** Optimized embedded SurrealDB 4.1.2 (`surrealkv://`, `opt-level = "z"`) **passes both Raspberry Pi 5 storage gates**: **36.62 MiB** idle RSS (target `< 40 MiB`; down 52% from 76.42 MiB baseline) and **0.60 MB/day** block-I/O `write_bytes` (target `< 50 MB/day`; a **308× reduction** from 185.60 MB/day baseline), with a **27.36 MiB** stripped `aarch64` binary (down 74% from 104 MiB) and `0` errors across all runs. Native embedded SurrealDB 4.1.2 stays the production backend and the SQLite fallback contingency is closed.

**Hardware & methodology:** Measured on a Raspberry Pi 5 (ARM64, 4 cores, 8 GiB RAM, 4 KiB pages, Linux 6.18, `local-path` XFS storage; baseline load average 1.22–2.91, optimized re-benchmark load average 2.02–3.06) with stripped release `aarch64` builds of [`store_bench`](crates/rustarrr-store/examples/store_bench.rs) (`surrealdb` 4.1.2 / `surrealkv` 1.4.0). Daily storage writes are measured using the Linux kernel `/proc/<pid>/io` `write_bytes` counter as a block-I/O write proxy (bytes submitted by the kernel block layer for pages dirtied by the process, not direct SD/flash controller NAND wear telemetry).

- **Baseline + 30-day history (`--phase seed --scale full`):** 200 titles (100 movies, 70 series, 30 anime), 200 seasons, 2,000 episodes, 500 baseline media files + 500 subtitles, plus 30 days of synthetic activity (96 evaluated releases/day, 8 grabs/day, 32 download progress updates/day, 8 imports/day, 16 verified subtitle upserts/day triggering `DEFINE EVENT subtitle_readiness`, 8 operational events/day, 4 indexer updates/day → 2,880 releases, 240 downloads, 740 media files, 980 subtitles, 2,420 contiguous `event_log` rows; final on-disk DB size 9.20–9.23 MB logical).
- **Idle RSS (`--phase idle --settle-ms 2000`):** 5 alternating fresh-process runs per mode (`A`/`B`/`C` in baseline; `opt-level = "s"` vs `opt-level = "z"` in the optimized re-benchmark) after reading `events_after(0)` in an inner scope (dropping the event `Vec` before settling), opening a `LIVE SELECT * FROM event_log` subscription, running 1 point lookup, and settling for 2,000 ms before reading `/proc/self/status` and `/proc/self/smaps_rollup`.
- **Steady-state 5-day workload (`--phase steady --day-index 31 --days 5`):** 5 consecutive simulated days (days 31–35, 96 release evaluations — committed as 96 separate transactions in baseline vs 1 atomic `record_release_evaluations_batch` transaction in optimized — plus 76 remaining write transactions, 64 live events verified via `EventSubscription`, 24 FTS `search_titles`, 12 `missing_subtitles_for_aired_episodes`, 16 `grab_provenance`, 4 `delete_targets`, and 24 `get_title` per day) inside a continuous daemon process, sampling `/proc/<pid>/status`, `/proc/<pid>/smaps_rollup`, `/proc/<pid>/io` (`write_bytes`, `wchar`, `syscw`) before and after `sync`, and directory sizes.
- **Verification (`--phase verify --expected-days-total 35`):** Fresh-process restart check confirming 0 errors, FTS hits, latest-day grab provenance, missing-subtitle graph results, and 2,740/2,740 contiguous `event_log` sequences (`1..=2740`).

**Reproducible commands (optimized embedded `surrealkv://`):**

```sh
# 1. Cross-compile both stripped aarch64 release binaries (`opt-level="z"` default in Cargo.toml; `"s"` via override)
cargo build --locked --release --target aarch64-unknown-linux-gnu -p rustarrr-store --example store_bench
cp target/aarch64-unknown-linux-gnu/release/examples/store_bench store_bench-z
CARGO_PROFILE_RELEASE_OPT_LEVEL=s cargo build --locked --release --target aarch64-unknown-linux-gnu -p rustarrr-store --example store_bench
cp target/aarch64-unknown-linux-gnu/release/examples/store_bench store_bench-s

# 2. Seed 30-day realistic dataset once (Store::connect_surrealkv applies bounded 16M/8M/16M + wal_preallocation=false defaults) and clone for A/B
./store_bench-s --mode embedded --phase seed --scale full --data-dir /bench-data/opt-s > seed-s.json
cp -a /bench-data/opt-s /bench-data/opt-z

# 3. Idle RSS (5 alternating fresh-process rounds)
for r in 1 2 3 4 5; do
  ./store_bench-s --mode embedded --phase idle --scale full --settle-ms 2000 --data-dir /bench-data/opt-s > idle-s-$r.json
  ./store_bench-z --mode embedded --phase idle --scale full --settle-ms 2000 --data-dir /bench-data/opt-z > idle-z-$r.json
done

# 4. Steady-state 5-day workload
./store_bench-s --mode embedded --phase steady --scale full --day-index 31 --days 5 --data-dir /bench-data/opt-s > steady-s.json
./store_bench-z --mode embedded --phase steady --scale full --day-index 31 --days 5 --data-dir /bench-data/opt-z > steady-z.json

# 5. Fresh-process persistence verification (expected 35 days = 2,740 contiguous events, 0 errors)
./store_bench-s --mode embedded --phase verify --scale full --expected-days-total 35 --data-dir /bench-data/opt-s > verify-s.json
./store_bench-z --mode embedded --phase verify --scale full --expected-days-total 35 --data-dir /bench-data/opt-z > verify-z.json
```

**Raw ARM64 Raspberry Pi 5 results (median and min–max range across `n = 5` runs/days; `errors = 0` on all runs):**

| Mode | Binary size | Idle VmRSS (Anon / File; PSS) | Active VmRSS (Peak VmHWM) | Block-I/O `write_bytes`/day | Logical `wchar`/day | Day runtime | On-disk DB (35d) | Gate result |
|---|---|---|---|---|---|---|---|---|
| Baseline embedded `surrealkv://` (default) | 104 MiB | **76.42 MiB** (75.98–76.84)<br>21.06 / 55.36; PSS 75.7 MiB | **100.09 MiB** (92.36–104.03)<br>peak 104.03 MiB | **185.60 MB/day** (183.50–192.94) | 283.6 KB/day | 3,797 ms (3,681–4,027) | 9.74 MB | Fails RSS (>40 MiB) & writes (>50 MB/day) |
| Baseline embedded `surrealkv://` (URI-tuned `16M/8M/16M`, `sync=every`) | 104 MiB | **78.62 MiB** (76.82–78.75)<br>23.27 / 55.36 MiB | **102.33 MiB** (94.28–106.42)<br>peak 106.48 MiB | **185.60 MB/day** (184.55–192.94) | 283.3 KB/day | 3,671 ms (3,588–3,790) | 9.74 MB | Fails RSS (>40 MiB) & writes (>50 MB/day) |
| Baseline server `ws://` (`surrealdb:v4.1.2` + client) | — | **227.59 MiB** combined (204.76–235.46)<br>client 15.50 + server 212.09 | **200.73 MiB** combined (197.93–204.15)<br>client 17.30 + server 183.36 | **187.70 MB/day** (95.42–188.74) | 1,541 KB/day | 3,575 ms (3,494–3,647) | 33.6 MB (active WAL) | Fails RSS (>40 MiB) & writes (>50 MB/day) |
| Optimized embedded `surrealkv://` (`opt-level = "s"`, lean features, `wal_preallocation=false`, batched evals) | 32.49 MiB | **42.08 MiB** (41.01–43.43)<br>17.58 / 24.51; PSS 41.29 MiB | **59.89 MiB** (53.27–63.61)<br>peak 63.61 MiB | **0.60 MB/day** (0.60–0.64) | 280.0 KB/day | 11,015 ms (10,748–11,741) | 9.83 MB | Passes writes (<50 MB/day); +2.08 MiB over 40 MiB RSS |
| **Optimized embedded `surrealkv://` (`opt-level = "z"`, lean features, `wal_preallocation=false`, batched evals)** | **27.36 MiB** | **36.62 MiB** (35.89–37.89)<br>17.64 / 18.98; PSS 35.84 MiB | **54.16 MiB** (48.24–57.52)<br>peak 57.52 MiB | **0.60 MB/day** (0.60–0.64) | 280.3 KB/day | 30,064 ms (28,396–32,503) | 9.83 MB | **PASSES BOTH GATES** (<40 MiB RSS & <50 MB/day) |

**Root-cause limiters and fixes:**

1. **RSS limiter (`RssFile` 55.36 MiB → 18.98 MiB):** Baseline embedded `surrealdb` 4.1.2 unconditionally enabled 19 optional `surrealdb-core` features in `surrealdb-engine-local` (`vector-index`, `geo`, `html-sanitize`, `cjk-tokenizer`, `egraph`, `text-diff`, `files`, `scram`, `crypto-password`, `observability`, etc.) plus `protocol-ws`/`rustls`, producing a 104 MiB stripped `aarch64` binary that demand-paged **55.36 MiB** of `RssFile` at idle. Making those 19 `surrealdb-engine-local` features optional (enabling only `fulltext` and `search`), feature-gating `protocol-ws` off by default, bounding SurrealKV caches (`16M/8M/16M`), and tuning `[profile.release]` (`opt-level = "z"`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`) shrank `store_bench` to **27.36 MiB** (-74%), cut `RssFile` to **18.98 MiB** (-66%), and dropped idle VmRSS from **76.42 MiB** to **36.62 MiB** (PSS **35.84 MiB**). Choosing `opt-level = "z"` over `"s"` saves 5.46 MiB of idle RSS (crossing under the `< 40 MiB` storage gate) at the cost of slower CPU execution in this storage benchmark (`30.1 s` vs `11.0 s` per simulated day of 77 synchronous transactions and 80 graph/FTS queries; full-daemon warm startup and live feed-sync latency were subsequently verified on the Pi 5 shadow pod below).
2. **Block-I/O write-amplification limiter (`write_bytes` 185.60 MB/day → 0.60 MB/day, 308× reduction in `store_bench`):** Baseline `surrealdb-kvs-surrealkv` 4.1.2 hardcoded `.with_wal_preallocation(true)`, causing `surrealkv` 1.4.0 to zero-preallocate 32 MiB WAL segments in 1 MiB chunks (`PreallocFile::zeros()`), which on Linux 6.18 XFS correlated with 1 MiB/sync block-I/O flushes in the earlier standalone XFS control test (`655×` write amplification: 185.60 MB/day for 283.6 KB/day logical `wchar`, and 5.99 GB `write_bytes` to seed the 9.23 MB DB). Exposing `surrealkv_wal_preallocation` (`?wal_preallocation=false`) via `[patch.crates-io]` and batching release evaluations into one atomic transaction (`record_release_evaluations_batch`, now wired across `store_bench`, `rustarrr-app` shadow mode, `download.releases`, and `download.grab`) cut benchmark `write_bytes` from **185.60 MB/day** to **0.60 MB/day** (`2.15×` write amplification: 602–639 KB/day for 280 KB/day `wchar`) and seed `write_bytes` from **5.99 GB** to **48.27 MB** (124× reduction).

**Storage decision:** Keep native embedded **SurrealDB 4.1.2 (`surrealkv://`)** as the production storage backend for Raspberry Pi 5. Both storage benchmark gates pass with margin (**36.62 MiB** idle RSS < 40 MiB; **0.60 MB/day** block-I/O writes < 50 MB/day), preserving native graph `RELATE` queries, `DEFINE EVENT`, `LIVE SELECT`, and `FULLTEXT BM25` without maintaining a second SQLite backend.

### Live daemon measurements (ARM64 Pi 5, shadow mode)

Measured on the deployed ARM64 container (`ghcr.io/hebilicious/rustarrr:sha-873e8f5`) running in shadow mode on a Raspberry Pi 5 against an imported embedded `surrealkv://` database:

- **Warm startup:** `<= 0.53 s` (upper bound from whole-second container `startedAt` `10:48:28Z` to listening log `10:48:28.527Z`, down from `4.1–5.1 s` prior to `RARR-34` migration skipping and concurrent indexer hydration; target `< 2 s`).
- **Memory (`/proc/<pid>/status`):** `64.3 MiB` (`65,876 kB`) idle `VmRSS` (target `< 80 MiB`) and `65.3 MiB` (`66,868 kB`) peak `VmHWM` after a live `shadow.diff` cycle (target `< 200 MiB`).
- **Live feed sync:** `5.27 s` across 6 enabled indexers (`0` errors; target `< 60 s`).

## Milestones

1. **AcidCat serves Rust.** Done (`acid-cat-core` 0.35.0 on crates.io).
2. **Workspace, catalog & oracle harness.** Cargo + moon workspace, SurrealDB 4.1 schema/graph foundation, full AcidCat catalog passing `acid-cat check --strict` and session/surface client tests, live oracle collector and differential harness.
3. **Parser, Rego policies & storage benchmark.** Pure-Rust parser hill-climbed to ≥ 99.5% parity; `regorus` scoring/CF compiler + lifecycle policies; SurrealDB embedded vs server Pi benchmark.
4. **Indexers & metadata.** Torznab (with 301→`magnet:` handling), Cardigann v12 engine against public definitions (Knaben, TPB, LimeTorrents, YTS, Nyaa.si, SubsPlease), backoff, optional solver; configurable metadata + multi-source anime mappings + aired-count guard.
5. **Shadow mode & container packaging.** State import from live apps (R12), shadow mode (R13), arm64 CI image + homelab shadow deployment, outcome-driven shadow verification across newly aired episodes of active weekly series plus manual download and 4-place delete verification.
6. **Downloads & crash-safe import.** Real-Debrid (+ DMCA `infringing` → BitTorrent fallback), built-in `librqbit` (configurable move/no-seed + plays cache R7c), external qBittorrent option, `mediaprobe` + `crc-turbo` staged import, Jellyfin rescan + 4-place delete.
7. **Subtitles & readiness.** Providers, full subtitle guard (script verification, Windows-874 repair, cached embedded check/extract, cue + `symphonia`/`rustfft` audio sync, LLM translation fallback), and `library.ready` event.
8. **Switch.** Operator cuts media tools over to rustarrr and scales legacy apps to zero (retaining legacy data for 1 month as rollback).
9. **Streams.** `stream.find` and `title.find`'s `streamable` for native streaming clients.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Keep the apps and trim them | .NET GC tuning gave no measurable win; the stack stays ~940 MiB |
| Adopt Scryer | Strongest Rust peer (v0.23.3), but GPL-3.0, web UI/GraphQL instead of AcidCat, no SurrealDB, no Real-Debrid, no R7c plays cache, no `stream.find`, no Thai subtitle guard/translation or RD DMCA fallback. We adopt its best ideas cleanly and its Apache-2.0 `mediaprobe` crate |
| Adopt HolyArrs / Cinephage / Replacearr | Go/TS + web UI; lack AcidCat, native Real-Debrid, built-in BitTorrent, and subtitle/debrid guard pipelines |
| SQLite or PostgreSQL upfront | User chose SurrealDB 4.1 to leverage native graph relations, `LIVE SELECT` events, and embedded→server parity; SQLite stays a contingency only if both SurrealDB modes fail the Pi benchmark |
| WASM plugins (`wasmtime`) in v1 | Adds binary size, arm64 startup latency, and RAM while Cardigann YAML and Rego already make indexers and policies hot-reloadable data. Kept as a post-public option behind DTO-clean traits |
| Keep inside private homelab monorepo | Adds Copybara/`<public>` friction and branch-policy mismatch; standalone repository cleanly separates generic app code from private homelab deployment |
| Port Servarr / Scryer code | Clean-room hill-climbing against live oracle APIs avoids GPL contamination and NzbDrone architecture debt |

## Open questions

None open. New ones go here.
