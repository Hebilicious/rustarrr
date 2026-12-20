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
