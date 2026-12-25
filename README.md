<div align="center">
  <img src="assets/banner.png" alt="rustarrr · Pick a title. Press play." width="100%" />

  <a href="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml"><img src="https://github.com/Hebilicious/rustarrr/actions/workflows/container.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Hebilicious/rustarrr/pkgs/container/rustarrr"><img src="https://img.shields.io/badge/Container-amd64%20%7C%20arm64-323230" alt="Container" /></a>
  <a href="https://rustarrr.hebilicious.workers.dev"><img src="https://img.shields.io/badge/Docs-Get_started-ef6937" alt="Documentation" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/License-MIT-2ef2a2" alt="MIT License" /></a>
</div>

Download a movie or follow a show or anime as new episodes air. Give rustarrr a title and your quality preferences, and it can find a release, verify the file and get subtitles before you press play.

## Quick start

Set `RUSTARRR_API_TOKEN` to a fresh secret in your shell. Start with Docker on Linux or build from a source checkout.

```sh
mkdir -p data media downloads
docker run -d --name rustarrr -p 127.0.0.1:8080:8080 \
  --user "$(id -u):$(id -g)" -v "$PWD/data:/data" \
  -v "$PWD/media:/media" -v "$PWD/downloads:/downloads" \
  -e RUSTARRR_API_TOKEN="${RUSTARRR_API_TOKEN:?Set a token}" \
  -e RUSTARRR_DB_PATH=/data/rustarrr.db -e RUSTARRR_META_PROXY=true \
  -e RUSTARRR_LIBRARY_ROOT=/media -e RUSTARRR_DOWNLOAD_ROOT=/downloads \
  -e RUSTARRR_BITTORRENT_ENABLED=true ghcr.io/hebilicious/rustarrr:latest
```

Or run from source using Cargo.

```sh
mkdir -p media downloads
RUSTARRR_DB_PATH=./rustarrr.db RUSTARRR_API_TOKEN="${RUSTARRR_API_TOKEN:?Set a token}" \
RUSTARRR_LIBRARY_ROOT="$PWD/media" RUSTARRR_DOWNLOAD_ROOT="$PWD/downloads" \
RUSTARRR_META_PROXY=true RUSTARRR_BITTORRENT_ENABLED=true \
cargo run --release --bin rustarrr -- serve --host 127.0.0.1 --port 8080
```

[Connect an indexer and download your first movie](https://rustarrr.hebilicious.workers.dev/guides/). Point your player at the media folder.

## What it replaces

One headless app handles movies (Radarr), TV and anime (Sonarr), indexers (Prowlarr), subtitles (Bazarr) and Real-Debrid downloads (rdt-client). See the [feature parity matrix](https://rustarrr.hebilicious.workers.dev/docs/feature-parity/) for details.

## Use the CLI or an AI assistant

[Connect the CLI](https://rustarrr.hebilicious.workers.dev/guides/) and try `rustarrr find "Dune"`. Or [connect Claude or Codex over MCP](https://rustarrr.hebilicious.workers.dev/guides/use-with-ai-agents/) and ask, "Which episodes are missing English subtitles?"

## Migrate from Radarr, Sonarr, Prowlarr or Bazarr

[Copy the migration prompt or follow the manual guide](https://rustarrr.hebilicious.workers.dev/guides/migrate-from-arr/). Preview the import and check title, profile and indexer counts before switching over.
