---
title: Subtitles
description: Choose the languages you need and get a notification when they're ready.
---

## Choose languages

A profile lists the languages you want for each file. This example requests English and Spanish. Use a new profile ID to avoid replacing an existing profile.

```sh
rustarrr profile set --profileId bilingual --name Bilingual \
  --cutoff Bluray-1080p --upgradeAllowed --minCustomFormatScore 0 \
  --wantedSubtitleLanguages '["en","es"]'
```

Add `--profileId bilingual` to your next `rustarrr library add` command. To search external providers, set `RUSTARRR_OPENSUBTITLES_API_KEY` or `RUSTARRR_SUBDL_API_KEY` on the server.

## Check a file

After import, rustarrr looks for embedded text tracks it can extract and checks subtitle encoding, writing system and timing. It can repair Windows-874 text and align cues automatically when a reference track is available.

```sh
rustarrr status --titleId ID
rustarrr subtitle find --mediaFileId FILE --languages '["es"]'
rustarrr subtitle get --mediaFileId FILE --language es --candidateId CANDIDATE
```

Use the file and candidate IDs from the preceding results. If a track still drifts, pass its subtitle ID to the sync command.

```sh
rustarrr subtitle sync --subtitleId SUB --mode auto
rustarrr subtitle check --subtitleId SUB
```

## Translate a missing track

For optional LLM translation, set `RUSTARRR_LLM_TRANSLATE_URL`, `RUSTARRR_LLM_TRANSLATE_API_KEY` and `RUSTARRR_LLM_TRANSLATE_MODEL`. The provider receives subtitle text. To allow translation for one request, run

```sh
rustarrr subtitle get --mediaFileId FILE --language es --allowTranslate
```

## Wait for subtitles

Start this listener before a download. The `library.ready` event tells you when the required subtitles pass their checks.

```sh
rustarrr watch library.ready
```
