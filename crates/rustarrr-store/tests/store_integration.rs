use std::time::Duration;

use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr_domain::{
    AudioStreamInfo, CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode,
    ExternalIds, IndexerRelease, MediaFile, MediaKind, MediaProbeSummary, ParsedRelease,
    PolicyDecision, Quality, QualitySource, ReleaseType, Resolution, RuleScore, Season,
    SubtitleFile, SubtitleStreamInfo, Title,
};
use rustarrr_store::{
    DeleteScope, DownloadStateUpdate, EventRecord, EventSubscription, IndexerRecord, MediaTarget,
    ProfileRecord, RecordRef, RulePackRecord, Store, StoreError,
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
        .grab_release_atomic("rel_win", &dl_ep1, json!({ "score": 1850 }))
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
    store
        .import_media_file_atomic(
            &MediaTarget::Episode { id: ep3.id.clone() },
            None,
            &mf_ep3,
            &required,
        )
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
            &MediaTarget::Episode { id: ep3.id.clone() },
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
        .grab_release_atomic("rel_ep3_active", &active_dl, json!({}))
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
async fn atomic_rollback_commits_neither_state_nor_event() {
    let store = Store::connect_memory().await.unwrap();
    let dl = DownloadItem {
        id: "dl_orphan".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: "orphan".to_owned(),
        state: DownloadState::Queued,
        progress_bps: 0,
        total_bytes: 100,
        downloaded_bytes: 0,
        output_path: None,
        error: None,
    };

    let err = store
        .grab_release_atomic("missing_release", &dl, json!({}))
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Database(_)));

    let events = store.events_after(0).await.unwrap();
    assert!(events.is_empty());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn define_event_readiness_and_live_select_on_kv_mem() {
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
    let (_, import_ev) = store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_ready".to_owned(),
            },
            None,
            &mf,
            &["en".to_owned(), "th".to_owned()],
        )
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
    assert_eq!(ready_ev.payload["media_file_id"], "mf_spirited");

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
    assert_eq!(live_sentinel.seq, ready_ev.seq + 1);

    let ready_events: Vec<_> = store
        .events_after(0)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type == "library.ready")
        .collect();
    assert_eq!(ready_events.len(), 1);

    sub.close();
    assert!(sub.is_closed());
    assert!(sub.next_event().await.unwrap().is_none());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn live_select_cursor_recovery_across_surrealkv_reopen() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("rustarrr-db");

    let store = Store::connect_surrealkv(&db_path).await.unwrap();

    let title = sample_title(
        "t_persist",
        MediaKind::Movie,
        "Your Name",
        &["Kimi no Na wa"],
        Some("jf_your_name"),
    );
    store.upsert_title(&title).await.unwrap();

    let ev1 = store
        .append_event("episode.aired", Some("t_persist"), json!({ "n": 1 }), None)
        .await
        .unwrap();
    let ev2 = store
        .append_event("health.changed", Some("indexer"), json!({ "n": 2 }), None)
        .await
        .unwrap();
    assert_eq!(ev1.seq, 1);
    assert_eq!(ev2.seq, 2);

    let mut sub = store.subscribe_events(0).await.unwrap();
    let got1 = recv_event(&mut sub, "replay 1").await;
    let got2 = recv_event(&mut sub, "replay 2").await;
    assert_eq!((got1.seq, got2.seq), (1, 2));

    let dl_release = IndexerRelease {
        guid: "guid-persist-1".to_owned(),
        indexer_id: "idx_nyaa".to_owned(),
        title: "Your Name (2016) 1080p BluRay".to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(5_000_000_000),
        seeders: Some(50),
        leechers: Some(2),
        published_at: None,
        categories: vec![2000],
    };
    store
        .record_release_evaluation(
            "rel_persist",
            &dl_release,
            None,
            &MediaTarget::Title {
                id: "t_persist".to_owned(),
            },
            &PolicyDecision {
                accepted: true,
                total_score: 1000,
                matched_rules: vec![],
                rejections: vec![],
            },
        )
        .await
        .unwrap();

    let dl = DownloadItem {
        id: "dl_persist".to_owned(),
        protocol: DownloadProtocol::RealDebrid,
        name: dl_release.title.clone(),
        state: DownloadState::Queued,
        progress_bps: 0,
        total_bytes: 5_000_000_000,
        downloaded_bytes: 0,
        output_path: None,
        error: None,
    };
    let (_, ev3) = store
        .grab_release_atomic("rel_persist", &dl, json!({ "n": 3 }))
        .await
        .unwrap();
    let got3 = recv_event(&mut sub, "live 3").await;
    assert_eq!(got3.seq, ev3.seq);
    assert_eq!(got3.seq, 3);
    assert_eq!(got3.event_type, "release.grabbed");

    let saved_cursor = sub.last_seq();
    assert_eq!(saved_cursor, 3);
    sub.close();

    let (_, ev4) = store
        .update_download_state_atomic(
            "dl_persist",
            &DownloadStateUpdate {
                state: DownloadState::Downloading,
                progress_bps: 5000,
                downloaded_bytes: 2_500_000_000,
                output_path: None,
                error: None,
                event_type: "download.progressed".to_owned(),
                payload: json!({ "progress_bps": 5000 }),
            },
        )
        .await
        .unwrap();
    assert_eq!(ev4.seq, 4);

    let mf = MediaFile {
        id: "mf_persist".to_owned(),
        path: "/media/movies/Your Name (2016)/Your Name (2016).mkv".to_owned(),
        size_bytes: 5_000_000_000,
        crc32: None,
        jellyfin_item_id: Some("jf_your_name_file".to_owned()),
        probe: sample_probe(),
        imported_at: Utc.with_ymd_and_hms(2026, 1, 12, 8, 0, 0).unwrap(),
    };
    let (_, ev5) = store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "t_persist".to_owned(),
            },
            Some("dl_persist"),
            &mf,
            &["en".to_owned()],
        )
        .await
        .unwrap();
    assert_eq!(ev5.seq, 5);

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub_persist_en".to_owned(),
            media_file_id: "mf_persist".to_owned(),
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
    assert_eq!(reopened.get_title("t_persist").await.unwrap(), Some(title));

    let mut resumed = reopened.subscribe_events(saved_cursor).await.unwrap();
    let r4 = recv_event(&mut resumed, "recovered replay 4").await;
    let r5 = recv_event(&mut resumed, "recovered replay 5").await;
    let r6 = recv_event(&mut resumed, "recovered replay 6 (library.ready)").await;
    assert_eq!(
        vec![
            (r4.seq, r4.event_type.as_str()),
            (r5.seq, r5.event_type.as_str()),
            (r6.seq, r6.event_type.as_str()),
        ],
        vec![
            (4, "download.progressed"),
            (5, "library.imported"),
            (6, "library.ready"),
        ]
    );

    let ev7 = reopened
        .append_event(
            "health.changed",
            Some("storage"),
            json!({ "reopened": true }),
            None,
        )
        .await
        .unwrap();
    let r7 = recv_event(&mut resumed, "live 7 after reopen").await;
    assert_eq!(r7.seq, ev7.seq);
    assert_eq!(r7.seq, 7);
    assert_eq!(r7.event_type, "health.changed");
    assert_eq!(resumed.last_seq(), 7);

    resumed.close();
    reopened.shutdown().await.unwrap();
}
