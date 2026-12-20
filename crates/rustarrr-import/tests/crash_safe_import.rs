mod support;

use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use rustarrr_domain::{
    CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode, ExternalIds,
    IndexerRelease, MediaKind, PolicyDecision, Season, Title,
};
use rustarrr_import::{
    FaultAction, FaultHook, FaultPoint, ImportError, ImportMode, ImportRequest, ImportRoots,
    ImportRunner, MediaNaming, RecoveryAction, crc32_file, ensure_contained_within,
    jellyfin_destination_path, jellyfin_relative_path, stage_path_for,
};
use rustarrr_store::{ImportJournalState, MediaTarget, Store};
use serde_json::json;
use support::{SyntheticHdr, build_synthetic_mkv};
use tempfile::tempdir;

struct FixedFault {
    target: FaultPoint,
    action: FaultAction,
}

impl FaultHook for FixedFault {
    fn check(&self, point: FaultPoint) -> FaultAction {
        if point == self.target {
            self.action
        } else {
            FaultAction::Continue
        }
    }
}

async fn seed_movie_target(store: &Store, title_id: &str, dl_id: Option<&str>) -> MediaTarget {
    store
        .upsert_title(&Title {
            id: title_id.to_owned(),
            kind: MediaKind::Movie,
            name: "Dune: Part Two".to_owned(),
            sort_name: "dune part two".to_owned(),
            year: Some(2024),
            aliases: vec![],
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("upsert title");

    let target = MediaTarget::Title {
        id: title_id.to_owned(),
    };

    if let Some(download_id) = dl_id {
        let rel_id = format!("rel-{download_id}");
        store
            .record_release_evaluation(
                &rel_id,
                &IndexerRelease {
                    guid: format!("guid-{download_id}"),
                    indexer_id: "idx-1".to_owned(),
                    title: "Dune.Part.Two.2024.2160p.DV.mkv".to_owned(),
                    download_url: None,
                    magnet_uri: Some(
                        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
                    ),
                    info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
                    size_bytes: Some(4096),
                    seeders: Some(10),
                    leechers: Some(2),
                    published_at: None,
                    categories: vec![2000],
                },
                None,
                &target,
                &PolicyDecision {
                    accepted: true,
                    total_score: 100,
                    matched_rules: vec![],
                    rejections: vec![],
                },
            )
            .await
            .expect("record release evaluation");

        store
            .grab_release_atomic(
                &rel_id,
                &target,
                &DownloadItem {
                    id: download_id.to_owned(),
                    protocol: DownloadProtocol::RealDebrid,
                    name: "Dune.Part.Two.2024.2160p.DV.mkv".to_owned(),
                    state: DownloadState::Completed,
                    progress_bps: 10_000,
                    total_bytes: 4096,
                    downloaded_bytes: 4096,
                    output_path: None,
                    error: None,
                },
                json!({}),
            )
            .await
            .expect("grab release");
    }

    target
}

#[test]
fn jellyfin_naming_and_path_containment() {
    let movie = jellyfin_relative_path(
        &MediaNaming::Movie {
            title: "Dune: Part Two?".to_owned(),
            year: Some(2024),
        },
        ".MKV",
    )
    .expect("movie path");
    assert_eq!(
        movie,
        PathBuf::from("Dune - Part Two (2024)/Dune - Part Two (2024).mkv")
    );

    let movie_no_year = jellyfin_relative_path(
        &MediaNaming::Movie {
            title: "Untitled*Film".to_owned(),
            year: None,
        },
        "mp4",
    )
    .expect("movie without year");
    assert_eq!(
        movie_no_year,
        PathBuf::from("Untitled Film/Untitled Film.mp4")
    );

    let single_ep = jellyfin_relative_path(
        &MediaNaming::Episode {
            show: "Frieren: Beyond Journey's End".to_owned(),
            season: 1,
            episodes: vec![1],
        },
        "mkv",
    )
    .expect("single episode");
    assert_eq!(
        single_ep,
        PathBuf::from(
            "Frieren - Beyond Journey's End/Season 01/Frieren - Beyond Journey's End - S01E01.mkv"
        )
    );

    let multi_ep = jellyfin_relative_path(
        &MediaNaming::Episode {
            show: "Frieren".to_owned(),
            season: 1,
            episodes: vec![2, 1],
        },
        "mkv",
    )
    .expect("multi episode");
    assert_eq!(
        multi_ep,
        PathBuf::from("Frieren/Season 01/Frieren - S01E01-E02.mkv")
    );

    let special_ep = jellyfin_relative_path(
        &MediaNaming::Episode {
            show: "Frieren".to_owned(),
            season: 0,
            episodes: vec![3],
        },
        "mkv",
    )
    .expect("special episode");
    assert_eq!(
        special_ep,
        PathBuf::from("Frieren/Season 00/Frieren - S00E03.mkv")
    );

    assert!(
        jellyfin_relative_path(
            &MediaNaming::Movie {
                title: "../..".to_owned(),
                year: None,
            },
            "mkv",
        )
        .is_err()
    );

    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&lib_root).expect("create lib_root");
    std::fs::create_dir_all(&outside).expect("create outside");

    let traversal = lib_root.join("../outside/escape.mkv");
    assert!(matches!(
        ensure_contained_within(&lib_root, &traversal),
        Err(ImportError::PathContainment { .. })
    ));
    assert!(matches!(
        ensure_contained_within(&lib_root, &lib_root),
        Err(ImportError::PathContainment { .. })
    ));

    #[cfg(unix)]
    {
        let escape_link = lib_root.join("SneakyShow");
        std::os::unix::fs::symlink(&outside, &escape_link).expect("create escape symlink");
        let escaped_file = escape_link.join("Season 01/SneakyShow - S01E01.mkv");
        assert!(matches!(
            ensure_contained_within(&lib_root, &escaped_file),
            Err(ImportError::PathContainment { .. })
        ));
    }
}

#[tokio::test]
async fn move_and_remove_and_hardlink_imports_verify_crc_and_probe() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let job_dir = dl_root.join("release-folder");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&job_dir).expect("create dl dir");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        5_400_000.0,
        SyntheticHdr::DolbyVisionProfile8,
        0,
    );
    let source_path = job_dir.join("Dune.Part.Two.2024.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source mkv");
    let (expected_len, expected_crc) = crc32_file(&source_path).expect("crc source");

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-dune", Some("dl-dune")).await;

    let runner = ImportRunner::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
    );

    let outcome = runner
        .import_file(ImportRequest {
            job_id: "job-move-1".to_owned(),
            target: target.clone(),
            download_id: Some("dl-dune".to_owned()),
            media_file_id: "mf-dune".to_owned(),
            source_path: source_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Dune: Part Two".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec!["eng".to_owned(), "tha".to_owned()],
        })
        .await
        .expect("import move_and_remove");

    assert_eq!(outcome.crc32, expected_crc);
    assert_eq!(outcome.media_file.size_bytes, expected_len);
    assert_eq!(outcome.media_file.crc32, Some(expected_crc));
    assert_eq!(
        outcome.media_file.probe.hdr_format.as_deref(),
        Some("Dolby Vision")
    );
    assert_eq!(outcome.event.event_type, "library.imported");

    let expected_dest = jellyfin_destination_path(
        &lib_root,
        &MediaNaming::Movie {
            title: "Dune: Part Two".to_owned(),
            year: Some(2024),
        },
        "mkv",
    )
    .expect("dest path");
    assert!(expected_dest.exists());
    assert!(!source_path.exists());
    assert!(!job_dir.exists());
    assert!(dl_root.exists());

    let journal = store
        .get_import_journal("job-move-1")
        .await
        .expect("get journal")
        .expect("journal exists");
    assert_eq!(journal.state, ImportJournalState::Committed);

    store
        .upsert_title(&Title {
            id: "show-frieren".to_owned(),
            kind: MediaKind::Anime,
            name: "Frieren".to_owned(),
            sort_name: "frieren".to_owned(),
            year: Some(2023),
            aliases: vec![],
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: Some(28),
            added_at: Utc::now(),
        })
        .await
        .expect("upsert show");
    store
        .upsert_season(&Season {
            id: "s-frieren-1".to_owned(),
            title_id: "show-frieren".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("upsert season");
    store
        .upsert_episode(
            "s-frieren-1",
            &Episode {
                id: "ep-frieren-01".to_owned(),
                title_id: "show-frieren".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: Some(1),
                name: Some("The Journey's End".to_owned()),
                air_date: None,
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("upsert episode");

    let seed_path = dl_root.join("Frieren.S01E01.mkv");
    std::fs::write(&seed_path, &mkv_bytes).expect("write seed file");

    let hardlink_outcome = runner
        .import_file(ImportRequest {
            job_id: "job-hl-1".to_owned(),
            target: MediaTarget::Episode {
                id: "ep-frieren-01".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-frieren-01".to_owned(),
            source_path: seed_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Episode {
                show: "Frieren".to_owned(),
                season: 1,
                episodes: vec![1],
            },
            mode: ImportMode::Hardlink {
                allow_copy_fallback: false,
            },
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect("hardlink import");

    assert!(seed_path.exists());
    let hl_dest = PathBuf::from(&hardlink_outcome.media_file.path);
    assert!(hl_dest.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let src_meta = std::fs::metadata(&seed_path).expect("src meta");
        let dst_meta = std::fs::metadata(&hl_dest).expect("dst meta");
        assert_eq!(src_meta.ino(), dst_meta.ino());
        assert_eq!(src_meta.dev(), dst_meta.dev());
    }
}

#[tokio::test]
async fn mid_stage_crash_leaves_zero_partial_library_files_and_recovers_cleanly() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Hdr10,
        0,
    );
    let source_path = dl_root.join("crash_mid.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-crash", None).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let crashing_runner =
        ImportRunner::new(store.clone(), roots.clone()).with_fault_hook(Arc::new(FixedFault {
            target: FaultPoint::MidStageWrite,
            action: FaultAction::Crash,
        }));

    let err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-mid-crash".to_owned(),
            target,
            download_id: None,
            media_file_id: "mf-crash".to_owned(),
            source_path: source_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Crash Film".to_owned(),
                year: Some(2025),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("mid-stage crash must fail");
    assert!(matches!(err, ImportError::FaultInjected { .. }));

    let dest_path = jellyfin_destination_path(
        &lib_root,
        &MediaNaming::Movie {
            title: "Crash Film".to_owned(),
            year: Some(2025),
        },
        "mkv",
    )
    .expect("dest path");
    let stage_path = stage_path_for(&dest_path, "job-mid-crash").expect("stage path");

    assert!(!dest_path.exists());
    assert!(stage_path.exists());
    assert!(source_path.exists());

    let recovery_runner = ImportRunner::new(store.clone(), roots);
    let recovered = recovery_runner
        .recover_pending_imports()
        .await
        .expect("recover pending");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].action, RecoveryAction::RolledBack);
    assert_eq!(recovered[0].final_state, ImportJournalState::RolledBack);
    assert!(!stage_path.exists());
    assert!(!dest_path.exists());
    assert!(source_path.exists());
    assert!(
        store
            .get_media_file("mf-crash")
            .await
            .expect("get mf")
            .is_none()
    );

    let second = recovery_runner
        .recover_pending_imports()
        .await
        .expect("idempotent second recovery");
    assert!(second.is_empty());
}

#[tokio::test]
async fn crc_mismatch_rejects_corrupted_stage_without_touching_destination() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    let source_path = dl_root.join("corrupt_test.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-corrupt", None).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let runner = ImportRunner::new(store.clone(), roots).with_fault_hook(Arc::new(FixedFault {
        target: FaultPoint::CorruptStagedFile,
        action: FaultAction::CorruptStageByte,
    }));

    let err = runner
        .import_file(ImportRequest {
            job_id: "job-corrupt".to_owned(),
            target,
            download_id: None,
            media_file_id: "mf-corrupt".to_owned(),
            source_path: source_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Corrupt Film".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("corrupted stage must fail crc32 verification");

    assert!(matches!(err, ImportError::ChecksumMismatch { .. }));

    let dest_path = jellyfin_destination_path(
        &lib_root,
        &MediaNaming::Movie {
            title: "Corrupt Film".to_owned(),
            year: Some(2024),
        },
        "mkv",
    )
    .expect("dest path");
    let stage_path = stage_path_for(&dest_path, "job-corrupt").expect("stage path");

    assert!(!dest_path.exists());
    assert!(!stage_path.exists());
    assert!(source_path.exists());

    let journal = store
        .get_import_journal("job-corrupt")
        .await
        .expect("get journal")
        .expect("journal exists");
    assert_eq!(journal.state, ImportJournalState::Failed);
}

#[tokio::test]
async fn crash_after_rename_before_db_commit_resumes_and_commits_cleanly() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let sub_dl = dl_root.join("job-dir");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&sub_dl).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        180_000.0,
        SyntheticHdr::Hdr10,
        0,
    );
    let source_path = sub_dl.join("resume_me.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");
    let (_, expected_crc) = crc32_file(&source_path).expect("crc source");

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-resume", Some("dl-resume")).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let crashing_runner =
        ImportRunner::new(store.clone(), roots.clone()).with_fault_hook(Arc::new(FixedFault {
            target: FaultPoint::AfterRenameBeforeDbCommit,
            action: FaultAction::Crash,
        }));

    let err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-after-rename".to_owned(),
            target,
            download_id: Some("dl-resume".to_owned()),
            media_file_id: "mf-resume".to_owned(),
            source_path: source_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Resume Film".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec!["eng".to_owned()],
        })
        .await
        .expect_err("crash after rename");
    assert!(matches!(err, ImportError::FaultInjected { .. }));

    let dest_path = jellyfin_destination_path(
        &lib_root,
        &MediaNaming::Movie {
            title: "Resume Film".to_owned(),
            year: Some(2024),
        },
        "mkv",
    )
    .expect("dest path");
    assert!(dest_path.exists());
    assert!(source_path.exists());
    assert!(
        store
            .get_media_file("mf-resume")
            .await
            .expect("get mf")
            .is_none()
    );

    let recovery_runner = ImportRunner::new(store.clone(), roots);
    let recovered = recovery_runner
        .recover_pending_imports()
        .await
        .expect("recover after rename");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].action, RecoveryAction::ResumedCommit);
    assert_eq!(recovered[0].final_state, ImportJournalState::Committed);

    let mf = store
        .get_media_file("mf-resume")
        .await
        .expect("get mf")
        .expect("media file committed during recovery");
    assert_eq!(mf.crc32, Some(expected_crc));
    assert_eq!(mf.probe.hdr_format.as_deref(), Some("HDR10"));
    assert!(!source_path.exists());
    assert!(!sub_dl.exists());
    assert!(dl_root.exists());
}

#[tokio::test]
async fn replacement_import_interrupted_before_rename_preserves_new_source_and_old_dest() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let old_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    let new_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        60_000.0,
        SyntheticHdr::DolbyVisionProfile8,
        128,
    );
    let old_source = dl_root.join("old_release.mkv");
    let new_source = dl_root.join("new_upgrade_release.mkv");
    std::fs::write(&old_source, &old_bytes).expect("write old source");
    std::fs::write(&new_source, &new_bytes).expect("write new source");
    let (_, old_crc) = crc32_file(&old_source).expect("crc old");
    let (_, new_crc) = crc32_file(&new_source).expect("crc new");
    assert_ne!(old_crc, new_crc);

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-upgrade", None).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let normal_runner = ImportRunner::new(store.clone(), roots.clone());
    let first = normal_runner
        .import_file(ImportRequest {
            job_id: "job-upgrade-1".to_owned(),
            target: target.clone(),
            download_id: None,
            media_file_id: "mf-upgrade".to_owned(),
            source_path: old_source,
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Upgrade Film".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect("initial import");
    let dest_path = PathBuf::from(&first.media_file.path);
    assert_eq!(crc32_file(&dest_path).expect("dest crc").1, old_crc);

    let crashing_runner =
        ImportRunner::new(store.clone(), roots.clone()).with_fault_hook(Arc::new(FixedFault {
            target: FaultPoint::BeforePublishRename,
            action: FaultAction::Crash,
        }));
    let err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-upgrade-2".to_owned(),
            target,
            download_id: None,
            media_file_id: "mf-upgrade".to_owned(),
            source_path: new_source.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Upgrade Film".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: true,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("crash before rename");
    assert!(matches!(err, ImportError::FaultInjected { .. }));

    let stage_path = stage_path_for(&dest_path, "job-upgrade-2").expect("stage path");
    assert!(stage_path.exists());
    assert!(new_source.exists());

    let recovered = normal_runner
        .recover_pending_imports()
        .await
        .expect("recover interrupted replacement");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].action, RecoveryAction::MarkedFailed);
    assert_eq!(recovered[0].final_state, ImportJournalState::Failed);

    assert!(
        new_source.exists(),
        "new source file MUST NOT be deleted when older media_file record existed in DB"
    );
    assert_eq!(crc32_file(&new_source).expect("new source crc").1, new_crc);
    assert_eq!(crc32_file(&dest_path).expect("old dest intact").1, old_crc);
    assert!(!stage_path.exists());

    let identical_source = dl_root.join("identical_reimport.mkv");
    std::fs::write(&identical_source, &old_bytes).expect("write identical source");
    let (_, identical_crc) = crc32_file(&identical_source).expect("crc identical");
    assert_eq!(identical_crc, old_crc);

    let err_same = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-upgrade-identical".to_owned(),
            target: MediaTarget::Title {
                id: "movie-upgrade".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-upgrade".to_owned(),
            source_path: identical_source.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Upgrade Film".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: true,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("crash before rename with identical bytes");
    assert!(matches!(err_same, ImportError::FaultInjected { .. }));

    let same_stage = stage_path_for(&dest_path, "job-upgrade-identical").expect("stage path");
    assert!(same_stage.exists());

    let recovered_same = normal_runner
        .recover_pending_imports()
        .await
        .expect("recover identical-bytes interrupted replacement");
    assert_eq!(recovered_same.len(), 1);
    assert_eq!(recovered_same[0].action, RecoveryAction::MarkedFailed);
    assert_eq!(recovered_same[0].final_state, ImportJournalState::Failed);
    assert!(
        identical_source.exists(),
        "identical-bytes replacement interrupted before rename must not delete its source"
    );
    assert!(!same_stage.exists());

    #[cfg(unix)]
    {
        let innocent_target = lib_root.join("Innocent.mkv");
        std::fs::write(&innocent_target, b"do-not-delete").expect("write innocent");
        let colliding_stage = stage_path_for(&dest_path, "job-symlink-stage").expect("stage");
        std::os::unix::fs::symlink(&innocent_target, &colliding_stage).expect("symlink stage");
        let symlink_err = normal_runner
            .import_file(ImportRequest {
                job_id: "job-symlink-stage".to_owned(),
                target: MediaTarget::Title {
                    id: "movie-upgrade".to_owned(),
                },
                download_id: None,
                media_file_id: "mf-upgrade".to_owned(),
                source_path: identical_source,
                library_root: lib_root.clone(),
                naming: MediaNaming::Movie {
                    title: "Upgrade Film".to_owned(),
                    year: Some(2024),
                },
                mode: ImportMode::MoveAndRemove,
                replace_existing: true,
                required_subtitle_languages: vec![],
            })
            .await
            .expect_err("pre-existing stage symlink must fail");
        assert!(matches!(symlink_err, ImportError::Io(_)));
        assert!(
            innocent_target.exists(),
            "failed exclusive stage creation must not delete symlink target"
        );
        let deleter = rustarrr_import::LibraryDeleter::new(
            store.clone(),
            ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
            rustarrr_import::DownloadClientRegistry::new(),
            None,
        );
        let del_report = deleter
            .remove(
                &rustarrr_store::DeleteScope::Title {
                    id: "movie-upgrade".to_owned(),
                },
                true,
            )
            .await
            .expect("remove after failed symlink stage must succeed safely");
        assert!(del_report.db_deleted);
        assert!(
            innocent_target.exists(),
            "library remove after failed stage creation must not delete symlink target"
        );

        let foreign_title = seed_movie_target(&store, "movie-planned-foreign", None).await;
        let foreign_dir = lib_root.join("Planned Foreign (2025)");
        std::fs::create_dir_all(&foreign_dir).expect("create foreign dir");
        let foreign_stage = foreign_dir.join(".rustarrr-stage.job-planned-foreign.part");
        std::fs::write(&foreign_stage, b"foreign-regular-file").expect("write foreign file");
        let foreign_dest = foreign_dir.join("Planned Foreign (2025).mkv");
        store
            .upsert_import_journal(&rustarrr_store::ImportJournalRecord {
                id: "job-planned-foreign".to_owned(),
                state: ImportJournalState::Planned,
                target: foreign_title,
                download_id: None,
                media_file_id: "mf-planned-foreign".to_owned(),
                source_path: dl_root.join("missing.mkv").to_string_lossy().into_owned(),
                stage_path: foreign_stage.to_string_lossy().into_owned(),
                dest_path: foreign_dest.to_string_lossy().into_owned(),
                mode: ImportMode::MoveAndRemove.to_journal_mode(),
                source_size_bytes: None,
                source_crc32: None,
                staged_crc32: None,
                required_subtitle_languages: vec![],
                error: None,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            })
            .await
            .expect("seed planned journal");

        let recovered_planned = normal_runner
            .recover_pending_imports()
            .await
            .expect("recover planned journal");
        assert_eq!(recovered_planned.len(), 1);
        assert_eq!(
            recovered_planned[0].final_state,
            ImportJournalState::RolledBack
        );
        assert!(
            foreign_stage.exists(),
            "recovering Planned must not delete a foreign regular file at stage_path"
        );

        let del_foreign = deleter
            .remove(
                &rustarrr_store::DeleteScope::Title {
                    id: "movie-planned-foreign".to_owned(),
                },
                true,
            )
            .await
            .expect("remove after Planned recovery must succeed");
        assert!(del_foreign.db_deleted);
        assert!(
            foreign_stage.exists(),
            "deleting after Planned->RolledBack recovery must not delete foreign stage file"
        );
    }
}

#[tokio::test]
async fn concurrent_imports_to_same_destination_do_not_clobber_or_lose_source() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let bytes_a = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        32,
    );
    let bytes_b = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        120_000.0,
        SyntheticHdr::Hdr10,
        64,
    );
    let src_a = dl_root.join("race_a.mkv");
    let src_b = dl_root.join("race_b.mkv");
    std::fs::write(&src_a, &bytes_a).expect("write src_a");
    std::fs::write(&src_b, &bytes_b).expect("write src_b");
    let (_, crc_a) = crc32_file(&src_a).expect("crc a");
    let (_, crc_b) = crc32_file(&src_b).expect("crc b");
    assert_ne!(crc_a, crc_b);

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-race", None).await;
    let runner = Arc::new(ImportRunner::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
    ));

    let req_a = ImportRequest {
        job_id: "job-race-a".to_owned(),
        target: target.clone(),
        download_id: None,
        media_file_id: "mf-race-a".to_owned(),
        source_path: src_a.clone(),
        library_root: lib_root.clone(),
        naming: MediaNaming::Movie {
            title: "Race Film".to_owned(),
            year: Some(2025),
        },
        mode: ImportMode::MoveAndRemove,
        replace_existing: false,
        required_subtitle_languages: vec![],
    };
    let req_b = ImportRequest {
        job_id: "job-race-b".to_owned(),
        target,
        download_id: None,
        media_file_id: "mf-race-b".to_owned(),
        source_path: src_b.clone(),
        library_root: lib_root.clone(),
        naming: MediaNaming::Movie {
            title: "Race Film".to_owned(),
            year: Some(2025),
        },
        mode: ImportMode::MoveAndRemove,
        replace_existing: false,
        required_subtitle_languages: vec![],
    };

    let (res_a, res_b) = tokio::join!(runner.import_file(req_a), runner.import_file(req_b));

    let dest_path = jellyfin_destination_path(
        &lib_root,
        &MediaNaming::Movie {
            title: "Race Film".to_owned(),
            year: Some(2025),
        },
        "mkv",
    )
    .expect("dest path");
    assert!(dest_path.exists());

    match (res_a, res_b) {
        (Ok(win), Err(ImportError::DestinationExists { .. })) => {
            assert_eq!(win.crc32, crc_a);
            assert_eq!(crc32_file(&dest_path).expect("dest crc").1, crc_a);
            assert!(!src_a.exists());
            assert!(src_b.exists());
            assert_eq!(crc32_file(&src_b).expect("loser src crc").1, crc_b);
        }
        (Err(ImportError::DestinationExists { .. }), Ok(win)) => {
            assert_eq!(win.crc32, crc_b);
            assert_eq!(crc32_file(&dest_path).expect("dest crc").1, crc_b);
            assert!(!src_b.exists());
            assert!(src_a.exists());
            assert_eq!(crc32_file(&src_a).expect("loser src crc").1, crc_a);
        }
        other => panic!("expected exactly one Ok and one DestinationExists, got {other:?}"),
    }

    assert!(!stage_path_for(&dest_path, "job-race-a").unwrap().exists());
    assert!(!stage_path_for(&dest_path, "job-race-b").unwrap().exists());
}

#[tokio::test]
async fn crash_after_db_commit_before_source_cleanup_finalizes_idempotently() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let sub_dl = dl_root.join("post-commit-dir");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&sub_dl).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    let source_path = sub_dl.join("post_commit.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");

    let store = Store::connect_memory().await.expect("connect store");
    let target = seed_movie_target(&store, "movie-post-commit", None).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let crashing_runner =
        ImportRunner::new(store.clone(), roots.clone()).with_fault_hook(Arc::new(FixedFault {
            target: FaultPoint::AfterDbCommitBeforeSourceCleanup,
            action: FaultAction::Crash,
        }));

    let err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-post-commit".to_owned(),
            target,
            download_id: None,
            media_file_id: "mf-post-commit".to_owned(),
            source_path: source_path.clone(),
            library_root: lib_root.clone(),
            naming: MediaNaming::Movie {
                title: "Post Commit".to_owned(),
                year: Some(2024),
            },
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("crash before source cleanup");
    assert!(matches!(err, ImportError::FaultInjected { .. }));

    assert!(source_path.exists());
    assert!(
        store
            .get_media_file("mf-post-commit")
            .await
            .expect("get mf")
            .is_some()
    );

    let recovery_runner = ImportRunner::new(store.clone(), roots);
    let recovered = recovery_runner
        .recover_pending_imports()
        .await
        .expect("recover post commit");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].action, RecoveryAction::FinalizedCleanup);
    assert_eq!(recovered[0].final_state, ImportJournalState::Committed);
    assert!(!source_path.exists());
    assert!(!sub_dl.exists());
    assert!(dl_root.exists());
}
