---
title: Parsing, profiles & Rego scoring
description: How rustarrr parses release names, evaluates quality cutoffs and scores candidates with Rego policies.
---

## Release parsing

Before scoring a candidate, the pure-Rust parser extracts title, year, season and episode ranges (`S01E02`, `S01E01-E03`, multi-season packs `S01-S03`, daily dates and anime absolute numbers), resolution, source, codec, HDR/Dolby Vision flags, audio channels/codecs, release group, PROPER/REPACK markers, and separated audio vs subtitle languages.

Parser behavior is tested against frozen Radarr 7.0.3 and Sonarr 4.0.20 parse corpora, with deliberate fixes where legacy parsers misclassify releases:

- Preserves UHD resolution on movie Blu-ray disc images instead of collapsing them.
- Reports `Unknown` when source or resolution cannot be proven instead of fabricating `HDTV-1080p` or `SDTV`.
- Keeps audio languages separate from subtitle languages so multi-sub releases do not masquerade as dubbed audio.

## Quality profiles & cutoffs

Each title in your library references a quality profile (`native-media` for movies and TV, `native-anime` for anime, or any profile imported from Radarr/Sonarr or created with `rustarrr profile set`).

Profiles evaluate candidates in a dialect-free canonical vocabulary rather than mixing Radarr and Sonarr numeric source IDs:

- **Cutoff:** the quality tier at which automatic upgrades stop.
- **Upgrade policy:** whether higher-scoring releases or `SameGroupOrHigherScore` PROPER/REPACK releases can replace an existing file.
- **Ground-truth upgrades:** existing library files are inspected with `mediaprobe` so upgrade checks compare real container streams rather than trusting a filename alone.
- **Minimum custom format score:** rejects candidates that fall below your threshold even if their resolution matches.

## Built-in scoring packs

- `native_trash` adds 1,500 points for Dolby Vision and 600 for HDR10+. It rejects full Blu-ray disc images (`br_disk`) and low-quality groups (`yify`, `yts`, `rarbg`, `evo`, `fgt`, `stuttershit`).
- `native_seadex_anime` awards 2,000 points for SeaDex Best and 100 for dual audio, and maps known simulcast release groups when titles omit an explicit source tag.

Custom Formats imported from Radarr or Sonarr are compiled into Rego policies automatically during `rustarrr migrate import`.

## Writing custom Rego rules

Scoring and rejection rules run inside the embedded `regorus` Rego v1 engine. A rejected release can never win on points.

```rego title="player.rego"
package rustarrr.rules

import rego.v1

# Prefer HDR10+ when your TV supports it
rule_scores contains {"rule_name": "Living room HDR", "score": 200} if {
    "hdr10+" in input.release.hdr
}

# Reject full Blu-ray remuxes to cap bitrate
custom_rejections contains "skip_remux" if {
    effective_source == "bluray_remux"
}
```

Install the policy and inspect candidate scores (including rejected releases) against a library title:

```sh
rustarrr policy set --policyId player --name Player \
  --kind scoring --regoSource "$(cat player.rego)" --enabled
rustarrr download releases --titleId ID --includeRejected
```

To disable a policy without deleting it, pass `--enabled=false` as a single argument.
