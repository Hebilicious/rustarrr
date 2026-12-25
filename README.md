<div align="center">
  <img src="assets/banner.png" alt="rustarrr: one headless Rust daemon for your media stack" width="100%" />

  <p>
    <a href="https://rustarrr.hebilicious.workers.dev"><img src="https://img.shields.io/badge/Docs-rustarrr.hebilicious.workers.dev-2ef2a2?labelColor=090d14" alt="Documentation" /></a>
    <a href="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml"><img src="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml/badge.svg" alt="Container CI" /></a>
    <a href="https://github.com/Hebilicious/rustarrr/pkgs/container/rustarrr"><img src="https://img.shields.io/badge/ghcr.io-amd64%20%7C%20arm64-0d1420?logo=docker&logoColor=2ef2a2" alt="Multi-arch container" /></a>
    <img src="https://img.shields.io/badge/Rust-1.100-e85d2a?logo=rust&logoColor=white" alt="Rust 1.100" />
    <img src="https://img.shields.io/badge/SurrealDB-4.1-0d1420" alt="SurrealDB 4.1" />
    <img src="https://img.shields.io/badge/AcidCat-0.35-2ef2a2" alt="AcidCat 0.35" />
    <img src="https://img.shields.io/badge/License-MIT-d4a64a" alt="MIT License" />
  </p>
</div>

`rustarrr` replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr with one headless Rust daemon. It stores library state and lineage in embedded SurrealDB 4.1 (`surrealkv://`), runs release scoring in Rego (`regorus`), and exposes one AcidCat catalog over CLI, MCP, HTTP, and Cap'n Proto.

Jellyfin stays the player. `rustarrr` has no web UI and does not transcode or remux.

## Measured on Raspberry Pi 5

| Measure | 5 legacy `*arr` apps (excluding PostgreSQL) | `rustarrr` |
| --- | --- | --- |
| Containers | 5 (plus PostgreSQL) | 1 |
| Idle memory | ~940 MiB | `64.3 MiB` live RSS (`36.6 MiB` `store_bench`) |
| Client interfaces | 4 REST dialects + polling | CLI, MCP, HTTP, Cap'n Proto + `LIVE SELECT` events |

On the same Raspberry Pi 5, `rustarrr` reaches listening in `<= 0.53 s` on warm start, peaks at `65.3 MiB` `VmHWM` during a live 6-indexer shadow sync (`5.27 s`), and writes `0.60 MB/day` in a 5-day `store_bench` run on a database seeded with 30 days of history. See [PRD.md](PRD.md#live-daemon-measurements-arm64-pi-5-shadow-mode) for the live daemon measurements and [PRD.md](PRD.md#storage-benchmark-arm64-pi-5) for the `store_bench` setup and commands.

## Quick start

Run the multi-arch container (`linux/amd64` and `linux/arm64`) with a persistent database volume:

```sh
docker run --rm -p 8080:8080 \
  -v rustarrr-data:/data \
  -e RUSTARRR_API_TOKEN=change-me \
  ghcr.io/hebilicious/rustarrr:latest
```

Or build and run from source with Rust `1.100.0`:

```sh
RUSTARRR_DB_PATH=./rustarrr.db RUSTARRR_API_TOKEN=change-me \
  cargo run --release --bin rustarrr -- serve --host 127.0.0.1 --port 8080
```

Pass `--config rustarrr.toml` (or `RUSTARRR_CONFIG`) for layered TOML, YAML, or JSON configuration. Print the full JSON Schema with `rustarrr --print-config-schema` or read [catalog/rustarrr.config.schema.json](catalog/rustarrr.config.schema.json).

## One catalog, four interfaces

All 30 capabilities (28 over HTTP, MCP, and Cap'n Proto, plus `daemon.serve` and `daemon.mcp` on the CLI) and 8 events live in [catalog/rustarrr.acidcat.json](catalog/rustarrr.acidcat.json). Every interface shares the same validation, typed errors, and access scopes (`media.read`, `media.write`, `admin`).

| Interface | Example (`title.find`) | Notes |
| --- | --- | --- |
| CLI | `rustarrr find "Dune"` | Local or forwarded via `RUSTARRR_URL` and `RUSTARRR_TOKEN`; `rustarrr watch library.ready` streams events |
| MCP | Tool `title.find` | Stdio (`rustarrr mcp`) or HTTP (`POST /mcp`), bundling [skills/rustarrr/SKILL.md](skills/rustarrr/SKILL.md) |
| HTTP | `POST /api/capabilities/title.find` | Bearer token auth; capability index at `GET /api/capabilities` |
| Cap'n Proto | `client.invoke("title.find", ...)` | Enable with `rustarrr serve --capnpPort 9000` |

## What it does

- **Indexers and metadata:** Torznab and runtime-fetched Cardigann v12 YAML with per-indexer backoff and optional external FlareSolverr; metadata via proxy defaults (Radarr proxy, SkyHook, AniList with Fribb/XEM cross-IDs) or direct TMDB/TVDB/AniList keys, plus an aired-episode guard for anime.
- **Parsing and scoring:** Clean-room release parser verified against live Radarr and Sonarr oracles, Rego (`regorus`) scoring with built-in `native_trash` and `native_seadex_anime` packs, `mediaprobe` inspection of existing files for upgrades, and Radarr/Sonarr custom format compilation.
- **Downloads and streams:** Native Real-Debrid (with pre-download payload checks and automatic DMCA `infringing` reroute to BitTorrent), built-in `librqbit` (move-and-clean default), optional qBittorrent, and Stremio addon discovery via `stream.find`.
- **Import, delete, and subtitles:** Verified single-file and pack import (`crc-turbo`) with Jellyfin naming and targeted rescan; `rustarrr library remove --titleId <id> --deleteFiles --cancelDownloads` removes database records, files on disk, Jellyfin items, and active downloads together; subtitles check language scripts, repair Windows-874 encoding, extract embedded text tracks, sync by cues or audio FFT, translate via an LLM when missing, and emit `library.ready`.
- **Migration and shadow mode:** Imports titles, profiles, custom formats, indexers, history, and blocklists from Radarr 7, Sonarr 4, Prowlarr 3, and Bazarr with count verification (`rustarrr migrate import --dryRun`), and supports `RUSTARRR_SHADOW_MODE=true` to compare feed picks beside existing apps without grabbing.

## Reference

- Live documentation: [rustarrr.hebilicious.workers.dev](https://rustarrr.hebilicious.workers.dev)
- Product requirements, architecture, and Pi 5 benchmarks: [PRD.md](PRD.md)
- AcidCat capability and event catalog: [catalog/rustarrr.acidcat.json](catalog/rustarrr.acidcat.json)
- Configuration JSON Schema: [catalog/rustarrr.config.schema.json](catalog/rustarrr.config.schema.json)
- Agent skill: [skills/rustarrr/SKILL.md](skills/rustarrr/SKILL.md)
- License: MIT (declared in [Cargo.toml](Cargo.toml))
