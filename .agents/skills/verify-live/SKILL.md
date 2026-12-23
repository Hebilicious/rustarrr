---
name: verify-live
description: Run end-to-end live verification of rustarrr against running *arr apps (read-only), live indexers, metadata proxies, and an isolated real-content media/subtitle/surface sandbox. Use before shadow-pod deployment, after major engine changes, or when validating live decision parity and full house-stack workflows.
---

# Live verification

Verify `rustarrr` end-to-end without mutating any running `*arr` app, Real-Debrid library, Jellyfin server, or host media root. Every write, download, media import, subtitle extraction, and delete runs inside a unique `mktemp` directory under `.tmp/verify-live-*` with external `RUSTARRR_DB_URL`/`RUSTARRR_URL` overrides cleared, and the sandbox is removed on exit unless `--keep-sandbox` is passed.

## Safety invariants

- Query live Radarr, Sonarr, Prowlarr, Bazarr, and Real-Debrid strictly read-only.
- Inject credentials via `varlock run --path <secrets-dir> -- ...` or caller-provided environment variables; never echo, log, or commit endpoint URLs, secrets, or personal library titles.
- Pass `--live-torrent` (or `--torrent-path`) to run the bounded public-domain `librqbit` transfer alongside the isolated sandbox pipeline; dead peers fail fast via `BitTorrentConfig::magnet_resolve_timeout` and runner timeouts.

## Steps

1. **Set credentials for `*arr` phases.** Phases `import`, `parity`, and `shadow` require `RADARR_URL`, `RADARR_API_KEY`, `SONARR_URL`, `SONARR_API_KEY`, `PROWLARR_URL`, and `PROWLARR_API_KEY` (plus optional `BAZARR_URL`, `BAZARR_API_KEY`, `REAL_DEBRID_API_TOKEN`) and fail loudly if missing. Phases `indexers`, `meta`, and `sandbox` require no `*arr` credentials.
2. **Run the verification matrix:**
   ```sh
   nu scripts/verify-live.nu --phases all --live-torrent
   ```
   Pass `--phases sandbox --live-torrent` for the isolated real-content check alone, or `--keep-sandbox` when diagnosing a failure (delete the `.tmp/verify-live-*` directory by name once done).
3. **Inspect the JSON report.** Confirm `allPassed: true` and verify every phase's checks:
   - `import`: `dryRunZeroLoss: true`, `durableZeroLoss: true`, `postImportHealthy: true`, `importedProfileCutoffsPreserved: true`, and `shadowMutationGuardBlocked: true` (verifying the `RUSTARRR_SHADOW_MODE=true` error).
   - `parity`: `oracleExactMatchPct` + `oracleEffectiveParityPct` (separating intentional honest-source/resolution deviations), sampled live Radarr (`radarrCfPct >= 95`, `radarrEffectivePolicyRejectionPct >= 90`, `radarrApprovalParityPct >= 90`) and Sonarr (`sonarrCfPct >= 90`, `sonarrEffectivePolicyRejectionPct >= 85`, `sonarrApprovalParityPct >= 85`) `/api/v3/release` decision parity using `rustarrr_app::engines` with non-empty matched-title and policy-domain approval samples, plus `syntheticAiredGuard` (`unairedRejected: true`, `airedAllowed: true`).
   - `shadow`: `grabsIssued: 0`, `feedIndexersOk > 0`, `feedIndexersFailed: 0`, `shadowDiffPersistedRuns: 1`, and outcome-classified counts (`totalIntentionalImprovements`, `totalRegressions`, `byImprovementReason`).
   - `indexers`: every built-in (`knaben`, `subsplease`) and Cardigann v12 YAML (`yts`, `nyaasi`, `thepiratebay`, `limetorrents`) indexer reports `reachable: true`, `searchOk: true`, and `hits > 0`.
   - `meta`: movies resolve to `tmdb:*`, series resolve to `tvdb:*`, anime resolves AniList-first (`anilist:*`) with Fribb cross-IDs preserved, and `library.add` + `title.get` populate episodes and `airedEpisodeCount`.
   - `sandbox`: optional read-only Real-Debrid account check (`httpStatus: 200`, `mutationsSent: 0`), optional bounded `librqbit` real byte transfer (`--live-torrent` / `--torrent-path`), offline DMCA->BT fallback, plays-cache Rego eviction, `shiftLeftNative` checks (`mediaprobe` ground-truth `ExistingRelease` upgrades, pre-download malware/zero-video/bad-pack `InvalidPayload` rejection without RD->BT reroute, dialect-free native scoring & honest anime source handling, outcome-classified shadow diffs, batched evaluation persistence, 4K/UHD + audio-vs-subtitle parsing, non-default `schematic` TOML config load + committed `catalog/rustarrr.config.schema.json` match, batch season-pack `library.import` with `[tvdbid-...]` Jellyfin provider-ID naming, and deduped `episode.aired` check), `ffmpeg`-muxed multi-track MKV `mediaprobe` & `crc-turbo` `library.import` alongside MP4 `mediaprobe` & embedded `tx3g` extraction, embedded full-dialogue EN+TH extraction skipping forced/commentary/signs tracks and rejecting bitmap subtitle codecs (`S_HDMV/PGS`, `S_VOBSUB`), Thai script + Windows-874 guard + fake-Thai rejection, directional cue + audio FFT sync (`-2500..-1000ms` correction on `+1500ms` shift), `DEFINE EVENT subtitle_readiness` -> `LIVE SELECT` `library.ready`, `library.status` readiness across CLI/HTTP/MCP/Cap'n Proto, pre-restart `library.ready` cursor recovery across a real `surrealkv://` store reopen and fresh `Session`, `health.get`, and 4-place `library.remove --deleteFiles` (DB, file, active download cancellation, and mock Jellyfin delete).
4. **Fix any real failure before proceeding.** Root-cause every failing check, add an anonymized deterministic regression test in the owning crate, and re-run `nu scripts/verify-live.nu --phases all --live-torrent` until `allPassed: true`.
5. **Confirm a clean worktree.** Verify no `.tmp/verify-live-*` directory, private hostname, secret, or personal library title remains in the repository or command output.

## Runner options

Run `nu scripts/verify-live.nu --help` for flags (`--phases`, `--live-torrent`, `--torrent-path`, `--skip-build`, `--keep-sandbox`). The Nushell runner orchestrates `rustarrr`, `rustarrr-oracle`, `ffmpeg`, and `crates/rustarrr-app/examples/live_verify.rs`.
