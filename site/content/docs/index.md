---
title: How rustarrr works
description: One headless binary for discovery, scoring, downloads, imports and subtitles, driven through CLI, MCP, HTTP and Cap'n Proto.
---

## One binary, one catalog

A traditional media stack splits library tracking, indexer search, download routing and subtitle verification across Radarr, Sonarr, Prowlarr, Bazarr and rdt-client. Each app keeps its own database, polling loop and API dialect.

rustarrr combines those jobs into one headless Rust program with no built-in web UI. Every action is defined once in the [AcidCat catalog](/reference/) (29 capabilities and 8 live events) and exposed identically over:

- **CLI** (`rustarrr ...`) for terminal use, scripts and cron jobs
- **MCP** (`rustarrr mcp` over stdio or `POST /mcp` over Streamable HTTP) for Claude, Codex and Cursor
- **HTTP JSON** (`POST /api/capabilities/{name}`) for webhooks and external tools
- **Cap'n Proto RPC** when a Cap'n Proto port (`--capnpPort` / `RUSTARRR_CAPNP_PORT`) is configured

## Daemon vs standalone CLI

There are two ways to run `rustarrr`:

- **Server mode (`rustarrr serve`)** owns the persistent database, runs autonomous background loops (RSS checks, aired-episode searches, download progress polling, staged imports, subtitle verification and backoff recovery), and serves HTTP, MCP and Cap'n Proto on the configured bind address.
- **Client mode (`RUSTARRR_URL` + `RUSTARRR_TOKEN`)** forwards CLI commands and `rustarrr mcp` calls to the running server. Keep `RUSTARRR_DB_PATH` unset on the client so it does not open the server's local database file.

Standalone one-off operations like `rustarrr migrate import` run directly against `RUSTARRR_DB_PATH` with `RUSTARRR_CONFIG` (or `--config`) set and `RUSTARRR_URL` unset before starting the server.

## Storage & live events

Set `RUSTARRR_DB_PATH` (or `[database].path`) to store state in an embedded SurrealDB database (`surrealkv://`), or `RUSTARRR_DB_URL` for an external SurrealDB server over WebSocket. Without either setting, rustarrr starts in ephemeral memory mode. Titles, seasons, episodes, releases, downloads, media files and subtitles are connected with graph relations so queries like [4-place deletion](/docs/downloads-and-imports/#four-place-deletion) traverse lineage directly instead of guessing from filenames.

Every state transition commits its durable rows and an event log entry atomically. Subscribers listening with `rustarrr watch <event>` receive live updates without polling loops.

## Where to go next

- Read [Indexers](/docs/indexers/) for built-in, Cardigann, Torznab and FlareSolverr details.
- Read [Parsing & Rego scoring](/docs/parsing-and-scoring/) to understand how releases are ranked and rejected.
- Read [Downloads & imports](/docs/downloads-and-imports/) for transfer routing, DMCA fallback and staged imports.
- Read [Subtitles](/docs/subtitles/) for embedded probing, verification guard and cue sync.
- Check [Feature parity with *arr](/docs/feature-parity/) to see what is supported, improved by design or out of scope.
- Jump to [Guides](/guides/) for end-to-end tutorials.
