mod support;

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use encoding_rs::{WINDOWS_874, WINDOWS_1252};
use rustarrr_domain::{
    ExtensionError, ExternalIds, MediaFile, MediaKind, MediaProbeSummary, SubtitleCandidate,
    SubtitleProvider, SubtitleQuery, Title,
};
use rustarrr_store::{MediaTarget, RecordRef, Store};
use rustarrr_subtitles::{
    EnsureSubtitlesRequest, GuardConfig, LlmTranslator, LlmTranslatorConfig, OpenSubtitlesConfig,
    OpenSubtitlesProvider, SubdlConfig, SubdlProvider, SubtitleError, SubtitleJobState,
    SubtitlePipeline, SubtitlePipelineConfig, SyncConfig, parse_srt,
};
use serde_json::{Value, json};
use support::{SyntheticMkvSubTrack, build_synthetic_subtitle_mkv};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Barrier;
use zip::write::SimpleFileOptions;

async fn spawn_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    format!("http://{addr}")
}

fn make_zip_bytes(name: &str, data: &[u8]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut cursor);
        zw.start_file(name, SimpleFileOptions::default())
            .expect("zip start");
        zw.write_all(data).expect("zip write");
        zw.finish().expect("zip finish");
    }
    cursor.into_inner()
}

#[derive(Default)]
struct MockProviderState {
    os_api_key: String,
    os_base_url: String,
    os_items: Vec<Value>,
    os_files: HashMap<u64, Vec<u8>>,
    os_redirect: Option<String>,
    subdl_api_key: String,
    subdl_items: Vec<Value>,
    subdl_files: HashMap<String, Vec<u8>>,
}

async fn handle_os_search(
    State(state): State<Arc<Mutex<MockProviderState>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let guard = state.lock().unwrap();
    if headers.get("Api-Key").and_then(|v| v.to_str().ok()) != Some(guard.os_api_key.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!({ "data": guard.os_items })))
}

async fn handle_os_download_ticket(
    State(state): State<Arc<Mutex<MockProviderState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let guard = state.lock().unwrap();
    if headers.get("Api-Key").and_then(|v| v.to_str().ok()) != Some(guard.os_api_key.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let file_id = body["file_id"].as_u64().ok_or(StatusCode::BAD_REQUEST)?;
    if let Some(ref redir) = guard.os_redirect {
        return Ok(Json(json!({ "link": redir })));
    }
    Ok(Json(json!({
        "link": format!("{}/files/{file_id}", guard.os_base_url)
    })))
}

async fn handle_os_file(
    State(state): State<Arc<Mutex<MockProviderState>>>,
    AxumPath(file_id): AxumPath<u64>,
) -> Result<Vec<u8>, StatusCode> {
    let guard = state.lock().unwrap();
    guard
        .os_files
        .get(&file_id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)
}

async fn handle_subdl_search(
    State(state): State<Arc<Mutex<MockProviderState>>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let guard = state.lock().unwrap();
    if params.get("api_key").map(String::as_str) != Some(guard.subdl_api_key.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!({ "subtitles": guard.subdl_items })))
}

async fn handle_subdl_file(
    State(state): State<Arc<Mutex<MockProviderState>>>,
    AxumPath(name): AxumPath<String>,
) -> Result<Vec<u8>, StatusCode> {
    let guard = state.lock().unwrap();
    guard
        .subdl_files
        .get(&name)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)
}

#[derive(Default)]
struct MockLlmState {
    expected_token: String,
    response_mode: String,
    redirect_to: Option<String>,
}

async fn handle_llm_chat(
    State(state): State<Arc<Mutex<MockLlmState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<axum::response::Response, StatusCode> {
    use axum::response::IntoResponse;
    let guard = state.lock().unwrap();
    if let Some(ref target) = guard.redirect_to {
        return Ok(Redirect::temporary(target).into_response());
    }
    let expected = format!("Bearer {}", guard.expected_token);
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(expected.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let user_msg = body["messages"][1]["content"]
        .as_str()
        .ok_or(StatusCode::BAD_REQUEST)?;
    let input_lines: Vec<Value> =
        serde_json::from_str(user_msg).map_err(|_| StatusCode::BAD_REQUEST)?;

    let reply_json = match guard.response_mode.as_str() {
        "dropped_line" => json!([{"index": 1, "text": "กัปตัน ตรวจพบยานอวกาศที่กำลังเข้ามาใกล้แล้ว"}]),
        "wrong_script" => {
            let lines: Vec<Value> = input_lines
                .iter()
                .map(|l| json!({"index": l["index"], "text": "Still English instead of Thai language text"}))
                .collect();
            json!(lines)
        }
        _ => {
            let thai_translations = [
                "กัปตัน เซ็นเซอร์วงโคจรตรวจพบยานที่กำลังเข้ามา",
                "เปิดเกราะนำทางและเปิดช่องสัญญาณสื่อสารทันที",
                "เตรียมความพร้อมลูกเรือทุกคนก่อนเข้าสู่ชั้นบรรยากาศ",
                "พลังงานเครื่องยนต์หลักอยู่ในระดับเสถียรแล้วครับ",
            ];
            let lines: Vec<Value> = input_lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    json!({
                        "index": l["index"],
                        "text": thai_translations[i % thai_translations.len()]
                    })
                })
                .collect();
            json!(lines)
        }
    };

    Ok(Json(json!({
        "choices": [{
            "message": { "content": reply_json.to_string() }
        }]
    }))
    .into_response())
}

#[tokio::test]
async fn providers_and_llm_enforce_secret_redaction_and_same_origin_guards() {
    let third_party_hits = Arc::new(Mutex::new(0usize));
    let hits_clone = third_party_hits.clone();
    let third_party_url = spawn_router(
        Router::new().route(
            "/steal",
            get(move || {
                let hits = hits_clone.clone();
                async move {
                    *hits.lock().unwrap() += 1;
                    StatusCode::OK
                }
            })
            .post({
                let hits = third_party_hits.clone();
                move || {
                    let hits = hits.clone();
                    async move {
                        *hits.lock().unwrap() += 1;
                        StatusCode::OK
                    }
                }
            }),
        ),
    )
    .await;

    let os_secret = "os-super-secret-token";
    let subdl_secret = "subdl-super-secret-token";
    let llm_secret = "llm-super-secret-token";

    let prov_state = Arc::new(Mutex::new(MockProviderState {
        os_api_key: os_secret.to_owned(),
        os_redirect: Some(format!("{third_party_url}/steal")),
        subdl_api_key: subdl_secret.to_owned(),
        ..Default::default()
    }));
    let prov_url = spawn_router(
        Router::new()
            .route("/api/v1/subtitles", get(handle_os_search))
            .route("/api/v1/download", post(handle_os_download_ticket))
            .with_state(prov_state),
    )
    .await;

    let os = OpenSubtitlesProvider::new(OpenSubtitlesConfig::new(&prov_url, os_secret))
        .expect("os provider");
    assert!(!format!("{os:?}").contains(os_secret));
    assert!(format!("{os:?}").contains("[REDACTED]"));

    let dl_err = os
        .download("999")
        .await
        .expect_err("cross-origin download link must be rejected");
    assert!(matches!(dl_err, ExtensionError::Unavailable { .. }));
    assert!(!dl_err.to_string().contains(os_secret));

    let cdn_seen_api_key = Arc::new(Mutex::new(false));
    let seen_clone = cdn_seen_api_key.clone();
    let cdn_url = spawn_router(Router::new().route(
        "/subtitle/cdn-sub.srt",
        get(move |headers: HeaderMap| {
            let seen = seen_clone.clone();
            async move {
                if headers.contains_key("Api-Key") || headers.contains_key("authorization") {
                    *seen.lock().unwrap() = true;
                }
                "1\n00:00:01,000 --> 00:00:03,000\nHello from dedicated CDN host\n"
            }
        }),
    ))
    .await;

    let mut os_cdn_cfg = OpenSubtitlesConfig::new(&prov_url, os_secret);
    os_cdn_cfg.allowed_download_hosts = vec!["127.0.0.1".to_owned()];
    let os_cdn_state = Arc::new(Mutex::new(MockProviderState {
        os_api_key: os_secret.to_owned(),
        os_redirect: Some(format!("{cdn_url}/subtitle/cdn-sub.srt")),
        ..Default::default()
    }));
    let os_cdn_api = spawn_router(
        Router::new()
            .route("/api/v1/download", post(handle_os_download_ticket))
            .with_state(os_cdn_state),
    )
    .await;
    os_cdn_cfg.base_url = os_cdn_api;
    let os_cdn = OpenSubtitlesProvider::new(os_cdn_cfg).expect("os cdn");
    let cdn_bytes = os_cdn
        .download("42")
        .await
        .expect("allowlisted download host succeeds");
    assert!(
        std::str::from_utf8(&cdn_bytes)
            .unwrap()
            .contains("CDN host")
    );
    assert!(
        !*cdn_seen_api_key.lock().unwrap(),
        "Api-Key must never be sent to download CDN host"
    );

    let mut subdl_cdn_cfg = SubdlConfig::new(&prov_url, subdl_secret);
    subdl_cdn_cfg.download_base_url = cdn_url;
    let subdl_cdn = SubdlProvider::new(subdl_cdn_cfg).expect("subdl cdn");
    let subdl_cdn_bytes = subdl_cdn
        .download("/subtitle/cdn-sub.srt")
        .await
        .expect("subdl separate download host with /subtitle prefix succeeds");
    assert!(
        std::str::from_utf8(&subdl_cdn_bytes)
            .unwrap()
            .contains("CDN host")
    );

    let subdl = SubdlProvider::new(SubdlConfig::new(&prov_url, subdl_secret)).expect("subdl");
    assert!(!format!("{subdl:?}").contains(subdl_secret));
    let trav_err = subdl
        .download("../etc/passwd")
        .await
        .expect_err("path traversal rejected");
    assert!(matches!(trav_err, ExtensionError::InvalidInput { .. }));

    let llm_state = Arc::new(Mutex::new(MockLlmState {
        expected_token: llm_secret.to_owned(),
        response_mode: "ok".to_owned(),
        redirect_to: Some(format!("{third_party_url}/steal")),
    }));
    let llm_url = spawn_router(
        Router::new()
            .route("/v1/chat/completions", post(handle_llm_chat))
            .with_state(llm_state),
    )
    .await;
    let translator = LlmTranslator::new(LlmTranslatorConfig::new(&llm_url, llm_secret, "test-llm"))
        .expect("llm translator");
    assert!(!format!("{translator:?}").contains(llm_secret));
    let cues = vec![rustarrr_subtitles::Cue {
        index: 1,
        start_ms: 1_000,
        end_ms: 3_000,
        text: "Hello world".to_owned(),
    }];
    let llm_err = translator
        .translate_cues(&cues, "en", "th", &GuardConfig::default())
        .await
        .expect_err("cross-origin LLM redirect rejected");
    assert!(!llm_err.to_string().contains(llm_secret));
    assert_eq!(*third_party_hits.lock().unwrap(), 0);
}

#[tokio::test]
async fn pipeline_guards_syncs_translates_and_emits_library_ready_only_when_all_pass() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let cache_dir = dir.path().join("cache");
    let movie_dir = lib_root.join("Orbital Horizon (2025)");
    std::fs::create_dir_all(&movie_dir).expect("create movie dir");

    let mkv_path = movie_dir.join("Orbital Horizon (2025).mkv");
    let mkv_bytes = build_synthetic_subtitle_mkv(&[SyntheticMkvSubTrack {
        track_number: 1,
        codec_id: "S_TEXT/UTF8",
        language: "eng",
        name: Some("Full Dialogue"),
        forced: false,
        default: true,
        commentary: false,
        zlib_compress: false,
        blocks: vec![
            (
                10_000,
                2_500,
                b"Captain, the orbital sensors detected an incoming vessel.".to_vec(),
            ),
            (
                15_000,
                3_000,
                b"Raise the navigation shields and open a hailing frequency.".to_vec(),
            ),
            (
                22_000,
                2_800,
                b"Prepare the entire crew before entering the atmosphere.".to_vec(),
            ),
            (
                28_000,
                2_600,
                b"Main thruster power output is stable across all decks.".to_vec(),
            ),
        ],
    }]);
    std::fs::write(&mkv_path, &mkv_bytes).expect("write mkv");

    let store = Store::connect_memory().await.expect("connect store");
    store
        .upsert_title(&Title {
            id: "title-orbital".to_owned(),
            kind: MediaKind::Movie,
            name: "Orbital Horizon".to_owned(),
            sort_name: "orbital horizon".to_owned(),
            year: Some(2025),
            aliases: vec![],
            external_ids: ExternalIds {
                imdb: Some("tt1234567".to_owned()),
                ..ExternalIds::default()
            },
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
                id: "title-orbital".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-orbital".to_owned(),
                path: mkv_path.to_string_lossy().into_owned(),
                size_bytes: mkv_bytes.len() as u64,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned(), "th".to_owned()],
        )
        .await
        .expect("import media file");

    let wrong_en_srt = b"1\n00:00:10,000 --> 00:00:12,500\nGrandmother baked three apple pies for the village festival.\n";
    let sinhala_as_thai = "1\n00:00:10,000 --> 00:00:13,000\nආයුබෝවන් කොහොමද ඔයාට අද දවස හොඳයි\n"
        .as_bytes()
        .to_vec();

    let prov_state = Arc::new(Mutex::new(MockProviderState {
        os_api_key: "os-key-1".to_owned(),
        os_items: vec![
            json!({
                "attributes": {
                    "language": "en",
                    "release": "Wrong.Movie.1080p",
                    "moviehash_match": false,
                    "download_count": 100,
                    "files": [{"file_id": 101}]
                }
            }),
            json!({
                "attributes": {
                    "language": "th",
                    "release": "Sinhala.Mislabeled.Thai",
                    "moviehash_match": false,
                    "download_count": 200,
                    "files": [{"file_id": 202}]
                }
            }),
        ],
        os_files: HashMap::from([(101, wrong_en_srt.to_vec()), (202, sinhala_as_thai)]),
        subdl_api_key: "subdl-key-1".to_owned(),
        ..Default::default()
    }));
    let os_url = spawn_router(
        Router::new()
            .route("/api/v1/subtitles", get(handle_os_search))
            .route("/api/v1/download", post(handle_os_download_ticket))
            .route("/files/{file_id}", get(handle_os_file))
            .with_state(prov_state.clone()),
    )
    .await;
    prov_state.lock().unwrap().os_base_url = os_url.clone();

    let os_provider: Arc<dyn SubtitleProvider> = Arc::new(
        OpenSubtitlesProvider::new(OpenSubtitlesConfig::new(&os_url, "os-key-1")).expect("os"),
    );

    let pipeline = SubtitlePipeline::new(
        store.clone(),
        SubtitlePipelineConfig {
            library_roots: vec![lib_root.clone()],
            cache_dir: cache_dir.clone(),
            guard: GuardConfig::default(),
            sync: SyncConfig {
                candidate_scales: vec![1.0],
                ..SyncConfig::default()
            },
            enable_audio_sync: false,
        },
        vec![os_provider.clone()],
        None,
    )
    .expect("init pipeline");

    let query = SubtitleQuery {
        title: "Orbital Horizon".to_owned(),
        kind: MediaKind::Movie,
        external_ids: ExternalIds {
            imdb: Some("tt1234567".to_owned()),
            ..ExternalIds::default()
        },
        season: None,
        episode: None,
        file_hash: None,
        file_size_bytes: None,
        languages: vec!["en".to_owned(), "th".to_owned()],
    };

    let report1 = pipeline
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-orbital".to_owned(),
            media_path: mkv_path.clone(),
            query: query.clone(),
            wanted_languages: vec!["th".to_owned(), "en".to_owned()],
        })
        .await
        .expect("run 1");

    assert_eq!(report1.outcomes[0].language, "en");
    assert!(matches!(
        report1.outcomes[0].state,
        SubtitleJobState::Ready { ref source, .. } if source.starts_with("embedded:")
    ));
    assert!(!report1.outcomes[0].embedded_cache_hit);
    assert!(movie_dir.join("Orbital Horizon (2025).en.srt").exists());

    assert_eq!(report1.outcomes[1].language, "th");
    assert!(matches!(
        report1.outcomes[1].state,
        SubtitleJobState::Failed { .. }
    ));
    assert!(!movie_dir.join("Orbital Horizon (2025).th.srt").exists());

    let events_after_1 = store.events_after(0).await.expect("events after 1");
    assert!(
        !events_after_1
            .iter()
            .any(|e| e.event_type == "library.ready"),
        "library.ready must NOT fire before Thai passes the guard"
    );

    let shifted_thai_srt = "1\n00:00:12,500 --> 00:00:15,000\nกัปตัน เซ็นเซอร์วงโคจรตรวจพบยานที่กำลังเข้ามา\n\n2\n00:00:17,500 --> 00:00:20,500\nเปิดเกราะนำทางและเปิดช่องสัญญาณสื่อสารทันที\n\n3\n00:00:24,500 --> 00:00:27,300\nเตรียมความพร้อมลูกเรือทุกคนก่อนเข้าสู่ชั้นบรรยากาศ\n\n4\n00:00:30,500 --> 00:00:33,100\nพลังงานเครื่องยนต์หลักอยู่ในระดับเสถียรแล้วครับ\n";
    let (win874_bytes, _, _) = WINDOWS_874.encode(shifted_thai_srt);
    let (mojibake_str, _, _) = WINDOWS_1252.decode(&win874_bytes);
    let zipped_thai = make_zip_bytes("orbital.th.srt", mojibake_str.as_bytes());

    let subdl_state = Arc::new(Mutex::new(MockProviderState {
        subdl_api_key: "subdl-key-1".to_owned(),
        subdl_items: vec![json!({
            "url": "orbital_th.zip",
            "lang": "TH",
            "release_name": "Orbital.Horizon.2025.1080p",
            "hi": false
        })],
        subdl_files: HashMap::from([("orbital_th.zip".to_owned(), zipped_thai)]),
        ..Default::default()
    }));
    let subdl_url = spawn_router(
        Router::new()
            .route("/api/v1/subtitles", get(handle_subdl_search))
            .route("/subtitle/{name}", get(handle_subdl_file))
            .with_state(subdl_state),
    )
    .await;
    let subdl_provider: Arc<dyn SubtitleProvider> =
        Arc::new(SubdlProvider::new(SubdlConfig::new(&subdl_url, "subdl-key-1")).expect("subdl"));

    let pipeline2 = SubtitlePipeline::new(
        store.clone(),
        SubtitlePipelineConfig {
            library_roots: vec![lib_root.clone()],
            cache_dir: cache_dir.clone(),
            guard: GuardConfig::default(),
            sync: SyncConfig {
                candidate_scales: vec![1.0],
                ..SyncConfig::default()
            },
            enable_audio_sync: false,
        },
        vec![os_provider, subdl_provider],
        None,
    )
    .expect("pipeline 2");

    let report2 = pipeline2
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-orbital".to_owned(),
            media_path: mkv_path.clone(),
            query: query.clone(),
            wanted_languages: vec!["th".to_owned()],
        })
        .await
        .expect("run 2");
    assert!(report2.outcomes[0].embedded_cache_hit);
    assert_eq!(
        report2.outcomes[0].repaired_encoding.as_deref(),
        Some("windows-874-mojibake")
    );
    assert!(matches!(
        report2.outcomes[0].state,
        SubtitleJobState::Ready { synced: true, .. }
    ));

    let th_sidecar = movie_dir.join("Orbital Horizon (2025).th.srt");
    let saved_th_cues =
        parse_srt(&std::fs::read_to_string(&th_sidecar).expect("read th srt")).expect("parse th");
    assert_eq!(saved_th_cues.len(), 4);
    assert!((saved_th_cues[0].start_ms - 10_000).abs() <= 100);

    let events_after_2 = store.events_after(0).await.expect("events after 2");
    let ready_events: Vec<_> = events_after_2
        .iter()
        .filter(|e| e.event_type == "library.ready" && e.entity_id.as_deref() == Some("mf-orbital"))
        .collect();
    assert_eq!(ready_events.len(), 1);

    let mkv_path_2 = movie_dir.join("Orbital Horizon Part 2 (2025).mkv");
    std::fs::write(&mkv_path_2, &mkv_bytes).expect("write mkv 2");
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "title-orbital".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-orbital-2".to_owned(),
                path: mkv_path_2.to_string_lossy().into_owned(),
                size_bytes: mkv_bytes.len() as u64,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned(), "th".to_owned()],
        )
        .await
        .expect("import media file 2");

    let llm_state = Arc::new(Mutex::new(MockLlmState {
        expected_token: "llm-token-1".to_owned(),
        response_mode: "dropped_line".to_owned(),
        redirect_to: None,
    }));
    let llm_url = spawn_router(
        Router::new()
            .route("/v1/chat/completions", post(handle_llm_chat))
            .with_state(llm_state.clone()),
    )
    .await;
    let translator = Arc::new(
        LlmTranslator::new(LlmTranslatorConfig::new(
            &llm_url,
            "llm-token-1",
            "test-model",
        ))
        .expect("translator"),
    );

    let pipeline_llm = SubtitlePipeline::new(
        store.clone(),
        SubtitlePipelineConfig {
            library_roots: vec![lib_root.clone()],
            cache_dir,
            guard: GuardConfig::default(),
            sync: SyncConfig::default(),
            enable_audio_sync: false,
        },
        vec![],
        Some(translator),
    )
    .expect("pipeline llm");

    let bad_llm_report = pipeline_llm
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-orbital-2".to_owned(),
            media_path: mkv_path_2.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned(), "th".to_owned()],
        })
        .await
        .expect("bad llm handled");
    assert!(matches!(
        bad_llm_report.outcomes[1].state,
        SubtitleJobState::Failed { .. }
    ));
    assert!(
        !movie_dir
            .join("Orbital Horizon Part 2 (2025).th.srt")
            .exists()
    );

    llm_state.lock().unwrap().response_mode = "ok".to_owned();
    let good_llm_report = pipeline_llm
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-orbital-2".to_owned(),
            media_path: mkv_path_2.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned(), "th".to_owned()],
        })
        .await
        .expect("good llm succeeds");
    assert!(matches!(
        good_llm_report.outcomes[1].state,
        SubtitleJobState::Ready { ref source, synced: true, .. } if source == "llm-translate"
    ));

    let translated_cues = parse_srt(
        &std::fs::read_to_string(movie_dir.join("Orbital Horizon Part 2 (2025).th.srt"))
            .expect("read translated srt"),
    )
    .expect("parse translated");
    assert_eq!(translated_cues.len(), 4);
    assert_eq!(translated_cues[0].start_ms, 10_000);
    assert_eq!(translated_cues[0].end_ms, 12_500);
    assert_eq!(translated_cues[3].start_ms, 28_000);
    assert_eq!(translated_cues[3].end_ms, 30_600);

    let ready_2 = store
        .events_after(0)
        .await
        .expect("events after llm")
        .into_iter()
        .filter(|e| {
            e.event_type == "library.ready" && e.entity_id.as_deref() == Some("mf-orbital-2")
        })
        .count();
    assert_eq!(ready_2, 1);

    let mismatch_err = pipeline_llm
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-orbital".to_owned(),
            media_path: mkv_path_2.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned()],
        })
        .await
        .expect_err("mismatched media_file_id and media_path must be rejected");
    assert!(matches!(mismatch_err, SubtitleError::InvalidInput(_)));

    #[cfg(unix)]
    {
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "do-not-overwrite").expect("write victim");
        let symlink_sidecar = movie_dir.join("Orbital Horizon Part 2 (2025).en.srt");
        let _ = std::fs::remove_file(&symlink_sidecar);
        std::os::unix::fs::symlink(&victim, &symlink_sidecar).expect("create symlink");
        let sym_err = pipeline_llm
            .ensure_subtitles(EnsureSubtitlesRequest {
                media_file_id: "mf-orbital-2".to_owned(),
                media_path: mkv_path_2.clone(),
                query: query.clone(),
                wanted_languages: vec!["en".to_owned()],
            })
            .await
            .expect_err("symlink sidecar must be rejected");
        assert!(matches!(sym_err, SubtitleError::PathContainment { .. }));
        assert_eq!(
            std::fs::read_to_string(&victim).expect("read victim"),
            "do-not-overwrite"
        );
        std::fs::remove_file(&symlink_sidecar).expect("cleanup symlink");
    }

    let bad_emb_mkv = movie_dir.join("Bad Embedded (2025).mkv");
    let bad_emb_bytes = build_synthetic_subtitle_mkv(&[SyntheticMkvSubTrack {
        track_number: 1,
        codec_id: "S_TEXT/UTF8",
        language: "eng",
        name: Some("Full Dialogue"),
        forced: false,
        default: true,
        commentary: false,
        zlib_compress: false,
        blocks: vec![(
            1_000,
            3_000,
            "ආයුබෝවන් කොහොමද ඔයාට අද දවස හොඳයි".as_bytes().to_vec(),
        )],
    }]);
    std::fs::write(&bad_emb_mkv, &bad_emb_bytes).expect("write bad emb mkv");
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "title-orbital".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-bad-emb".to_owned(),
                path: bad_emb_mkv.to_string_lossy().into_owned(),
                size_bytes: bad_emb_bytes.len() as u64,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned(), "th".to_owned()],
        )
        .await
        .expect("import bad emb media file");
    let bad_emb_report = pipeline_llm
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-bad-emb".to_owned(),
            media_path: bad_emb_mkv,
            query: query.clone(),
            wanted_languages: vec!["en".to_owned(), "th".to_owned()],
        })
        .await
        .expect("bad embedded handled");
    assert!(matches!(
        bad_emb_report.outcomes[0].state,
        SubtitleJobState::Failed { .. }
    ));
    assert!(
        matches!(
            bad_emb_report.outcomes[1].state,
            SubtitleJobState::Failed { .. }
        ),
        "rejected embedded English must not feed LLM translation"
    );

    let outside_path = dir.path().join("escaped.mkv");
    std::fs::write(&outside_path, &mkv_bytes).expect("write outside");
    let escape_err = pipeline_llm
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-escape".to_owned(),
            media_path: outside_path,
            query,
            wanted_languages: vec!["en".to_owned()],
        })
        .await
        .expect_err("path outside library_roots must be rejected");
    assert!(matches!(escape_err, SubtitleError::PathContainment { .. }));
}

struct DeleteMediaOnDownloadProvider {
    store: Store,
    media_file_id: String,
    payload: Vec<u8>,
}

#[async_trait]
impl SubtitleProvider for DeleteMediaOnDownloadProvider {
    fn id(&self) -> &str {
        "sabotage-provider"
    }

    async fn search(
        &self,
        _query: &SubtitleQuery,
    ) -> Result<Vec<SubtitleCandidate>, ExtensionError> {
        Ok(vec![SubtitleCandidate {
            id: "1".to_owned(),
            provider: self.id().to_owned(),
            language: "en".to_owned(),
            release_name: Some("Replacement.1080p".to_owned()),
            hearing_impaired: false,
            hash_matched: true,
            score: 100,
        }])
    }

    async fn download(&self, _candidate_id: &str) -> Result<Vec<u8>, ExtensionError> {
        self.store
            .delete_records_atomic(
                &[RecordRef {
                    table: "media_file".to_owned(),
                    id: self.media_file_id.clone(),
                }],
                None,
            )
            .await
            .map_err(|err| ExtensionError::Unavailable {
                message: err.to_string(),
            })?;
        Ok(self.payload.clone())
    }
}

#[tokio::test]
async fn pipeline_rolls_back_sidecar_on_store_commit_failure() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let cache_dir = dir.path().join("cache");
    let movie_dir = lib_root.join("Rollback Film (2025)");
    std::fs::create_dir_all(&movie_dir).expect("create movie dir");

    let mkv_path = movie_dir.join("Rollback Film (2025).mkv");
    let empty_mkv = build_synthetic_subtitle_mkv(&[SyntheticMkvSubTrack {
        track_number: 1,
        codec_id: "S_HDMV/PGS",
        language: "eng",
        name: Some("PGS only"),
        forced: false,
        default: false,
        commentary: false,
        zlib_compress: false,
        blocks: vec![(1_000, 1_000, vec![0x50, 0x47, 0x00, 0x01])],
    }]);
    std::fs::write(&mkv_path, &empty_mkv).expect("write mkv");
    let en_sidecar = movie_dir.join("Rollback Film (2025).en.srt");
    let original_bytes = b"\xff\xfeoriginal-legacy-sidecar-bytes";
    std::fs::write(&en_sidecar, original_bytes).expect("write original sidecar");

    let store = Store::connect_memory().await.expect("connect store");
    store
        .upsert_title(&Title {
            id: "title-rb".to_owned(),
            kind: MediaKind::Movie,
            name: "Rollback Film".to_owned(),
            sort_name: "rollback film".to_owned(),
            year: Some(2025),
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
                id: "title-rb".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-rb-1".to_owned(),
                path: mkv_path.to_string_lossy().into_owned(),
                size_bytes: 23,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned()],
        )
        .await
        .expect("import media file 1");

    let valid_en_srt = b"1\n00:00:01,000 --> 00:00:04,000\nThis replacement subtitle must be rolled back on store failure.\n".to_vec();
    let provider: Arc<dyn SubtitleProvider> = Arc::new(DeleteMediaOnDownloadProvider {
        store: store.clone(),
        media_file_id: "mf-rb-1".to_owned(),
        payload: valid_en_srt.clone(),
    });
    let pipeline = SubtitlePipeline::new(
        store.clone(),
        SubtitlePipelineConfig {
            library_roots: vec![lib_root.clone()],
            cache_dir: cache_dir.clone(),
            guard: GuardConfig::default(),
            sync: SyncConfig::default(),
            enable_audio_sync: false,
        },
        vec![provider],
        None,
    )
    .expect("init pipeline");

    let query = SubtitleQuery {
        title: "Rollback Film".to_owned(),
        kind: MediaKind::Movie,
        external_ids: ExternalIds::default(),
        season: None,
        episode: None,
        file_hash: None,
        file_size_bytes: None,
        languages: vec!["en".to_owned()],
    };

    let err = pipeline
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-rb-1".to_owned(),
            media_path: mkv_path.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned()],
        })
        .await
        .expect_err("store commit failure must propagate");
    assert!(
        matches!(err, SubtitleError::Store(_)),
        "expected Store error, got {err:?}"
    );
    assert_eq!(
        std::fs::read(&en_sidecar).expect("read restored sidecar"),
        original_bytes,
        "previous sidecar bytes must be restored byte-for-byte after store failure"
    );

    let fresh_mkv = movie_dir.join("Rollback Fresh (2025).mkv");
    std::fs::write(&fresh_mkv, &empty_mkv).expect("write fresh mkv");
    let fresh_sidecar = movie_dir.join("Rollback Fresh (2025).en.srt");
    store
        .import_media_file_atomic(
            &MediaTarget::Title {
                id: "title-rb".to_owned(),
            },
            None,
            &MediaFile {
                id: "mf-rb-2".to_owned(),
                path: fresh_mkv.to_string_lossy().into_owned(),
                size_bytes: 23,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: Utc::now(),
            },
            &["en".to_owned()],
        )
        .await
        .expect("import media file 2");
    let provider2: Arc<dyn SubtitleProvider> = Arc::new(DeleteMediaOnDownloadProvider {
        store: store.clone(),
        media_file_id: "mf-rb-2".to_owned(),
        payload: valid_en_srt,
    });
    let pipeline2 = SubtitlePipeline::new(
        store,
        SubtitlePipelineConfig {
            library_roots: vec![lib_root],
            cache_dir,
            guard: GuardConfig::default(),
            sync: SyncConfig::default(),
            enable_audio_sync: false,
        },
        vec![provider2],
        None,
    )
    .expect("init pipeline 2");

    let err2 = pipeline2
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: "mf-rb-2".to_owned(),
            media_path: fresh_mkv,
            query,
            wanted_languages: vec!["en".to_owned()],
        })
        .await
        .expect_err("store commit failure on new sidecar must propagate");
    assert!(
        matches!(err2, SubtitleError::Store(_)),
        "expected Store error, got {err2:?}"
    );
    assert!(
        !fresh_sidecar.exists(),
        "newly written sidecar must be removed after store failure"
    );
}

struct BarrierProvider {
    id: &'static str,
    barrier: Arc<Barrier>,
    delete_from_store: Option<(Store, String)>,
    payload: Vec<u8>,
}

#[async_trait]
impl SubtitleProvider for BarrierProvider {
    fn id(&self) -> &str {
        self.id
    }

    async fn search(
        &self,
        _query: &SubtitleQuery,
    ) -> Result<Vec<SubtitleCandidate>, ExtensionError> {
        Ok(vec![SubtitleCandidate {
            id: "1".to_owned(),
            provider: self.id.to_owned(),
            language: "en".to_owned(),
            release_name: Some("Concurrent.1080p".to_owned()),
            hearing_impaired: false,
            hash_matched: true,
            score: 100,
        }])
    }

    async fn download(&self, _candidate_id: &str) -> Result<Vec<u8>, ExtensionError> {
        if let Some((ref store, ref media_file_id)) = self.delete_from_store {
            store
                .delete_records_atomic(
                    &[RecordRef {
                        table: "media_file".to_owned(),
                        id: media_file_id.clone(),
                    }],
                    None,
                )
                .await
                .map_err(|err| ExtensionError::Unavailable {
                    message: err.to_string(),
                })?;
        }
        self.barrier.wait().await;
        Ok(self.payload.clone())
    }
}

#[tokio::test]
async fn concurrent_pipelines_preserve_successful_publication_during_rollback() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let cache_dir = dir.path().join("cache");
    let movie_dir = lib_root.join("Concurrent Film (2025)");
    std::fs::create_dir_all(&movie_dir).expect("create movie dir");

    let mkv_path = movie_dir.join("Concurrent Film (2025).mkv");
    let empty_mkv = build_synthetic_subtitle_mkv(&[SyntheticMkvSubTrack {
        track_number: 1,
        codec_id: "S_HDMV/PGS",
        language: "eng",
        name: Some("PGS only"),
        forced: false,
        default: false,
        commentary: false,
        zlib_compress: false,
        blocks: vec![(1_000, 1_000, vec![0x50, 0x47, 0x00, 0x01])],
    }]);
    std::fs::write(&mkv_path, &empty_mkv).expect("write mkv");
    let sidecar = movie_dir.join("Concurrent Film (2025).en.srt");

    let store_a = Store::connect_memory().await.expect("store a");
    let store_b = Store::connect_memory().await.expect("store b");
    let title = Title {
        id: "title-conc".to_owned(),
        kind: MediaKind::Movie,
        name: "Concurrent Film".to_owned(),
        sort_name: "concurrent film".to_owned(),
        year: Some(2025),
        aliases: vec![],
        external_ids: ExternalIds::default(),
        monitored: true,
        profile_id: None,
        root_path: None,
        aired_episode_count: None,
        added_at: Utc::now(),
    };
    store_a.upsert_title(&title).await.expect("title a");
    store_b.upsert_title(&title).await.expect("title b");

    let winner_srt = "1\n00:00:01,000 --> 00:00:04,000\nWinner subtitle content must survive concurrent rollback.\n";
    let loser_srt =
        "1\n00:00:01,000 --> 00:00:04,000\nFailing subtitle content must never remain published.\n";
    let initial_srt = "1\n00:00:01,000 --> 00:00:04,000\nInitial stale subtitle content.\n";

    let query = SubtitleQuery {
        title: "Concurrent Film".to_owned(),
        kind: MediaKind::Movie,
        external_ids: ExternalIds::default(),
        season: None,
        episode: None,
        file_hash: None,
        file_size_bytes: None,
        languages: vec!["en".to_owned()],
    };

    for iter in 0..4 {
        std::fs::write(&sidecar, initial_srt).expect("reset sidecar");
        let mf_id = format!("mf-conc-{iter}");
        let mf = MediaFile {
            id: mf_id.clone(),
            path: mkv_path.to_string_lossy().into_owned(),
            size_bytes: empty_mkv.len() as u64,
            crc32: None,
            jellyfin_item_id: None,
            probe: MediaProbeSummary::default(),
            imported_at: Utc::now(),
        };
        store_a
            .import_media_file_atomic(
                &MediaTarget::Title {
                    id: "title-conc".to_owned(),
                },
                None,
                &mf,
                &["en".to_owned()],
            )
            .await
            .expect("import a");
        store_b
            .import_media_file_atomic(
                &MediaTarget::Title {
                    id: "title-conc".to_owned(),
                },
                None,
                &mf,
                &["en".to_owned()],
            )
            .await
            .expect("import b");

        let barrier = Arc::new(Barrier::new(2));
        let pipeline_a = SubtitlePipeline::new(
            store_a.clone(),
            SubtitlePipelineConfig {
                library_roots: vec![lib_root.clone()],
                cache_dir: cache_dir.clone(),
                guard: GuardConfig::default(),
                sync: SyncConfig::default(),
                enable_audio_sync: false,
            },
            vec![Arc::new(BarrierProvider {
                id: "failing-a",
                barrier: barrier.clone(),
                delete_from_store: Some((store_a.clone(), mf_id.clone())),
                payload: loser_srt.as_bytes().to_vec(),
            })],
            None,
        )
        .expect("pipeline a");
        let pipeline_b = SubtitlePipeline::new(
            store_b.clone(),
            SubtitlePipelineConfig {
                library_roots: vec![lib_root.clone()],
                cache_dir: cache_dir.clone(),
                guard: GuardConfig::default(),
                sync: SyncConfig::default(),
                enable_audio_sync: false,
            },
            vec![Arc::new(BarrierProvider {
                id: "winning-b",
                barrier,
                delete_from_store: None,
                payload: winner_srt.as_bytes().to_vec(),
            })],
            None,
        )
        .expect("pipeline b");

        let req_a = EnsureSubtitlesRequest {
            media_file_id: mf_id.clone(),
            media_path: mkv_path.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned()],
        };
        let req_b = EnsureSubtitlesRequest {
            media_file_id: mf_id,
            media_path: mkv_path.clone(),
            query: query.clone(),
            wanted_languages: vec!["en".to_owned()],
        };

        let (res_a, res_b) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(
                pipeline_a.ensure_subtitles(req_a),
                pipeline_b.ensure_subtitles(req_b),
            )
        })
        .await
        .expect("concurrent pipelines must not hang on barrier");
        assert!(matches!(res_a, Err(SubtitleError::Store(_))));
        let report_b = res_b.expect("winning pipeline must succeed");
        assert!(matches!(
            report_b.outcomes[0].state,
            SubtitleJobState::Ready { .. }
        ));

        let on_disk = std::fs::read_to_string(&sidecar).expect("read final sidecar");
        assert!(
            on_disk.contains("Winner subtitle content must survive concurrent rollback."),
            "iteration {iter}: concurrent rollback clobbered successful publication: {on_disk}"
        );
    }
}
