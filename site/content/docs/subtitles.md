---
title: Subtitles
description: How rustarrr checks embedded tracks, configures wanted languages, verifies downloaded subtitles and aligns cues.
---

## Language profiles

Each quality profile carries a `wantedSubtitleLanguages` list (for example `["en"]` or `["en","es"]`). Whenever a file imports for a title using that profile, the subtitle pipeline checks every wanted language:

```sh
rustarrr profile set --profileId bilingual --name Bilingual \
  --cutoff Bluray-1080p --upgradeAllowed --minCustomFormatScore 0 \
  --wantedSubtitleLanguages '["en","es"]'
```

## Embedded tracks first

Before querying external providers, rustarrr probes the container with pure-Rust `mediaprobe`. If a text subtitle track already exists in a wanted language, rustarrr extracts and verifies it instead of downloading a duplicate from the internet.

## External providers & verification guard

To fetch missing languages automatically, set `RUSTARRR_OPENSUBTITLES_API_KEY` or `RUSTARRR_SUBDL_API_KEY` on the server. Candidates from OpenSubtitles and SubDL are checked by the subtitle guard before saving:

- **Encoding:** detects and repairs legacy code pages such as Windows-874 into UTF-8.
- **Script & language:** verifies the cue text actually matches the requested language instead of accepting a mislabeled upload.
- **Timing & cue alignment:** compares cue timestamps against an extracted embedded reference track when available and aligns drifting tracks.

Manual search, download, sync and verification commands are also exposed directly:

```sh
rustarrr status --titleId ID
rustarrr subtitle find --mediaFileId FILE --languages '["es"]'
rustarrr subtitle get --mediaFileId FILE --language es --candidateId CANDIDATE
rustarrr subtitle sync --subtitleId SUB --mode auto
rustarrr subtitle check --subtitleId SUB
```

## Optional LLM translation

If no verified track exists in a wanted language and an OpenAI-compatible translation endpoint is configured (`RUSTARRR_LLM_TRANSLATE_URL`, `RUSTARRR_LLM_TRANSLATE_API_KEY`, `RUSTARRR_LLM_TRANSLATE_MODEL`), `subtitle get` uses it automatically (sending subtitle cue text to the configured endpoint) while preserving cue timing. Pass `--allowTranslate=false` as a single argument to disable translation for a specific request.

## Ready notification

Once every language required by the title's profile passes verification, rustarrr emits `library.ready`. Scripts and agents listening with `rustarrr watch library.ready` know playback is ready without polling.
