---
title: Quality & scoring rules
description: See why a release lost, change your quality cutoff or write a rule for your own player.
---

## Inspect a decision

Replace `ID` with a title ID from your library. Look for a rejection first. A rejected release can't win on points.

```sh
rustarrr download releases --titleId ID --includeRejected
rustarrr profile list
rustarrr policy list
```

## Choose a profile

Pass `--profileId native-media` for movies and shows or `--profileId native-anime` for anime when adding a title. The media profile accepts 1080p and 2160p. The anime profile targets 1080p and favors Blu-ray over web releases.

Use [profile set](/guides/subtitles/#choose-languages) to choose a cutoff, allow upgrades and set a minimum format score. The cutoff tells rustarrr when to stop upgrading.

## Built-in scoring rules

- `native_trash` adds 1,500 points for Dolby Vision and 600 for HDR10+. It rejects full Blu-ray disc images and certain low-quality release groups.
- `native_seadex_anime` awards 2,000 points for SeaDex Best and 100 for dual audio. It recognizes known simulcast groups even when the title omits the source.

## Write a Rego rule

If your player handles HDR10+ well but struggles with remuxes, give the first a bonus and reject the second. Save both rules in one file.

```rego title="player.rego"
package rustarrr.rules

import rego.v1

rule_scores contains {"rule_name": "Living room HDR", "score": 200} if {
    "hdr10+" in input.release.hdr
}

custom_rejections contains "skip_remux" if {
    effective_source == "bluray_remux"
}
```

Save the policy under a new ID, then inspect the same title again. Use `--enabled=false` in the same command to turn the policy off.

```sh
rustarrr policy set --policyId player --name Player \
  --kind scoring --regoSource "$(cat player.rego)" --enabled
rustarrr download releases --titleId ID --includeRejected
```
