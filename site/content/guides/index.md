---
title: Download your first movie
description: Start rustarrr with Docker or Cargo, connect an indexer and download your first movie end to end.
---

## 1. Start the server

Run this from a directory your media player can read. It generates a fresh API token if `RUSTARRR_API_TOKEN` is unset and starts rustarrr with persistent storage and built-in BitTorrent enabled.

```sh title="Docker"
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

Define a shell helper so the remaining commands talk to the running container:

```sh
rustarrr() {
  RUSTARRR_TOKEN="$RUSTARRR_API_TOKEN" docker exec \
    -e RUSTARRR_DB_PATH= -e RUSTARRR_BITTORRENT_ENABLED=false \
    -e RUSTARRR_URL=http://127.0.0.1:8080/api \
    -e RUSTARRR_TOKEN rustarrr rustarrr "$@"
}
rustarrr health
```

<details>
<summary>Or install and run from source with Cargo</summary>

```sh title="Server"
cargo install --git https://github.com/Hebilicious/rustarrr --locked rustarrr-app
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

</details>

## 2. Add a public indexer

Start with the built-in Knaben indexer (see the [Indexers docs](/docs/indexers/) to add Cardigann or private Torznab trackers):

```sh
rustarrr indexer add --name Knaben --definition knaben
```

## 3. Find and grab a movie

Search for a title, add it to your library, inspect scored releases and grab the copy you want:

```sh
rustarrr find "Big Buck Bunny" --kind movie --year 2008
id="tmdb:10378"
rustarrr library add --titleId "$id" --kind movie \
  --name "Big Buck Bunny" --year 2008
rustarrr download releases --titleId "$id" --includeRejected
```

Replace `GUID` with the `releaseGuid` of a release you have permission to download:

```sh
rustarrr download grab --titleId "$id" --releaseGuid "GUID"
rustarrr download list
rustarrr status --titleId "$id"
```

When the transfer finishes, rustarrr verifies the file with `mediaprobe` and imports it into `media`. Point your media player there (or set `RUSTARRR_JELLYFIN_URL` and `RUSTARRR_JELLYFIN_API_KEY` on the server for automatic Jellyfin rescans).
