use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use rustarrr_domain::{ParsedRelease, Quality, QualitySource, ReleaseType, Resolution};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, ExistingRelease, MultiSeasonPolicy,
    NativeQualityProfile, PlayCacheEntry, PlaysCacheInput, PlaysCachePolicy, ProperUpgradePolicy,
    QualityProfile, QualityProfileItem, ReleaseEvaluationInput, ScoringEngine, ScoringMode,
};
use serde_json::json;

const QUALITIES: &[&str] = &[
    "SDTV",
    "HDTV-720p",
    "WEBDL-720p",
    "WEBRip-720p",
    "Bluray-720p",
    "HDTV-1080p",
    "WEBDL-1080p",
    "WEBRip-1080p",
    "Bluray-1080p",
    "Remux-1080p",
];

fn reference_quality_decision(
    profile: &QualityProfile,
    cand_q: &str,
    cand_score: i32,
    cand_rev: (u8, bool),
    existing: Option<(&str, i32, (u8, bool))>,
) -> (bool, Vec<String>) {
    let find_rank = |q: &str| -> Option<(usize, bool)> {
        profile.items.iter().enumerate().find_map(|(idx, item)| {
            if item.items.is_empty() {
                item.name
                    .eq_ignore_ascii_case(q)
                    .then_some((idx, item.allowed))
            } else {
                item.items
                    .iter()
                    .any(|m| m.name.eq_ignore_ascii_case(q))
                    .then_some((idx, item.allowed))
            }
        })
    };

    let cutoff_rank = profile.cutoff_name.as_deref().and_then(|c| {
        profile.items.iter().enumerate().find_map(|(idx, item)| {
            let matches_self = item.name.eq_ignore_ascii_case(c);
            let matches_child = item.items.iter().any(|m| m.name.eq_ignore_ascii_case(c));
            (matches_self || matches_child).then_some(idx)
        })
    });

    let cand_lookup = find_rank(cand_q);
    let quality_allowed = cand_lookup.is_some_and(|(_, allowed)| allowed);
    let cand_rank: i32 = cand_lookup.map_or(-1, |(idx, _)| idx as i32);

    let mut rejections = Vec::new();
    if !quality_allowed {
        rejections.push("quality_not_allowed".to_owned());
    }
    if cand_score < profile.min_format_score {
        rejections.push("below_min_format_score".to_owned());
    }

    if let Some((ex_q, ex_score, ex_rev)) = existing {
        if !profile.upgrade_allowed {
            rejections.push("upgrades_not_allowed".to_owned());
        } else if quality_allowed {
            let ex_rank: i32 = find_rank(ex_q).map_or(-1, |(idx, _)| idx as i32);
            if cand_rank < ex_rank {
                rejections.push("not_an_upgrade_lower_quality".to_owned());
            } else if cand_rank > ex_rank {
                if let Some(c_rank) = cutoff_rank
                    && ex_rank >= c_rank as i32
                {
                    rejections.push("quality_cutoff_already_met".to_owned());
                }
            } else {
                let is_rev_upgrade = cand_rev > ex_rev && cand_score >= ex_score;
                if !is_rev_upgrade {
                    if ex_score >= profile.cutoff_format_score {
                        rejections.push("cf_score_cutoff_already_met".to_owned());
                    } else if cand_score - ex_score < profile.min_upgrade_format_score {
                        rejections.push("not_an_upgrade_cf_score".to_owned());
                    }
                }
            }
        }
    }

    (rejections.is_empty(), rejections)
}

#[derive(Debug, Clone)]
struct GeneratedSpec {
    impl_kind: u8,
    token_idx: usize,
    negate: bool,
    required: bool,
}

fn arb_generated_spec() -> impl Strategy<Value = GeneratedSpec> {
    (0u8..3, 0usize..4, any::<bool>(), any::<bool>()).prop_map(
        |(impl_kind, token_idx, negate, required)| GeneratedSpec {
            impl_kind,
            token_idx,
            negate,
            required,
        },
    )
}

fn reference_cf_match(
    specs: &[GeneratedSpec],
    title_flags: &[bool; 4],
    group_idx: Option<usize>,
    res_idx: usize,
) -> bool {
    if specs.is_empty() {
        return false;
    }

    let mut by_impl: BTreeMap<u8, Vec<(bool, bool)>> = BTreeMap::new();
    for s in specs {
        let raw = match s.impl_kind {
            0 => title_flags[s.token_idx],
            1 => group_idx == Some(s.token_idx),
            _ => res_idx == s.token_idx,
        };
        let evaluated = raw ^ s.negate;
        by_impl
            .entry(s.impl_kind)
            .or_default()
            .push((s.required, evaluated));
    }

    by_impl.values().all(|group| {
        let all_required_ok = group.iter().filter(|(req, _)| *req).all(|(_, ok)| *ok);
        let optionals: Vec<bool> = group
            .iter()
            .filter(|(req, _)| !*req)
            .map(|(_, ok)| *ok)
            .collect();
        let any_optional_ok = optionals.is_empty() || optionals.into_iter().any(|ok| ok);
        all_required_ok && any_optional_ok
    })
}

fn arb_play_entries() -> impl Strategy<Value = Vec<PlayCacheEntry>> {
    prop::collection::vec(
        (
            0u64..=10_000_000_000,
            -1_000_000i64..=1_000_000,
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        ),
        0..20,
    )
    .prop_map(|raw| {
        raw.into_iter()
            .enumerate()
            .map(
                |(idx, (size_bytes, last_watched_at, is_last_watched, kept, actively_playing))| {
                    PlayCacheEntry {
                        id: format!("play-{idx:02}"),
                        size_bytes,
                        last_watched_at,
                        is_last_watched,
                        kept,
                        actively_playing,
                    }
                },
            )
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(80))]

    #[test]
    fn quality_profile_cutoffs_upgrades_and_min_score_match_independent_model(
        allowed_mask in prop::array::uniform8(any::<bool>()),
        upgrade_allowed in any::<bool>(),
        cutoff_idx in prop::option::of(0usize..8),
        min_format_score in -500i32..=500,
        cutoff_format_score in -500i32..=1000,
        min_upgrade_format_score in 1i32..=200,
        cand_q_idx in 0usize..10,
        cand_has_bonus in any::<bool>(),
        bonus_score in -1000i32..=1000,
        cand_proper in any::<bool>(),
        cand_repack in any::<bool>(),
        cand_real in 0u8..=2,
        has_existing in any::<bool>(),
        ex_q_idx in 0usize..10,
        ex_score in -1000i32..=1000,
        ex_proper in any::<bool>(),
        ex_repack in any::<bool>(),
        ex_real in 0u8..=2,
    ) {
        let items = vec![
            QualityProfileItem::leaf("SDTV", allowed_mask[0]),
            QualityProfileItem::leaf("HDTV-720p", allowed_mask[1]),
            QualityProfileItem::group("WEB-720p", allowed_mask[2], ["WEBDL-720p", "WEBRip-720p"]),
            QualityProfileItem::leaf("Bluray-720p", allowed_mask[3]),
            QualityProfileItem::leaf("HDTV-1080p", allowed_mask[4]),
            QualityProfileItem::group("WEB-1080p", allowed_mask[5], ["WEBDL-1080p", "WEBRip-1080p"]),
            QualityProfileItem::leaf("Bluray-1080p", allowed_mask[6]),
            QualityProfileItem::leaf("Remux-1080p", allowed_mask[7]),
        ];
        let cutoff_name = cutoff_idx.map(|i| items[i].name.clone());

        let profile = QualityProfile {
            name: "PropProfile".to_owned(),
            upgrade_allowed,
            cutoff_name,
            min_format_score,
            cutoff_format_score,
            min_upgrade_format_score,
            items,
            format_scores: BTreeMap::from([("bonus-cf".to_owned(), bonus_score)]),
        };

        let bonus_cf = CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "bonus-cf".to_owned(),
            specifications: vec![CfSpecification {
                name: "s".to_owned(),
                implementation: "ReleaseTitleSpecification".to_owned(),
                negate: false,
                required: true,
                fields: BTreeMap::from([("value".to_owned(), json!(r"\bBONUS\b"))]),
            }],
        };
        let engine = ScoringEngine::from_custom_formats(&[bonus_cf]).expect("compile engine");

        let cand_q = QUALITIES[cand_q_idx];
        let raw_title = if cand_has_bonus {
            "Movie.2024.BONUS.1080p-GRP"
        } else {
            "Movie.2024.1080p-GRP"
        };
        let release = ParsedRelease {
            raw_title: raw_title.to_owned(),
            quality: Quality {
                source: QualitySource::Bluray,
                resolution: Resolution::Fhd1080,
                proper: cand_proper,
                repack: cand_repack,
                real: cand_real,
            },
            ..ParsedRelease::default()
        };
        let mut input = ReleaseEvaluationInput::new(AppDialect::Radarr, release);
        input.quality_name = Some(cand_q.to_owned());

        let existing_model = if has_existing {
            let ex_q = QUALITIES[ex_q_idx];
            input.existing = Some(ExistingRelease {
                quality_name: ex_q.to_owned(),
                cf_score: ex_score,
                proper: ex_proper,
                repack: ex_repack,
                real: ex_real,
                embedded_subtitle_languages: Vec::new(),
            });
            Some((ex_q, ex_score, (ex_real, ex_proper || ex_repack)))
        } else {
            None
        };

        let decision = engine.evaluate(&profile, &input).expect("eval");
        let expected_score = if cand_has_bonus { bonus_score } else { 0 };
        let cand_rev = (cand_real, cand_proper || cand_repack);
        let (expected_accepted, expected_rejections) =
            reference_quality_decision(&profile, cand_q, expected_score, cand_rev, existing_model);

        prop_assert_eq!(decision.total_score, expected_score);
        prop_assert_eq!(decision.accepted, expected_accepted);
        prop_assert_eq!(decision.rejections, expected_rejections);
    }

    #[test]
    fn cf_boolean_algebra_matches_independent_model(
        specs in prop::collection::vec(arb_generated_spec(), 0..8),
        title_flags in prop::array::uniform4(any::<bool>()),
        group_idx in prop::option::of(0usize..4),
        res_idx in 0usize..4,
    ) {
        const TITLE_TOKENS: [&str; 4] = ["ALPHA", "BETA", "GAMMA", "DELTA"];
        const GROUPS: [&str; 4] = ["GrpA", "GrpB", "GrpC", "GrpD"];
        const RESOLUTIONS: [Resolution; 4] = [
            Resolution::Sd480,
            Resolution::Hd720,
            Resolution::Fhd1080,
            Resolution::Uhd2160,
        ];
        const RES_PX: [u32; 4] = [480, 720, 1080, 2160];

        let cf_specs: Vec<CfSpecification> = specs
            .iter()
            .enumerate()
            .map(|(idx, s)| match s.impl_kind {
                0 => CfSpecification {
                    name: format!("t{idx}"),
                    implementation: "ReleaseTitleSpecification".to_owned(),
                    negate: s.negate,
                    required: s.required,
                    fields: BTreeMap::from([(
                        "value".to_owned(),
                        json!(format!(r"\b{}\b", TITLE_TOKENS[s.token_idx])),
                    )]),
                },
                1 => CfSpecification {
                    name: format!("g{idx}"),
                    implementation: "ReleaseGroupSpecification".to_owned(),
                    negate: s.negate,
                    required: s.required,
                    fields: BTreeMap::from([(
                        "value".to_owned(),
                        json!(format!("^{}$", GROUPS[s.token_idx])),
                    )]),
                },
                _ => CfSpecification {
                    name: format!("r{idx}"),
                    implementation: "ResolutionSpecification".to_owned(),
                    negate: s.negate,
                    required: s.required,
                    fields: BTreeMap::from([("value".to_owned(), json!(RES_PX[s.token_idx]))]),
                },
            })
            .collect();

        let cf = CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "algebra-cf".to_owned(),
            specifications: cf_specs,
        };
        let engine = ScoringEngine::from_custom_formats(&[cf]).expect("compile algebra cf");

        let mut parts = vec!["Synthetic.2024".to_owned()];
        for (i, &present) in title_flags.iter().enumerate() {
            if present {
                parts.push(TITLE_TOKENS[i].to_owned());
            }
        }
        let raw_title = parts.join(".");
        let release = ParsedRelease {
            raw_title,
            release_group: group_idx.map(|i| GROUPS[i].to_owned()),
            quality: Quality {
                source: QualitySource::Bluray,
                resolution: RESOLUTIONS[res_idx],
                ..Quality::default()
            },
            ..ParsedRelease::default()
        };
        let mut input = ReleaseEvaluationInput::new(AppDialect::Radarr, release);
        input.quality_name = Some("Bluray-1080p".to_owned());

        let profile = QualityProfile {
            name: "AlgebraProfile".to_owned(),
            upgrade_allowed: false,
            cutoff_name: None,
            min_format_score: -100,
            cutoff_format_score: 0,
            min_upgrade_format_score: 1,
            items: vec![QualityProfileItem::leaf("Bluray-1080p", true)],
            format_scores: BTreeMap::from([("algebra-cf".to_owned(), 42)]),
        };

        let decision = engine.evaluate(&profile, &input).expect("eval algebra");
        let expected_match = reference_cf_match(&specs, &title_flags, group_idx, res_idx);
        let actual_match = decision
            .matched_rules
            .iter()
            .any(|r| r.rule_name == "algebra-cf");
        prop_assert_eq!(actual_match, expected_match);
        prop_assert_eq!(decision.total_score, if expected_match { 42 } else { 0 });
    }

    #[test]
    fn plays_cache_eviction_holds_all_safety_ordering_and_minimality_invariants(
        cap_bytes in 0u64..=30_000_000_000,
        entries in arb_play_entries(),
    ) {
        let policy = PlaysCachePolicy::new().expect("compile lifecycle policy");
        let plan = policy
            .plan_evictions(&PlaysCacheInput {
                cap_bytes,
                entries: entries.clone(),
            })
            .expect("plan evictions");

        let by_id: BTreeMap<&str, &PlayCacheEntry> =
            entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let total_before: u64 = entries.iter().map(|e| e.size_bytes).sum();
        prop_assert_eq!(plan.total_bytes_before, total_before);
        prop_assert_eq!(plan.cap_bytes, cap_bytes);

        let evicted_set: BTreeSet<&str> = plan.evict_ids.iter().map(String::as_str).collect();
        prop_assert_eq!(evicted_set.len(), plan.evict_ids.len());

        let mut freed = 0u64;
        let mut prev_key: Option<(i64, &str)> = None;
        for id in &plan.evict_ids {
            let entry = by_id[id.as_str()];
            prop_assert!(!entry.is_last_watched);
            prop_assert!(!entry.kept);
            prop_assert!(!entry.actively_playing);
            prop_assert!(entry.size_bytes > 0);

            let key = (entry.last_watched_at, entry.id.as_str());
            if let Some(prev) = prev_key {
                prop_assert!(prev <= key);
            }
            prev_key = Some(key);
            freed += entry.size_bytes;
        }

        prop_assert_eq!(plan.freed_bytes, freed);
        prop_assert_eq!(plan.projected_bytes_after, total_before - freed);
        prop_assert_eq!(plan.over_cap_after_eviction, plan.projected_bytes_after > cap_bytes);

        if let Some(max_evicted_key) = prev_key {
            for entry in &entries {
                let eligible = !entry.is_last_watched
                    && !entry.kept
                    && !entry.actively_playing
                    && entry.size_bytes > 0;
                if eligible && !evicted_set.contains(entry.id.as_str()) {
                    let retained_key = (entry.last_watched_at, entry.id.as_str());
                    prop_assert!(max_evicted_key <= retained_key);
                }
            }
        }

        if let Some(last_id) = plan.evict_ids.last() {
            let last_size = by_id[last_id.as_str()].size_bytes;
            prop_assert!(plan.projected_bytes_after + last_size > cap_bytes);
        }

        let evictable_total: u64 = entries
            .iter()
            .filter(|e| !e.is_last_watched && !e.kept && !e.actively_playing && e.size_bytes > 0)
            .map(|e| e.size_bytes)
            .sum();
        if total_before.saturating_sub(cap_bytes) <= evictable_total {
            prop_assert!(plan.projected_bytes_after <= cap_bytes);
            prop_assert!(!plan.over_cap_after_eviction);
        } else {
            prop_assert_eq!(plan.freed_bytes, evictable_total);
            prop_assert!(plan.over_cap_after_eviction);
        }
    }

    #[test]
    fn native_scoring_proper_policy_and_multi_season_packs_match_reference_model(
        pack_mask in 1u8..64,
        wanted_mask in 0u8..64,
        policy_idx in 0u8..3,
        same_group in any::<bool>(),
        cand_proper in any::<bool>(),
        cand_weight in 0i32..=2000,
        ex_score in 0i32..=2500,
        cutoff_score in 0i32..=2500,
        min_upgrade in 1i32..=200,
    ) {
        let multi_season_policy = match policy_idx {
            0 => MultiSeasonPolicy::AllContainedWanted,
            1 => MultiSeasonPolicy::AnyWantedOverlap,
            _ => MultiSeasonPolicy::ExactMatch,
        };
        let pack_seasons: Vec<u32> = (0..6u32).filter(|i| (pack_mask & (1 << i)) != 0).map(|i| i + 1).collect();
        let wanted_seasons: Vec<u32> = (0..6u32).filter(|i| (wanted_mask & (1 << i)) != 0).map(|i| i + 1).collect();

        let profile = NativeQualityProfile {
            profile: QualityProfile {
                name: "PropNative".to_owned(),
                upgrade_allowed: true,
                cutoff_name: None,
                min_format_score: 0,
                cutoff_format_score: cutoff_score,
                min_upgrade_format_score: min_upgrade,
                items: vec![
                    QualityProfileItem::leaf("WEBDL-1080p", true),
                    QualityProfileItem::leaf("Bluray-1080p", true),
                ],
                format_scores: BTreeMap::new(),
            },
            scoring_mode: ScoringMode::NativeAttributeWeighted,
            proper_upgrade_policy: Some(ProperUpgradePolicy::SameGroupOrHigherScore),
            multi_season_policy,
            quality_weights: BTreeMap::from([("WEBDL-1080p".to_owned(), cand_weight)]),
        };

        let engine = ScoringEngine::from_rego_modules(vec![]).expect("compile engine");
        let release = ParsedRelease {
            raw_title: "Show.S01.1080p.WEB-DL-GRP".to_owned(),
            season: pack_seasons.first().copied(),
            seasons: pack_seasons.clone(),
            release_type: ReleaseType::SeasonPack,
            quality: Quality {
                source: QualitySource::WebDl,
                resolution: Resolution::Fhd1080,
                proper: cand_proper,
                ..Quality::default()
            },
            release_group: Some(if same_group { "NTb" } else { "Other" }.to_owned()),
            ..ParsedRelease::default()
        };
        let mut input = ReleaseEvaluationInput::native(release);
        input.wanted_seasons = wanted_seasons.clone();
        input.existing = Some(ExistingRelease {
            quality_name: "WEBDL-1080p".to_owned(),
            cf_score: ex_score,
            proper: false,
            repack: false,
            real: 0,
            embedded_subtitle_languages: Vec::new(),
        });
        input.existing_release_group = Some("NTb".to_owned());

        let decision = engine.evaluate_native(&profile, &input).expect("eval native");
        prop_assert_eq!(
            decision.matched_rules.iter().map(|r| r.score).sum::<i32>(),
            decision.total_score
        );
        prop_assert_eq!(decision.total_score, cand_weight);

        let is_rev_upgrade = cand_proper && ((same_group && cand_weight >= ex_score) || cand_weight > ex_score);
        let mut expected_rejs = Vec::new();
        if !is_rev_upgrade {
            if ex_score >= cutoff_score {
                expected_rejs.push("cf_score_cutoff_already_met".to_owned());
            } else if cand_weight - ex_score < min_upgrade {
                expected_rejs.push("not_an_upgrade_cf_score".to_owned());
            }
        }
        if !wanted_seasons.is_empty() {
            let p_set: BTreeSet<u32> = pack_seasons.iter().copied().collect();
            let w_set: BTreeSet<u32> = wanted_seasons.iter().copied().collect();
            let has_overlap = !p_set.is_disjoint(&w_set);
            if !has_overlap {
                expected_rejs.push("pack_no_wanted_seasons".to_owned());
            } else {
                if matches!(
                    multi_season_policy,
                    MultiSeasonPolicy::AllContainedWanted | MultiSeasonPolicy::ExactMatch
                ) && !p_set.is_subset(&w_set)
                {
                    expected_rejs.push("pack_contains_unwanted_seasons".to_owned());
                }
                if multi_season_policy == MultiSeasonPolicy::ExactMatch && !w_set.is_subset(&p_set) {
                    expected_rejs.push("pack_missing_wanted_seasons".to_owned());
                }
            }
        }
        prop_assert_eq!(&decision.rejections, &expected_rejs);
        prop_assert_eq!(decision.accepted, expected_rejs.is_empty());
    }
}
