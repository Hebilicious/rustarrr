---
title: Quick start
description: Start rustarrr in Docker or from source, pass a minimal configuration, and invoke capabilities over CLI, MCP, HTTP, or Cap'n Proto.
---

## Run the container

Multi-arch images (`linux/amd64` and `linux/arm64`) publish to GHCR. Mount `/data` so embedded SurrealKV (`surrealkv://`) persists across restarts.

```sh
docker run --rm -p 8080:8080 \
  -v rustarrr-data:/data \
  -e RUSTARRR_API_TOKEN=change-me \
  ghcr.io/hebilicious/rustarrr:latest
```

The container defaults to `RUSTARRR_DB_PATH=/data/rustarrr.db` and serves HTTP at `/api` and MCP at `/mcp`.

## Build from source

Requires Rust `1.100.0` (pinned in `.prototools`).

```sh
RUSTARRR_DB_PATH=./rustarrr.db RUSTARRR_API_TOKEN=change-me \
  cargo run --release --bin rustarrr -- serve --host 127.0.0.1 --port 8080
```

Add `--capnpPort 9000` to bind the Cap'n Proto RPC listener alongside HTTP and MCP.

## Pass a configuration file

Layer TOML, YAML, or JSON settings with `--config rustarrr.toml` or `RUSTARRR_CONFIG`. Environment variables override file values.

```toml title="rustarrr.toml"
shadow_mode = true

[database]
path = "/data/rustarrr.db"

[import]
library_roots = ["/media/movies", "/media/tv"]
download_roots = ["/downloads"]

[metadata]
use_proxy = true
```

Start in shadow mode (`shadow_mode = true` or `RUSTARRR_SHADOW_MODE=true`) when running beside existing `*arr` apps. Shadow mode evaluates live feeds while blocking download, import, delete, and subtitle write operations (`download.grab`, `download.magnet`, `download.cancel`, `library.import`, `library.remove`, `subtitle.get`, and `subtitle.sync`).

## Call the daemon

Point the local CLI at a running daemon with `RUSTARRR_URL` and `RUSTARRR_TOKEN`, or call the other three interfaces directly.

```sh title="CLI (forwarded to running daemon)"
export RUSTARRR_URL=http://127.0.0.1:8080/api
export RUSTARRR_TOKEN=change-me

rustarrr health
rustarrr find "Dune" --year 2021
rustarrr watch library.ready
```

```sh title="HTTP"
curl -sS -X POST http://127.0.0.1:8080/api/capabilities/title.find \
  -H "Authorization: Bearer $RUSTARRR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"query":"Dune","year":2021}'
```

```sh title="MCP over stdio (or POST /mcp over HTTP)"
RUSTARRR_DB_PATH=./rustarrr.db rustarrr mcp
```

Every MCP tool uses its exact catalog name (`title.find`, `download.releases`, `library.remove`) and bundles `skills/rustarrr/SKILL.md`.
