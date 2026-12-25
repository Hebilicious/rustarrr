---
title: Set up Real-Debrid & instant streams
description: Configure Real-Debrid with automatic BitTorrent DMCA fallback and instant cached Stremio stream lookup.
---

This tutorial configures Real-Debrid for fast downloads, wires BitTorrent as an automatic fallback when Real-Debrid blocks a release for DMCA, and adds Stremio addons for instant cached playback without importing.

## 1. Configure Real-Debrid and fallback

Set `RUSTARRR_REAL_DEBRID_TOKEN` on the server alongside either built-in BitTorrent (`RUSTARRR_BITTORRENT_ENABLED=true`) or qBittorrent (`RUSTARRR_QBIT_URL`, `RUSTARRR_QBIT_USER`, `RUSTARRR_QBIT_PASS`):

```toml title="rustarrr.toml"
[downloads]
real_debrid_token = "..."
bittorrent_enabled = true

[streams]
addon_urls = ["https://your-stremio-addon.example/manifest.json"]
```

You can keep secrets out of `rustarrr.toml` by passing `RUSTARRR_REAL_DEBRID_TOKEN` in the environment instead. Point the server at the file with `RUSTARRR_CONFIG` (or `--config rustarrr.toml`) and restart `rustarrr serve` to load the changes. See [Configuration](/reference/configuration/) for every key.

## 2. Grab through Real-Debrid with automatic fallback

Start a download through Real-Debrid:

```sh
rustarrr download grab --titleId ID --releaseGuid GUID --protocol real_debrid
rustarrr download list
```

If Real-Debrid returns an `infringing` DMCA refusal, rustarrr automatically reroutes the job to built-in BitTorrent (or qBittorrent if configured instead) and imports the completed file into your library. Keep in mind that BitTorrent fallback connects directly to peers rather than routing through Real-Debrid. See [Downloads & imports](/docs/downloads-and-imports/) for the full lifecycle.

## 3. Open an instant cached stream instead of downloading

When you just want to watch immediately without saving a local copy, query your configured Stremio addons by title ID or IMDb ID:

```sh
rustarrr stream find --titleId tt1160419
rustarrr stream find --titleId tt0944947 --season 1 --episode 1
```

Open any returned stream URL directly in your media player.
