---
title: Migrating from *arr
description: Import existing Radarr, Sonarr, Prowlarr, and Bazarr state with count verification, compare picks in shadow mode, and cut over safely.
---

`rustarrr` imports state directly from running Radarr 7.x, Sonarr 4.x, Prowlarr 3.x, and Bazarr APIs without touching their databases or altering their settings.

## 1. Point at your legacy apps

Configure read-only legacy endpoints in `rustarrr.toml` or via environment variables (`RADARR_URL`, `RADARR_API_KEY`, `SONARR_URL`, `SONARR_API_KEY`, `PROWLARR_URL`, `PROWLARR_API_KEY`, `BAZARR_URL`, `BAZARR_API_KEY`).

```toml title="rustarrr.toml (migration excerpt)"
shadow_mode = true

[legacy.radarr]
url = "http://radarr:7878"
api_key = "radarr-key"

[legacy.sonarr]
url = "http://sonarr:8989"
api_key = "sonarr-key"

[legacy.prowlarr]
url = "http://prowlarr:9696"
api_key = "prowlarr-key"

[legacy.bazarr]
url = "http://bazarr:6767"
api_key = "bazarr-key"
```

## 2. Run a dry-run import

Verify connectivity, custom format compilation to Rego, and record counts before writing to SurrealDB (`--dryRun` defaults to `true`):

```sh
rustarrr --config rustarrr.toml migrate import --dryRun
```

The command reports discovered counts for titles, seasons, episodes, media files, profiles, custom formats, indexers, history, and blocklists.

## 3. Run the durable import

Configure durable storage (`[database].path` in `rustarrr.toml`, `RUSTARRR_DB_PATH`, or `RUSTARRR_DB_URL`) and pass `--dryRun false` to persist everything into SurrealKV with count verification:

```sh
rustarrr --config rustarrr.toml migrate import --dryRun false
```

`migrate.import` is idempotent. Re-running it reconciles updated counts without duplicating titles or history.

## 4. Run in shadow mode and inspect diffs

Start the daemon with `RUSTARRR_SHADOW_MODE=true`. The scheduler polls live feeds on `daemon.shadow_interval_secs` (default `900` seconds), evaluates candidates with `mediaprobe` ground truth, records evaluations in SurrealDB, and blocks grabbing, downloading, importing, deleting, and subtitle writes (`download.grab`, `download.magnet`, `download.cancel`, `library.import`, `library.remove`, `subtitle.get`, and `subtitle.sync`).

Inspect recorded runs and decision differences:

```sh
rustarrr shadow diff --limit 25
rustarrr shadow diff --app sonarr --limit 25
```

Intentional outcome improvements (such as `honest_anime_source`, `multi_season_pack`, `mediaprobe_ground_truth`, `clean_rego_rejection`, `payload_rejected`, and `aired_guard_rejected`) are classified separately from regressions.

## 5. Cut over

1. Switch `shadow_mode = false` (or unset `RUSTARRR_SHADOW_MODE`) and configure your download backend (`downloads.real_debrid_token`, `downloads.bittorrent_enabled = true`, or `downloads.qbittorrent_url`) and Jellyfin connection.
2. Verify one manual grab and one `rustarrr library remove --titleId <id> --deleteFiles --cancelDownloads`.
3. Scale the legacy `*arr` containers to zero while keeping their volumes untouched as a rollback snapshot.
