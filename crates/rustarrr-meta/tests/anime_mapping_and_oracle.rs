use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExternalIds, MediaKind, ParsedRelease, ReleaseType, TitleMetadata,
};
use rustarrr_meta::{
    AiredGuardRejection, AniListConfig, AniListProvider, AnimeEpisodeMap, CanonFillerMap, CourId,
    EpisodeListCompleteness, FribbClient, FribbEntry, FribbEpisodeOffset, FribbSeasonRef,
    InMemoryMetadataCache, MetadataRouter, MetadataRouterConfig, SkyHookConfig, SkyHookProvider,
    XemClient, XemCoordinate, XemMapping, XemRow, evaluate_aired_guard,
    infer_episode_list_completeness,
};
use rustarrr_parse::parse_release;
use serde_json::json;
use tokio::net::TcpListener;

// Provenance: Verified against live Sonarr 4.0.20 /api/v3/episode & /api/v3/parse
// and public SkyHook for Black Clover (TVDB 331753):
//   - S00 specials (abs = None), S01E01..E170 (abs = 1..170, sceneAbs = 1..170),
//   - S02E01..E24 (abs = 171..194, XEM sceneAbs resets to 1..24, S02E01 airs 2026-10-03).
fn black_clover_fixture() -> (TitleMetadata, XemMapping, CanonFillerMap) {
    let mut episodes = vec![
        EpisodeMetadata {
            season_number: 0,
            episode_number: 1,
            absolute_number: None,
            name: Some("Jump Festa 2016 Special".to_owned()),
            air_date: NaiveDate::from_ymd_opt(2016, 11, 27),
            canon_status: CanonStatus::Unknown,
        },
        EpisodeMetadata {
            season_number: 0,
            episode_number: 2,
            absolute_number: None,
            name: Some("Jump Festa 2018 Special".to_owned()),
            air_date: NaiveDate::from_ymd_opt(2018, 11, 25),
            canon_status: CanonStatus::Unknown,
        },
    ];

    let mut xem_rows = Vec::new();
    let s1_start = NaiveDate::from_ymd_opt(2017, 10, 3).unwrap();
    for ep in 1..=170u32 {
        let air_date = s1_start + chrono::Days::new(u64::from(ep - 1) * 7);
        episodes.push(EpisodeMetadata {
            season_number: 1,
            episode_number: ep,
            absolute_number: Some(ep),
            name: Some(format!("Episode {ep}")),
            air_date: Some(air_date),
            canon_status: CanonStatus::Unknown,
        });
        xem_rows.push(XemRow {
            tvdb: Some(XemCoordinate {
                season: 1,
                episode: ep,
                absolute: Some(ep),
            }),
            scene: Some(XemCoordinate {
                season: 1,
                episode: ep,
                absolute: Some(ep),
            }),
            anidb: Some(XemCoordinate {
                season: 1,
                episode: ep,
                absolute: Some(ep),
            }),
        });
    }

    let s2_start = NaiveDate::from_ymd_opt(2026, 10, 3).unwrap();
    for ep in 1..=24u32 {
        let abs = 170 + ep;
        let air_date = s2_start + chrono::Days::new(u64::from(ep - 1) * 7);
        episodes.push(EpisodeMetadata {
            season_number: 2,
            episode_number: ep,
            absolute_number: Some(abs),
            name: Some(format!("Season 2 Episode {ep}")),
            air_date: Some(air_date),
            canon_status: CanonStatus::Unknown,
        });
        xem_rows.push(XemRow {
            tvdb: Some(XemCoordinate {
                season: 2,
                episode: ep,
                absolute: Some(abs),
            }),
            scene: Some(XemCoordinate {
                season: 2,
                episode: ep,
                absolute: Some(ep),
            }),
            anidb: None,
        });
    }

    let title = TitleMetadata {
        name: "Black Clover".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2017),
        aliases: Vec::new(),
        external_ids: ExternalIds {
            tvdb: Some(331753),
            tmdb: Some(73223),
            imdb: Some("tt7441658".to_owned()),
            anidb: Some(12665),
            anilist: Some(97940),
            mal: Some(34572),
            jellyfin: None,
        },
        aired_episode_count: None,
        episodes,
    };

    let xem = XemMapping {
        origin: "tvdb".to_owned(),
        origin_id: 331753,
        rows: xem_rows,
    };

    let canon_filler = CanonFillerMap::new()
        .with_absolute_range(1, 130, CanonStatus::Canon)
        .with_absolute_range(131, 157, CanonStatus::Filler)
        .with_absolute(158, CanonStatus::MixedCanonFiller)
        .with_absolute_range(159, 194, CanonStatus::Canon);

    (title, xem, canon_filler)
}

#[test]
fn black_clover_mapping_and_aired_guard_match_live_sonarr_answers() {
    let (mut title, xem, canon_filler) = black_clover_fixture();
    canon_filler.apply_to_title(&mut title);
    let map = AnimeEpisodeMap::build(&title.episodes, Some(&xem), &[], Some(&canon_filler));

    let ep1 = map.absolute_to_seasonal(1).unwrap();
    assert_eq!(
        (ep1.tvdb_season, ep1.tvdb_episode, ep1.tvdb_absolute),
        (1, 1, Some(1))
    );
    assert_eq!(ep1.canon_status, CanonStatus::Canon);

    let ep170 = map.absolute_to_seasonal(170).unwrap();
    assert_eq!(
        (ep170.tvdb_season, ep170.tvdb_episode, ep170.tvdb_absolute),
        (1, 170, Some(170))
    );

    let ep171 = map.absolute_to_seasonal(171).unwrap();
    assert_eq!(
        (
            ep171.tvdb_season,
            ep171.tvdb_episode,
            ep171.tvdb_absolute,
            ep171.scene_absolute
        ),
        (2, 1, Some(171), Some(1))
    );
    assert_eq!(map.seasonal_to_absolute(2, 1), Some(171));

    let s2_scene_ep4 = map.scene_absolute_to_tvdb(Some(2), 4).unwrap();
    assert_eq!(
        (
            s2_scene_ep4.tvdb_season,
            s2_scene_ep4.tvdb_episode,
            s2_scene_ep4.tvdb_absolute
        ),
        (2, 4, Some(174))
    );

    let filler_rel = ParsedRelease {
        title: "Black Clover".to_owned(),
        absolute_episodes: vec![135, 136],
        release_type: ReleaseType::MultiEpisode,
        ..ParsedRelease::default()
    };
    let resolved_filler = map.resolve_release(&filler_rel);
    assert_eq!(resolved_filler.episodes.len(), 2);
    assert!(resolved_filler.is_pure_filler());
    assert!(!resolved_filler.has_canon());

    let mixed_rel = ParsedRelease {
        title: "Black Clover".to_owned(),
        absolute_episodes: vec![157, 158],
        release_type: ReleaseType::MultiEpisode,
        ..ParsedRelease::default()
    };
    let resolved_mixed = map.resolve_release(&mixed_rel);
    assert!(!resolved_mixed.is_pure_filler());
    assert!(resolved_mixed.has_canon());

    let pack = ParsedRelease {
        title: "Black Clover".to_owned(),
        seasons: vec![1, 2],
        release_type: ReleaseType::SeasonPack,
        ..ParsedRelease::default()
    };
    let resolved_pack = map.resolve_release(&pack);
    assert!(resolved_pack.unmatched.is_empty());
    assert_eq!(resolved_pack.episodes.len(), 194);

    let before_s2 = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

    let rel_170 = ParsedRelease {
        absolute_episodes: vec![170],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d170 = evaluate_aired_guard(&rel_170, &title, Some(&map), before_s2);
    assert!(d170.allowed);
    assert_eq!(d170.aired_episode_count, Some(170));

    let rel_171 = ParsedRelease {
        absolute_episodes: vec![171],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d171 = evaluate_aired_guard(&rel_171, &title, Some(&map), before_s2);
    assert!(!d171.allowed);
    assert_eq!(d171.aired_episode_count, Some(170));
    assert!(matches!(
        d171.rejections.as_slice(),
        [AiredGuardRejection::EpisodeNotYetAired {
            season: 2,
            episode: 1,
            absolute_episode: Some(171),
            aired_count: 170,
            ..
        }]
    ));

    let pack_before = evaluate_aired_guard(&pack, &title, Some(&map), before_s2);
    assert!(!pack_before.allowed);
    assert!(matches!(
        pack_before.rejections.as_slice(),
        [AiredGuardRejection::SeasonNotFound { season: 2, .. }]
    ));

    let mid_s2 = Utc.with_ymd_and_hms(2026, 10, 12, 0, 0, 0).unwrap();
    let rel_s2_scene_ep2 = ParsedRelease {
        season: Some(2),
        absolute_episodes: vec![2],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    assert!(evaluate_aired_guard(&rel_s2_scene_ep2, &title, Some(&map), mid_s2).allowed);

    let rel_s2_scene_ep3 = ParsedRelease {
        season: Some(2),
        absolute_episodes: vec![3],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d_s2_ep3 = evaluate_aired_guard(&rel_s2_scene_ep3, &title, Some(&map), mid_s2);
    assert!(!d_s2_ep3.allowed);
    assert_eq!(d_s2_ep3.aired_episode_count, Some(172));

    let rel_special_ok = ParsedRelease {
        season: Some(0),
        episodes: vec![1],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    assert!(evaluate_aired_guard(&rel_special_ok, &title, Some(&map), mid_s2).allowed);

    let rel_special_bad = ParsedRelease {
        season: Some(0),
        episodes: vec![9],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d_special_bad = evaluate_aired_guard(&rel_special_bad, &title, Some(&map), mid_s2);
    assert!(!d_special_bad.allowed);
    assert!(matches!(
        d_special_bad.rejections.as_slice(),
        [AiredGuardRejection::EpisodeExceedsAiredCount {
            season: Some(0),
            requested_episode: 9,
            aired_count: 2,
            is_absolute: false,
        }]
    ));
}

// Provenance: Verified against public SkyHook (tvdb:267440) and Fribb anime-list-full.json:
// Attack on Titan Season 3 (TVDB S03E01..E22 = abs 38..59) splits across two AniDB/AniList/MAL cours:
//   - Part 1: AniDB 13546 / AniList 99147  / MAL 35760 (season 3, offset 0)  -> E01..E12
//   - Part 2: AniDB 14444 / AniList 104578 / MAL 38524 (season 3, offset 12) -> E13..E22
#[tokio::test]
async fn attack_on_titan_split_cour_resolves_end_to_end_via_fribb_skyhook_and_xem() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route("/fribb/anime-list-full.json", get(aot_fribb))
        .route("/skyhook/v1/tvdb/shows/en/267440", get(aot_skyhook))
        .route("/xem/map/all", get(aot_xem));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base = format!("http://{addr}");
    let skyhook = Arc::new(
        SkyHookProvider::new(SkyHookConfig::with_base_url(format!("{base}/skyhook"))).unwrap(),
    );
    let config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Anime, vec![skyhook])
        .with_fribb(
            FribbClient::new(
                format!("{base}/fribb/anime-list-full.json"),
                Duration::from_secs(5),
            )
            .unwrap(),
        )
        .with_xem(XemClient::new(format!("{base}/xem"), Duration::from_secs(5)).unwrap());

    let router = MetadataRouter::new(config, Arc::new(InMemoryMetadataCache::new()));

    let resolved = router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(resolved.title.external_ids.tvdb, Some(267440));
    assert_eq!(resolved.title.external_ids.tmdb, Some(1429));
    assert_eq!(
        resolved.title.external_ids.imdb.as_deref(),
        Some("tt2560140")
    );
    assert_eq!(resolved.fribb_cours.len(), 2);

    let part1_ep12 = resolved
        .episode_map
        .cour_to_tvdb(CourId::AniList { id: 99147 }, 12)
        .unwrap();
    assert_eq!(
        (
            part1_ep12.tvdb_season,
            part1_ep12.tvdb_episode,
            part1_ep12.tvdb_absolute
        ),
        (3, 12, Some(49))
    );

    let part2_ep1 = resolved
        .episode_map
        .cour_to_tvdb(CourId::AniList { id: 104578 }, 1)
        .unwrap();
    assert_eq!(
        (
            part2_ep1.tvdb_season,
            part2_ep1.tvdb_episode,
            part2_ep1.tvdb_absolute
        ),
        (3, 13, Some(50))
    );

    let part2_ep10 = resolved
        .episode_map
        .cour_to_tvdb(CourId::Mal { id: 38524 }, 10)
        .unwrap();
    assert_eq!(
        (
            part2_ep10.tvdb_season,
            part2_ep10.tvdb_episode,
            part2_ep10.tvdb_absolute
        ),
        (3, 22, Some(59))
    );

    let back = resolved.episode_map.tvdb_to_cour(3, 13).unwrap();
    assert_eq!(back.anidb_id, Some(14444));
    assert_eq!(back.anilist_id, Some(104578));
    assert_eq!(back.mal_id, Some(38524));
    assert_eq!(back.cour_episode, 1);

    let between_cours = Utc.with_ymd_and_hms(2019, 1, 15, 0, 0, 0).unwrap();
    let rel_p1_end = ParsedRelease {
        absolute_episodes: vec![49],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let rel_p2_start = ParsedRelease {
        absolute_episodes: vec![50],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    assert!(
        evaluate_aired_guard(
            &rel_p1_end,
            &resolved.title,
            Some(&resolved.episode_map),
            between_cours
        )
        .allowed
    );
    assert!(
        !evaluate_aired_guard(
            &rel_p2_start,
            &resolved.title,
            Some(&resolved.episode_map),
            between_cours
        )
        .allowed
    );
}

async fn aot_fribb() -> impl IntoResponse {
    let entries = vec![
        FribbEntry {
            media_type: Some("TV".to_owned()),
            tvdb_id: Some(267440),
            themoviedb_id: Some(1429),
            imdb_id: vec!["tt2560140".to_owned()],
            anidb_id: Some(13546),
            anilist_id: Some(99147),
            mal_id: Some(35760),
            season: Some(FribbSeasonRef {
                tvdb: Some(3),
                tmdb: Some(3),
            }),
            episode_offset: None,
        },
        FribbEntry {
            media_type: Some("TV".to_owned()),
            tvdb_id: Some(267440),
            themoviedb_id: Some(1429),
            imdb_id: vec!["tt2560140".to_owned()],
            anidb_id: Some(14444),
            anilist_id: Some(104578),
            mal_id: Some(38524),
            season: Some(FribbSeasonRef {
                tvdb: Some(3),
                tmdb: Some(3),
            }),
            episode_offset: Some(FribbEpisodeOffset {
                tvdb: Some(12),
                tmdb: Some(12),
            }),
        },
    ];
    (StatusCode::OK, Json(entries))
}

async fn aot_skyhook() -> impl IntoResponse {
    let mut episodes = Vec::new();
    let p1_start = NaiveDate::from_ymd_opt(2018, 7, 23).unwrap();
    for e in 1..=12u32 {
        let air = p1_start + chrono::Days::new(u64::from(e - 1) * 7);
        episodes.push(json!({
            "seasonNumber": 3,
            "episodeNumber": e,
            "absoluteEpisodeNumber": 37 + e,
            "title": format!("S3P1 E{e}"),
            "airDate": air.format("%Y-%m-%d").to_string()
        }));
    }
    let p2_start = NaiveDate::from_ymd_opt(2019, 4, 29).unwrap();
    for e in 13..=22u32 {
        let air = p2_start + chrono::Days::new(u64::from(e - 13) * 7);
        episodes.push(json!({
            "seasonNumber": 3,
            "episodeNumber": e,
            "absoluteEpisodeNumber": 37 + e,
            "title": format!("S3P2 E{}", e - 12),
            "airDate": air.format("%Y-%m-%d").to_string()
        }));
    }
    (
        StatusCode::OK,
        Json(json!({
            "title": "Attack on Titan",
            "tvdbId": 267440,
            "tmdbId": 1429,
            "imdbId": "tt2560140",
            "firstAired": "2013-04-07",
            "episodes": episodes
        })),
    )
}

async fn aot_xem() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({"result": "success", "data": []})),
    )
}

// Provenance: Verified against live Sonarr 4.0.20 /api/v3/episode & /api/v3/parse
// for Dragon Ball Super: Beerus (TVDB 473154): S01E01 airs 2026-10-11, S01E17..E19 air Feb 2027.
#[test]
fn aired_guard_handles_future_dates_missing_dates_and_multi_episode_ranges() {
    let start = NaiveDate::from_ymd_opt(2026, 10, 11).unwrap();
    let mut episodes = Vec::new();
    for e in 1..=19u32 {
        let air_date = if e == 19 {
            None
        } else {
            Some(start + chrono::Days::new(u64::from(e - 1) * 7))
        };
        episodes.push(EpisodeMetadata {
            season_number: 1,
            episode_number: e,
            absolute_number: Some(e),
            name: Some(format!("Episode {e}")),
            air_date,
            canon_status: CanonStatus::Canon,
        });
    }

    let title = TitleMetadata {
        name: "Dragon Ball Super: Beerus".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds {
            tvdb: Some(473154),
            ..ExternalIds::default()
        },
        aired_episode_count: None,
        episodes,
    };

    let now = Utc.with_ymd_and_hms(2027, 1, 31, 20, 0, 0).unwrap();

    let multi_ok = ParsedRelease {
        absolute_episodes: vec![16, 17],
        release_type: ReleaseType::MultiEpisode,
        ..ParsedRelease::default()
    };
    assert!(evaluate_aired_guard(&multi_ok, &title, None, now).allowed);

    let multi_straddles_future = ParsedRelease {
        absolute_episodes: vec![17, 18],
        release_type: ReleaseType::MultiEpisode,
        ..ParsedRelease::default()
    };
    let d_future = evaluate_aired_guard(&multi_straddles_future, &title, None, now);
    assert!(!d_future.allowed);
    assert!(matches!(
        d_future.rejections.as_slice(),
        [AiredGuardRejection::EpisodeNotYetAired {
            season: 1,
            episode: 18,
            aired_count: 17,
            ..
        }]
    ));

    let missing_date = ParsedRelease {
        absolute_episodes: vec![19],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d_missing = evaluate_aired_guard(&missing_date, &title, None, now);
    assert!(!d_missing.allowed);
    assert!(matches!(
        d_missing.rejections.as_slice(),
        [AiredGuardRejection::EpisodeMissingAirDate {
            season: 1,
            episode: 19,
            aired_count: 17,
            ..
        }]
    ));

    let way_past = ParsedRelease {
        absolute_episodes: vec![25],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let d_past = evaluate_aired_guard(&way_past, &title, None, now);
    assert!(!d_past.allowed);
    assert!(matches!(
        d_past.rejections.as_slice(),
        [AiredGuardRejection::EpisodeExceedsAiredCount {
            requested_episode: 25,
            aired_count: 17,
            is_absolute: true,
            ..
        }]
    ));
}

#[test]
fn real_rustarrr_parse_releases_do_not_misclassify_episodes_as_season_packs() {
    let (title, xem, canon_filler) = black_clover_fixture();
    let map = AnimeEpisodeMap::build(&title.episodes, Some(&xem), &[], Some(&canon_filler));
    let before_s2 = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

    let single_ok = parse_release("Black.Clover.S01E01.1080p.WEB-DL-GROUP", MediaKind::Series);
    assert_eq!(single_ok.seasons, vec![1]);
    assert_eq!(single_ok.episodes, vec![1]);
    let resolved_single = map.resolve_release(&single_ok);
    assert!(resolved_single.unmatched.is_empty());
    assert_eq!(resolved_single.episodes.len(), 1);
    assert_eq!(
        (
            resolved_single.episodes[0].tvdb_season,
            resolved_single.episodes[0].tvdb_episode
        ),
        (1, 1)
    );
    assert!(evaluate_aired_guard(&single_ok, &title, Some(&map), before_s2).allowed);

    let single_past = parse_release("Black.Clover.S01E199.1080p.WEB-DL-GROUP", MediaKind::Series);
    let d_single_past = evaluate_aired_guard(&single_past, &title, Some(&map), before_s2);
    assert!(!d_single_past.allowed);
    assert!(matches!(
        d_single_past.rejections.as_slice(),
        [AiredGuardRejection::EpisodeExceedsAiredCount {
            season: Some(1),
            requested_episode: 199,
            aired_count: 170,
            is_absolute: false,
        }]
    ));

    let multi = parse_release(
        "Black.Clover.S01E01-E03.1080p.WEB-DL-GROUP",
        MediaKind::Series,
    );
    let resolved_multi = map.resolve_release(&multi);
    assert_eq!(resolved_multi.episodes.len(), 3);
    assert!(evaluate_aired_guard(&multi, &title, Some(&map), before_s2).allowed);

    let multi_pack = parse_release(
        "Black.Clover.Season.1-2.1080p.BluRay-GROUP",
        MediaKind::Series,
    );
    assert_eq!(multi_pack.seasons, vec![1, 2]);
    assert!(multi_pack.episodes.is_empty());
    let resolved_pack = map.resolve_release(&multi_pack);
    assert_eq!(resolved_pack.episodes.len(), 194);
    let d_pack = evaluate_aired_guard(&multi_pack, &title, Some(&map), before_s2);
    assert!(!d_pack.allowed);
    assert!(matches!(
        d_pack.rejections.as_slice(),
        [AiredGuardRejection::SeasonNotFound { season: 2, .. }]
    ));

    let anime_abs = parse_release(
        "[SubsPlease] Black Clover - 171 (1080p) [ABC12345].mkv",
        MediaKind::Anime,
    );
    let resolved_abs = map.resolve_release(&anime_abs);
    assert_eq!(resolved_abs.episodes.len(), 1);
    assert_eq!(
        (
            resolved_abs.episodes[0].tvdb_season,
            resolved_abs.episodes[0].tvdb_episode
        ),
        (2, 1)
    );
    let d_abs = evaluate_aired_guard(&anime_abs, &title, Some(&map), before_s2);
    assert!(!d_abs.allowed);
    assert!(matches!(
        d_abs.rejections.as_slice(),
        [AiredGuardRejection::EpisodeNotYetAired {
            season: 2,
            episode: 1,
            absolute_episode: Some(171),
            ..
        }]
    ));
}

#[tokio::test]
async fn anilist_partial_schedule_preserves_authoritative_aired_count() {
    use axum::routing::post;
    use rustarrr_domain::MetadataSource;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/anilist",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "data": {
                        "Media": {
                            "id": 154587,
                            "idMal": 52991,
                            "title": {"english": "Frieren: Beyond Journey's End"},
                            "synonyms": [],
                            "startDate": {"year": 2023},
                            "status": "FINISHED",
                            "episodes": 28,
                            "nextAiringEpisode": null,
                            "airingSchedule": {
                                "pageInfo": {"hasNextPage": false},
                                "nodes": [
                                    {"episode": 1, "airingAt": 1695996000},
                                    {"episode": 2, "airingAt": 1696600800}
                                ]
                            }
                        }
                    }
                })),
            )
        }),
    );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let anilist = AniListProvider::new(AniListConfig::with_endpoint(format!(
        "http://{addr}/anilist"
    )))
    .unwrap();
    let title = anilist
        .fetch_title(
            &ExternalIds {
                anilist: Some(154587),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();

    assert_eq!(title.aired_episode_count, Some(28));
    assert_eq!(title.episodes.len(), 2);
    let map = AnimeEpisodeMap::from_title(&title);
    assert_eq!(
        infer_episode_list_completeness(&map, &title),
        EpisodeListCompleteness::Partial
    );

    let now = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
    let ep3 = parse_release("[SubsPlease] Frieren - 03 (1080p).mkv", MediaKind::Anime);
    let ep28 = parse_release("[SubsPlease] Frieren - 28 (1080p).mkv", MediaKind::Anime);
    let ep29 = parse_release("[SubsPlease] Frieren - 29 (1080p).mkv", MediaKind::Anime);

    assert!(evaluate_aired_guard(&ep3, &title, Some(&map), now).allowed);
    assert!(evaluate_aired_guard(&ep28, &title, Some(&map), now).allowed);
    let d29 = evaluate_aired_guard(&ep29, &title, Some(&map), now);
    assert!(!d29.allowed);
    assert!(matches!(
        d29.rejections.as_slice(),
        [AiredGuardRejection::EpisodeExceedsAiredCount {
            requested_episode: 29,
            aired_count: 28,
            is_absolute: true,
            ..
        }]
    ));
}

#[tokio::test]
async fn non_identity_xem_http_mapping_resolves_scene_overrides() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route(
            "/skyhook/v1/tvdb/shows/en/331753",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "title": "Black Clover",
                        "tvdbId": 331753,
                        "firstAired": "2017-10-03",
                        "episodes": [
                            {"seasonNumber": 1, "episodeNumber": 170, "absoluteEpisodeNumber": 170, "title": "Faraway Future", "airDate": "2021-03-30"},
                            {"seasonNumber": 2, "episodeNumber": 1, "absoluteEpisodeNumber": 171, "title": "The Battle Begins", "airDate": "2026-10-03"},
                            {"seasonNumber": 2, "episodeNumber": 2, "absoluteEpisodeNumber": 172, "title": "Episode 172", "airDate": "2026-10-10"}
                        ]
                    })),
                )
            }),
        )
        .route(
            "/xem/map/all",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "result": "success",
                        "data": [
                            {
                                "tvdb": {"season": 1, "episode": 170, "absolute": 170},
                                "scene": {"season": 4, "episode": 16, "absolute": 170}
                            },
                            {
                                "tvdb": {"season": 2, "episode": 1, "absolute": 171},
                                "scene": {"season": 2, "episode": 1, "absolute": 1}
                            },
                            {
                                "tvdb": {"season": 2, "episode": 2, "absolute": 172},
                                "scene": {"season": 2, "episode": 2, "absolute": 2}
                            }
                        ]
                    })),
                )
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base = format!("http://{addr}");
    let skyhook = Arc::new(
        SkyHookProvider::new(SkyHookConfig::with_base_url(format!("{base}/skyhook"))).unwrap(),
    );
    let config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Anime, vec![skyhook])
        .with_xem(XemClient::new(format!("{base}/xem"), Duration::from_secs(5)).unwrap());
    let router = MetadataRouter::new(config, Arc::new(InMemoryMetadataCache::new()));

    let resolved = router
        .fetch_anime_resolved(
            &ExternalIds {
                tvdb: Some(331753),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();

    let scene_s4e16 = parse_release("Black.Clover.S04E16.1080p.WEB-DL", MediaKind::Series);
    let mapped_s4e16 = resolved.episode_map.resolve_release(&scene_s4e16);
    assert_eq!(mapped_s4e16.episodes.len(), 1);
    assert_eq!(
        (
            mapped_s4e16.episodes[0].tvdb_season,
            mapped_s4e16.episodes[0].tvdb_episode,
            mapped_s4e16.episodes[0].tvdb_absolute
        ),
        (1, 170, Some(170))
    );

    let scene_s2_abs2 = resolved
        .episode_map
        .scene_absolute_to_tvdb(Some(2), 2)
        .unwrap();
    assert_eq!(
        (
            scene_s2_abs2.tvdb_season,
            scene_s2_abs2.tvdb_episode,
            scene_s2_abs2.tvdb_absolute
        ),
        (2, 2, Some(172))
    );
}

#[test]
fn sparse_ongoing_schedule_with_future_row_and_specials_only_pack_are_guarded() {
    let today = Utc.with_ymd_and_hms(2026, 4, 15, 12, 0, 0).unwrap();
    let sparse_episodes = vec![
        EpisodeMetadata {
            season_number: 1,
            episode_number: 2,
            absolute_number: Some(2),
            name: Some("Ep 2".to_owned()),
            air_date: Some(NaiveDate::from_ymd_opt(2026, 4, 12).unwrap()),
            canon_status: CanonStatus::Canon,
        },
        EpisodeMetadata {
            season_number: 1,
            episode_number: 3,
            absolute_number: Some(3),
            name: Some("Ep 3".to_owned()),
            air_date: Some(NaiveDate::from_ymd_opt(2026, 4, 19).unwrap()),
            canon_status: CanonStatus::Canon,
        },
    ];
    let sparse_title = TitleMetadata {
        name: "Ongoing Sparse Anime".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        aired_episode_count: Some(2),
        episodes: sparse_episodes.clone(),
    };
    let sparse_map = AnimeEpisodeMap::build(&sparse_episodes, None, &[], None);
    assert_eq!(
        infer_episode_list_completeness(&sparse_map, &sparse_title),
        EpisodeListCompleteness::Partial
    );

    let ep1 = parse_release("[Sub] Ongoing Sparse Anime - 01 (1080p)", MediaKind::Anime);
    let ep2 = parse_release("[Sub] Ongoing Sparse Anime - 02 (1080p)", MediaKind::Anime);
    let ep3 = parse_release("[Sub] Ongoing Sparse Anime - 03 (1080p)", MediaKind::Anime);
    let d1 = evaluate_aired_guard(&ep1, &sparse_title, Some(&sparse_map), today);
    let d2 = evaluate_aired_guard(&ep2, &sparse_title, Some(&sparse_map), today);
    let d3 = evaluate_aired_guard(&ep3, &sparse_title, Some(&sparse_map), today);
    assert!(d1.allowed, "ep 1 should be allowed when authoritative=2");
    assert_eq!(d1.aired_episode_count, Some(2));
    assert!(d2.allowed, "ep 2 aired on 2026-04-12");
    assert!(!d3.allowed, "ep 3 airs in future 2026-04-19");

    let future_specials = vec![EpisodeMetadata {
        season_number: 0,
        episode_number: 1,
        absolute_number: None,
        name: Some("OVA 1".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap()),
        canon_status: CanonStatus::Canon,
    }];
    let specials_title = TitleMetadata {
        name: "Specials Only Show".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        aired_episode_count: None,
        episodes: future_specials.clone(),
    };
    let specials_map = AnimeEpisodeMap::build(&future_specials, None, &[], None);
    let s00_pack = ParsedRelease {
        raw_title: "Specials.Only.Show.S00.1080p.WEB-DL".to_owned(),
        release_type: ReleaseType::SeasonPack,
        season: Some(0),
        seasons: vec![0],
        ..ParsedRelease::default()
    };
    let d_s00 = evaluate_aired_guard(&s00_pack, &specials_title, Some(&specials_map), today);
    assert!(
        !d_s00.allowed,
        "future S00 pack must not bypass date validation"
    );

    let past_sparse_episodes = vec![
        EpisodeMetadata {
            season_number: 1,
            episode_number: 2,
            absolute_number: Some(2),
            name: Some("Ep 2".to_owned()),
            air_date: Some(NaiveDate::from_ymd_opt(2026, 4, 1).unwrap()),
            canon_status: CanonStatus::Canon,
        },
        EpisodeMetadata {
            season_number: 1,
            episode_number: 3,
            absolute_number: Some(3),
            name: Some("Ep 3".to_owned()),
            air_date: Some(NaiveDate::from_ymd_opt(2026, 4, 8).unwrap()),
            canon_status: CanonStatus::Canon,
        },
    ];
    let past_sparse_title = TitleMetadata {
        name: "Capped Sparse Anime".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        aired_episode_count: Some(1),
        episodes: past_sparse_episodes.clone(),
    };
    let past_sparse_map = AnimeEpisodeMap::build(&past_sparse_episodes, None, &[], None);
    let s01_pack = parse_release("Capped.Sparse.Anime.S01.1080p.WEB-DL", MediaKind::Series);
    let d_s01 = evaluate_aired_guard(&s01_pack, &past_sparse_title, Some(&past_sparse_map), today);
    assert!(!d_s01.allowed);
    assert_eq!(
        d_s01.rejections,
        vec![AiredGuardRejection::EpisodeExceedsAiredCount {
            season: Some(1),
            requested_episode: 3,
            aired_count: 1,
            is_absolute: true,
        }]
    );
}

#[tokio::test]
async fn anilist_ongoing_cour_and_xem_multi_season_packs_are_guarded_accurately() {
    use axum::routing::post;
    use rustarrr_domain::MetadataSource;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/anilist",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "data": {
                        "Media": {
                            "id": 200001,
                            "idMal": 60001,
                            "title": { "english": "Ongoing Cour Anime" },
                            "synonyms": [],
                            "startDate": { "year": 2026 },
                            "status": "RELEASING",
                            "episodes": 12,
                            "nextAiringEpisode": { "episode": 5, "airingAt": 1_777_000_000i64 },
                            "airingSchedule": {
                                "pageInfo": { "hasNextPage": false },
                                "nodes": [
                                    { "episode": 1, "airingAt": 1_774_580_000i64 },
                                    { "episode": 2, "airingAt": 1_775_184_800i64 },
                                    { "episode": 3, "airingAt": 1_775_789_600i64 },
                                    { "episode": 4, "airingAt": 1_776_394_400i64 }
                                ]
                            }
                        }
                    }
                })),
            )
        }),
    );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let anilist = AniListProvider::new(AniListConfig::with_endpoint(format!(
        "http://{addr}/anilist"
    )))
    .unwrap();
    let ongoing = anilist
        .fetch_title(
            &ExternalIds {
                anilist: Some(200001),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();
    assert_eq!(ongoing.aired_episode_count, Some(4));

    let now = Utc.with_ymd_and_hms(2026, 4, 20, 0, 0, 0).unwrap();
    let ep4 = parse_release(
        "[SubsPlease] Ongoing Cour Anime - 04 (1080p).mkv",
        MediaKind::Anime,
    );
    let ep5 = parse_release(
        "[SubsPlease] Ongoing Cour Anime - 05 (1080p).mkv",
        MediaKind::Anime,
    );
    let s01_pack = parse_release("Ongoing.Cour.Anime.S01.1080p.WEB-DL", MediaKind::Series);
    let s1_2_pack = parse_release(
        "Ongoing.Cour.Anime.Season.1-2.1080p.BluRay",
        MediaKind::Series,
    );

    assert!(evaluate_aired_guard(&ep4, &ongoing, None, now).allowed);
    let d_ep5 = evaluate_aired_guard(&ep5, &ongoing, None, now);
    assert!(!d_ep5.allowed);
    assert!(matches!(
        d_ep5.rejections.as_slice(),
        [AiredGuardRejection::EpisodeNotYetAired {
            episode: 5,
            aired_count: 4,
            ..
        }]
    ));
    let d_pack = evaluate_aired_guard(&s01_pack, &ongoing, None, now);
    assert!(!d_pack.allowed);
    assert!(matches!(
        d_pack.rejections.as_slice(),
        [AiredGuardRejection::SeasonNotFullyAired {
            season: 1,
            total_episodes: 5,
            aired_count: 4
        }]
    ));
    let d_multi_on_single = evaluate_aired_guard(&s1_2_pack, &ongoing, None, now);
    assert!(!d_multi_on_single.allowed);
    assert!(
        d_multi_on_single
            .rejections
            .iter()
            .any(|r| matches!(r, AiredGuardRejection::SeasonNotFound { season: 2, .. }))
    );

    let s1_start = NaiveDate::from_ymd_opt(2025, 1, 5).unwrap();
    let s2_start = NaiveDate::from_ymd_opt(2026, 4, 5).unwrap();
    let mut merged_tvdb_episodes = Vec::new();
    let mut xem_rows = Vec::new();
    for ep in 1..=12u32 {
        merged_tvdb_episodes.push(EpisodeMetadata {
            season_number: 1,
            episode_number: ep,
            absolute_number: Some(ep),
            name: Some(format!("Cour 1 Ep {ep}")),
            air_date: Some(s1_start + chrono::Days::new(u64::from(ep - 1) * 7)),
            canon_status: CanonStatus::Canon,
        });
        xem_rows.push(XemRow {
            tvdb: Some(XemCoordinate {
                season: 1,
                episode: ep,
                absolute: Some(ep),
            }),
            scene: Some(XemCoordinate {
                season: 1,
                episode: ep,
                absolute: Some(ep),
            }),
            anidb: None,
        });
    }
    for ep in 1..=12u32 {
        let tvdb_ep = 12 + ep;
        merged_tvdb_episodes.push(EpisodeMetadata {
            season_number: 1,
            episode_number: tvdb_ep,
            absolute_number: Some(tvdb_ep),
            name: Some(format!("Cour 2 Ep {ep}")),
            air_date: Some(s2_start + chrono::Days::new(u64::from(ep - 1) * 7)),
            canon_status: CanonStatus::Canon,
        });
        xem_rows.push(XemRow {
            tvdb: Some(XemCoordinate {
                season: 1,
                episode: tvdb_ep,
                absolute: Some(tvdb_ep),
            }),
            scene: Some(XemCoordinate {
                season: 2,
                episode: ep,
                absolute: Some(tvdb_ep),
            }),
            anidb: None,
        });
    }

    let merged_title = TitleMetadata {
        name: "Split Cour Pack Show".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2025),
        aliases: Vec::new(),
        external_ids: ExternalIds {
            tvdb: Some(555000),
            ..ExternalIds::default()
        },
        aired_episode_count: None,
        episodes: merged_tvdb_episodes,
    };
    let xem = XemMapping {
        origin: "tvdb".to_owned(),
        origin_id: 555000,
        rows: xem_rows,
    };
    let map = AnimeEpisodeMap::build(&merged_title.episodes, Some(&xem), &[], None);

    let pack_s1 = parse_release("Split.Cour.Pack.Show.S01.1080p.BluRay", MediaKind::Series);
    let pack_s1_2 = parse_release(
        "Split.Cour.Pack.Show.Season.1-2.1080p.BluRay",
        MediaKind::Series,
    );

    let resolved_s1_2 = map.resolve_release(&pack_s1_2);
    assert!(resolved_s1_2.unmatched.is_empty());
    assert_eq!(resolved_s1_2.episodes.len(), 24);

    let mid_cour2 = Utc.with_ymd_and_hms(2026, 5, 11, 0, 0, 0).unwrap();
    assert!(evaluate_aired_guard(&pack_s1, &merged_title, Some(&map), mid_cour2).allowed);
    let d_mid = evaluate_aired_guard(&pack_s1_2, &merged_title, Some(&map), mid_cour2);
    assert!(!d_mid.allowed);
    assert!(matches!(
        d_mid.rejections.as_slice(),
        [AiredGuardRejection::SeasonNotFullyAired {
            season: 2,
            total_episodes: 12,
            aired_count: 6,
        }]
    ));

    let after_cour2 = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    assert!(evaluate_aired_guard(&pack_s1_2, &merged_title, Some(&map), after_cour2).allowed);

    let partial_xem_eps: Vec<EpisodeMetadata> = (1..=5u32)
        .map(|ep| EpisodeMetadata {
            season_number: 1,
            episode_number: ep,
            absolute_number: Some(ep),
            name: Some(format!("Ep {ep}")),
            air_date: Some(if ep <= 4 {
                NaiveDate::from_ymd_opt(2026, 4, ep).unwrap()
            } else {
                NaiveDate::from_ymd_opt(2026, 5, 1).unwrap()
            }),
            canon_status: CanonStatus::Canon,
        })
        .collect();
    let partial_xem = XemMapping {
        origin: "tvdb".to_owned(),
        origin_id: 555001,
        rows: (1..=4u32)
            .map(|ep| XemRow {
                tvdb: Some(XemCoordinate {
                    season: 1,
                    episode: ep,
                    absolute: Some(ep),
                }),
                scene: Some(XemCoordinate {
                    season: 1,
                    episode: ep,
                    absolute: Some(ep),
                }),
                anidb: None,
            })
            .collect(),
    };
    let partial_xem_title = TitleMetadata {
        name: "Partial XEM Show".to_owned(),
        kind: MediaKind::Anime,
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds {
            tvdb: Some(555001),
            ..ExternalIds::default()
        },
        aired_episode_count: None,
        episodes: partial_xem_eps,
    };
    let partial_map =
        AnimeEpisodeMap::build(&partial_xem_title.episodes, Some(&partial_xem), &[], None);
    let partial_s1_pack = parse_release("Partial.XEM.Show.S01.1080p.WEB-DL", MediaKind::Series);
    let d_partial_xem = evaluate_aired_guard(
        &partial_s1_pack,
        &partial_xem_title,
        Some(&partial_map),
        now,
    );
    assert!(!d_partial_xem.allowed);
    assert!(matches!(
        d_partial_xem.rejections.as_slice(),
        [AiredGuardRejection::SeasonNotFullyAired {
            season: 1,
            total_episodes: 5,
            aired_count: 4,
        }]
    ));
}

#[test]
fn fribb_parses_negative_episode_offsets_and_array_movie_tmdb_ids() {
    let raw = r#"[
        {
            "type": "MOVIE",
            "anidb_id": 1497,
            "anilist_id": 20381,
            "mal_id": 20381,
            "imdb_id": ["tt0060555"],
            "themoviedb_id": { "movie": [128, 999] },
            "tvdb_id": 81341,
            "season": { "tvdb": 0, "tmdb": 0 },
            "episode_offset": { "tvdb": -1 }
        },
        {
            "type": "TV",
            "anidb_id": 12665,
            "anilist_id": 97940,
            "mal_id": 34572,
            "imdb_id": ["tt7441658"],
            "themoviedb_id": { "tv": 73223 },
            "tvdb_id": 331753,
            "season": { "tvdb": 1, "tmdb": 1 }
        }
    ]"#;
    let index =
        rustarrr_meta::FribbIndex::from_json_str(raw).expect("parse live-shaped Fribb JSON");
    assert_eq!(index.entries().len(), 2);
    assert_eq!(index.entries()[0].themoviedb_id, Some(128));
    assert_eq!(index.entries()[0].tvdb_episode_offset(), 0);

    let enriched = index.enrich_external_ids(&ExternalIds {
        anilist: Some(97940),
        ..ExternalIds::default()
    });
    assert_eq!(enriched.tvdb, Some(331753));
    assert_eq!(enriched.tmdb, Some(73223));
    assert_eq!(enriched.anidb, Some(12665));
    assert_eq!(enriched.imdb.as_deref(), Some("tt7441658"));
}
