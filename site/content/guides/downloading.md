---
title: Movies, shows & anime
description: Pick a release yourself, follow new episodes or open a cached stream.
---

## Find a movie

```sh
rustarrr find "Dune" --year 2021
```

Check the year and `inLibrary` before adding a title. Use the returned `titleId` in place of `ID` below.

```sh
rustarrr library add --titleId ID --kind movie --name "Dune" --year 2021
rustarrr download releases --titleId ID --includeRejected
```

Check each release's size and [score](/docs/parsing-and-scoring/). Copy its `releaseGuid` in place of `GUID` to start the download.

```sh
rustarrr download grab --titleId ID --releaseGuid GUID
rustarrr download list
```

## Follow a weekly show

Use `--kind series` for TV or `--kind anime` for anime. Add the title once with the ID from your search.

```sh
rustarrr find "One Piece" --kind anime
rustarrr library add --titleId anilist:21 --kind anime \
  --name "One Piece" --profileId native-anime --monitored
```

The server checks air dates and searches for newly aired episodes. When episode counts are available, rustarrr checks anime releases against what's aired. To catch up on a whole season, look for a season pack. Add `--episode 3` to narrow the search.

```sh
rustarrr download releases --titleId anilist:21 --season 1
```

## Choose a download client

Set these [options](/reference/configuration/) on the server. To pick a client for a single grab, add the corresponding `--protocol` flag.

- **Real-Debrid** can fetch cached files immediately. Set `RUSTARRR_REAL_DEBRID_TOKEN` and use `--protocol real_debrid`. If Real-Debrid reports a DMCA block (`infringing`), rustarrr automatically falls back to built-in BitTorrent if enabled, or to qBittorrent if configured instead. That transfer connects to peers directly.
- **Built-in BitTorrent** writes to your download folder. Set `RUSTARRR_BITTORRENT_ENABLED=true` and use `--protocol bit_torrent`.
- **qBittorrent** uses your existing Web API. Set `RUSTARRR_QBIT_URL`, `RUSTARRR_QBIT_USER` and `RUSTARRR_QBIT_PASS`. Use `--protocol q_bittorrent` and make the completed files visible to rustarrr at the same path.

## Stream without importing

Set `addon_urls` in the `[streams]` section of your configuration to your Stremio addon's manifest URL in an array. Restart the server, then ask for links by title ID or IMDb ID.

```sh
rustarrr stream find --titleId tt1160419
```

Open a cached link in your player. For a show, pass both `--season` and `--episode`. An empty list means no stream was found.
