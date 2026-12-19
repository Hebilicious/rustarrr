---
name: rustarrr
description: Drive the headless rustarrr media daemon to search titles, manage the library, inspect releases and downloads, check subtitles, manage indexers and Rego policies, and subscribe to live events.
---

# rustarrr

Use rustarrr capabilities to manage films, series, anime, indexers, downloads, subtitles, quality profiles, and Rego policies.

## Workflow

1. Search first with `title.find` to inspect `inLibrary`, `monitored`, and `streamable` flags before adding or streaming a title.
2. Read detailed metadata, files, subtitles, and history with `title.get` or check per-file audio and subtitle readiness with `library.status`.
3. Subscribe to live events (`release.grabbed`, `download.progressed`, `download.completed`, `download.failed`, `library.imported`, `library.ready`, `episode.aired`, `health.changed`) instead of polling.
4. Confirm destructive mutations (`library.remove`, `download.cancel`, `subtitle.sync`, `profile.set`, `policy.set`) before invoking them.
5. Inspect `health.get` whenever indexers, download clients, or subtitle providers fail.
