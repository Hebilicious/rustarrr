---
title: Downloads, fallback & imports
description: How rustarrr routes transfers across Real-Debrid, built-in BitTorrent and qBittorrent, stages imports and deletes across four places.
---

## Download routing & DMCA fallback

Each download follows an explicit state machine persisted in the database so restarts resume safely without duplicating submissions.

Three download protocols are supported:

- **Real-Debrid (`real_debrid`):** submits magnets or torrent files directly to Real-Debrid without a separate `rdt-client` container.
- **Built-in BitTorrent (`bit_torrent`):** runs in-process with `librqbit` using a move-and-clean workflow after import.
- **External qBittorrent (`q_bittorrent`):** talks to an existing qBittorrent Web API when you want an external torrent daemon.

When Real-Debrid rejects a torrent for DMCA (`infringing`), rustarrr automatically reroutes the job to built-in BitTorrent if enabled, or to qBittorrent if configured, without manual intervention.

## Atomic staged imports

When a transfer finishes, the import state machine runs before the file ever appears in your library:

1. **Probe:** inspects container video, audio and subtitle streams with pure-Rust `mediaprobe` to confirm the file is valid media rather than a sample or corrupt transfer.
2. **Stage & place:** stages the file into the library root and swaps it in atomically. Autonomous daemon imports copy and remove the source (`MoveAndRemove`); manual `rustarrr import run` also supports `--mode hardlink` when `download_roots` and `library_roots` share one filesystem.
3. **Record & notify:** commits the media file and lineage edges in the database, triggers Jellyfin library refresh if configured, and hands off to the [subtitle pipeline](/docs/subtitles/).

## Four-place deletion

Removing a title with `rustarrr library remove --titleId ID --deleteFiles` coordinates cleanup across all four places tied to that title's lineage:

1. Active downloads grabbed for that title (cancelled first)
2. Imported media files and sidecar subtitles on disk
3. The matching Jellyfin library item (when Jellyfin is configured)
4. Database records and lineage edges

If an external step fails partway through, the command returns a `PartialDelete` error detailing which targets succeeded and which failed so you can fix the cause and retry safely.

## Instant cached streams

When Stremio addon manifest URLs are configured under `[streams]`, `rustarrr stream find --titleId ID` queries those addons for cached debrid links you can open directly in a player without waiting for a local download or import.
