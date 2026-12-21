---
name: verify-live
description: Run end-to-end live verification of rustarrr against running *arr apps (read-only), live indexers, metadata proxies, and an isolated real-content media/subtitle/surface sandbox. Use before shadow-pod deployment, after major engine changes, or when validating live decision parity and full house-stack workflows.
---

# Live verification

Verify `rustarrr` end-to-end with zero mutations to any running `*arr` app, Real-Debrid library, Jellyfin server, or media root. Every write, download, media import, subtitle extraction, and delete stays inside an isolated `.tmp/verify-live-*` directory that is removed automatically on completion.

## Safety invariants

- Keep live Radarr, Sonarr, Prowlarr, Bazarr, Jellyfin, qBittorrent, Real-Debrid, and host media libraries strictly read-only.
- Inject credentials via `varlock run --path <secrets-dir> -- ...` or caller-provided environment variables; never echo, log, or commit endpoint URLs, secrets, or personal library titles.
- Run with `--live-torrent` using public-domain / Creative Commons `.torrent` files (bounded timeout in `BitTorrentClient` and the runner so dead peers never hang).

## Steps

1. **Choose phases and environment.** Provide read-only `*arr` variables when running `import`, `parity`, or `shadow` (`RADARR_URL`, `RADARR_API_KEY`, `SONARR_URL`, `SONARR_API_KEY`, `PROWLARR_URL`, `PROWLARR_API_KEY`, and optionally `BAZARR_URL`, `BAZARR_API_KEY`, `REAL_DEBRID_API_TOKEN`). Phases `indexers`, `meta`, and `sandbox` require no `*arr` credentials.
2. **Run the verification matrix:**
   ```sh
   nu scripts/verify-live.nu --phases all --live-torrent
   ```
   Pass `--phases sandbox` for a fast isolated real-content check, or `--keep-sandbox` when diagnosing a failure (delete `.tmp/verify-live-*` by name once done).
3. **Inspect the JSON report.** Confirm `allPassed: true` and review every phase's metrics:
   - `import`: `dryRunZeroLoss: true`, `durableZeroLoss: true`, `postImportHealthy: true`, `importedProfileCutoffsPreserved: true`, `shadowMutationGuardBlocked: true`.
   - `parity`: `oracleExactMatchPct`, `radarrCfPct >= 95`, `sonarrCfPct >= 90`, `airedGuard.unairedRejected: true`, `airedGuard.airedAllowed: true`.
   - `shadow`: `grabsIssued: 0`, `feedIndexersFailed: 0`, `shadowDiffPersistedRuns: 1`.
   - `indexers`: every built-in (`knaben`, `subsplease`) and Cardigann v12 YAML (`yts`, `nyaasi`, `thepiratebay`, `limetorrents`) indexer reports `reachable: true`.
   - `meta`: movies resolve to `tmdb:*`, series and anime resolve to `tvdb:*`, and `library.add` + `title.get` populate episodes and `airedEpisodeCount`.
   - `sandbox`: `librqbit` real byte transfer, DMCA->BT fallback, plays-cache Rego eviction, `mediaprobe` + `crc-turbo` import, MKV + MP4 embedded full-dialogue extraction skipping forced/commentary/signs tracks, Thai script + Windows-874 guard, `cue` + `audio` FFT sync, `DEFINE EVENT subtitle_readiness` -> `LIVE SELECT` `library.ready`, all 5 AcidCat surfaces (CLI, HTTP, MCP, Cap'n Proto, watch + restart cursor recovery on `surrealkv://`), `health.get`, and 4-place `library.remove --deleteFiles`.
4. **Fix any real failure before proceeding.** Root-cause every failing check, add an anonymized deterministic regression test in the owning crate, and re-run `nu scripts/verify-live.nu` until `allPassed: true`.
5. **Confirm a clean worktree.** Verify no `.tmp/verify-live-*` directory, private hostname, secret, or personal library title remains in the repository or command output.

## Runner options

Run `nu scripts/verify-live.nu --help` for flags (`--phases`, `--live-torrent`, `--torrent-path`, `--skip-build`, `--keep-sandbox`). The Nushell runner orchestrates `rustarrr`, `rustarrr-oracle`, `ffmpeg`, and `crates/rustarrr-app/examples/live_verify.rs`.
