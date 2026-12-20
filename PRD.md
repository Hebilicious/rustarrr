# PRD: rustarrr

Status: ready for implementation, started 2026-11-14, updated 2026-12-20; standalone repository `Hebilicious/rustarrr` (starts private, published later). Owner: the user. Kept up to date as decisions are made: findings in "Background", choices in "Decisions", what is still unknown in "Open questions".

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
- **Permissive Rust building blocks (verified 2026-12-20):** `acid-cat-core` 0.35.0 (MIT), `surrealdb` 4.1.2 (BSL 1.1, pure-Rust `kv-surrealkv`), `regorus` 0.15.0 (Apache-2.0, Rego policy engine), `mediaprobe` 0.4.1 (Apache-2.0, pure-Rust media container/HDR/DV/track prober), `librqbit` 9.1.0 (Apache-2.0, BitTorrent client library), `crc-turbo` (verified moves), `symphonia` + `rustfft` (audio/VAD subtitle sync, replacing unmaintained 2019 `alass-core`).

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

`rustarrr-store` initially ships **SurrealDB 4.1** (`surrealdb::engine::any`, pure-Rust `kv-surrealkv` — no C++ RocksDB) as its data and event layer, while the Milestone 3 ARM64 Raspberry Pi 5 benchmark below triggered the planned **SQLite (`WAL` + `FTS5`) fallback** behind `rustarrr-store`'s public interface for production Pi deployment:

- **Schemaful core + nested documents (SurrealDB implementation):** `SCHEMAFULL` tables (`title`, `season`, `episode`, `release`, `download`, `media_file`, `subtitle_file`, `indexer`, `profile`, `rule_pack`, `event_log`) store rich nested structures (parsed release fields, per-rule Rego score breakdowns, rejection reasons, `mediaprobe` stream maps) directly.
- **Lineage & provenance queries:**
  - `title -> has_season -> season -> has_episode -> episode -> backed_by -> media_file -> has_subtitle -> subtitle_file`
  - `release -> evaluated_for { score, matched_rules, rejections } -> title|episode`
  - `release -> grabbed_as -> download -> imported_as -> media_file`
  - "Why did this release win?", "which subtitles are missing or failed for aired episodes?", and "what 4 places must `library.remove` clean?" stay encapsulated behind `rustarrr-store`'s public methods (`grab_provenance`, `missing_subtitles_for_aired_episodes`, `delete_targets`).
- **Durable state precedes live fanout:** State mutations and their durable `event_log` records commit atomically before fanout into AcidCat's event subscriptions with cursor recovery across restarts (`LIVE SELECT` + `DEFINE EVENT` in SurrealDB; atomic `BEGIN IMMEDIATE` + `tokio::sync::broadcast` fanout with cursor replay in the SQLite fallback).
- **Full-Text Search:** `DEFINE ANALYZER` + `SEARCH INDEX` in SurrealDB (`FTS5` in the SQLite fallback) over titles, aliases, anime synonyms, and history.
- **Target storage backend:** Both SurrealDB 4.1.2 modes (`surrealkv://` embedded and `ws://` server) missed the ARM64 Raspberry Pi 5 RSS and daily write-volume gates in Milestone 3 (see [Storage benchmark (ARM64 Pi 5)](#storage-benchmark-arm64-pi-5)), so the SQLite `WAL` + `FTS5` backend is the planned production default behind `rustarrr-store`'s API.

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
| `episode.aired` | A monitored episode aired and is being searched |
| `health.changed` | A health check changed |

### Behaviour

| # | Requirement |
|---|---|
| R1 | Release parsing gives the same title, year, season, episodes, `ReleaseType` (`Single Episode` / `Season Pack` / `Multi-Episode`), quality, source, codec, HDR/DV, audio, group, and language as Sonarr's and Radarr's `parse` APIs across a corpus of real feeds plus generated variants (including resolution-only anime `[1080p]` → `HDTV-1080p`, source-only `HDTV` → `SDTV`, `BR-DISK`, and disambiguating series years) |
| R2 | Quality profiles, cutoffs, upgrades, custom formats, and lifecycle policies evaluate through `regorus` (Rego). Imported Sonarr/Radarr CFs compile to Rego faithfully (respecting app-specific `QualitySource` enum dialects, implementation-grouped boolean algebra, and regex `ReleaseGroup`); each grab persists every candidate's score breakdown and rejections in SurrealDB |
| R3 | Feed sync (RSS) every 15 minutes, one request per indexer, shared between films and series |
| R4 | Cardigann v12 definitions from Prowlarr/Indexers run unchanged as fetched data: search paths, CSS selectors, filters, login, categories; Torznab for anything else, handling `/download` 301 → `magnet:` redirects and `<guid>`/`infohash` magnets |
| R5 | A failing indexer backs off exponentially and reports why; one slow or blocked indexer never delays the others |
| R6 | An indexer can name a FlareSolverr-compatible solver; it is never called for others, and its clearance cookie is reused until refused |
| R7 | Real-Debrid natively: add a magnet, pick files, wait for cache, download over HTTPS. On DMCA refusal (`infringing`), automatically reroute that exact release to BitTorrent, while never rerouting stalled `magnet_conversion` |
| R7b | BitTorrent built in (`librqbit`): magnets and `.torrent` files, configurable listen port and speed limits. Seeding policy is configurable: **move-and-remove at ratio 0 by default**, or hardlink + seed to a target ratio when configured. External qBittorrent remains supported via its Web API |
| R7c | Watch while it downloads from `librqbit`: sequential piece priority for the file being played, bandwidth priority over background downloads, and a capped plays folder (20 GiB default) managed by Rego lifecycle policy (oldest-watched evicted first, never the last-watched play or a kept title; from [torrential](https://github.com/nexxeln/torrential)) |
| R8 | Crash-safe import (stage → `crc-turbo` verify → atomic commit → durable log), moving and removing the download by default or hardlinking when configured; Jellyfin naming (`Title (Year)/Title (Year).ext`, `Show/Season 01/Show - S01E01.ext`); pure-Rust `mediaprobe` (bounded byte/I/O budget) for container/codec/HDR/DV/track probing |
| R9 | After import, Jellyfin rescans that path only and rustarrr records Jellyfin's item IDs. `library.remove --deleteFiles` cleans all 4 places (DB, library file, Jellyfin entry, active/unimported download). Once subtitles pass the guard, `library.ready` fires for notifications |
| R10 | Subtitles: configurable wanted languages (e.g., English and Thai, plus Japanese for anime) saved as `.<lang>.srt` beside the file. Full subtitle guard pipeline: verify actual script share (never trust upload language tags), repair mis-decoded codepages (e.g., Windows-874 read as Windows-1252), validate English against the video's embedded English text track (cached on disk to avoid repeated network-share scans), extract full-dialogue embedded text tracks (never forced, signs/songs, commentary, or PGS/VobSub) as fallback, align cues (cue-to-cue plus pure-Rust audio/VAD FFT sync via `symphonia` + `rustfft` when no reference track exists), and translate missing wanted languages from English line-by-line via configurable LLM fallback |
| R11 | Anime: multi-source metadata and mapping (TVDB/TMDB + AniDB/AniList/MAL + XEM/Fribb `anime-lists`), split-cours, multi-season packs, absolute numbering, canon/filler flags, **aired-count guard** (refuse releases numbered past metadata `aired` count), and configurable anime profile rejection of Japanese-subtitle-only (`Japanese Sub`) releases (`-10000`) |
| R11b | Configurable metadata sources cached in SurrealDB: proxy default (Sonarr/Radarr public services or self-hosted proxy), or TVDB/TMDB/AniList/AniDB directly with keys; one source per kind with fallback |
| R12 | Imports current state from Radarr 7.x, Sonarr 4.x, Prowlarr 3.x, and Bazarr through their APIs: titles, profiles, custom formats (compiled to Rego), indexers, history, blocklist |
| R13 | Shadow mode: runs beside existing apps, evaluates real feeds and decides without grabbing, logging every divergence as graph records for diffing |
| R14 | Restarts lose nothing: durable state commits before live event fanout; grabs, downloads, imports, and subtitle jobs resume cleanly from SurrealDB |

### Packaging & Deployment

Publishes multi-arch (`linux/arm64` + `linux/amd64`) container images built in CI and pinned by digest, with all environment-specific paths, ports, volumes, and secrets injected by the deployment repo (e.g., Kubernetes manifests + OpenBao in the operator's homelab repository).

## Quality bar

| Measure | Target |
|---|---|
| Parser parity | ≥ 99.5% of the corpus parses as live Radarr 7.0.3 or Sonarr 4.0.20 `parse` API answers; every remaining difference listed and accepted |
| Decision parity | Two weeks of shadow mode on real feeds: the same pick as Sonarr or Radarr, or a pick the user prefers |
| Memory (ARM64 Pi 5) | Under 80 MiB idle, under 200 MiB during a feed sync with an import and a subtitle search |
| Start | Serving in under 2 s, no Chrome, no runtime warm-up |
| Feed sync | All configured indexers in under 60 s; host I/O pressure unchanged while it runs |
| Agents | Catalog passes `acid-cat check --strict` with deterministic code-to-JSON parity; every capability and event passes `Session`, CLI, MCP (`checkMcpSkills`), HTTP, and Cap'n Proto client tests |
| Data | No title, file, or history lost in the import from existing apps (counts compared) |
| Storage | With a realistic library and a month of history: SurrealDB embedded (`surrealkv://`) under 40 MiB RSS and under 50 MB/day written to flash/SD. Above either, measure SurrealDB server (`ws://`); build a SQLite fallback only if both fail |

### Storage benchmark (ARM64 Pi 5)

**Verdict:** Both SurrealDB 4.1.2 modes (`surrealkv://` embedded — default and URI-tuned — and `surrealdb/surrealdb:v4.1.2` `ws://` server) fail both the `< 40 MiB` storage RSS gate and the `< 50 MB/day` storage-write gate on Raspberry Pi 5. Per the storage gate above, the **SQLite contingency is triggered** for production ARM64 deployment.

**Hardware & methodology:** Measured on a Raspberry Pi 5 (ARM64, 4 cores, 8 GiB RAM, 4 KiB pages, Linux 6.18, `local-path` XFS storage; load average 1.22–2.91 across runs) with a stripped release `aarch64` build of [`store_bench`](crates/rustarrr-store/examples/store_bench.rs) (`surrealdb` 4.1.2 / `surrealkv` 1.4.0, 104 MiB stripped binary). Daily storage writes are measured using the Linux kernel `/proc/<pid>/io` `write_bytes` counter as a block-I/O write proxy (bytes submitted by the kernel block layer for pages dirtied by the process, not direct SD/flash controller NAND wear telemetry).

- **Baseline + 30-day history (`--phase seed --scale full`):** 200 titles (100 movies, 70 series, 30 anime), 200 seasons, 2,000 episodes, 500 baseline media files + 500 subtitles, plus 30 days of synthetic activity (96 evaluated releases/day, 8 grabs/day, 32 download progress updates/day, 8 imports/day, 16 verified subtitle upserts/day triggering `DEFINE EVENT subtitle_readiness`, 8 operational events/day, 4 indexer updates/day → 2,880 releases, 240 downloads, 740 media files, 980 subtitles, 2,420 contiguous `event_log` rows; final on-disk DB size 9.23 MB logical).
- **Idle RSS (`--phase idle --settle-ms 2000`):** 5 alternating fresh-process runs per mode (embedded default, embedded URI-tuned, `ws://` client + server) after reading `events_after(0)` in an inner scope (dropping the event `Vec` before settling), opening a `LIVE SELECT * FROM event_log` subscription, running 1 point lookup, and settling for 2,000 ms before reading `/proc/self/status` and `/proc/self/smaps_rollup`.
- **Steady-state 5-day workload (`--phase steady --day-index 31 --days 5`):** 5 consecutive simulated days (days 31–35, 172 write transactions + 64 live events verified via `EventSubscription` + 24 FTS `search_titles` + 12 `missing_subtitles_for_aired_episodes` + 16 `grab_provenance` + 4 `delete_targets` + 24 `get_title` per day) inside a continuous daemon process, sampling `/proc/<pid>/status`, `/proc/<pid>/smaps_rollup`, `/proc/<pid>/io` (`write_bytes`, `wchar`, `syscw`) before and after `sync`, and directory sizes. For `ws://`, the `surreal` server stayed continuously up across days 31–35 while the harness ran `--day-index 31..35 --days 1`, ran `sync`, and snapshotted server `/proc/<surreal_pid>/io`, `/proc/<surreal_pid>/status`, and `/proc/<surreal_pid>/smaps_rollup` after each day.
- **Verification (`--phase verify --expected-days-total 35`):** Fresh-process restart check confirming 0 errors, FTS hits, latest-day grab provenance, missing-subtitle graph results, and 2,740/2,740 contiguous `event_log` sequences (`1..=2740`).

**Reproducible commands:**

```sh
# 1. Start SurrealDB 4.1.2 server for ws:// mode on the same local-path XFS volume
surreal start --user root --pass benchpass --bind 127.0.0.1:8000 surrealkv:///bench-data/ws-default

# 2. Seed 30-day realistic dataset into each mode
TUNED_Q="block_cache_capacity=16777216&max_memtable_size=8388608&vlog_max_file_size=16777216&sync=every"
store_bench --mode embedded --phase seed --scale full --data-dir /bench-data/embedded-default > seed-A.json
cp -a /bench-data/embedded-default /bench-data/embedded-tuned
store_bench --mode ws --phase seed --scale full --ws-url ws://127.0.0.1:8000 --user root --pass benchpass \
  --data-dir /bench-data/ws-default > seed-C.json

# 3. Idle RSS (5 alternating rounds across all modes; record server status/smaps alongside ws client)
SPID=$(pidof surreal)
for r in 1 2 3 4 5; do
  store_bench --mode embedded --phase idle --scale full --settle-ms 2000 \
    --data-dir /bench-data/embedded-default > idle-A-$r.json
  store_bench --mode embedded --phase idle --scale full --settle-ms 2000 \
    --data-dir /bench-data/embedded-tuned --surrealkv-query "$TUNED_Q" > idle-B-$r.json
  store_bench --mode ws --phase idle --scale full --settle-ms 2000 \
    --ws-url ws://127.0.0.1:8000 --user root --pass benchpass --data-dir /bench-data/ws-default > idle-C-$r.json
  grep -E "^(VmRSS|VmHWM|RssAnon|RssFile|RssShmem):" /proc/$SPID/status > idle-C-server-$r.txt
  cat /proc/$SPID/smaps_rollup >> idle-C-server-$r.txt
done

# 4. Steady-state 5-day workload (embedded continuous 5-day daemon; ws per-day server /proc/<pid>/io deltas)
store_bench --mode embedded --phase steady --scale full --day-index 31 --days 5 \
  --data-dir /bench-data/embedded-default > steady-A.json
store_bench --mode embedded --phase steady --scale full --day-index 31 --days 5 \
  --data-dir /bench-data/embedded-tuned --surrealkv-query "$TUNED_Q" > steady-B.json
sync && cat /proc/$SPID/io > steady-C-server-io-day30.txt
for d in 31 32 33 34 35; do
  store_bench --mode ws --phase steady --scale full --day-index $d --days 1 \
    --ws-url ws://127.0.0.1:8000 --user root --pass benchpass --data-dir /bench-data/ws-default > steady-C-day$d.json
  sync && cat /proc/$SPID/io > steady-C-server-io-day$d.txt
  grep -E "^(VmRSS|VmHWM|RssAnon|RssFile|RssShmem):" /proc/$SPID/status > steady-C-server-status-day$d.txt
  cat /proc/$SPID/smaps_rollup >> steady-C-server-status-day$d.txt
done

# 5. Persistence & reconnection verification (expected 35 days = 2,740 contiguous events, 0 errors)
#    Embedded modes reopen persisted SurrealKV files in a fresh process; ws:// reconnects a fresh client to the running server.
store_bench --mode embedded --phase verify --scale full --expected-days-total 35 --data-dir /bench-data/embedded-default
store_bench --mode embedded --phase verify --scale full --expected-days-total 35 --data-dir /bench-data/embedded-tuned --surrealkv-query "$TUNED_Q"
store_bench --mode ws --phase verify --scale full --expected-days-total 35 --ws-url ws://127.0.0.1:8000 --user root --pass benchpass

# 6. Aggregate medians and min-max ranges (n=5 idle runs, n=5 steady days, paired client+server sums for ws://)
python3 - <<'PY'
import json, re, statistics as st

def kv(path):
    return {m.group(1): int(m.group(2)) for m in re.finditer(r'^(\w+):\s+(\d+)', open(path).read(), re.M)}

def stats(xs): return f"{st.median(xs):.2f} ({min(xs):.2f}–{max(xs):.2f})"

for tag in ("A", "B"):
    idle = [json.load(open(f"idle-{tag}-{r}.json"))["rss_idle"]["vm_rss_kib"] / 1024 for r in range(1, 6)]
    steady = json.load(open(f"steady-{tag}.json"))["days"]
    act = [d["rss_active"]["vm_rss_kib"] / 1024 for d in steady]
    wb = [d["io_after_sync"]["write_bytes"] / 1e6 for d in steady]
    print(f"embedded-{tag}: idle={stats(idle)} MiB, active={stats(act)} MiB, write_bytes={stats(wb)} MB/day")

c_idle, s_idle, comb_idle = [], [], []
for r in range(1, 6):
    c = json.load(open(f"idle-C-{r}.json"))["rss_idle"]["vm_rss_kib"] / 1024
    s = kv(f"idle-C-server-{r}.txt")["VmRSS"] / 1024
    c_idle.append(c); s_idle.append(s); comb_idle.append(c + s)

comb_act, s_wb = [], []
prev_wb = kv("steady-C-server-io-day30.txt")["write_bytes"]
for d in range(31, 36):
    c = json.load(open(f"steady-C-day{d}.json"))["days"][0]["rss_active"]["vm_rss_kib"] / 1024
    s = kv(f"steady-C-server-status-day{d}.txt")["VmRSS"] / 1024
    comb_act.append(c + s)
    cur_wb = kv(f"steady-C-server-io-day{d}.txt")["write_bytes"]
    s_wb.append((cur_wb - prev_wb) / 1e6); prev_wb = cur_wb
print(f"ws-C: idle_comb={stats(comb_idle)} MiB (client={stats(c_idle)}, server={stats(s_idle)}), active_comb={stats(comb_act)} MiB, write_bytes={stats(s_wb)} MB/day")
PY
```

**Raw ARM64 Raspberry Pi 5 results (median and min–max range across `n = 5` runs/days; `errors = 0` on all runs):**

| Mode | Idle VmRSS (Anon / File) | Active VmRSS (Peak VmHWM) | Block-I/O `write_bytes`/day | Logical `wchar`/day | Day runtime | On-disk DB (35d) | Gate result |
|---|---|---|---|---|---|---|---|
| Embedded `surrealkv://` (default) | **76.42 MiB** (75.98–76.84)<br>21.06 / 55.36 MiB | **100.09 MiB** (92.36–104.03)<br>peak 104.03 MiB | **185.60 MB/day** (183.50–192.94) | 283.6 KB/day | 3,797 ms (3,681–4,027) | 9.74 MB | Fails RSS (>40 MiB) & writes (>50 MB/day) |
| Embedded `surrealkv://` (URI-tuned `16M/8M/16M`, `sync=every`) | **78.62 MiB** (76.82–78.75)<br>23.27 / 55.36 MiB | **102.33 MiB** (94.28–106.42)<br>peak 106.48 MiB | **185.60 MB/day** (184.55–192.94) | 283.3 KB/day | 3,671 ms (3,588–3,790) | 9.74 MB | Fails RSS (>40 MiB) & writes (>50 MB/day) |
| Server `ws://` (`surrealdb:v4.1.2` + client) | **227.59 MiB** combined (204.76–235.46)<br>client 15.50 (5.33 / 10.17) + server 212.09 (156.77 / 55.39) | **200.73 MiB** combined (197.93–204.15)<br>client 17.30 (peak 17.43) + server 183.36 | **187.70 MB/day** (95.42–188.74) | 1,541 KB/day | 3,575 ms (3,494–3,647) | 33.6 MB (active WAL) | Fails RSS (>40 MiB; exceeds 80 MiB app idle) & writes (>50 MB/day) |

**Root-cause limiters:**

1. **RSS limiter (executable `RssFile` + server baseline):** Linking embedded `surrealdb` 4.1.2 (`surrealdb-core`, `surrealdb-idx`, `surrealkv`, `object_store`, `lindera`) produces a 104 MiB stripped `aarch64` binary that demand-pages **55.4 MiB of read-only `RssFile`** at idle before heap allocations (`21.1 MiB` `RssAnon`), putting storage alone at **76.4 MiB** idle (`75.7 MiB` PSS) with almost no headroom inside the `< 80 MiB` whole-app idle goal. Isolating SurrealDB behind `ws://` reduces the client to 15.5 MiB idle, but `surrealdb/surrealdb:v4.1.2` starts at **77.0 MiB** on an empty DB and grows to **183–212 MiB** (`127–157 MiB` `RssAnon` + `55 MiB` `RssFile`) on the 30-day dataset. (Embedded `surrealdb-engine-local` 4.1.2 also ignores `SURREAL_*` env vars via `ConfigMap::empty()`, so SurrealKV tuning only takes effect through URI query parameters.)
2. **Block-I/O write-amplification limiter (655× `write_bytes`/`wchar` ratio, 1.00 MiB per `fdatasync()`):** Every daily `write_bytes` total in `sync=every` mode was an exact integer multiple of `1,048,576` bytes (`175–184 × 1.00 MiB/day → 183.5–192.9 MB/day` for `283.6 KB/day` logical `wchar`; seeding the 9.23 MB DB recorded 5.99 GB embedded / 4.30 GB server `write_bytes`). Source inspection and a standalone XFS control test support the following mechanism: `surrealdb-kvs-surrealkv` 4.1.2 hardcodes `.with_wal_preallocation(true)`, and `surrealkv` 1.4.0 preallocates 32 MiB WAL segments by writing zeros in **1 MiB (`1,048,576`-byte)** chunks (`PreallocFile::zeros()`), which on Linux 6.18 XFS appears to populate 1 MiB page-cache folios that flush in full on each subsequent `fdatasync()`. A standalone 100-commit (`1,600 B` write + `fsync`) control test on the same Pi 5 XFS volume reproduced the exact scaling: plain append recorded **5.52 KiB/sync**, 64 KiB-chunk zero-preallocation recorded **65.28 KiB/sync**, and 1 MiB-chunk zero-preallocation recorded **1,024.00 KiB/sync** (`104,857,600` bytes). Interval sync (`?sync=1s` → 5.24 MB/day, `?sync=5s` → 2.10 MB/day) only hides this when a simulated day is compressed into 3.5 seconds; over real 24-hour production spacing (96 RSS ticks 15 minutes apart), `sync=5s` would still issue ~120–172 separate `fdatasync()` calls/day (~126–180 MB/day projected under the same 1 MiB/sync behavior).

**Storage decision:** Build the **SQLite (`WAL` + `FTS5`) fallback backend** behind `rustarrr-store`'s public API as the default storage engine for the Raspberry Pi 5 target: atomic `BEGIN IMMEDIATE` transactions commit state and `event_log` together before in-process `tokio::sync::broadcast` fanout (preserving cursor-recoverable `EventSubscription` semantics with zero polling). Removing `surrealdb-core` removes the 55.4 MiB `RssFile` floor, and based on the 5.52 KiB/sync plain-append XFS control test, SQLite WAL is expected to reduce daily block-I/O writes well below the 50 MB/day target (exact SQLite RSS and `write_bytes`/day remain to be benchmarked on the same `store_bench` harness once implemented). Keep the existing SurrealDB 4.1.2 implementation and `store_bench` harness intact until the SQLite backend replaces or sits beside it in a dedicated follow-up issue.

## Milestones

1. **AcidCat serves Rust.** Done (`acid-cat-core` 0.35.0 on crates.io).
2. **Workspace, catalog & oracle harness.** Cargo + moon workspace, SurrealDB 4.1 schema/graph foundation, full AcidCat catalog passing `acid-cat check --strict` and session/surface client tests, live oracle collector and differential harness.
3. **Parser, Rego policies & storage benchmark.** Pure-Rust parser hill-climbed to ≥ 99.5% parity; `regorus` scoring/CF compiler + lifecycle policies; SurrealDB embedded vs server Pi benchmark.
4. **Indexers & metadata.** Torznab (with 301→`magnet:` handling), Cardigann v12 engine against public definitions (Knaben, TPB, LimeTorrents, YTS, Nyaa.si, SubsPlease), backoff, optional solver; configurable metadata + multi-source anime mappings + aired-count guard.
5. **Shadow mode & container packaging.** State import from live apps (R12), shadow mode (R13), arm64 CI image + homelab shadow deployment, two weeks of shadow parity climbing.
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
