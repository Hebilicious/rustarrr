---
title: Rego policies & scoring
description: Release scoring, source overrides, named rejections, and mediaprobe ground-truth upgrades powered by regorus.
---

`rustarrr` evaluates candidate releases in Rego using `regorus` (Apache-2.0). Instead of magic `-10000` custom format penalties or fabricated `HDTV-1080p` guesses, policies declare named rejections, source overrides, and score contributions in `package rustarrr.rules`.

## Built-in rule packs

Two native packs ship in `crates/rustarrr-policy/src/packs.rs`:

- **`native_trash`:** scores Dolby Vision (`+1500`), HDR10+ (`+600`), HDR (`+500`), TrueHD Atmos (`+500`), DTS-HD MA (`+400`), Remux Tier 01 (`+1950`), and WEB Tier 01 (`+1700`); rejects `br_disk`, `low_quality_group`, `vostfr`, and `not_original_language`.
- **`native_seadex_anime`:** maps trusted simulcast anime groups with unknown source tags to `web_dl` via `source_overrides`, scores SeaDex Best (`+2000`), SeaDex (`+1000`), Anime BD Tier 01 (`+1400`), Dual Audio (`+100`), Uncensored (`+100`), and Bilibili (`+100`), and rejects `japanese_sub_only`, `vostfr`, `br_disk`, and `not_original_language`.

## Named rejections and scores (`native_trash`)

```rego title="native_trash (excerpt)"
package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

custom_rejections contains "low_quality_group" if {
    h.lower_release_group in {"yify", "yts", "rarbg", "evo", "fgt", "stuttershit"}
}

rule_scores contains {"rule_name": "Dolby Vision", "score": 1500} if {
    "dolby vision" in input.release.hdr
}

rule_scores contains {"rule_name": "Remux Tier 01", "score": 1950} if {
    effective_source == "bluray_remux"
    h.lower_release_group in {"framestor", "epsilon", "triton", "cinephiles", "ntb", "flux"}
}
```

## Source overrides for anime (`native_seadex_anime`)

When a release title omits `WEB-DL`, the parser leaves `input.release.source` as `"unknown"` instead of fabricating `HDTV-1080p`. Rego overrides the effective source only for known simulcast groups:

```rego title="native_seadex_anime (excerpt)"
package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

source_overrides contains "web_dl" if {
    input.release.source == "unknown"
    h.is_known_web_anime_group
}

custom_rejections contains "japanese_sub_only" if {
    regex.match(`(?i:\bjapanese[ ._-]?subs?\b)`, input.release.raw_title)
}
```

## Upgrade ground truth with `mediaprobe`

When checking whether a candidate beats a file already on disk, `rustarrr` builds `ExistingRelease` from the stored `MediaFile` and its `mediaprobe` stream map (actual container, video resolution, HDR/DV flags, and audio tracks) rather than trusting stale filenames.

## Managing packs and profiles

Inspect or update active profiles and Rego policies through the catalog:

```sh
rustarrr profile list
rustarrr policy list
rustarrr download releases --titleId <id> --includeRejected
```

Legacy Radarr and Sonarr custom formats imported by `migrate.import` compile automatically into Rego modules so existing profiles carry over cleanly.
