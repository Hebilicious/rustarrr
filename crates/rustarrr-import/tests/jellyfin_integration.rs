mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use rustarrr_domain::{
    ExtensionError, ExternalIds, MediaFile, MediaKind, MediaProbeSummary, MediaServer, Title,
};
use rustarrr_import::{
    FaultAction, FaultHook, FaultPoint, ImportError, ImportMode, ImportRequest, ImportRoots,
    ImportRunner, JellyfinClient, JellyfinConfig, JellyfinUpdateType, MediaNaming, RecoveryAction,
    jellyfin_destination_path,
};
use rustarrr_store::{MediaTarget, Store};
use serde_json::{Value, json};
use support::{SyntheticHdr, build_synthetic_mkv};
use tempfile::tempdir;
use tokio::net::TcpListener;

#[derive(Default)]
struct MockJellyfinState {
    expected_token: String,
    full_scan_hits: usize,
    media_updates: Vec<(String, String)>,
    items_by_path: HashMap<String, String>,
    deleted_items: Vec<String>,
    redirect_to: Option<String>,
}

async fn handle_full_refresh(State(state): State<Arc<Mutex<MockJellyfinState>>>) -> StatusCode {
    state.lock().unwrap().full_scan_hits += 1;
    StatusCode::NO_CONTENT
}

async fn handle_media_updated(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<StatusCode, Redirect> {
    let mut guard = state.lock().unwrap();
    if let Some(target) = guard.redirect_to.clone() {
        return Err(Redirect::temporary(&target));
    }
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return Ok(StatusCode::UNAUTHORIZED);
    }
    if let Some(updates) = body.get("Updates").and_then(Value::as_array) {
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
            guard.media_updates.push((path, kind));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn handle_items_query(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let guard = state.lock().unwrap();
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    let requested_path = params.get("Path").cloned().unwrap_or_default();
    let mut items = Vec::new();
    if let Some(id) = guard.items_by_path.get(&requested_path) {
        items.push(json!({
            "Id": id,
            "Path": requested_path,
        }));
    }
    items.push(json!({
        "Id": "unrelated-item",
        "Path": "/library/Other/Other.mkv",
    }));
    (StatusCode::OK, Json(json!({ "Items": items })))
}

async fn handle_delete_item(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> StatusCode {
    let mut guard = state.lock().unwrap();
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return StatusCode::UNAUTHORIZED;
    }
    let existed = guard.items_by_path.values().any(|id| id == &item_id);
    if existed {
        guard.items_by_path.retain(|_, v| v != &item_id);
        guard.deleted_items.push(item_id);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn spawn_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn jellyfin_targeted_rescan_item_sync_delete_redaction_and_redirect_guard() {
    let secret_token = "jf-super-secret-api-key-98765";
    let movie_path = "/library/Dune (2024)/Dune (2024).mkv";

    let state = Arc::new(Mutex::new(MockJellyfinState {
        expected_token: secret_token.to_owned(),
        items_by_path: HashMap::from([(movie_path.to_owned(), "jf-item-42".to_owned())]),
        ..Default::default()
    }));

    let router = Router::new()
        .route("/Library/Refresh", post(handle_full_refresh))
        .route("/Library/Media/Updated", post(handle_media_updated))
        .route("/Items", get(handle_items_query))
        .route("/Items/{item_id}", delete(handle_delete_item))
        .with_state(state.clone());

    let base_url = spawn_router(router).await;
    let config = JellyfinConfig::new(&base_url, secret_token);
    let client = JellyfinClient::new(config.clone()).expect("build jellyfin client");

    let debug_config = format!("{config:?}");
    let debug_client = format!("{client:?}");
    assert!(!debug_config.contains(secret_token));
    assert!(!debug_client.contains(secret_token));
    assert!(debug_client.contains("[REDACTED]"));

    client.rescan_path(movie_path).await.expect("rescan path");
    client
        .notify_path_updated(movie_path, JellyfinUpdateType::Modified)
        .await
        .expect("notify modified");

    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.full_scan_hits, 0);
        assert_eq!(
            guard.media_updates,
            vec![
                (movie_path.to_owned(), "Created".to_owned()),
                (movie_path.to_owned(), "Modified".to_owned()),
            ]
        );
    }

    let store = Store::connect_memory().await.expect("store");
    store
        .upsert_title(&Title {
            id: "title-dune".to_owned(),
            kind: MediaKind::Movie,
            name: "Dune".to_owned(),
            sort_name: "dune".to_owned(),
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
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "title-dune".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-dune".to_owned(),
                path: movie_path.to_owned(),
                size_bytes: 1024,
                crc32: Some(0x1234_5678),
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &[],
        )
        .await
        .expect("import media file");

    let synced_id = client
        .sync_media_file_item_id(&store, "mf-dune", movie_path)
        .await
        .expect("sync item id");
    assert_eq!(synced_id.as_deref(), Some("jf-item-42"));

    let persisted = store
        .get_media_file("mf-dune")
        .await
        .expect("get mf")
        .expect("mf exists");
    assert_eq!(persisted.jellyfin_item_id.as_deref(), Some("jf-item-42"));

    client
        .delete_item("jf-item-42")
        .await
        .expect("delete existing item");
    client
        .delete_item("jf-item-42")
        .await
        .expect("404 delete is idempotent");
    assert_eq!(
        state.lock().unwrap().deleted_items,
        vec!["jf-item-42".to_owned()]
    );

    let third_party_hits = Arc::new(Mutex::new(0usize));
    let third_party_hits_clone = third_party_hits.clone();
    let third_party_router = Router::new().route(
        "/steal",
        post(move || {
            let hits = third_party_hits_clone.clone();
            async move {
                *hits.lock().unwrap() += 1;
                StatusCode::OK
            }
        }),
    );
    let third_party_url = spawn_router(third_party_router).await;
    state.lock().unwrap().redirect_to = Some(format!("{third_party_url}/steal"));

    let redirect_err = client
        .rescan_path(movie_path)
        .await
        .expect_err("cross-origin redirect must be rejected");
    assert!(matches!(redirect_err, ExtensionError::Unavailable { .. }));
    assert!(!redirect_err.to_string().contains(secret_token));
    assert_eq!(*third_party_hits.lock().unwrap(), 0);
}

#[tokio::test]
async fn import_runner_triggers_jellyfin_targeted_rescan_and_persists_item_id() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&dl_root).expect("create dl");

    let mkv_bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        5_400_000.0,
        SyntheticHdr::Hdr10,
        0,
    );
    let source_path = dl_root.join("Arrival.2016.2160p.mkv");
    std::fs::write(&source_path, &mkv_bytes).expect("write source");

    let naming = MediaNaming::Movie {
        title: "Arrival".to_owned(),
        year: Some(2016),
    };
    let expected_dest =
        jellyfin_destination_path(&lib_root, &naming, "mkv").expect("expected dest");
    let expected_dest_str = expected_dest.to_string_lossy().into_owned();

    let token = "jf-import-runner-token";
    let state = Arc::new(Mutex::new(MockJellyfinState {
        expected_token: token.to_owned(),
        items_by_path: HashMap::from([(expected_dest_str.clone(), "jf-auto-synced-77".to_owned())]),
        ..Default::default()
    }));

    let router = Router::new()
        .route("/Library/Refresh", post(handle_full_refresh))
        .route("/Library/Media/Updated", post(handle_media_updated))
        .route("/Items", get(handle_items_query))
        .with_state(state.clone());

    let base_url = spawn_router(router).await;
    let jf_client =
        Arc::new(JellyfinClient::new(JellyfinConfig::new(base_url, token)).expect("jf client"));

    let store = Store::connect_memory().await.expect("store");
    store
        .upsert_title(&Title {
            id: "title-arrival".to_owned(),
            kind: MediaKind::Movie,
            name: "Arrival".to_owned(),
            sort_name: "arrival".to_owned(),
            year: Some(2016),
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

    let runner = ImportRunner::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root]),
    )
    .with_media_server(jf_client);

    let outcome = runner
        .import_file(ImportRequest {
            job_id: "job-jf-e2e".to_owned(),
            target: MediaTarget::Title {
                id: "title-arrival".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-arrival".to_owned(),
            source_path,
            library_root: lib_root,
            naming,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect("import with jellyfin sync");

    assert_eq!(outcome.jellyfin_sync_warning, None);
    assert_eq!(
        outcome.media_file.jellyfin_item_id.as_deref(),
        Some("jf-auto-synced-77")
    );

    let persisted = store
        .get_media_file("mf-arrival")
        .await
        .expect("get mf")
        .expect("mf exists");
    assert_eq!(
        persisted.jellyfin_item_id.as_deref(),
        Some("jf-auto-synced-77")
    );

    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.full_scan_hits, 0);
        assert_eq!(
            guard.media_updates,
            vec![(expected_dest_str.clone(), "Created".to_owned())]
        );
    }

    let unindexed_source = dir.path().join("downloads").join("Arrival.Missing.mkv");
    std::fs::write(&unindexed_source, &mkv_bytes).expect("write second source");
    let missing_naming = MediaNaming::Movie {
        title: "Unindexed".to_owned(),
        year: Some(2024),
    };
    let missing_outcome = runner
        .import_file(ImportRequest {
            job_id: "job-jf-unindexed".to_owned(),
            target: MediaTarget::Title {
                id: "title-arrival".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-unindexed".to_owned(),
            source_path: unindexed_source,
            library_root: dir.path().join("library"),
            naming: missing_naming,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect("import succeeds with warning when item not indexed yet");
    assert!(
        missing_outcome.jellyfin_sync_warning.is_some(),
        "missing Jellyfin item must surface a sync warning"
    );
    assert_eq!(
        store
            .get_media_file("mf-unindexed")
            .await
            .expect("get unindexed mf")
            .expect("unindexed mf exists")
            .jellyfin_item_id,
        None
    );

    struct CrashAfterDbCommit;
    impl FaultHook for CrashAfterDbCommit {
        fn check(&self, point: FaultPoint) -> FaultAction {
            if point == FaultPoint::AfterDbCommitBeforeSourceCleanup {
                FaultAction::Crash
            } else {
                FaultAction::Continue
            }
        }
    }

    let recover_naming = MediaNaming::Movie {
        title: "Recovered Film".to_owned(),
        year: Some(2025),
    };
    let recover_dest =
        jellyfin_destination_path(&dir.path().join("library"), &recover_naming, "mkv")
            .expect("recover dest");
    let recover_dest_str = recover_dest.to_string_lossy().into_owned();
    state
        .lock()
        .unwrap()
        .items_by_path
        .insert(recover_dest_str, "jf-recovered-99".to_owned());

    let recover_src = dir.path().join("downloads").join("Recovered.2025.mkv");
    std::fs::write(&recover_src, &mkv_bytes).expect("write recover src");

    let crashing_runner = ImportRunner::new(
        store.clone(),
        ImportRoots::new(
            vec![dir.path().join("library")],
            vec![dir.path().join("downloads")],
        ),
    )
    .with_fault_hook(Arc::new(CrashAfterDbCommit));

    let crash_err = crashing_runner
        .import_file(ImportRequest {
            job_id: "job-jf-recover".to_owned(),
            target: MediaTarget::Title {
                id: "title-arrival".to_owned(),
            },
            download_id: None,
            media_file_id: "mf-jf-recover".to_owned(),
            source_path: recover_src,
            library_root: dir.path().join("library"),
            naming: recover_naming,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            required_subtitle_languages: vec![],
        })
        .await
        .expect_err("crash after db commit");
    assert!(matches!(crash_err, ImportError::FaultInjected { .. }));
    assert_eq!(
        store
            .get_media_file("mf-jf-recover")
            .await
            .unwrap()
            .unwrap()
            .jellyfin_item_id,
        None
    );

    let recovered = runner
        .recover_pending_imports()
        .await
        .expect("recover syncs jellyfin");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].action, RecoveryAction::FinalizedCleanup);
    assert_eq!(recovered[0].jellyfin_sync_warning, None);
    assert_eq!(
        store
            .get_media_file("mf-jf-recover")
            .await
            .unwrap()
            .unwrap()
            .jellyfin_item_id
            .as_deref(),
        Some("jf-recovered-99")
    );
}
