use std::collections::HashSet;

use chrono::{Days, NaiveDate, TimeZone, Utc};
use proptest::prelude::*;
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, ParsedRelease,
    ReleaseType, TitleMetadata,
};
use rustarrr_meta::{
    AnimeEpisodeMap, CourId, FribbEntry, FribbEpisodeOffset, FribbSeasonRef, evaluate_aired_guard,
};

fn build_series_episodes(season_lengths: &[u32], special_count: u32) -> Vec<EpisodeMetadata> {
    let mut episodes = Vec::new();
    let base_date = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();

    for sp in 1..=special_count {
        episodes.push(EpisodeMetadata {
            season_number: 0,
            episode_number: sp,
            absolute_number: None,
            name: Some(format!("Special {sp}")),
            air_date: Some(base_date + Days::new(u64::from(sp))),
            canon_status: CanonStatus::Unknown,
        });
    }

    let mut day_offset: u64 = 10;
    for (idx, &len) in season_lengths.iter().enumerate() {
        let season = (idx as u32) + 1;
        for ep in 1..=len {
            episodes.push(EpisodeMetadata {
                season_number: season,
                episode_number: ep,
                absolute_number: None,
                name: Some(format!("S{season}E{ep}")),
                air_date: Some(base_date + Days::new(day_offset)),
                canon_status: CanonStatus::Canon,
            });
            day_offset += 7;
        }
    }

    episodes
}

fn oracle_seasonal_to_abs(season_lengths: &[u32], season: u32, episode: u32) -> Option<u32> {
    if season == 0 || episode == 0 {
        return None;
    }
    let idx = (season - 1) as usize;
    let &len = season_lengths.get(idx)?;
    if episode > len {
        return None;
    }
    let prefix: u32 = season_lengths[..idx].iter().sum();
    Some(prefix + episode)
}

fn oracle_abs_to_seasonal(season_lengths: &[u32], abs: u32) -> Option<(u32, u32)> {
    if abs == 0 {
        return None;
    }
    let mut rem = abs;
    for (idx, &len) in season_lengths.iter().enumerate() {
        if rem <= len {
            return Some(((idx as u32) + 1, rem));
        }
        rem -= len;
    }
    None
}

proptest! {
    #[test]
    fn absolute_seasonal_mapping_is_exact_bijection(
        season_lengths in prop::collection::vec(1u32..=26, 1..=5),
        special_count in 0u32..=5,
        extra_probe in 1u32..=20,
    ) {
        let episodes = build_series_episodes(&season_lengths, special_count);
        let map = AnimeEpisodeMap::try_build(&episodes, None, &[], None).unwrap();
        let total_regular: u32 = season_lengths.iter().sum();

        for (idx, &len) in season_lengths.iter().enumerate() {
            let s = (idx as u32) + 1;
            for e in 1..=len {
                let expected_abs = oracle_seasonal_to_abs(&season_lengths, s, e).unwrap();
                prop_assert_eq!(map.seasonal_to_absolute(s, e), Some(expected_abs));
                let roundtrip = map.absolute_to_seasonal(expected_abs).unwrap();
                prop_assert_eq!((roundtrip.tvdb_season, roundtrip.tvdb_episode), (s, e));
            }
        }

        for abs in 1..=total_regular {
            let (expected_s, expected_e) = oracle_abs_to_seasonal(&season_lengths, abs).unwrap();
            let mapped = map.absolute_to_seasonal(abs).unwrap();
            prop_assert_eq!((mapped.tvdb_season, mapped.tvdb_episode), (expected_s, expected_e));
            prop_assert_eq!(map.seasonal_to_absolute(expected_s, expected_e), Some(abs));
        }

        for sp in 1..=special_count {
            prop_assert_eq!(map.seasonal_to_absolute(0, sp), None);
        }

        prop_assert!(map.absolute_to_seasonal(0).is_none());
        prop_assert!(map.absolute_to_seasonal(total_regular + extra_probe).is_none());
    }

    #[test]
    fn mixed_explicit_and_synthesized_absolutes_preserve_bijection_or_reject_duplicates(
        explicit_opts in prop::collection::vec(
            prop_oneof![
                3 => Just(None),
                3 => (1u32..=25).prop_map(Some),
                1 => Just(Some(u32::MAX)),
                1 => Just(Some(u32::MAX - 1)),
            ],
            1..=15,
        ),
    ) {
        let base_date = NaiveDate::from_ymd_opt(2023, 1, 1).unwrap();
        let episodes: Vec<EpisodeMetadata> = explicit_opts
            .iter()
            .enumerate()
            .map(|(idx, &abs)| EpisodeMetadata {
                season_number: 1,
                episode_number: (idx as u32) + 1,
                absolute_number: abs,
                name: None,
                air_date: Some(base_date + Days::new((idx as u64) * 7)),
                canon_status: CanonStatus::Canon,
            })
            .collect();

        let mut seen_explicit = HashSet::new();
        let has_dup_explicit = explicit_opts
            .iter()
            .flatten()
            .any(|&abs| !seen_explicit.insert(abs));

        let strict_res = AnimeEpisodeMap::try_build(&episodes, None, &[], None);
        if has_dup_explicit {
            let is_invalid = matches!(strict_res, Err(ExtensionError::InvalidInput { .. }));
            prop_assert!(is_invalid);
        } else {
            let map = strict_res.unwrap();
            let mut seen_assigned = HashSet::new();
            for ep in &episodes {
                let assigned = map.seasonal_to_absolute(1, ep.episode_number).unwrap();
                if let Some(explicit) = ep.absolute_number {
                    prop_assert_eq!(assigned, explicit);
                }
                prop_assert!(seen_assigned.insert(assigned));
                let back = map.absolute_to_seasonal(assigned).unwrap();
                prop_assert_eq!((back.tvdb_season, back.tvdb_episode), (1, ep.episode_number));
            }
            prop_assert_eq!(seen_assigned.len(), episodes.len());
        }

        let map_non_strict = AnimeEpisodeMap::build(&episodes, None, &[], None);
        let mut seen_non_strict = HashSet::new();
        for ep in &episodes {
            let assigned = map_non_strict
                .seasonal_to_absolute(1, ep.episode_number)
                .unwrap();
            prop_assert!(seen_non_strict.insert(assigned));
            let back = map_non_strict.absolute_to_seasonal(assigned).unwrap();
            prop_assert_eq!((back.tvdb_season, back.tvdb_episode), (1, ep.episode_number));
        }
        prop_assert_eq!(seen_non_strict.len(), episodes.len());
    }

    #[test]
    fn split_cour_mapping_is_exact_bijection(
        cour_lengths in prop::collection::vec(1u32..=15, 1..=4),
        season_number in 1u32..=4,
    ) {
        let total_in_season: u32 = cour_lengths.iter().sum();
        let base_date = NaiveDate::from_ymd_opt(2022, 1, 1).unwrap();
        let episodes: Vec<EpisodeMetadata> = (1..=total_in_season)
            .map(|ep| EpisodeMetadata {
                season_number,
                episode_number: ep,
                absolute_number: Some(ep),
                name: None,
                air_date: Some(base_date + Days::new(u64::from(ep) * 7)),
                canon_status: CanonStatus::Canon,
            })
            .collect();

        let mut cours = Vec::new();
        let mut offset = 0u32;
        for (i, &len) in cour_lengths.iter().enumerate() {
            let id_base = 1000 + (i as u64);
            cours.push(FribbEntry {
                media_type: Some("TV".to_owned()),
                tvdb_id: Some(99999),
                anidb_id: Some(id_base),
                anilist_id: Some(id_base + 100),
                mal_id: Some(id_base + 200),
                season: Some(FribbSeasonRef {
                    tvdb: Some(season_number),
                    tmdb: None,
                }),
                episode_offset: if offset == 0 {
                    None
                } else {
                    Some(FribbEpisodeOffset {
                        tvdb: Some(offset),
                        tmdb: None,
                    })
                },
                ..FribbEntry::default()
            });
            offset += len;
        }

        let map = AnimeEpisodeMap::try_build(&episodes, None, &cours, None).unwrap();

        let mut expected_offset = 0u32;
        for (i, &len) in cour_lengths.iter().enumerate() {
            let id_base = 1000 + (i as u64);
            for cour_ep in 1..=len {
                let expected_tvdb_ep = expected_offset + cour_ep;
                let by_anidb = map
                    .cour_to_tvdb(CourId::AniDb { id: id_base }, cour_ep)
                    .unwrap();
                prop_assert_eq!(
                    (by_anidb.tvdb_season, by_anidb.tvdb_episode),
                    (season_number, expected_tvdb_ep)
                );

                let by_anilist = map
                    .cour_to_tvdb(CourId::AniList { id: id_base + 100 }, cour_ep)
                    .unwrap();
                prop_assert_eq!(by_anilist.tvdb_episode, expected_tvdb_ep);

                let inverse = map.tvdb_to_cour(season_number, expected_tvdb_ep).unwrap();
                prop_assert_eq!(inverse.anidb_id, Some(id_base));
                prop_assert_eq!(inverse.anilist_id, Some(id_base + 100));
                prop_assert_eq!(inverse.mal_id, Some(id_base + 200));
                prop_assert_eq!(inverse.cour_episode, cour_ep);
            }
            expected_offset += len;
        }
    }

    #[test]
    fn aired_guard_matches_independent_oracle_for_all_dates_and_ranges(
        aired_regular in 0u32..=20,
        future_regular in 0u32..=10,
        missing_date_regular in 0u32..=5,
        aired_specials in 0u32..=4,
        future_specials in 0u32..=3,
        authoritative_cap in prop::option::of(0u32..=25),
        req_abs in prop::collection::vec(1u32..=40, 1..=3),
        req_special in 1u32..=8,
    ) {
        let today = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let now = Utc.from_utc_datetime(&today.and_hms_opt(12, 0, 0).unwrap());

        let mut episodes = Vec::new();
        for sp in 1..=aired_specials {
            episodes.push(EpisodeMetadata {
                season_number: 0,
                episode_number: sp,
                absolute_number: None,
                name: None,
                air_date: Some(today - Days::new(u64::from(sp))),
                canon_status: CanonStatus::Unknown,
            });
        }
        for sp in 1..=future_specials {
            episodes.push(EpisodeMetadata {
                season_number: 0,
                episode_number: aired_specials + sp,
                absolute_number: None,
                name: None,
                air_date: Some(today + Days::new(u64::from(sp))),
                canon_status: CanonStatus::Unknown,
            });
        }

        let mut abs = 1u32;
        for _ in 0..aired_regular {
            episodes.push(EpisodeMetadata {
                season_number: 1,
                episode_number: abs,
                absolute_number: Some(abs),
                name: None,
                air_date: Some(today - Days::new(u64::from(aired_regular - abs + 1))),
                canon_status: CanonStatus::Canon,
            });
            abs += 1;
        }
        for k in 1..=future_regular {
            episodes.push(EpisodeMetadata {
                season_number: 1,
                episode_number: abs,
                absolute_number: Some(abs),
                name: None,
                air_date: Some(today + Days::new(u64::from(k))),
                canon_status: CanonStatus::Canon,
            });
            abs += 1;
        }
        for _ in 0..missing_date_regular {
            episodes.push(EpisodeMetadata {
                season_number: 1,
                episode_number: abs,
                absolute_number: Some(abs),
                name: None,
                air_date: None,
                canon_status: CanonStatus::Canon,
            });
            abs += 1;
        }

        let title = TitleMetadata {
            name: "Oracle Anime".to_owned(),
            kind: MediaKind::Anime,
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(123456),
                ..ExternalIds::default()
            },
            aired_episode_count: authoritative_cap,
            episodes,
        };

        let release = ParsedRelease {
            absolute_episodes: req_abs.clone(),
            release_type: if req_abs.len() > 1 {
                ReleaseType::MultiEpisode
            } else {
                ReleaseType::SingleEpisode
            },
            ..ParsedRelease::default()
        };

        let regular_total = aired_regular + future_regular + missing_date_regular;
        let expected_allowed = if regular_total == 0 {
            match authoritative_cap {
                Some(cap) => req_abs.iter().all(|&ep| ep >= 1 && ep <= cap),
                None => true,
            }
        } else if let Some(cap) = authoritative_cap
            && cap > regular_total
        {
            req_abs.iter().all(|&ep| {
                if ep <= aired_regular {
                    true
                } else if ep <= regular_total {
                    false
                } else {
                    ep <= cap
                }
            })
        } else {
            let effective_aired = match authoritative_cap {
                Some(cap) => aired_regular.min(cap),
                None => aired_regular,
            };
            req_abs.iter().all(|&ep| ep >= 1 && ep <= effective_aired)
        };

        let decision = evaluate_aired_guard(&release, &title, None, now);
        prop_assert_eq!(decision.allowed, expected_allowed);
        prop_assert_eq!(decision.rejections.is_empty(), expected_allowed);

        let special_release = ParsedRelease {
            season: Some(0),
            seasons: vec![0],
            episodes: vec![req_special],
            release_type: ReleaseType::SingleEpisode,
            ..ParsedRelease::default()
        };
        let has_specials = aired_specials + future_specials > 0;
        let expected_special_allowed = if has_specials {
            req_special <= aired_specials
        } else {
            regular_total == 0 && authoritative_cap.is_none()
        };
        let special_decision = evaluate_aired_guard(&special_release, &title, None, now);
        prop_assert_eq!(special_decision.allowed, expected_special_allowed);
    }
}
