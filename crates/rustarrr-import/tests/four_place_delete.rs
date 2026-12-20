mod support;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, post};
use axum::{Json, Router};
use chrono::Utc;
use rustarrr_domain::{
    CanonStatus, DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState,
    Episode, ExtensionError, ExternalIds, IndexerRelease, MediaFile, MediaKind, MediaProbeSummary,
    PolicyDecision, Season, SubtitleFile, Title,
};
use rustarrr_import::{
    DeletePlace, DownloadClientRegistry, FaultAction, FaultHook, FaultPoint, ImportError,
    ImportMode, ImportRequest, ImportRoots, ImportRunner, JellyfinClient, JellyfinConfig,
    LibraryDeleter, MediaNaming, MediaServerHandle, jellyfin_destination_path, stage_path_for,
};
use rustarrr_store::{
    DeleteScope, DownloadCheckpoint, ImportJournalRecord, ImportJournalState, MediaTarget, Store,
};
use serde_json::Value;
use support::{SyntheticHdr, build_synthetic_mkv};
use tempfile::tempdir;
use tokio::net::TcpListener;

struct MockDownloadClient {
    id: String,
    active: Mutex<HashSet<String>>,
    cancelled: Mutex<Vec<(String, bool)>>,
}

impl MockDownloadClient {
    fn new(id: &str, active_ids: &[&str]) -> Self {
        Self {
            id: id.to_owned(),
            active: Mutex::new(active_ids.iter().map(|s| (*s).to_owned()).collect()),
            cancelled: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl DownloadClient for MockDownloadClient {
    fn id(&self) -> &str {
        &self.id
    }

    async fn submit(&self, _request: &DownloadRequest) -> Result<DownloadItem, ExtensionError> {
        Err(ExtensionError::Internal {
            message: "unused in delete test".to_owned(),
        })
    }

    async fn list(&self) -> Result<Vec<DownloadItem>, ExtensionError> {
        Ok(Vec::new())
    }

    async fn cancel(&self, id: &str, delete_files: bool) -> Result<(), ExtensionError> {
        let mut active = self.active.lock().unwrap();
        if active.remove(id) {
            self.cancelled
                .lock()
                .unwrap()
                .push((id.to_owned(), delete_files));
            Ok(())
        } else {
            Err(ExtensionError::NotFound {
                message: format!("download {id} not found"),
            })
        }
    }
}

struct MockJellyfin {
    token: String,
    fail_delete: AtomicBool,
    items: Mutex<HashMap<String, String>>,
    deleted: Mutex<Vec<String>>,
    updated_paths: Mutex<Vec<(String, String)>>,
    full_scans: Mutex<usize>,
}

async fn jf_delete_item(
    State(state): State<Arc<MockJellyfin>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> StatusCode {
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != state.token {
        return StatusCode::UNAUTHORIZED;
    }
    if state.fail_delete.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    let mut items = state.items.lock().unwrap();
    if items.remove(&item_id).is_some() {
        state.deleted.lock().unwrap().push(item_id);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn jf_media_updated(
    State(state): State<Arc<MockJellyfin>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != state.token {
        return StatusCode::UNAUTHORIZED;
    }
    if let Some(updates) = body.get("Updates").and_then(Value::as_array) {
        let mut log = state.updated_paths.lock().unwrap();
        for entry in updates {
            let path = entry
                .get("Path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let kind = entry
                .get("UpdateType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            log.push((path, kind));
        }
    }
    StatusCode::NO_CONTENT
}

async fn jf_full_refresh(State(state): State<Arc<MockJellyfin>>) -> StatusCode {
    *state.full_scans.lock().unwrap() += 1;
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn four_place_remove_cleans_all_four_locations_and_retries_safely_on_transient_failure() {
    let dir = tempdir().expect("tempdir");
    let db_dir = dir.path().join("surrealkv");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let season_dir = lib_root.join("Frieren").join("Season 01");
    let dl_job_dir = dl_root.join("active-frieren-ep2");
    std::fs::create_dir_all(&season_dir).expect("create season dir");
    std::fs::create_dir_all(&dl_job_dir).expect("create dl dir");

    let media_path = season_dir.join("Frieren - S01E01.mkv");
    let sub_en_path = season_dir.join("Frieren - S01E01.en.srt");
    let sub_th_path = season_dir.join("Frieren - S01E01.th.srt");
    let stage_path = stage_path_for(&media_path, "job-orphan-1").expect("stage path");
    let unimported_dl_path = dl_job_dir.join("Frieren.S01E02.mkv");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        1_440_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    std::fs::write(&media_path, &mkv_bytes).expect("write media");
    std::fs::write(&sub_en_path, "1\n00:00:01,000 --> 00:00:02,000\nHello\n")
        .expect("write en sub");
    std::fs::write(&sub_th_path, "1\n00:00:01,000 --> 00:00:02,000\nสวัสดี\n").expect("write th sub");
    std::fs::write(&stage_path, b"partial-stage").expect("write orphan stage");
    std::fs::write(&unimported_dl_path, b"in-progress-download").expect("write unimported dl");

    let store = Store::connect_surrealkv(&db_dir)
        .await
        .expect("open surrealkv");

    store
        .upsert_title(&Title {
            id: "title-frieren".to_owned(),
            kind: MediaKind::Anime,
            name: "Frieren".to_owned(),
            sort_name: "frieren".to_owned(),
            year: Some(2023),
            aliases: vec![],
            external_ids: ExternalIds {
                jellyfin: Some("jf-series-1".to_owned()),
                ..Default::default()
            },
            monitored: true,
            profile_id: None,
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(28),
            added_at: Utc::now(),
        })
        .await
        .expect("upsert title");

    store
        .upsert_season(&Season {
            id: "season-frieren-1".to_owned(),
            title_id: "title-frieren".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("upsert season");

    store
        .upsert_episode(
            "season-frieren-1",
            &Episode {
                id: "ep-frieren-1".to_owned(),
                title_id: "title-frieren".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: Some(1),
                name: Some("Episode 1".to_owned()),
                air_date: None,
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("upsert ep 1");

    store
        .upsert_episode(
            "season-frieren-1",
            &Episode {
                id: "ep-frieren-2".to_owned(),
                title_id: "title-frieren".to_owned(),
                season_number: 1,
                episode_number: 2,
                absolute_number: Some(2),
                name: Some("Episode 2".to_owned()),
                air_date: None,
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("upsert ep 2");

    store
        .import_media_file_atomic(
            &MediaTarget::Episode {
                id: "ep-frieren-1".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-frieren-1".to_owned(),
                path: media_path.to_string_lossy().into_owned(),
                size_bytes: mkv_bytes.len() as u64,
                crc32: Some(0xdead_beef),
                jellyfin_item_id: Some("jf-ep-1".to_owned()),
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned(), "th".to_owned()],
        )
        .await
        .expect("import mf");

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub-en".to_owned(),
            media_file_id: "mf-frieren-1".to_owned(),
            language: "en".to_owned(),
            path: sub_en_path.to_string_lossy().into_owned(),
            source: "opensubtitles".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .expect("upsert en sub");

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub-th".to_owned(),
            media_file_id: "mf-frieren-1".to_owned(),
            language: "th".to_owned(),
            path: sub_th_path.to_string_lossy().into_owned(),
            source: "llm".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .expect("upsert th sub");

    let ep2_target = MediaTarget::Episode {
        id: "ep-frieren-2".to_owned(),
    };
    store
        .record_release_evaluation(
            "rel-ep2",
            &IndexerRelease {
                guid: "guid-ep2".to_owned(),
                indexer_id: "nyaa".to_owned(),
                title: "Frieren S01E02 1080p".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
                ),
                info_hash: Some("abcdef0123456789abcdef0123456789abcdef01".to_owned()),
                size_bytes: Some(2048),
                seeders: Some(20),
                leechers: Some(3),
                published_at: None,
                categories: vec![5070],
            },
            None,
            &ep2_target,
            &PolicyDecision {
                accepted: true,
                total_score: 50,
                matched_rules: vec![],
                rejections: vec![],
            },
        )
        .await
        .expect("eval rel ep2");

    store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: DownloadItem {
                    id: "dl-ep2".to_owned(),
                    protocol: DownloadProtocol::BitTorrent,
                    name: "Frieren.S01E02.mkv".to_owned(),
                    state: DownloadState::Downloading,
                    progress_bps: 4500,
                    total_bytes: 2048,
                    downloaded_bytes: 900,
                    output_path: Some(unimported_dl_path.to_string_lossy().into_owned()),
                    error: None,
                },
                imported: false,
                external_id: Some("bt-ext-ep2".to_owned()),
                orchestrator_state: Some("downloading".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            Some(("rel-ep2", &ep2_target)),
            None,
        )
        .await
        .expect("checkpoint active download");

    store
        .upsert_import_journal(&ImportJournalRecord {
            id: "job-orphan-1".to_owned(),
            state: ImportJournalState::RollingBack,
            target: MediaTarget::Episode {
                id: "ep-frieren-1".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-frieren-1".to_owned(),
            source_path: unimported_dl_path.to_string_lossy().into_owned(),
            stage_path: stage_path.to_string_lossy().into_owned(),
            dest_path: media_path.to_string_lossy().into_owned(),
            mode: ImportMode::MoveAndRemove.to_journal_mode(),
            source_size_bytes: None,
            source_crc32: None,
            staged_crc32: None,
            required_subtitle_languages: vec![],
            error: Some("rolled back".to_owned()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .expect("insert journal");

    let jf_token = "jf-delete-token-secret";
    let jf_state = Arc::new(MockJellyfin {
        token: jf_token.to_owned(),
        fail_delete: AtomicBool::new(true),
        items: Mutex::new(HashMap::from([
            ("jf-series-1".to_owned(), "Frieren".to_owned()),
            ("jf-ep-1".to_owned(), "S01E01".to_owned()),
        ])),
        deleted: Mutex::new(Vec::new()),
        updated_paths: Mutex::new(Vec::new()),
        full_scans: Mutex::new(0),
    });

    let jf_router = Router::new()
        .route("/Items/{item_id}", delete(jf_delete_item))
        .route("/Library/Media/Updated", post(jf_media_updated))
        .route("/Library/Refresh", post(jf_full_refresh))
        .with_state(jf_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, jf_router).await.expect("serve");
    });

    let jf_client = Arc::new(
        JellyfinClient::new(JellyfinConfig::new(format!("http://{addr}"), jf_token))
            .expect("jf client"),
    );

    let bt_client = Arc::new(MockDownloadClient::new("librqbit", &["bt-ext-ep2"]));
    let mut registry = DownloadClientRegistry::new();
    registry.register(DownloadProtocol::BitTorrent, bt_client.clone());

    let deleter = LibraryDeleter::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
        registry,
        Some(MediaServerHandle::Jellyfin(jf_client)),
    );

    let scope = DeleteScope::Title {
        id: "title-frieren".to_owned(),
    };

    let first_err = deleter
        .remove(&scope, true)
        .await
        .expect_err("transient jellyfin failure must preserve DB records");
    match first_err {
        ImportError::PartialDelete { report } => {
            assert!(!report.db_deleted);
            assert!(
                report
                    .failures
                    .iter()
                    .any(|f| f.place == DeletePlace::MediaServer)
            );
        }
        other => panic!("expected PartialDelete, got {other:?}"),
    }

    assert!(
        store
            .get_title("title-frieren")
            .await
            .expect("get title")
            .is_some(),
        "DB title record must stay intact until external delete succeeds"
    );
    assert!(
        store
            .get_media_file("mf-frieren-1")
            .await
            .expect("get mf")
            .is_some()
    );

    jf_state.fail_delete.store(false, Ordering::SeqCst);
    let report = deleter
        .remove(&scope, true)
        .await
        .expect("retry succeeds cleanly");
    assert!(report.db_deleted);
    assert!(report.failures.is_empty());

    assert_eq!(
        *bt_client.cancelled.lock().unwrap(),
        vec![("bt-ext-ep2".to_owned(), true)]
    );
    assert!(bt_client.active.lock().unwrap().is_empty());

    assert!(!media_path.exists());
    assert!(!sub_en_path.exists());
    assert!(!sub_th_path.exists());
    assert!(!stage_path.exists());
    assert!(!unimported_dl_path.exists());
    assert!(!season_dir.exists());
    assert!(!lib_root.join("Frieren").exists());
    assert!(!dl_job_dir.exists());
    assert!(lib_root.exists());
    assert!(dl_root.exists());

    assert!(jf_state.items.lock().unwrap().is_empty());
    assert_eq!(*jf_state.full_scans.lock().unwrap(), 0);
    let mut deleted_jf = jf_state.deleted.lock().unwrap().clone();
    deleted_jf.sort();
    assert_eq!(deleted_jf, vec!["jf-ep-1", "jf-series-1"]);
    assert!(
        jf_state
            .updated_paths
            .lock()
            .unwrap()
            .iter()
            .all(|(_, kind)| kind == "Deleted")
    );

    store.shutdown().await.expect("shutdown surrealkv");
    let reopened = Store::connect_surrealkv(&db_dir)
        .await
        .expect("reopen surrealkv");
    assert!(
        reopened
            .get_title("title-frieren")
            .await
            .expect("get title")
            .is_none()
    );
    assert!(
        reopened
            .get_media_file("mf-frieren-1")
            .await
            .expect("get mf")
            .is_none()
    );
    assert!(
        reopened
            .get_download("dl-ep2")
            .await
            .expect("get dl")
            .is_none()
    );
    assert!(
        reopened
            .get_import_journal("job-orphan-1")
            .await
            .expect("get journal")
            .is_none()
    );
    let events = reopened.events_after(0).await.expect("events");
    assert!(events.iter().any(|ev| ev.event_type == "library.removed"));
}

#[tokio::test]
async fn remove_refuses_to_delete_files_escaping_configured_roots() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let outside_dir = dir.path().join("outside");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");
    std::fs::create_dir_all(&outside_dir).expect("create outside");

    let outside_file = outside_dir.join("precious.txt");
    std::fs::write(&outside_file, b"do not delete").expect("write outside");

    let store = Store::connect_memory().await.expect("store");
    store
        .upsert_title(&Title {
            id: "title-bad".to_owned(),
            kind: MediaKind::Movie,
            name: "Bad Path".to_owned(),
            sort_name: "bad path".to_owned(),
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
        .expect("title");
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "title-bad".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-bad".to_owned(),
                path: outside_file.to_string_lossy().into_owned(),
                size_bytes: 13,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("import bad mf");

    let deleter = LibraryDeleter::new(
        store.clone(),
        ImportRoots::new(vec![lib_root], vec![dl_root]),
        DownloadClientRegistry::new(),
        None,
    );

    let err = deleter
        .remove(
            &DeleteScope::Title {
                id: "title-bad".to_owned(),
            },
            true,
        )
        .await
        .expect_err("containment violation must fail");

    match err {
        ImportError::PartialDelete { report } => {
            assert!(!report.db_deleted);
            assert!(
                report
                    .failures
                    .iter()
                    .any(|f| f.place == DeletePlace::Filesystem)
            );
        }
        other => panic!("expected PartialDelete, got {other:?}"),
    }

    assert!(outside_file.exists());
    assert!(
        store
            .get_media_file("mf-bad")
            .await
            .expect("get mf")
            .is_some()
    );
}

struct CrashAfterRename;

impl FaultHook for CrashAfterRename {
    fn check(&self, point: FaultPoint) -> FaultAction {
        if point == FaultPoint::AfterRenameBeforeDbCommit {
            FaultAction::Crash
        } else {
            FaultAction::Continue
        }
    }
}

#[tokio::test]
async fn remove_cleans_interrupted_manual_import_orphaned_dest_and_journal() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        90_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    let source_path = dl_root.join("Manual.Movie.2024.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");

    let store = Store::connect_memory().await.expect("store");
    store
        .upsert_title(&Title {
            id: "title-manual-crash".to_owned(),
            kind: MediaKind::Movie,
            name: "Manual Crash".to_owned(),
            sort_name: "manual crash".to_owned(),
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

    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);
    let naming = MediaNaming::Movie {
        title: "Manual Crash".to_owned(),
        year: Some(2024),
    };
    let expected_dest = jellyfin_destination_path(&lib_root, &naming, "mkv").expect("dest");

    let crashing_runner =
        ImportRunner::new(store.clone(), roots.clone()).with_fault_hook(Arc::new(CrashAfterRename));
    let err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-manual-crash".to_owned(),
            target: MediaTarget::Title {
                id: "title-manual-crash".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-manual-crash".to_owned(),
            source_path,
            library_root: lib_root.clone(),
            naming,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("simulated crash after rename before db commit");
    assert!(matches!(err, ImportError::FaultInjected { .. }));

    assert!(expected_dest.exists());
    assert!(
        store
            .get_media_file("mf-manual-crash")
            .await
            .expect("get mf")
            .is_none()
    );
    assert!(
        store
            .get_import_journal("job-manual-crash")
            .await
            .expect("get journal")
            .is_some()
    );

    let jf_token = "jf-manual-delete-token";
    let jf_state = Arc::new(MockJellyfin {
        token: jf_token.to_owned(),
        fail_delete: AtomicBool::new(false),
        items: Mutex::new(HashMap::new()),
        deleted: Mutex::new(Vec::new()),
        updated_paths: Mutex::new(Vec::new()),
        full_scans: Mutex::new(0),
    });
    let jf_router = Router::new()
        .route("/Items/{item_id}", delete(jf_delete_item))
        .route("/Library/Media/Updated", post(jf_media_updated))
        .route("/Library/Refresh", post(jf_full_refresh))
        .with_state(jf_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, jf_router).await.expect("serve");
    });
    let jf_client = Arc::new(
        JellyfinClient::new(JellyfinConfig::new(format!("http://{addr}"), jf_token))
            .expect("jf client"),
    );

    let deleter = LibraryDeleter::new(
        store.clone(),
        roots,
        DownloadClientRegistry::new(),
        Some(MediaServerHandle::Jellyfin(jf_client)),
    );

    let report = deleter
        .remove(
            &DeleteScope::Title {
                id: "title-manual-crash".to_owned(),
            },
            true,
        )
        .await
        .expect("remove cleans interrupted manual import");

    assert!(report.db_deleted);
    assert!(report.failures.is_empty());
    assert!(!expected_dest.exists());
    assert!(!lib_root.join("Manual Crash (2024)").exists());
    assert!(lib_root.exists());
    assert!(
        store
            .get_title("title-manual-crash")
            .await
            .expect("title gone")
            .is_none()
    );
    assert!(
        store
            .get_import_journal("job-manual-crash")
            .await
            .expect("journal gone")
            .is_none()
    );
    assert_eq!(
        *jf_state.updated_paths.lock().unwrap(),
        vec![(
            expected_dest.to_string_lossy().into_owned(),
            "Deleted".to_owned()
        )]
    );

    store
        .upsert_title(&Title {
            id: "title-retry-unrelated".to_owned(),
            kind: MediaKind::Movie,
            name: "Retry Unrelated".to_owned(),
            sort_name: "retry unrelated".to_owned(),
            year: Some(2025),
            aliases: vec![],
            external_ids: ExternalIds {
                jellyfin: Some("jf-retry-unrelated".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("upsert retry title");

    let unrelated_dir = lib_root.join("Retry Unrelated (2025)");
    std::fs::create_dir_all(&unrelated_dir).expect("create unrelated dir");
    let unrelated_dest = unrelated_dir.join("Retry Unrelated (2025).mkv");
    let unpublished_stage = unrelated_dir.join(".rustarrr-stage.job-retry-unrelated.part");
    std::fs::write(&unrelated_dest, &mkv_bytes).expect("write unrelated identical dest");
    std::fs::write(&unpublished_stage, &mkv_bytes).expect("write unpublished distinct stage");
    let (same_size, same_crc) = rustarrr_import::crc32_file(&unrelated_dest).expect("crc");

    store
        .upsert_import_journal(&ImportJournalRecord {
            id: "job-retry-unrelated".to_owned(),
            state: ImportJournalState::Committing,
            target: MediaTarget::Title {
                id: "title-retry-unrelated".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-retry-unrelated".to_owned(),
            source_path: dl_root
                .join("Retry.Source.mkv")
                .to_string_lossy()
                .into_owned(),
            stage_path: unpublished_stage.to_string_lossy().into_owned(),
            dest_path: unrelated_dest.to_string_lossy().into_owned(),
            mode: ImportMode::MoveAndRemove.to_journal_mode(),
            source_size_bytes: Some(same_size),
            source_crc32: Some(same_crc),
            staged_crc32: Some(same_crc),
            required_subtitle_languages: vec![],
            error: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .expect("insert committing journal");

    jf_state.fail_delete.store(true, Ordering::SeqCst);
    let retry_scope = DeleteScope::Title {
        id: "title-retry-unrelated".to_owned(),
    };
    let first_err = deleter
        .remove(&retry_scope, true)
        .await
        .expect_err("first delete attempt fails transiently on jellyfin");
    assert!(matches!(first_err, ImportError::PartialDelete { .. }));
    assert!(
        unrelated_dest.exists(),
        "first delete attempt must not delete unrelated identical destination"
    );
    assert!(!unpublished_stage.exists());
    assert_eq!(
        store
            .get_import_journal("job-retry-unrelated")
            .await
            .expect("get journal after first attempt")
            .expect("journal retained for retry")
            .state,
        ImportJournalState::Aborting
    );

    jf_state.fail_delete.store(false, Ordering::SeqCst);
    let second_report = deleter
        .remove(&retry_scope, true)
        .await
        .expect("retry delete succeeds");
    assert!(second_report.db_deleted);
    assert!(second_report.failures.is_empty());
    assert!(
        unrelated_dest.exists(),
        "retried delete must still preserve unrelated identical destination"
    );
    assert!(
        store
            .get_import_journal("job-retry-unrelated")
            .await
            .expect("get journal after retry")
            .is_none()
    );
}
