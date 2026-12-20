use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr_domain::{
    CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode, ExternalIds,
    IndexerRelease, MediaKind, ParsedRelease, Quality, QualitySource, ReleaseType, Resolution,
    RuleScore, Season, Title,
};
use rustarrr_policy::{
    AppDialect, QualityProfile, RegoModuleSource, ReleaseEvaluationInput, ScoringEngine,
    builtin_seadex_anime_pack, compile_rule_pack, default_anime_profile,
};
use rustarrr_store::{MediaTarget, ProfileRecord, RulePackRecord, Store};
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn compiled_rule_pack_and_policy_score_breakdowns_persist_across_surrealkv_restart() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("policy.surrealkv");

    let pack_spec = builtin_seadex_anime_pack();
    let compiled_pack = compile_rule_pack(&pack_spec).expect("compile seadex pack");
    let profile = default_anime_profile();
    let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();

    let stored_pack = RulePackRecord {
        id: compiled_pack.id.clone(),
        name: compiled_pack.name.clone(),
        version: compiled_pack.version.clone(),
        enabled: true,
        rego_source: compiled_pack.rego_source.clone(),
        updated_at: now,
    };
    let stored_profile = ProfileRecord {
        id: "prof_anime_1080".to_owned(),
        name: profile.name.clone(),
        kind: MediaKind::Anime,
        cutoff_score: profile.cutoff_format_score,
        upgrade_allowed: profile.upgrade_allowed,
        required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
        config: serde_json::to_value(&profile).expect("serialize profile config"),
    };

    {
        let store = Store::connect_surrealkv(&db_path)
            .await
            .expect("open surrealkv");
        assert_eq!(
            store
                .upsert_rule_pack(&stored_pack)
                .await
                .expect("upsert pack"),
            stored_pack
        );
        assert_eq!(
            store
                .upsert_profile(&stored_profile)
                .await
                .expect("upsert profile"),
            stored_profile
        );

        let title = Title {
            id: "t_anime".to_owned(),
            kind: MediaKind::Anime,
            name: "Synthetic Anime".to_owned(),
            sort_name: "synthetic anime".to_owned(),
            year: Some(2025),
            aliases: vec![],
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some(stored_profile.id.clone()),
            root_path: Some("/library/anime".to_owned()),
            aired_episode_count: Some(12),
            added_at: now,
        };
        store.upsert_title(&title).await.expect("upsert title");
        store
            .upsert_season(&Season {
                id: "s_anime_1".to_owned(),
                title_id: "t_anime".to_owned(),
                season_number: 1,
                monitored: true,
            })
            .await
            .expect("upsert season");
        store
            .upsert_episode(
                "s_anime_1",
                &Episode {
                    id: "ep_anime_1_1".to_owned(),
                    title_id: "t_anime".to_owned(),
                    season_number: 1,
                    episode_number: 1,
                    absolute_number: Some(1),
                    name: Some("Episode 1".to_owned()),
                    air_date: Some(NaiveDate::from_ymd_opt(2025, 4, 1).unwrap()),
                    monitored: true,
                    canon_status: CanonStatus::Canon,
                },
            )
            .await
            .expect("upsert episode");
        store.shutdown().await.expect("shutdown store");
    }

    let store = Store::connect_surrealkv(&db_path)
        .await
        .expect("reopen surrealkv");
    let reloaded_pack = store
        .get_rule_pack(&stored_pack.id)
        .await
        .expect("get pack")
        .expect("pack persisted");
    assert_eq!(reloaded_pack, stored_pack);

    let reloaded_profile_rec = store
        .get_profile(&stored_profile.id)
        .await
        .expect("get profile")
        .expect("profile persisted");
    assert_eq!(reloaded_profile_rec, stored_profile);
    let reloaded_profile: QualityProfile =
        serde_json::from_value(reloaded_profile_rec.config).expect("deserialize profile");

    let engine = ScoringEngine::from_rego_modules(vec![RegoModuleSource {
        id: format!("{}.rego", reloaded_pack.id),
        content: reloaded_pack.rego_source,
    }])
    .expect("compile persisted rego source");

    let target = MediaTarget::Episode {
        id: "ep_anime_1_1".to_owned(),
    };

    let candidates: Vec<(&str, ParsedRelease, Vec<&str>)> = vec![
        (
            "rel_seadex_winner",
            ParsedRelease {
                raw_title: "[MTBB] Synthetic Anime - 01 (BD 1080p Dual Audio).mkv".to_owned(),
                title: "Synthetic Anime".to_owned(),
                season: Some(1),
                episodes: vec![1],
                release_type: ReleaseType::SingleEpisode,
                quality: Quality {
                    source: QualitySource::Bluray,
                    resolution: Resolution::Fhd1080,
                    ..Quality::default()
                },
                release_group: Some("MTBB".to_owned()),
                languages: vec!["Japanese".to_owned(), "English".to_owned()],
                ..ParsedRelease::default()
            },
            vec!["seadex_best"],
        ),
        (
            "rel_subsplease",
            ParsedRelease {
                raw_title: "[SubsPlease] Synthetic Anime - 01 (1080p) [ABCDEF01].mkv".to_owned(),
                title: "Synthetic Anime".to_owned(),
                season: Some(1),
                episodes: vec![1],
                release_type: ReleaseType::SingleEpisode,
                quality: Quality {
                    source: QualitySource::Tv,
                    resolution: Resolution::Fhd1080,
                    ..Quality::default()
                },
                release_group: Some("SubsPlease".to_owned()),
                languages: vec!["Japanese".to_owned()],
                ..ParsedRelease::default()
            },
            vec![],
        ),
        (
            "rel_jpn_sub_rejected",
            ParsedRelease {
                raw_title: "[SubsPlease] Synthetic Anime - 01 (1080p) Japanese Sub [ABCDEF01].mkv"
                    .to_owned(),
                title: "Synthetic Anime".to_owned(),
                season: Some(1),
                episodes: vec![1],
                release_type: ReleaseType::SingleEpisode,
                quality: Quality {
                    source: QualitySource::Tv,
                    resolution: Resolution::Fhd1080,
                    ..Quality::default()
                },
                release_group: Some("SubsPlease".to_owned()),
                languages: vec!["Japanese".to_owned()],
                ..ParsedRelease::default()
            },
            vec![],
        ),
        (
            "rel_sdtv_disallowed",
            ParsedRelease {
                raw_title: "[SubsPlease] Synthetic Anime - 01 (480p) [ABCDEF01].mkv".to_owned(),
                title: "Synthetic Anime".to_owned(),
                season: Some(1),
                episodes: vec![1],
                release_type: ReleaseType::SingleEpisode,
                quality: Quality {
                    source: QualitySource::Tv,
                    resolution: Resolution::Sd480,
                    ..Quality::default()
                },
                release_group: Some("SubsPlease".to_owned()),
                languages: vec!["Japanese".to_owned()],
                ..ParsedRelease::default()
            },
            vec![],
        ),
    ];

    let mut decisions = Vec::new();
    for (rel_id, parsed, flags) in &candidates {
        let mut input = ReleaseEvaluationInput::new(AppDialect::Sonarr, parsed.clone());
        input.original_language = Some("Japanese".to_owned());
        input.indexer_flags = flags.iter().map(|f| (*f).to_owned()).collect();
        let decision = engine
            .evaluate(&reloaded_profile, &input)
            .expect("evaluate candidate");

        let idx_release = IndexerRelease {
            guid: format!("guid-{rel_id}"),
            indexer_id: "idx_nyaa".to_owned(),
            title: parsed.raw_title.clone(),
            download_url: None,
            magnet_uri: Some(format!("magnet:?xt=urn:btih:{rel_id}")),
            info_hash: None,
            size_bytes: Some(1_500_000_000),
            seeders: Some(42),
            leechers: Some(2),
            published_at: Some(now),
            categories: vec![5070],
        };
        store
            .record_release_evaluation(rel_id, &idx_release, Some(parsed), &target, &decision)
            .await
            .expect("record release evaluation");
        decisions.push((*rel_id, decision));
    }

    let winner_dl = DownloadItem {
        id: "dl_winner".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: candidates[0].1.raw_title.clone(),
        state: DownloadState::Queued,
        progress_bps: 0,
        total_bytes: 1_500_000_000,
        downloaded_bytes: 0,
        output_path: None,
        error: None,
    };
    store
        .grab_release_atomic(
            "rel_seadex_winner",
            &target,
            &winner_dl,
            json!({ "score": decisions[0].1.total_score }),
        )
        .await
        .expect("grab winner");

    store.shutdown().await.expect("shutdown store after grab");

    let store = Store::connect_surrealkv(&db_path)
        .await
        .expect("reopen surrealkv after grab");

    let provenance = store
        .grab_provenance(&target)
        .await
        .expect("query grab provenance after restart");
    assert_eq!(provenance.candidates.len(), 4);

    let winner = provenance.winner.expect("winner present");
    assert_eq!(winner.release_id, "rel_seadex_winner");
    assert!(winner.accepted);
    assert_eq!(winner.score, 3_500);
    assert_eq!(
        winner.matched_rules,
        vec![
            RuleScore {
                rule_name: "Anime BD Tier 01".to_owned(),
                score: 1_400,
            },
            RuleScore {
                rule_name: "Dual Audio".to_owned(),
                score: 100,
            },
            RuleScore {
                rule_name: "SeaDex Best".to_owned(),
                score: 2_000,
            },
        ]
    );
    assert!(winner.rejections.is_empty());

    let jpn_sub_summary = provenance
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_jpn_sub_rejected")
        .expect("jpn sub candidate");
    assert!(!jpn_sub_summary.accepted);
    assert_eq!(jpn_sub_summary.score, -9_900);
    assert_eq!(jpn_sub_summary.rejections, vec!["below_min_format_score"]);
    assert!(jpn_sub_summary.matched_rules.contains(&RuleScore {
        rule_name: "Japanese Sub".to_owned(),
        score: -10_000,
    }));

    let sdtv_summary = provenance
        .candidates
        .iter()
        .find(|c| c.release_id == "rel_sdtv_disallowed")
        .expect("sdtv candidate");
    assert!(!sdtv_summary.accepted);
    assert_eq!(sdtv_summary.score, 100);
    assert_eq!(sdtv_summary.rejections, vec!["quality_not_allowed"]);

    store.shutdown().await.expect("shutdown reopened store");
}
