---
title: Migrate from *arr
description: Paste this prompt into Claude Code, Codex or Cursor on your server, or follow the three manual steps below.
---

## 1. Preview the import

Leave Radarr, Sonarr, Prowlarr and Bazarr running. Back up your settings and databases, and use a fresh database path for rustarrr. Run the [standalone CLI](/guides/#1-start-the-server) with `RUSTARRR_URL` unset from the host, container network or pod that can reach your existing apps.

For each app you use, set its base URL (including any `URLBase` path prefix) and API key in your shell using `RADARR_URL` / `RADARR_API_KEY`, and repeat for `SONARR`, `PROWLARR` and `BAZARR`. Put your [media and download paths](/reference/configuration/) in `rustarrr.toml`, matching the exact paths the old apps recorded.

```sh
export RUSTARRR_CONFIG="$PWD/rustarrr.toml"
export RUSTARRR_DB_PATH="$PWD/rustarrr.db"
rustarrr migrate import --dryRun
```

Compare movie, series, profile, custom format and indexer counts against every running app. Check for `zeroLoss: true`, review warnings and confirm imported paths resolve inside rustarrr's runtime before continuing.

## 2. Import your library

Pause automatic grabs in the old apps while keeping their APIs available. In the same shell, pass `--dryRun=false` as a single argument and verify the imported counts:

```sh
rustarrr migrate import --dryRun=false
rustarrr library list
rustarrr profile list
rustarrr indexer list
```

## 3. Switch over safely

Keep your old configs, volumes and databases intact for rollback. Stop the old apps, clear their credentials from the environment and start `rustarrr serve` with the same `RUSTARRR_CONFIG` and `RUSTARRR_DB_PATH`. In a second terminal (with `RUSTARRR_DB_PATH` unset), set `RUSTARRR_URL` and `RUSTARRR_TOKEN`, run `rustarrr health`, [test your indexers](/docs/indexers/#testing-raw-search-backoff) and run one lookup. If anything is missing, stop rustarrr before restarting the old apps.
