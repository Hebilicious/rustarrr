---
title: Feature parity with *arr
description: What rustarrr supports compared to Radarr, Sonarr, Prowlarr, Bazarr and rdt-client, where it improves on them, and what is out of scope.
---

This matrix is generated directly from [`catalog/feature-parity.json`](https://github.com/Hebilicious/rustarrr/blob/main/catalog/feature-parity.json) so internal tracking and public documentation stay in sync.

<!-- GENERATED:PARITY -->

## How parity is verified internally

- **Parser oracle tests:** `crates/rustarrr-oracle` (`crates/rustarrr-oracle/tests/oracle_harness.rs`) runs offline differential tests against frozen Radarr 7.0.3 and Sonarr 4.0.20 parse corpora (`crates/rustarrr-oracle/fixtures/`). Intentional improvements (such as rejecting fabricated `SDTV`/`HDTV-1080p` guesses and separating audio vs subtitle languages) are explicitly listed and checked separately from regressions.
- **Policy & scoring tests:** `crates/rustarrr-policy` verifies Custom Format compilation, quality cutoffs, upgrades, `native_trash` and `native_seadex_anime` packs against oracle scoring fixtures and property tests.
- **Live end-to-end verification:** `scripts/verify-live.nu` runs read-only decision parity against live Radarr/Sonarr instances alongside real `librqbit` transfer, staged import, subtitle verification and 4-place deletion checks.
