---
title: Migrate from *arr
description: Paste this prompt into Claude Code, Codex or Cursor on your server, or follow the three steps below.
---

## 1. Preview the import

Leave Radarr, Sonarr, Prowlarr and Bazarr running. Back up your settings and use a fresh database for rustarrr. Run the [standalone CLI](/guides/#or-run-from-source) with no server using that database and `RUSTARRR_URL` unset.

For each app you use, set its base URL and API key in your shell. Use `RADARR_URL` and `RADARR_API_KEY`, then repeat with the prefixes `SONARR`, `PROWLARR` and `BAZARR`. Put your [media and download paths](/reference/configuration/) in `rustarrr.toml`. Keep the same paths the old apps used.

```sh
export RUSTARRR_CONFIG="$PWD/rustarrr.toml"
export RUSTARRR_DB_PATH="$PWD/rustarrr.db"
rustarrr migrate import --dryRun
```

Compare movie, series, profile and indexer counts with the original apps. A missing connection can produce an empty report. Check for `zeroLoss: true`, review warnings and resolve any discrepancies.

## 2. Import your library

Pause automatic grabs in the old apps. Keep their APIs available. Use the same shell and keep `--dryRun=false` together as one argument. Check the counts again after import.

```sh
rustarrr migrate import --dryRun=false
rustarrr library list
rustarrr profile list
rustarrr indexer list
```

## 3. Switch over

Keep your old data for rollback. Stop the old apps, remove their credentials from the environment and [start rustarrr](/guides/#or-run-from-source) with the same database and configuration. In a second terminal, set `RUSTARRR_URL` and `RUSTARRR_TOKEN` as in the setup guide. Run `rustarrr health`, [test your indexers](/guides/indexers/#check-a-search) and try one download. Some trackers need fresh credentials. If anything is missing, stop rustarrr before restarting your old apps.
