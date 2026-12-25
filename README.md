<div align="center">
  <img src="assets/banner.png" alt="rustarrr: one headless Rust daemon for your media stack" width="100%" />

  <p>
    <a href="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml"><img src="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml/badge.svg" alt="Container CI" /></a>
    <a href="https://github.com/Hebilicious/rustarrr/pkgs/container/rustarrr"><img src="https://img.shields.io/badge/ghcr.io-amd64%20%7C%20arm64-0d1420?logo=docker&logoColor=2ef2a2" alt="Multi-arch container" /></a>
    <img src="https://img.shields.io/badge/Rust-1.100-e85d2a?logo=rust&logoColor=white" alt="Rust 1.100" />
    <img src="https://img.shields.io/badge/SurrealDB-4.1-0d1420" alt="SurrealDB 4.1" />
    <img src="https://img.shields.io/badge/AcidCat-0.35-2ef2a2" alt="AcidCat 0.35" />
    <img src="https://img.shields.io/badge/License-MIT-d4a64a" alt="MIT License" />
  </p>
</div>

`rustarrr` replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr with one headless Rust binary. It stores state and lineage in embedded SurrealDB 4.1 (`surrealkv://`), evaluates scoring and lifecycle rules in Rego (`regorus`), and serves one AcidCat catalog over CLI, MCP, HTTP, and Cap'n Proto.

Jellyfin stays the player. `rustarrr` has no web UI and does not transcode or remux.

## Measured on Raspberry Pi 5

| Measure | Legacy `*arr` stack (5 apps + PostgreSQL) | `rustarrr` (1 binary) |
| --- | --- | --- |
| Processes | 5 to 6 containers | 1 binary |
| Idle memory | ~940 MiB combined | `64.3 MiB` live RSS (`36.6 MiB` `store_bench`) |
| Active peak memory | Not measured | `65.3 MiB` `VmHWM` during live shadow sync |
| Warm startup | Not measured | `0.53 s` to listening |
| Storage writes (`store_bench`) | Not measured | `0.60 MB/day` (`wal_preallocation=false`) |
| Client interfaces | 4 REST dialects + polling | CLI, MCP, HTTP, Cap'n Proto + `LIVE SELECT` events |

See [PRD.md](PRD.md#storage-benchmark-arm64-pi-5) for the `store_bench` hardware setup and reproducible commands.

## Quick start

Run the multi-arch container (`linux/amd64` and `linux/arm64`) with an embedded database volume:

```sh
docker run --rm -p 8080:8080 \
  -v rustarrr-data:/data \
  -e RUSTARRR_API_TOKEN=change-me \
  ghcr.io/hebilicious/rustarrr:latest
```

Or build from source with Rust `1.100.0`:

```sh
cargo run --release --bin rustarrr -- serve --host 127.0.0.1 --port 8080
```

Pass `--config rustarrr.toml` (or `RUSTARRR_CONFIG`) for layered TOML, YAML, or JSON configuration. Print the JSON Schema with `rustarrr --print-config-schema` or read [catalog/rustarrr.config.schema.json](catalog/rustarrr.config.schema.json).

## One catalog, four interfaces

All 30 capabilities (28 over HTTP, MCP, and Cap'n Proto, plus `daemon.serve` and `daemon.mcp` on the CLI) and 8 events live in [catalog/rustarrr.acidcat.json](catalog/rustarrr.acidcat.json). Every interface shares the same input validation, typed failures, and access scopes (`media.read`, `media.write`, `admin`).

| Interface | Example (`title.find`) | Notes |
| --- | --- | --- |
| CLI | `rustarrr find "Dune"` | Local or forwarded via `RUSTARRR_URL` and `RUSTARRR_TOKEN`; `rustarrr watch library.ready` streams events |
| MCP | Tool `title.find` | Stdio (`rustarrr mcp`) or HTTP (`POST /mcp`), bundling [skills/rustarrr/SKILL.md](skills/rustarrr/SKILL.md) |
| HTTP | `POST /api/capabilities/title.find` | Bearer token auth; capability index at `GET /api/capabilities` |
| Cap'n Proto | `client.invoke("title.find", ...)` | Enable with `rustarrr serve --capnpPort 9000` |

## What it handles

- **Indexers:** Torznab and runtime-fetched Cardigann v12 YAML definitions, per-indexer exponential backoff, and optional external FlareSolverr per indexer.
- **Parsing and Rego scoring:** Clean-room release parser verified against live Radarr and Sonarr oracles, dialect-free Rego (`regorus`) scoring with built-in `native_trash` and `native_seadex_anime` packs, `mediaprobe` ground-truth upgrades, and legacy Radarr/Sonarr custom format compilation.
- **Anime and metadata:** Proxy-first defaults (Radarr proxy, SkyHook, AniList-first with Fribb/XEM cross-IDs) or direct TMDB/TVDB/AniList keys, canon/filler flags, and an aired-episode guard.
- **Downloads and streams:** Native Real-Debrid (with pre-download payload verification and automatic DMCA `infringing` reroute to BitTorrent), built-in `librqbit` (move-and-clean default plus a Rego-capped plays cache), optional external qBittorrent, and Stremio addon discovery via `stream.find`.
- **Import and 4-place delete:** `crc-turbo` verified single-file and pack import with Jellyfin provider-ID naming, targeted Jellyfin rescan, and `rustarrr library remove --titleId <id> --deleteFiles --cancelDownloads` to clean database, disk, Jellyfin, and active downloads together.
- **Subtitles:** Script-share and codepage guard (including Windows-874 repair), embedded text extraction skipping forced/commentary/signs/bitmap tracks, cue and audio FFT sync (`symphonia` + `rustfft`), LLM translation fallback, and `library.ready` event emission once required languages pass.
- **Migration and shadow mode:** Zero-loss import from Radarr 7, Sonarr 4, Prowlarr 3, and Bazarr (`rustarrr migrate import --dryRun`), plus `RUSTARRR_SHADOW_MODE=true` to compare real feed decisions beside existing apps without grabbing.

## Documentation

- Product requirements, decisions, and Pi 5 benchmarks: [PRD.md](PRD.md)
- AcidCat capability and event catalog: [catalog/rustarrr.acidcat.json](catalog/rustarrr.acidcat.json)
- Configuration JSON Schema: [catalog/rustarrr.config.schema.json](catalog/rustarrr.config.schema.json)
- Agent skill for driving `rustarrr`: [skills/rustarrr/SKILL.md](skills/rustarrr/SKILL.md)
- License: MIT (see [Cargo.toml](Cargo.toml))
