use std::time::Duration;

use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr_domain::{
    AudioStreamInfo, CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode,
    ExternalIds, IndexerRelease, MediaFile, MediaKind, MediaProbeSummary, ParsedRelease,
    PolicyDecision, Quality, QualitySource, ReleaseType, Resolution, RuleScore, Season,
    SubtitleFile, SubtitleStreamInfo, Title,
};
use rustarrr_store::{
    DeleteScope, DownloadStateUpdate, EventRecord, EventSubscription, IndexerRecord,
    LATEST_SCHEMA_VERSION, MediaTarget, ProfileRecord, RecordRef, ReleaseEvaluationInput,
    RulePackRecord, Store, StoreConfig, StoreCredentials, StoreError,
};
use serde_json::json;
use tempfile::TempDir;

const HANG_GUARD: Duration = Duration::from_secs(10);

async fn recv_event(sub: &mut EventSubscription, context: &str) -> EventRecord {
    tokio::time::timeout(HANG_GUARD, sub.next_event())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for event: {context}"))
        .unwrap_or_else(|err| panic!("event stream error ({context}): {err}"))
        .unwrap_or_else(|| panic!("event stream closed unexpectedly: {context}"))
}

fn sample_title(
    id: &str,
    kind: MediaKind,
    name: &str,
    aliases: &[&str],
    jf: Option<&str>,
) -> Title {
    Title {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        sort_name: name.to_lowercase(),
        year: Some(2023),
        aliases: aliases.iter().map(|s| (*s).to_owned()).collect(),
        external_ids: ExternalIds {
            tmdb: Some(209867),
            imdb: Some("tt22248376".to_owned()),
            tvdb: Some(424536),
            anidb: Some(17617),
            anilist: Some(154587),
            mal: Some(52991),
            jellyfin: jf.map(str::to_owned),
        },
        monitored: true,
        profile_id: Some("prof_anime".to_owned()),
        root_path: Some("/media/anime".to_owned()),
        aired_episode_count: Some(28),
        added_at: Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap(),
    }
}

fn sample_probe() -> MediaProbeSummary {
    MediaProbeSummary {
        container: Some("matroska".to_owned()),
        video_codec: Some("hevc".to_owned()),
        width: Some(1920),
        height: Some(1080),
        hdr_format: Some("HDR10".to_owned()),
        duration_secs: Some(1440),
        audio_streams: vec![AudioStreamInfo {
            index: 1,
            codec: "flac".to_owned(),
            language: Some("jpn".to_owned()),
            channels: Some(2),
        }],
        subtitle_streams: vec![SubtitleStreamInfo {
            index: 2,
            codec: "ass".to_owned(),
            language: Some("eng".to_owned()),
            title: Some("English".to_owned()),
            forced: false,
            default: true,
        }],
    }
}

async fn run_graph_and_fts_suite(store: &Store) {
    let profile = ProfileRecord {
        id: "prof_anime".to_owned(),
        name: "Anime 1080p".to_owned(),
        kind: MediaKind::Anime,
        cutoff_score: 1500,
        upgrade_allowed: true,
        required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
        config: json!({ "reject_jpn_sub_only": true }),
    };
    assert_eq!(store.upsert_profile(&profile).await.unwrap(), profile);

    let indexer = IndexerRecord {
        id: "idx_nyaa".to_owned(),
        name: "Nyaa.si".to_owned(),
        definition: "nyaasi".to_owned(),
        enabled: true,
        priority: 10,
        settings: json!({ "categories": [5070] }),
        backoff_until: None,
        last_error: None,
    };
    assert_eq!(store.upsert_indexer(&indexer).await.unwrap(), indexer);

    let pack = RulePackRecord {
        id: "pack_seadex".to_owned(),
        name: "SeaDex".to_owned(),
        version: "1.0.0".to_owned(),
        enabled: true,
        rego_source: "package rustarrr.scoring\nscore := 1000".to_owned(),
        updated_at: Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap(),
    };
    assert_eq!(store.upsert_rule_pack(&pack).await.unwrap(), pack);

    let frieren = sample_title(
        "t_frieren",
        MediaKind::Anime,
        "Frieren: Beyond Journey's End",
        &["Sousou no Frieren", "葬送のフリーレン"],
        Some("jf_title_frieren"),
    );
    let saved_frieren = store.upsert_title(&frieren).await.unwrap();
    assert_eq!(saved_frieren, frieren);
    assert_eq!(
        store.get_title("t_frieren").await.unwrap(),
        Some(frieren.clone())
    );

    let dune = sample_title(
        "t_dune",
        MediaKind::Movie,
        "Dune: Part Two",
        &["Dune 2"],
        Some("jf_title_dune"),
    );
    store.upsert_title(&dune).await.unwrap();

    let name_hits = store.search_titles("Frieren", 5).await.unwrap();
    assert_eq!(name_hits.len(), 1);
    assert_eq!(name_hits[0].title.id, "t_frieren");
    assert!(name_hits[0].score > 0.0);

    let alias_hits = store.search_titles("Sousou", 5).await.unwrap();
    assert_eq!(alias_hits.len(), 1);
    assert_eq!(alias_hits[0].title.id, "t_frieren");

    let name_only_hits = store.search_titles("Part Two", 5).await.unwrap();
    assert_eq!(name_only_hits.len(), 1);
    assert_eq!(name_only_hits[0].title.id, "t_dune");
    assert!(name_only_hits[0].score > 0.0);

    assert!(store.search_titles("   ", 5).await.unwrap().is_empty());

    let s1 = Season {
        id: "s_frieren_1".to_owned(),
        title_id: "t_frieren".to_owned(),
        season_number: 1,
        monitored: true,
    };
    assert_eq!(store.upsert_season(&s1).await.unwrap(), s1);

    let ep1 = Episode {
        id: "ep_frieren_s01e01".to_owned(),
        title_id: "t_frieren".to_owned(),
        season_number: 1,
        episode_number: 1,
        absolute_number: Some(1),
        name: Some("The Journey's End".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2023, 9, 29).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    let ep2 = Episode {
        id: "ep_frieren_s01e02".to_owned(),
        title_id: "t_frieren".to_owned(),
        season_number: 1,
        episode_number: 2,
        absolute_number: Some(2),
        name: Some("It Didn't Have to Be Magic".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2023, 9, 29).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    let ep3 = Episode {
        id: "ep_frieren_s01e03".to_owned(),
        title_id: "t_frieren".to_owned(),
        season_number: 1,
        episode_number: 3,
        absolute_number: Some(3),
        name: Some("Killing Magic".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2023, 9, 29).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    let ep4_unaired = Episode {
        id: "ep_frieren_s01e04".to_owned(),
        title_id: "t_frieren".to_owned(),
        season_number: 1,
        episode_number: 4,
        absolute_number: Some(4),
        name: Some("Future Episode".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    for ep in [&ep1, &ep2, &ep3, &ep4_unaired] {
        assert_eq!(store.upsert_episode("s_frieren_1", ep).await.unwrap(), *ep);
    }

    let ep1_target = MediaTarget::Episode { id: ep1.id.clone() };
    let winning_release = IndexerRelease {
        guid: "nyaa-win-1".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "[SubsPlease] Sousou no Frieren - 01 (1080p) [ABC12345].mkv".to_owned(),
        download_url: Some("https://nyaa.example/1.torrent".to_owned()),
        magnet_uri: Some("magnet:?xt=urn:btih:1111111111111111111111111111111111111111".to_owned()),
        info_hash: Some("1111111111111111111111111111111111111111".to_owned()),
        size_bytes: Some(1_400_000_000),
        seeders: Some(250),
        leechers: Some(12),
        published_at: Some(Utc.with_ymd_and_hms(2023, 9, 29, 15, 0, 0).unwrap()),
        categories: vec![5070],
    };
    let parsed_winner = ParsedRelease {
        raw_title: winning_release.title.clone(),
        title: "Sousou no Frieren".to_owned(),
        year: None,
        season: Some(1),
        seasons: vec![1],
        episodes: vec![1],
        absolute_episodes: vec![1],
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            proper: false,
            repack: false,
            real: 0,
        },
        video_codec: Some("x264".to_owned()),
        hdr: vec![],
        audio_codec: Some("aac".to_owned()),
        audio_channels: Some("2.0".to_owned()),
        release_group: Some("SubsPlease".to_owned()),
        languages: vec!["Japanese".to_owned()],
        edition: None,
    };
    let winner_decision = PolicyDecision {
        accepted: true,
        total_score: 1850,
        matched_rules: vec![
            RuleScore {
                rule_name: "seadex_best".to_owned(),
                score: 1500,
            },
            RuleScore {
                rule_name: "webdl_1080p".to_owned(),
                score: 350,
            },
        ],
        rejections: vec![],
    };
    store
        .record_release_evaluation(
            "rel_win",
            &winning_release,
            Some(&parsed_winner),
            &ep1_target,
            &winner_decision,
        )
        .await
        .unwrap();

    let runner_up = IndexerRelease {
        guid: "nyaa-mid-2".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "[Erai-raws] Sousou no Frieren - 01 [720p].mkv".to_owned(),
        download_url: None,
        magnet_uri: Some("magnet:?xt=urn:btih:2222222222222222222222222222222222222222".to_owned()),
        info_hash: Some("2222222222222222222222222222222222222222".to_owned()),
        size_bytes: Some(700_000_000),
        seeders: Some(80),
        leechers: Some(5),
        published_at: None,
        categories: vec![5070],
    };
    store
        .record_release_evaluation(
            "rel_runner_up",
            &runner_up,
            None,
            &ep1_target,
            &PolicyDecision {
                accepted: true,
                total_score: 500,
                matched_rules: vec![RuleScore {
                    rule_name: "webdl_720p".to_owned(),
                    score: 500,
                }],
                rejections: vec![],
            },
        )
        .await
        .unwrap();

    let rejected = IndexerRelease {
        guid: "nyaa-rej-3".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "[RAW] Sousou no Frieren - 01 [Japanese Sub].mkv".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(900_000_000),
        seeders: Some(20),
        leechers: Some(1),
        published_at: None,
        categories: vec![5070],
    };
    store
        .record_release_evaluation(
            "rel_rejected",
            &rejected,
            None,
            &ep1_target,
            &PolicyDecision {
                accepted: false,
                total_score: -10000,
                matched_rules: vec![RuleScore {
                    rule_name: "japanese_sub_only".to_owned(),
                    score: -10000,
                }],
                rejections: vec!["japanese_sub_only".to_owned()],
            },
        )
        .await
        .unwrap();

    let dl_ep1 = DownloadItem {
        id: "dl_ep1".to_owned(),
        protocol: DownloadProtocol::RealDebrid,
        name: winning_release.title.clone(),
        state: DownloadState::Downloading,
        progress_bps: 2500,
        total_bytes: 1_400_000_000,
        downloaded_bytes: 350_000_000,
        output_path: Some("/staging/frieren_s01e01.mkv".to_owned()),
        error: None,
    };
    let (saved_dl, grab_ev) = store
        .grab_release_atomic("rel_win", &ep1_target, &dl_ep1, json!({ "score": 1850 }))
        .await
        .unwrap();
    assert_eq!(saved_dl, dl_ep1);
    assert_eq!(grab_ev.event_type, "release.grabbed");

    let mf_ep1 = MediaFile {
        id: "mf_ep1".to_owned(),
        path: "/media/anime/Frieren/Season 01/Frieren - S01E01.mkv".to_owned(),
        size_bytes: 1_400_000_000,
        crc32: Some(0xABC1_2345),
        jellyfin_item_id: Some("jf_item_ep1".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 12, 30, 0).unwrap(),
    };
    let required = vec!["en".to_owned(), "th".to_owned()];
    let (saved_mf1, import_ev) = store
        .import_media_file_atomic(&ep1_target, Some("dl_ep1"), &mf_ep1, &required)
        .await
        .unwrap();
    assert_eq!(saved_mf1, mf_ep1);
    assert_eq!(import_ev.event_type, "library.imported");

    let provenance = store.grab_provenance(&ep1_target).await.unwrap();
    assert_eq!(provenance.candidates.len(), 3);
    assert_eq!(provenance.candidates[0].release_id, "rel_win");
    assert_eq!(provenance.candidates[1].release_id, "rel_runner_up");
    assert_eq!(provenance.candidates[2].release_id, "rel_rejected");
    assert_eq!(
        provenance.candidates[2].rejections,
        vec!["japanese_sub_only".to_owned()]
    );
    let winner = provenance.winner.expect("grabbed winner present");
    assert_eq!(winner.release_id, "rel_win");
    assert_eq!(winner.score, 1850);
    assert_eq!(winner.matched_rules.len(), 2);
    assert_eq!(winner.attempts.len(), 1);
    assert_eq!(winner.download_id.as_deref(), Some("dl_ep1"));
    assert_eq!(winner.download_state, Some(DownloadState::Completed));
    assert_eq!(winner.media_file_id.as_deref(), Some("mf_ep1"));
    assert_eq!(
        winner.media_file_path.as_deref(),
        Some(mf_ep1.path.as_str())
    );

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_ep1_en".to_owned(),
            media_file_id: "mf_ep1".to_owned(),
            language: "en".to_owned(),
            path: "/media/anime/Frieren/Season 01/Frieren - S01E01.en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_ep1_th".to_owned(),
            media_file_id: "mf_ep1".to_owned(),
            language: "th".to_owned(),
            path: "/media/anime/Frieren/Season 01/Frieren - S01E01.th.srt".to_owned(),
            source: "opensubtitles".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    let mf_ep2 = MediaFile {
        id: "mf_ep2".to_owned(),
        path: "/media/anime/Frieren/Season 01/Frieren - S01E02.mkv".to_owned(),
        size_bytes: 1_300_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_item_ep2".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 13, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(
            &MediaTarget::Episode { id: ep2.id.clone() },
            None,
            &mf_ep2,
            &required,
        )
        .await
        .unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_ep2_en".to_owned(),
            media_file_id: "mf_ep2".to_owned(),
            language: "en".to_owned(),
            path: "/media/anime/Frieren/Season 01/Frieren - S01E02.en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_ep2_th".to_owned(),
            media_file_id: "mf_ep2".to_owned(),
            language: "th".to_owned(),
            path: "/media/anime/Frieren/Season 01/Frieren - S01E02.th.srt".to_owned(),
            source: "opensubtitles".to_owned(),
            verified: false,
            synced: false,
        })
        .await
        .unwrap();

    let mf_ep3 = MediaFile {
        id: "mf_ep3".to_owned(),
        path: "/media/anime/Frieren/Season 01/Frieren - S01E03.mkv".to_owned(),
        size_bytes: 1_350_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_item_ep3".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 14, 0, 0).unwrap(),
    };
    let ep3_target = MediaTarget::Episode { id: ep3.id.clone() };
    store
        .import_media_file_atomic(&ep3_target, None, &mf_ep3, &required)
        .await
        .unwrap();

    let mf_ep4 = MediaFile {
        id: "mf_ep4".to_owned(),
        path: "/media/anime/Frieren/Season 01/Frieren - S01E04.mkv".to_owned(),
        size_bytes: 1_200_000_000,
        crc32: None,
        jellyfin_item_id: None,
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 15, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(
            &MediaTarget::Episode {
                id: ep4_unaired.id.clone(),
            },
            None,
            &mf_ep4,
            &required,
        )
        .await
        .unwrap();

    let as_of = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let missing = store
        .missing_subtitles_for_aired_episodes(as_of, Some("t_frieren"))
        .await
        .unwrap();
    assert_eq!(missing.len(), 2);

    assert_eq!(missing[0].episode_id, "ep_frieren_s01e02");
    assert_eq!(missing[0].verified_languages, vec!["en".to_owned()]);
    assert!(missing[0].missing_languages.is_empty());
    assert_eq!(missing[0].unverified_languages, vec!["th".to_owned()]);

    assert_eq!(missing[1].episode_id, "ep_frieren_s01e03");
    assert!(missing[1].verified_languages.is_empty());
    assert_eq!(
        missing[1].missing_languages,
        vec!["en".to_owned(), "th".to_owned()]
    );
    assert!(missing[1].unverified_languages.is_empty());

    let missing_all = store
        .missing_subtitles_for_aired_episodes(as_of, None)
        .await
        .unwrap();
    assert_eq!(missing_all, missing);

    let ep3_rel = IndexerRelease {
        guid: "nyaa-ep3-active".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "[SubsPlease] Sousou no Frieren - 03 (1080p).mkv".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(1_350_000_000),
        seeders: Some(100),
        leechers: Some(2),
        published_at: None,
        categories: vec![5070],
    };
    store
        .record_release_evaluation(
            "rel_ep3_active",
            &ep3_rel,
            None,
            &ep3_target,
            &PolicyDecision {
                accepted: true,
                total_score: 1200,
                matched_rules: vec![],
                rejections: vec![],
            },
        )
        .await
        .unwrap();
    let active_dl = DownloadItem {
        id: "dl_ep3_active".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: ep3_rel.title.clone(),
        state: DownloadState::Downloading,
        progress_bps: 4200,
        total_bytes: 1_350_000_000,
        downloaded_bytes: 567_000_000,
        output_path: Some("/staging/frieren_s01e03.part".to_owned()),
        error: None,
    };
    store
        .grab_release_atomic("rel_ep3_active", &ep3_target, &active_dl, json!({}))
        .await
        .unwrap();

    let title_delete = store
        .delete_targets(&DeleteScope::Title {
            id: "t_frieren".to_owned(),
        })
        .await
        .unwrap();
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "title".to_owned(),
        id: "t_frieren".to_owned(),
    }));
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "season".to_owned(),
        id: "s_frieren_1".to_owned(),
    }));
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "episode".to_owned(),
        id: "ep_frieren_s01e01".to_owned(),
    }));
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "media_file".to_owned(),
        id: "mf_ep1".to_owned(),
    }));
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "subtitle_file".to_owned(),
        id: "sub_ep1_en".to_owned(),
    }));
    assert!(title_delete.db_records.contains(&RecordRef {
        table: "download".to_owned(),
        id: "dl_ep3_active".to_owned(),
    }));
    assert!(!title_delete.db_records.contains(&RecordRef {
        table: "title".to_owned(),
        id: "t_dune".to_owned(),
    }));
    assert!(title_delete.file_paths.contains(&mf_ep1.path));
    assert!(
        title_delete
            .file_paths
            .contains(&"/media/anime/Frieren/Season 01/Frieren - S01E01.th.srt".to_owned())
    );
    assert!(
        title_delete
            .file_paths
            .contains(&"/staging/frieren_s01e03.part".to_owned())
    );
    assert_eq!(
        title_delete.jellyfin_item_ids,
        vec![
            "jf_item_ep1".to_owned(),
            "jf_item_ep2".to_owned(),
            "jf_item_ep3".to_owned(),
            "jf_title_frieren".to_owned(),
        ]
    );
    assert_eq!(
        title_delete.active_download_ids,
        vec!["dl_ep3_active".to_owned()]
    );

    let ep1_delete = store
        .delete_targets(&DeleteScope::Episode {
            id: "ep_frieren_s01e01".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(ep1_delete.jellyfin_item_ids, vec!["jf_item_ep1".to_owned()]);
    assert!(ep1_delete.active_download_ids.is_empty());
    assert_eq!(ep1_delete.file_paths.len(), 3);

    let mf2_delete = store
        .delete_targets(&DeleteScope::MediaFile {
            id: "mf_ep2".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(mf2_delete.jellyfin_item_ids, vec!["jf_item_ep2".to_owned()]);
    assert_eq!(mf2_delete.file_paths.len(), 3);

    let mf_dune = MediaFile {
        id: "mf_dune".to_owned(),
        path: "/media/movies/Dune Part Two (2024)/Dune Part Two (2024).mkv".to_owned(),
        size_bytes: 24_000_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_item_dune".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 11, 10, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_dune".to_owned(),
            },
            None,
            &mf_dune,
            &[],
        )
        .await
        .unwrap();
    let dune_delete = store
        .delete_targets(&DeleteScope::Title {
            id: "t_dune".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(
        dune_delete.jellyfin_item_ids,
        vec!["jf_item_dune".to_owned(), "jf_title_dune".to_owned()]
    );
    assert_eq!(dune_delete.file_paths, vec![mf_dune.path]);

    let missing_err = store
        .delete_targets(&DeleteScope::Title {
            id: "does_not_exist".to_owned(),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        missing_err,
        StoreError::NotFound { table: "title", .. }
    ));
}

#[tokio::test]
async fn graph_and_fts_queries_on_kv_mem() {
    let store = Store::connect_memory().await.unwrap();
    run_graph_and_fts_suite(&store).await;
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn graph_and_fts_queries_on_surrealkv() {
    let dir = TempDir::new().unwrap();
    let store = Store::connect_surrealkv(dir.path()).await.unwrap();
    run_graph_and_fts_suite(&store).await;
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn grab_ownership_and_attempt_paired_provenance() {
    let store = Store::connect_memory().await.unwrap();
    let title = sample_title("t_shared", MediaKind::Series, "Shared Pack Show", &[], None);
    store.upsert_title(&title).await.unwrap();
    store
        .upsert_season(&Season {
            id: "s_shared_1".to_owned(),
            title_id: "t_shared".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .unwrap();

    let ep_a = Episode {
        id: "ep_a".to_owned(),
        title_id: "t_shared".to_owned(),
        season_number: 1,
        episode_number: 1,
        absolute_number: None,
        name: Some("Episode A".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    let ep_b = Episode {
        id: "ep_b".to_owned(),
        title_id: "t_shared".to_owned(),
        season_number: 1,
        episode_number: 2,
        absolute_number: None,
        name: Some("Episode B".to_owned()),
        air_date: Some(NaiveDate::from_ymd_opt(2025, 1, 8).unwrap()),
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    store.upsert_episode("s_shared_1", &ep_a).await.unwrap();
    store.upsert_episode("s_shared_1", &ep_b).await.unwrap();

    let shared_release = IndexerRelease {
        guid: "shared-pack-1".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "Shared.Pack.Show.S01.1080p.WEB-DL".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(4_000_000_000),
        seeders: Some(40),
        leechers: Some(2),
        published_at: None,
        categories: vec![5000],
    };
    let decision = PolicyDecision {
        accepted: true,
        total_score: 1000,
        matched_rules: vec![RuleScore {
            rule_name: "webdl_1080p".to_owned(),
            score: 1000,
        }],
        rejections: vec![],
    };
    let target_a = MediaTarget::Episode {
        id: "ep_a".to_owned(),
    };
    let target_b = MediaTarget::Episode {
        id: "ep_b".to_owned(),
    };
    store
        .record_release_evaluation("rel_shared", &shared_release, None, &target_a, &decision)
        .await
        .unwrap();
    store
        .record_release_evaluation("rel_shared", &shared_release, None, &target_b, &decision)
        .await
        .unwrap();

    let dl_b_1 = DownloadItem {
        id: "dl_b_1".to_owned(),
        protocol: DownloadProtocol::RealDebrid,
        name: shared_release.title.clone(),
        state: DownloadState::Downloading,
        progress_bps: 1000,
        total_bytes: 4_000_000_000,
        downloaded_bytes: 400_000_000,
        output_path: Some("/staging/b_attempt1.part".to_owned()),
        error: None,
    };
    store
        .grab_release_atomic("rel_shared", &target_b, &dl_b_1, json!({ "attempt": 1 }))
        .await
        .unwrap();
    store
        .update_download_state_atomic(
            "dl_b_1",
            &DownloadStateUpdate {
                state: DownloadState::Failed,
                progress_bps: 1000,
                downloaded_bytes: 400_000_000,
                output_path: Some("/staging/b_attempt1.part".to_owned()),
                error: Some("dmca_infringing".to_owned()),
                event_type: "download.failed".to_owned(),
                payload: json!({ "reason": "dmca_infringing" }),
            },
        )
        .await
        .unwrap();

    let dl_b_2 = DownloadItem {
        id: "dl_b_2".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: shared_release.title.clone(),
        state: DownloadState::Downloading,
        progress_bps: 10000,
        total_bytes: 4_000_000_000,
        downloaded_bytes: 4_000_000_000,
        output_path: Some("/staging/b_attempt2.mkv".to_owned()),
        error: None,
    };
    store
        .grab_release_atomic("rel_shared", &target_b, &dl_b_2, json!({ "attempt": 2 }))
        .await
        .unwrap();
    let mf_b = MediaFile {
        id: "mf_b".to_owned(),
        path: "/media/shows/Shared/Season 01/Shared - S01E02.mkv".to_owned(),
        size_bytes: 4_000_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_b".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 15, 0, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(&target_b, Some("dl_b_2"), &mf_b, &[])
        .await
        .unwrap();

    let delete_a = store
        .delete_targets(&DeleteScope::Episode {
            id: "ep_a".to_owned(),
        })
        .await
        .unwrap();
    assert!(delete_a.active_download_ids.is_empty());
    assert!(delete_a.file_paths.is_empty());

    let delete_b = store
        .delete_targets(&DeleteScope::Episode {
            id: "ep_b".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(delete_b.active_download_ids, vec!["dl_b_1".to_owned()]);
    assert!(delete_b.file_paths.contains(&mf_b.path));
    assert!(
        delete_b
            .file_paths
            .contains(&"/staging/b_attempt1.part".to_owned())
    );

    let prov_a = store.grab_provenance(&target_a).await.unwrap();
    assert!(prov_a.winner.is_none());
    assert_eq!(prov_a.candidates.len(), 1);
    assert!(!prov_a.candidates[0].grabbed);
    assert!(prov_a.candidates[0].attempts.is_empty());

    let prov_b = store.grab_provenance(&target_b).await.unwrap();
    let winner_b = prov_b.winner.expect("episode B winner");
    assert_eq!(winner_b.attempts.len(), 2);
    assert_eq!(winner_b.attempts[0].download_id, "dl_b_1");
    assert_eq!(winner_b.attempts[0].download_state, DownloadState::Failed);
    assert!(winner_b.attempts[0].media_file_id.is_none());
    assert_eq!(winner_b.attempts[1].download_id, "dl_b_2");
    assert_eq!(
        winner_b.attempts[1].download_state,
        DownloadState::Completed
    );
    assert_eq!(winner_b.attempts[1].media_file_id.as_deref(), Some("mf_b"));
    assert_eq!(winner_b.download_id.as_deref(), Some("dl_b_2"));
    assert_eq!(winner_b.download_state, Some(DownloadState::Completed));
    assert_eq!(winner_b.media_file_id.as_deref(), Some("mf_b"));
    assert_eq!(
        winner_b.media_file_path.as_deref(),
        Some(mf_b.path.as_str())
    );

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn reparenting_replaces_parent_edges_atomically() {
    let store = Store::connect_memory().await.unwrap();
    store
        .upsert_title(&sample_title(
            "t_old",
            MediaKind::Series,
            "Old Show",
            &[],
            None,
        ))
        .await
        .unwrap();
    store
        .upsert_title(&sample_title(
            "t_new",
            MediaKind::Series,
            "New Show",
            &[],
            None,
        ))
        .await
        .unwrap();

    store
        .upsert_season(&Season {
            id: "s_old".to_owned(),
            title_id: "t_old".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .unwrap();
    store
        .upsert_season(&Season {
            id: "s_new".to_owned(),
            title_id: "t_new".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .unwrap();

    let ep_move = Episode {
        id: "ep_move".to_owned(),
        title_id: "t_old".to_owned(),
        season_number: 1,
        episode_number: 1,
        absolute_number: None,
        name: Some("Moved".to_owned()),
        air_date: None,
        monitored: true,
        canon_status: CanonStatus::Canon,
    };
    store.upsert_episode("s_old", &ep_move).await.unwrap();

    let mf_1 = MediaFile {
        id: "mf_1".to_owned(),
        path: "/media/old.mkv".to_owned(),
        size_bytes: 1000,
        crc32: None,
        jellyfin_item_id: None,
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap(),
    };
    let mf_2 = MediaFile {
        id: "mf_2".to_owned(),
        path: "/media/new.mkv".to_owned(),
        size_bytes: 2000,
        crc32: None,
        jellyfin_item_id: None,
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_old".to_owned(),
            },
            None,
            &mf_1,
            &[],
        )
        .await
        .unwrap();
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_new".to_owned(),
            },
            None,
            &mf_2,
            &[],
        )
        .await
        .unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_move".to_owned(),
            media_file_id: "mf_1".to_owned(),
            language: "en".to_owned(),
            path: "/media/old.en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    let reparented_ep = Episode {
        title_id: "t_new".to_owned(),
        ..ep_move
    };
    store.upsert_episode("s_new", &reparented_ep).await.unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_move".to_owned(),
            media_file_id: "mf_2".to_owned(),
            language: "en".to_owned(),
            path: "/media/new.en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    let old_targets = store
        .delete_targets(&DeleteScope::Title {
            id: "t_old".to_owned(),
        })
        .await
        .unwrap();
    assert!(!old_targets.db_records.contains(&RecordRef {
        table: "episode".to_owned(),
        id: "ep_move".to_owned(),
    }));
    assert!(!old_targets.db_records.contains(&RecordRef {
        table: "subtitle_file".to_owned(),
        id: "sub_move".to_owned(),
    }));

    let new_targets = store
        .delete_targets(&DeleteScope::Title {
            id: "t_new".to_owned(),
        })
        .await
        .unwrap();
    assert!(new_targets.db_records.contains(&RecordRef {
        table: "episode".to_owned(),
        id: "ep_move".to_owned(),
    }));
    assert!(new_targets.db_records.contains(&RecordRef {
        table: "subtitle_file".to_owned(),
        id: "sub_move".to_owned(),
    }));

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn mid_transaction_rollback_reverts_earlier_writes_and_counter() {
    let store = Store::connect_memory().await.unwrap();
    let title = sample_title("t_tx", MediaKind::Movie, "Rollback Film", &[], None);
    store.upsert_title(&title).await.unwrap();

    let mf = MediaFile {
        id: "mf_rolled_back".to_owned(),
        path: "/media/movies/Rollback Film.mkv".to_owned(),
        size_bytes: 5_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_rb".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap(),
    };

    let err = store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_tx".to_owned(),
            },
            Some("missing_download"),
            &mf,
            &[],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Database(_)));

    let targets = store
        .delete_targets(&DeleteScope::Title {
            id: "t_tx".to_owned(),
        })
        .await
        .unwrap();
    assert!(targets.file_paths.is_empty());
    assert!(!targets.db_records.contains(&RecordRef {
        table: "media_file".to_owned(),
        id: "mf_rolled_back".to_owned(),
    }));
    assert!(store.events_after(0).await.unwrap().is_empty());

    let next_ev = store
        .append_event("health.changed", Some("tx"), json!({ "ok": true }), None)
        .await
        .unwrap();
    assert_eq!(next_ev.seq, 1);

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn download_lifecycle_state_machine_enforces_transitions() {
    let store = Store::connect_memory().await.unwrap();
    let title = sample_title("t_lc", MediaKind::Movie, "Lifecycle Film", &[], None);
    store.upsert_title(&title).await.unwrap();
    let target = MediaTarget::Title {
        id: "t_lc".to_owned(),
    };

    let rel = IndexerRelease {
        guid: "lc-1".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "Lifecycle.Film.2026.1080p".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(1_000_000),
        seeders: Some(10),
        leechers: Some(1),
        published_at: None,
        categories: vec![2000],
    };
    store
        .record_release_evaluation(
            "rel_lc",
            &rel,
            None,
            &target,
            &PolicyDecision {
                accepted: true,
                total_score: 500,
                matched_rules: vec![],
                rejections: vec![],
            },
        )
        .await
        .unwrap();

    let dl_seeding = DownloadItem {
        id: "dl_seeding".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: rel.title.clone(),
        state: DownloadState::Seeding,
        progress_bps: 10000,
        total_bytes: 1_000_000,
        downloaded_bytes: 1_000_000,
        output_path: Some("/staging/lc.mkv".to_owned()),
        error: None,
    };
    store
        .grab_release_atomic("rel_lc", &target, &dl_seeding, json!({}))
        .await
        .unwrap();

    let mf = MediaFile {
        id: "mf_lc".to_owned(),
        path: "/media/movies/Lifecycle Film.mkv".to_owned(),
        size_bytes: 1_000_000,
        crc32: None,
        jellyfin_item_id: None,
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap(),
    };
    store
        .import_media_file_atomic(&target, Some("dl_seeding"), &mf, &[])
        .await
        .unwrap();

    let while_seeding = store
        .delete_targets(&DeleteScope::Title {
            id: "t_lc".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(
        while_seeding.active_download_ids,
        vec!["dl_seeding".to_owned()]
    );

    let regrab_err = store
        .grab_release_atomic("rel_lc", &target, &dl_seeding, json!({}))
        .await
        .unwrap_err();
    assert!(matches!(regrab_err, StoreError::InvalidInput(_)));

    let revert_err = store
        .update_download_state_atomic(
            "dl_seeding",
            &DownloadStateUpdate {
                state: DownloadState::Downloading,
                progress_bps: 5000,
                downloaded_bytes: 500_000,
                output_path: None,
                error: None,
                event_type: "download.progressed".to_owned(),
                payload: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(revert_err, StoreError::InvalidInput(_)));

    store
        .update_download_state_atomic(
            "dl_seeding",
            &DownloadStateUpdate {
                state: DownloadState::Completed,
                progress_bps: 10000,
                downloaded_bytes: 1_000_000,
                output_path: Some("/staging/lc.mkv".to_owned()),
                error: None,
                event_type: "download.completed".to_owned(),
                payload: json!({}),
            },
        )
        .await
        .unwrap();

    let after_seed = store
        .delete_targets(&DeleteScope::Title {
            id: "t_lc".to_owned(),
        })
        .await
        .unwrap();
    assert!(after_seed.active_download_ids.is_empty());

    let late_progress_err = store
        .update_download_state_atomic(
            "dl_seeding",
            &DownloadStateUpdate {
                state: DownloadState::Downloading,
                progress_bps: 9000,
                downloaded_bytes: 900_000,
                output_path: None,
                error: None,
                event_type: "download.progressed".to_owned(),
                payload: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(late_progress_err, StoreError::InvalidInput(_)));

    let dl_failed = DownloadItem {
        id: "dl_failed".to_owned(),
        protocol: DownloadProtocol::RealDebrid,
        name: rel.title.clone(),
        state: DownloadState::Queued,
        progress_bps: 0,
        total_bytes: 1_000_000,
        downloaded_bytes: 0,
        output_path: None,
        error: None,
    };
    store
        .grab_release_atomic("rel_lc", &target, &dl_failed, json!({}))
        .await
        .unwrap();
    store
        .update_download_state_atomic(
            "dl_failed",
            &DownloadStateUpdate {
                state: DownloadState::Failed,
                progress_bps: 0,
                downloaded_bytes: 0,
                output_path: None,
                error: Some("refused".to_owned()),
                event_type: "download.failed".to_owned(),
                payload: json!({}),
            },
        )
        .await
        .unwrap();
    let import_failed_err = store
        .import_media_file_atomic(&target, Some("dl_failed"), &mf, &[])
        .await
        .unwrap_err();
    assert!(matches!(import_failed_err, StoreError::InvalidInput(_)));

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn define_event_readiness_and_idempotent_reimport_on_kv_mem() {
    let store = Store::connect_memory().await.unwrap();

    let title = sample_title(
        "t_ready",
        MediaKind::Movie,
        "Spirited Away",
        &["Sen to Chihiro no Kamikakushi"],
        Some("jf_spirited"),
    );
    store.upsert_title(&title).await.unwrap();

    let mut sub = store.subscribe_events(0).await.unwrap();

    let mf = MediaFile {
        id: "mf_spirited".to_owned(),
        path: "/media/movies/Spirited Away (2001)/Spirited Away (2001).mkv".to_owned(),
        size_bytes: 8_000_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_spirited".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 16, 0, 0).unwrap(),
    };
    let target = MediaTarget::Title {
        id: "t_ready".to_owned(),
    };
    let (_, import_ev) = store
        .import_media_file_atomic(&target, None, &mf, &["en".to_owned(), "th".to_owned()])
        .await
        .unwrap();

    let live_import = recv_event(&mut sub, "library.imported").await;
    assert_eq!(live_import.seq, import_ev.seq);
    assert_eq!(live_import.event_type, "library.imported");

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_sp_en".to_owned(),
            media_file_id: "mf_spirited".to_owned(),
            language: "en".to_owned(),
            path: "/media/movies/Spirited Away (2001)/Spirited Away (2001).en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();
    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_sp_th".to_owned(),
            media_file_id: "mf_spirited".to_owned(),
            language: "th".to_owned(),
            path: "/media/movies/Spirited Away (2001)/Spirited Away (2001).th.srt".to_owned(),
            source: "opensubtitles".to_owned(),
            verified: false,
            synced: false,
        })
        .await
        .unwrap();

    assert_eq!(store.events_after(import_ev.seq).await.unwrap().len(), 0);

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_sp_th".to_owned(),
            media_file_id: "mf_spirited".to_owned(),
            language: "th".to_owned(),
            path: "/media/movies/Spirited Away (2001)/Spirited Away (2001).th.srt".to_owned(),
            source: "opensubtitles".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    let ready_ev = recv_event(&mut sub, "library.ready").await;
    assert_eq!(ready_ev.event_type, "library.ready");
    assert_eq!(ready_ev.entity_id.as_deref(), Some("mf_spirited"));
    assert_eq!(ready_ev.seq, import_ev.seq + 1);

    let (_, reimport_ev) = store
        .import_media_file_atomic(&target, None, &mf, &["en".to_owned(), "th".to_owned()])
        .await
        .unwrap();
    let live_reimport = recv_event(&mut sub, "idempotent reimport").await;
    assert_eq!(live_reimport.seq, reimport_ev.seq);

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_sp_en".to_owned(),
            media_file_id: "mf_spirited".to_owned(),
            language: "en".to_owned(),
            path: "/media/movies/Spirited Away (2001)/Spirited Away (2001).en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    let sentinel = store
        .append_event(
            "health.changed",
            Some("subtitles"),
            json!({ "ok": true }),
            None,
        )
        .await
        .unwrap();
    let live_sentinel = recv_event(&mut sub, "health.changed sentinel").await;
    assert_eq!(live_sentinel.seq, sentinel.seq);
    assert_eq!(live_sentinel.seq, reimport_ev.seq + 1);

    let ready_events: Vec<_> = store
        .events_after(0)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type == "library.ready")
        .collect();
    assert_eq!(ready_events.len(), 1);

    sub.close();
    assert!(sub.next_event().await.unwrap().is_none());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn concurrent_writers_deliver_contiguous_ordered_events_with_reopen() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("rustarrr-concurrent-db");

    let store = Store::connect_surrealkv(&db_path).await.unwrap();
    let title = sample_title(
        "t_conc",
        MediaKind::Movie,
        "Your Name",
        &["Kimi no Na wa"],
        Some("jf_your_name"),
    );
    store.upsert_title(&title).await.unwrap();

    let mut live_sub = store.subscribe_events(0).await.unwrap();

    let writers = (0..10).map(|i| {
        let s = store.clone();
        async move {
            s.append_event(
                "health.changed",
                Some("worker"),
                json!({ "worker": i }),
                None,
            )
            .await
            .unwrap()
        }
    });
    let committed = futures::future::join_all(writers).await;
    assert_eq!(committed.len(), 10);

    let mut overlap_sub = store.subscribe_events(3).await.unwrap();

    let mf = MediaFile {
        id: "mf_conc".to_owned(),
        path: "/media/movies/Your Name (2016)/Your Name (2016).mkv".to_owned(),
        size_bytes: 5_000_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_your_name_file".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 12, 8, 0, 0).unwrap(),
    };
    let s1 = store.clone();
    let s2 = store.clone();
    let ((_, import_ev), extra_ev) = tokio::join!(
        async {
            s1.import_media_file_atomic(
                &MediaTarget::Title {
                    id: "t_conc".to_owned(),
                },
                None,
                &mf,
                &["en".to_owned()],
            )
            .await
            .unwrap()
        },
        async {
            s2.append_event("episode.aired", Some("t_conc"), json!({ "n": 11 }), None)
                .await
                .unwrap()
        }
    );
    assert_ne!(import_ev.seq, extra_ev.seq);

    let mut live_seqs = Vec::new();
    for expected in 1..=12u64 {
        let ev = recv_event(&mut live_sub, &format!("live seq {expected}")).await;
        live_seqs.push(ev.seq);
    }
    assert_eq!(live_seqs, (1..=12).collect::<Vec<_>>());
    assert_eq!(live_sub.last_seq(), 12);

    let mut overlap_seqs = Vec::new();
    for expected in 4..=12u64 {
        let ev = recv_event(&mut overlap_sub, &format!("overlap seq {expected}")).await;
        overlap_seqs.push(ev.seq);
    }
    assert_eq!(overlap_seqs, (4..=12).collect::<Vec<_>>());
    let saved_cursor = overlap_sub.last_seq();
    assert_eq!(saved_cursor, 12);
    live_sub.close();
    overlap_sub.close();

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_conc_en".to_owned(),
            media_file_id: "mf_conc".to_owned(),
            language: "en".to_owned(),
            path: "/media/movies/Your Name (2016)/Your Name (2016).en.srt".to_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .unwrap();

    store.shutdown().await.unwrap();

    let reopened = Store::connect_surrealkv(&db_path).await.unwrap();
    assert_eq!(reopened.get_title("t_conc").await.unwrap(), Some(title));

    let mut resumed = reopened.subscribe_events(saved_cursor).await.unwrap();
    let r13 = recv_event(&mut resumed, "recovered library.ready").await;
    assert_eq!(r13.seq, 13);
    assert_eq!(r13.event_type, "library.ready");

    let post_writers = (0..4).map(|i| {
        let s = reopened.clone();
        async move {
            s.append_event(
                "health.changed",
                Some("post_reopen"),
                json!({ "worker": i }),
                None,
            )
            .await
            .unwrap()
        }
    });
    futures::future::join_all(post_writers).await;

    let mut post_seqs = Vec::new();
    for expected in 14..=17u64 {
        let ev = recv_event(&mut resumed, &format!("post-reopen seq {expected}")).await;
        post_seqs.push(ev.seq);
    }
    assert_eq!(post_seqs, vec![14, 15, 16, 17]);
    assert_eq!(resumed.last_seq(), 17);

    resumed.close();
    reopened.shutdown().await.unwrap();
}

#[test]
fn store_credentials_redacts_secrets_in_debug() {
    let cfg =
        StoreConfig::websocket("ws://127.0.0.1:8000").with_credentials(StoreCredentials::Root {
            username: "admin".to_owned(),
            password: "super-secret-password".to_owned(),
        });
    let rendered = format!("{cfg:?}");
    assert!(rendered.contains("admin"));
    assert!(rendered.contains("[REDACTED]"));
    assert!(!rendered.contains("super-secret-password"));

    let token_cfg = StoreConfig::websocket("ws://127.0.0.1:8000")
        .with_credentials(StoreCredentials::Token("jwt-secret-token".to_owned()));
    let rendered_token = format!("{token_cfg:?}");
    assert!(rendered_token.contains("[REDACTED]"));
    assert!(!rendered_token.contains("jwt-secret-token"));
}

#[tokio::test]
async fn cross_target_import_rejected_and_regrab_replaces_stale_release_edge() {
    let store = Store::connect_memory().await.unwrap();
    let t_a = sample_title("t_guard_a", MediaKind::Movie, "Guard Film A", &[], None);
    let t_b = sample_title("t_guard_b", MediaKind::Movie, "Guard Film B", &[], None);
    store.upsert_title(&t_a).await.unwrap();
    store.upsert_title(&t_b).await.unwrap();
    let target_a = MediaTarget::Title {
        id: "t_guard_a".to_owned(),
    };
    let target_b = MediaTarget::Title {
        id: "t_guard_b".to_owned(),
    };

    let rel_1 = IndexerRelease {
        guid: "guard-rel-1".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "Guard.Film.A.2026.1080p".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: Some("hash1".to_owned()),
        size_bytes: Some(1_000),
        seeders: Some(10),
        leechers: Some(1),
        published_at: None,
        categories: vec![2000],
    };
    let rel_2 = IndexerRelease {
        guid: "guard-rel-2".to_owned(),
        title: "Guard.Film.A.2026.2160p".to_owned(),
        info_hash: Some("hash2".to_owned()),
        ..rel_1.clone()
    };
    let accept = PolicyDecision {
        accepted: true,
        total_score: 100,
        matched_rules: vec![],
        rejections: vec![],
    };
    store
        .record_release_evaluation("rel_guard_1", &rel_1, None, &target_a, &accept)
        .await
        .unwrap();
    store
        .record_release_evaluation("rel_guard_2", &rel_2, None, &target_a, &accept)
        .await
        .unwrap();

    let dl = DownloadItem {
        id: "dl_guard".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: "Guard.Film.A".to_owned(),
        state: DownloadState::Downloading,
        progress_bps: 5_000,
        total_bytes: 1_000,
        downloaded_bytes: 500,
        output_path: Some("/staging/guard.mkv".to_owned()),
        error: None,
    };
    store
        .grab_release_atomic("rel_guard_1", &target_a, &dl, json!({}))
        .await
        .unwrap();

    let mf_wrong = MediaFile {
        id: "mf_wrong_target".to_owned(),
        path: "/media/movies/Guard Film B.mkv".to_owned(),
        size_bytes: 1_000,
        crc32: None,
        jellyfin_item_id: None,
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap(),
    };
    let cross_err = store
        .import_media_file_atomic(&target_b, Some("dl_guard"), &mf_wrong, &[])
        .await
        .unwrap_err();
    assert!(matches!(cross_err, StoreError::Database(_)));

    store
        .grab_release_atomic("rel_guard_2", &target_a, &dl, json!({}))
        .await
        .unwrap();

    let prov = store.grab_provenance(&target_a).await.unwrap();
    let r1 = prov
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_guard_1")
        .expect("rel_guard_1 candidate");
    assert!(r1.attempts.is_empty());

    let r2 = prov
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_guard_2")
        .expect("rel_guard_2 candidate");
    assert_eq!(r2.attempts.len(), 1);
    assert_eq!(r2.attempts[0].download_id, "dl_guard");

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn record_release_evaluations_batch_writes_atomically_and_updates_edges() {
    let store = Store::connect_memory().await.unwrap();
    let title = sample_title("t_batch_m", MediaKind::Movie, "Batch Film", &[], None);
    store.upsert_title(&title).await.unwrap();
    let target = MediaTarget::Title {
        id: "t_batch_m".to_owned(),
    };
    let make_eval =
        |release_id: &str, guid: &str, accepted: bool, score: i32, rejections: &[&str]| {
            ReleaseEvaluationInput {
                release_id: release_id.to_owned(),
                release: IndexerRelease {
                    guid: guid.to_owned(),
                    indexer_id: "idx_knaben".to_owned(),
                    title: format!("Batch.Film.2026.{release_id}"),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: Some(release_id.to_owned()),
                    size_bytes: Some(4_000_000_000),
                    seeders: Some(25),
                    leechers: Some(2),
                    published_at: None,
                    categories: vec![2000],
                },
                parsed: None,
                target: target.clone(),
                decision: PolicyDecision {
                    accepted,
                    total_score: score,
                    matched_rules: if accepted {
                        vec![RuleScore {
                            rule_name: "1080p".to_owned(),
                            score,
                        }]
                    } else {
                        vec![]
                    },
                    rejections: rejections.iter().map(|s| (*s).to_owned()).collect(),
                },
            }
        };

    store.record_release_evaluations_batch(&[]).await.unwrap();

    let batch = vec![
        make_eval("rel_batch_1", "batch-guid-1", true, 500, &[]),
        make_eval(
            "rel_batch_2",
            "batch-guid-2",
            false,
            -10_000,
            &["CAM blocked"],
        ),
    ];
    store
        .record_release_evaluations_batch(&batch)
        .await
        .unwrap();

    let prov = store.grab_provenance(&target).await.unwrap();
    assert_eq!(prov.candidates.len(), 2);
    let c1 = prov
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_batch_1")
        .expect("rel_batch_1");
    assert!(c1.accepted);
    assert_eq!(c1.score, 500);
    let c2 = prov
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_batch_2")
        .expect("rel_batch_2");
    assert!(!c2.accepted);
    assert_eq!(c2.rejections, vec!["CAM blocked"]);

    store
        .record_release_evaluations_batch(&[make_eval(
            "rel_batch_1",
            "batch-guid-1",
            true,
            750,
            &[],
        )])
        .await
        .unwrap();
    let updated = store.grab_provenance(&target).await.unwrap();
    assert_eq!(updated.candidates.len(), 2);
    assert_eq!(
        updated
            .candidates
            .iter()
            .find(|c| c.release_id == "rel_batch_1")
            .expect("rel_batch_1 after reeval")
            .score,
        750
    );

    let rollback_err = store
        .record_release_evaluations_batch(&[
            make_eval(
                "rel_batch_rollback_1",
                "batch-guid-rollback-ok",
                true,
                900,
                &[],
            ),
            make_eval("rel_batch_duplicate_guid", "batch-guid-1", true, 100, &[]),
        ])
        .await
        .unwrap_err();
    assert!(matches!(rollback_err, StoreError::Database(_)));

    let after_rollback = store.grab_provenance(&target).await.unwrap();
    assert_eq!(after_rollback.candidates.len(), 2);
    assert!(
        after_rollback
            .candidates
            .iter()
            .all(|c| c.release_id != "rel_batch_rollback_1")
    );

    store.shutdown().await.unwrap();
}

#[cfg(not(feature = "protocol-ws"))]
#[tokio::test]
async fn websocket_endpoint_rejected_without_protocol_ws_feature() {
    let err = Store::open(&StoreConfig::websocket("ws://127.0.0.1:8000"))
        .await
        .err()
        .expect("websocket endpoint must error without protocol-ws feature");
    assert!(
        matches!(err, StoreError::InvalidInput(ref msg) if msg.contains("protocol-ws")),
        "unexpected error: {err:?}"
    );
}

#[tokio::test]
async fn create_title_graph_atomic_accepts_none_optional_episode_fields() {
    let store = Store::connect_memory().await.unwrap();
    let title = sample_title(
        "tvdb:90001",
        MediaKind::Series,
        "Nullable Episode Show",
        &[],
        None,
    );
    let seasons = vec![Season {
        id: "tvdb:90001-s01".to_owned(),
        title_id: title.id.clone(),
        season_number: 1,
        monitored: true,
    }];
    let episodes = vec![(
        "tvdb:90001-s01".to_owned(),
        Episode {
            id: "tvdb:90001-s01e01".to_owned(),
            title_id: title.id.clone(),
            season_number: 1,
            episode_number: 1,
            absolute_number: None,
            name: None,
            air_date: None,
            monitored: true,
            canon_status: CanonStatus::Unknown,
        },
    )];

    let created = store
        .create_title_graph_atomic(&title, &seasons, &episodes)
        .await
        .expect("create_title_graph_atomic must accept None optional episode fields");
    assert!(created);

    let stored_eps = store.list_episodes_for_title(&title.id).await.unwrap();
    assert_eq!(stored_eps.len(), 1);
    assert_eq!(stored_eps[0].absolute_number, None);
    assert_eq!(stored_eps[0].name, None);
    assert_eq!(stored_eps[0].air_date, None);

    assert_eq!(
        store.get_title_original_language(&title.id).await.unwrap(),
        None
    );
    store
        .upsert_title_original_language(&title.id, "Japanese")
        .await
        .unwrap();
    assert_eq!(
        store.get_title_original_language(&title.id).await.unwrap(),
        Some("Japanese".to_owned())
    );

    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn schema_migrations_track_version_skip_warm_ddl_upgrade_legacy_and_reject_invalid() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("migrations.db");
    let cfg = StoreConfig::surrealkv(&db_path);
    let uri = format!("surrealkv://{}", db_path.display());

    let title = sample_title(
        "t_migrated",
        MediaKind::Movie,
        "Migration Persistence Film",
        &[],
        None,
    );

    let store = Store::open(&cfg).await.unwrap();
    assert_eq!(store.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    store.upsert_title(&title).await.unwrap();
    store.shutdown().await.unwrap();

    let applied_at_first: String = {
        let db = surrealdb::engine::any::connect(&uri).await.unwrap();
        db.use_ns(&cfg.namespace)
            .use_db(&cfg.database)
            .await
            .unwrap();
        let mut resp = db
            .query("SELECT VALUE <string>applied_at FROM ONLY schema_migration:current")
            .await
            .unwrap()
            .check()
            .unwrap();
        let ts: Option<String> = resp.take(0).unwrap();
        db.shutdown().await.unwrap();
        ts.expect("applied_at recorded after initial migration")
    };

    let warm = Store::open(&cfg).await.unwrap();
    assert_eq!(warm.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    assert_eq!(
        warm.get_title("t_migrated").await.unwrap(),
        Some(title.clone())
    );
    warm.shutdown().await.unwrap();

    let applied_at_after_warm: String = {
        let db = surrealdb::engine::any::connect(&uri).await.unwrap();
        db.use_ns(&cfg.namespace)
            .use_db(&cfg.database)
            .await
            .unwrap();
        let mut resp = db
            .query("SELECT VALUE <string>applied_at FROM ONLY schema_migration:current")
            .await
            .unwrap()
            .check()
            .unwrap();
        let ts: Option<String> = resp.take(0).unwrap();
        db.shutdown().await.unwrap();
        ts.expect("applied_at preserved on warm reopen")
    };
    assert_eq!(
        applied_at_after_warm, applied_at_first,
        "warm reopen at LATEST_SCHEMA_VERSION must skip DDL and leave applied_at untouched"
    );

    {
        let db = surrealdb::engine::any::connect(&uri).await.unwrap();
        db.use_ns(&cfg.namespace)
            .use_db(&cfg.database)
            .await
            .unwrap();
        db.query("REMOVE TABLE schema_migration")
            .await
            .unwrap()
            .check()
            .unwrap();
        db.shutdown().await.unwrap();
    }

    let upgraded_legacy = Store::open(&cfg).await.unwrap();
    assert_eq!(
        upgraded_legacy.schema_version().await.unwrap(),
        LATEST_SCHEMA_VERSION
    );
    assert_eq!(
        upgraded_legacy.get_title("t_migrated").await.unwrap(),
        Some(title.clone()),
        "upgrading an existing unversioned DB must preserve all data"
    );
    upgraded_legacy.shutdown().await.unwrap();

    {
        let db = surrealdb::engine::any::connect(&uri).await.unwrap();
        db.use_ns(&cfg.namespace)
            .use_db(&cfg.database)
            .await
            .unwrap();
        db.query(
            "REMOVE FIELD improvement_reason ON TABLE shadow_divergence; \
             UPDATE schema_migration:current SET version = 5;",
        )
        .await
        .unwrap()
        .check()
        .unwrap();
        db.shutdown().await.unwrap();
    }

    let upgraded_partial = Store::open(&cfg).await.unwrap();
    assert_eq!(
        upgraded_partial.schema_version().await.unwrap(),
        LATEST_SCHEMA_VERSION
    );
    upgraded_partial.shutdown().await.unwrap();

    {
        let db = surrealdb::engine::any::connect(&uri).await.unwrap();
        db.use_ns(&cfg.namespace)
            .use_db(&cfg.database)
            .await
            .unwrap();
        let mut resp = db
            .query("INFO FOR TABLE shadow_divergence")
            .await
            .unwrap()
            .check()
            .unwrap();
        let info: Option<serde_json::Value> = resp.take(0).unwrap();
        let fields = info
            .and_then(|v| {
                v.get("fields")
                    .and_then(serde_json::Value::as_object)
                    .cloned()
            })
            .expect("INFO FOR TABLE shadow_divergence fields");
        assert!(
            fields.contains_key("improvement_reason"),
            "partial migration from v5 to v6 must re-apply migration 6 DDL: {fields:?}"
        );
        db.shutdown().await.unwrap();
    }

    for bad_version in [i64::from(LATEST_SCHEMA_VERSION) + 1, -1] {
        {
            let db = surrealdb::engine::any::connect(&uri).await.unwrap();
            db.use_ns(&cfg.namespace)
                .use_db(&cfg.database)
                .await
                .unwrap();
            db.query("UPDATE schema_migration:current SET version = $v")
                .bind(("v", bad_version))
                .await
                .unwrap()
                .check()
                .unwrap();
            db.shutdown().await.unwrap();
        }
        let err = Store::open(&cfg)
            .await
            .err()
            .expect("unsupported schema version must fail fast");
        assert!(
            matches!(err, StoreError::InvalidInput(ref msg) if msg.contains("unsupported database schema version")),
            "unexpected error for version {bad_version}: {err:?}"
        );
    }

    let skip_dir = TempDir::new().unwrap();
    let skip_path = skip_dir.path().join("skip_proof.db");
    let skip_cfg = StoreConfig::surrealkv(&skip_path);
    let skip_uri = format!("surrealkv://{}", skip_path.display());
    {
        let db = surrealdb::engine::any::connect(&skip_uri).await.unwrap();
        db.use_ns(&skip_cfg.namespace)
            .use_db(&skip_cfg.database)
            .await
            .unwrap();
        db.query(
            "DEFINE TABLE schema_migration SCHEMAFULL; \
             DEFINE FIELD version ON TABLE schema_migration TYPE int; \
             DEFINE FIELD applied_at ON TABLE schema_migration TYPE datetime; \
             UPSERT schema_migration:current SET version = $v, applied_at = time::now();",
        )
        .bind(("v", i64::from(LATEST_SCHEMA_VERSION)))
        .await
        .unwrap()
        .check()
        .unwrap();
        db.shutdown().await.unwrap();
    }

    let skipped = Store::open(&skip_cfg).await.unwrap();
    assert_eq!(
        skipped.schema_version().await.unwrap(),
        LATEST_SCHEMA_VERSION
    );
    skipped.shutdown().await.unwrap();

    {
        let db = surrealdb::engine::any::connect(&skip_uri).await.unwrap();
        db.use_ns(&skip_cfg.namespace)
            .use_db(&skip_cfg.database)
            .await
            .unwrap();
        let mut resp = db.query("INFO FOR DB").await.unwrap().check().unwrap();
        let info: Option<serde_json::Value> = resp.take(0).unwrap();
        let info = info.expect("INFO FOR DB object");
        let tables = info
            .get("tables")
            .and_then(serde_json::Value::as_object)
            .expect("INFO FOR DB tables");
        assert!(
            !tables.contains_key("title"),
            "Store::open at LATEST_SCHEMA_VERSION must not execute 0001_init DDL: {tables:?}"
        );
        db.shutdown().await.unwrap();
    }
}
