---
title: Getting started
description: Start rustarrr, connect an indexer and download your first movie.
---

## Run with Docker

Run this from a folder your player can read. Keep this terminal open. The command uses your existing API token or generates one with OpenSSL.

```sh title="Terminal"
export RUSTARRR_API_TOKEN
[ -n "${RUSTARRR_API_TOKEN:-}" ] ||
  RUSTARRR_API_TOKEN=$(openssl rand -hex 32)
mkdir -p media downloads data
docker run -d --name rustarrr \
  -p 127.0.0.1:8080:8080 \
  --user "$(id -u):$(id -g)" \
  -v "$PWD/data:/data" \
  -v "$PWD/media:/media" \
  -v "$PWD/downloads:/downloads" \
  -e RUSTARRR_DB_PATH=/data/rustarrr.db \
  -e RUSTARRR_API_TOKEN \
  -e RUSTARRR_LIBRARY_ROOT=/media \
  -e RUSTARRR_DOWNLOAD_ROOT=/downloads \
  -e RUSTARRR_META_PROXY=true \
  -e RUSTARRR_BITTORRENT_ENABLED=true \
  ghcr.io/hebilicious/rustarrr:latest
```

Use the CLI inside the container for the rest of this guide. This shell function sends commands to the running server.

```sh
rustarrr() {
  RUSTARRR_TOKEN="$RUSTARRR_API_TOKEN" docker exec \
    -e RUSTARRR_DB_PATH= -e RUSTARRR_BITTORRENT_ENABLED=false \
    -e RUSTARRR_URL=http://127.0.0.1:8080/api \
    -e RUSTARRR_TOKEN rustarrr rustarrr "$@"
}
rustarrr health
```

Skip to [adding an indexer](#add-an-indexer) if the server is healthy.

## Or run from source

From a [source checkout](https://github.com/Hebilicious/rustarrr), install the CLI with Cargo. Set `RUSTARRR_API_TOKEN` to the same fresh secret in both terminals.

```sh title="Server"
cargo install --path crates/rustarrr-app --locked
mkdir -p media downloads
RUSTARRR_DB_PATH=./rustarrr.db \
RUSTARRR_API_TOKEN="${RUSTARRR_API_TOKEN:?Set a token}" \
RUSTARRR_LIBRARY_ROOT="$PWD/media" \
RUSTARRR_DOWNLOAD_ROOT="$PWD/downloads" \
RUSTARRR_META_PROXY=true RUSTARRR_BITTORRENT_ENABLED=true \
rustarrr serve --host 127.0.0.1 --port 8080
```

```sh title="Second terminal"
export RUSTARRR_URL=http://127.0.0.1:8080/api
export RUSTARRR_TOKEN="$RUSTARRR_API_TOKEN"
rustarrr health
```

## Add an indexer

An indexer finds copies of a movie to download. Start with Knaben or [connect your own tracker](/guides/indexers/).

```sh
rustarrr indexer add --name Knaben --definition knaben
rustarrr find "Big Buck Bunny" --kind movie --year 2008
```

## Download a movie

Copy the matching `titleId` into the first line. Add the movie to your library, then check which releases meet your quality rules.

```sh
id="tmdb:10378"
rustarrr library add --titleId "$id" --kind movie \
  --name "Big Buck Bunny" --year 2008
rustarrr download releases --titleId "$id"
```

Choose a release you have permission to download. Replace `GUID` with its `releaseGuid`.

```sh
rustarrr download grab --titleId "$id" --releaseGuid "GUID"
rustarrr download list
rustarrr status --titleId "$id"
```

After the transfer, rustarrr verifies the file and imports it into `media`. Point your player at that folder. If you use Jellyfin, set `RUSTARRR_JELLYFIN_URL` and `RUSTARRR_JELLYFIN_API_KEY` on the server for automatic rescans.
