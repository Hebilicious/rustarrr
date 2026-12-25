---
title: Indexers
description: How rustarrr searches built-in indexers, Cardigann definitions and Torznab private trackers with automatic backoff.
---

## Built-in & Cardigann indexers

rustarrr ships two built-in public indexers:

- `knaben` for general movie and TV searches
- `subsplease` for anime releases

```sh
rustarrr indexer add --name Knaben --definition knaben
rustarrr indexer add --name SubsPlease --definition subsplease
```

For other public trackers, rustarrr fetches Cardigann v12 YAML definitions from `Prowlarr/Indexers` at runtime rather than bundling them. Set `RUSTARRR_CARDIGANN_CACHE_DIR` to a writable directory to cache fetched definitions across restarts. Common public definitions include `nyaasi`, `1337x`, `thepiratebay` and `limetorrents`.

```sh
rustarrr indexer add --name Nyaa --definition nyaasi
```

## Private trackers (Torznab)

Private trackers and aggregator proxies connect through Torznab. Pass the tracker's feed URL with `--baseUrl`. If a tracker requires API keys or cookies, configure them through a Torznab proxy or URL parameters as required by that endpoint — `indexer add` has no separate API key flag.

```sh
rustarrr indexer add --name Private --definition torznab \
  --baseUrl https://tracker.example/torznab/api
```

rustarrr handles `/download` HTTP 301 redirects to `magnet:` URIs automatically.

## FlareSolverr challenges

If an indexer sits behind a Cloudflare challenge, run FlareSolverr separately and pass `--solverUrl` when adding the indexer. Stored login cookies are forwarded with challenged requests.

## Testing, raw search & backoff

Use `indexer test` to verify connectivity and `indexer search` to inspect raw tracker output without applying quality profiles or Rego rejections:

```sh
rustarrr indexer list
rustarrr indexer test --indexerId ID
rustarrr indexer search --query "Big Buck Bunny"
```

When an indexer fails repeatedly, rustarrr applies exponential backoff persisted in the database and reports the cause in `rustarrr health`. If raw search returns candidates that do not appear in `download releases`, inspect rejections in [Parsing & Rego scoring](/docs/parsing-and-scoring/).
