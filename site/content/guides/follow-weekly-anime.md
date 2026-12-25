---
title: Follow a weekly anime
description: Track an ongoing anime series with anime scoring rules, aired-episode protection and verified English subtitles.
---

This tutorial walks through tracking a weekly anime from scratch so newly aired episodes download, import and pass subtitle verification automatically.

## 1. Add anime indexers

Add the built-in SubsPlease indexer and Nyaa (Cardigann). Set `RUSTARRR_CARDIGANN_CACHE_DIR` on the server so Nyaa's definition stays cached across restarts:

```sh
rustarrr indexer add --name SubsPlease --definition subsplease
rustarrr indexer add --name Nyaa --definition nyaasi
```

## 2. Add the series with the anime profile

Look up the title on AniList and add it with `--kind anime`, `--profileId native-anime` and `--monitored`:

```sh
rustarrr find "One Piece" --kind anime
rustarrr library add --titleId anilist:21 --kind anime \
  --name "One Piece" --profileId native-anime --monitored
```

The `native-anime` profile applies `native_seadex_anime` scoring (favoring SeaDex Best and dual-audio releases) and targets 1080p Blu-ray over web rips. See [Parsing & Rego scoring](/docs/parsing-and-scoring/) for how scores and cutoffs work.

## 3. Catch up on aired episodes or a season

Inspect scored candidates for a season or one episode. rustarrr checks episode air dates and authoritative aired counts so unreleased episodes and incomplete season packs are rejected automatically:

```sh
rustarrr download releases --titleId anilist:21 --season 1
rustarrr download releases --titleId anilist:21 --season 1 --episode 3
```

## 4. Wait until subtitles are verified

`native-anime` already requests English subtitles by default. To add other languages or connect OpenSubtitles/SubDL, configure your profile and provider keys as shown in the [Subtitles docs](/docs/subtitles/), then listen for `library.ready`:

```sh
rustarrr watch library.ready
```

When a newly aired episode downloads, imports and passes embedded or external subtitle checks, `library.ready` fires automatically.
