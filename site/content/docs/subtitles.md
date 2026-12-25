---
title: Subtitles & verification guard
description: How rustarrr inspects embedded tracks, checks downloaded subtitles for encoding or timing defects and aligns cues.
---

## Embedded tracks first

After a file is imported, rustarrr probes the container with `mediaprobe` before calling external subtitle APIs. If the file already carries a text subtitle track in a wanted language, rustarrr extracts and verifies it instead of downloading a duplicate from the internet.

## Verification guard

External subtitle candidates from OpenSubtitles and SubDL are not accepted blindly. Before saving a sidecar track, the subtitle guard checks:

- **Encoding:** detects and repairs legacy code pages such as Windows-874 into clean UTF-8.
- **Script & language:** verifies the cue text actually matches the requested language instead of accepting a mislabeled upload.
- **Timing & cue alignment:** compares cue timestamps against an extracted embedded reference track when available and shifts or aligns drifting tracks.

You can run the same checks manually with `rustarrr subtitle sync` and `rustarrr subtitle check`.

## Optional LLM translation

If no verified candidate exists in a wanted language and an OpenAI-compatible translation endpoint is configured (`RUSTARRR_LLM_TRANSLATE_URL`, `RUSTARRR_LLM_TRANSLATE_API_KEY`, `RUSTARRR_LLM_TRANSLATE_MODEL`), rustarrr can translate a verified source track into the target language while preserving cue timing.

## Ready notification

Once every language required by the title's profile passes verification, rustarrr emits `library.ready`. Scripts and agents listening with `rustarrr watch library.ready` know playback is ready without polling.
