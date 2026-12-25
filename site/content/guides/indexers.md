---
title: Indexers
description: Choose where rustarrr looks for releases and check what each tracker returns.
---

## Add a public indexer

Knaben handles general searches. SubsPlease covers anime. Both are built in.

```sh
rustarrr indexer add --name Knaben --definition knaben
rustarrr indexer add --name SubsPlease --definition subsplease
```

For other public sites, rustarrr fetches the definition at runtime. Set `RUSTARRR_CARDIGANN_CACHE_DIR` to a writable folder to cache definitions. Try `nyaasi`, `1337x`, `thepiratebay` or `limetorrents`.

```sh
rustarrr indexer add --name Nyaa --definition nyaasi
```

## Connect a private tracker

Use the Torznab feed endpoint from your tracker or proxy. If it needs credentials, use a proxy that adds them. The add command has no separate API key flag.

```sh
rustarrr indexer add --name Private --definition torznab \
  --baseUrl https://tracker.example/torznab/api
```

If an indexer needs FlareSolverr, run it separately and pass `--solverUrl` with its endpoint when you add the indexer.

## Check a search

Replace `ID` with the `indexerId` from the list. A raw search skips your quality rules.

```sh
rustarrr indexer list
rustarrr indexer test --indexerId ID
rustarrr indexer search --query "Big Buck Bunny"
```

After repeated failures rustarrr backs off automatically. Check `rustarrr health` for the cause. If the raw search works, [check rejected releases](/docs/parsing-and-scoring/) before changing trackers.
