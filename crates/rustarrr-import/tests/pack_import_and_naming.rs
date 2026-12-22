mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use rustarrr_domain::{CanonStatus, Episode, ExternalIds, MediaKind, Season, Title};
use rustarrr_import::{
    FaultAction, FaultHook, FaultPoint, ImportError, ImportMode, ImportRequest, ImportRoots,
    ImportRunner, JellyfinClient, JellyfinConfig, JellyfinProviderId, MediaNaming, PackImportItem,
    PackImportRequest, RecoveryAction, crc32_file, discover_importable_media_files,
    jellyfin_destination_path_with_provider_id, jellyfin_relative_path,
    jellyfin_relative_path_with_provider_id, stage_path_for,
};
use rustarrr_store::{ImportJournalState, MediaTarget, Store};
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
}

async fn handle_full_refresh(State(state): State<Arc<Mutex<MockJellyfinState>>>) -> StatusCode {
    state.lock().unwrap().full_scan_hits += 1;
    StatusCode::NO_CONTENT
}

async fn handle_media_updated(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    let mut guard = state.lock().unwrap();
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return StatusCode::UNAUTHORIZED;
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
    StatusCode::NO_CONTENT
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
    (StatusCode::OK, Json(json!({ "Items": items })))
}

async fn spawn_mock_jellyfin(
    state: Arc<Mutex<MockJellyfinState>>,
    token: &str,
) -> Arc<JellyfinClient> {
    let router = Router::new()
        .route("/Library/Refresh", post(handle_full_refresh))
        .route("/Library/Media/Updated", post(handle_media_updated))
        .route("/Items", get(handle_items_query))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    Arc::new(
        JellyfinClient::new(JellyfinConfig::new(format!("http://{addr}"), token))
            .expect("jellyfin client"),
    )
}

async fn seed_show_with_episodes(
    store: &Store,
    title_id: &str,
    name: &str,
    kind: MediaKind,
    seasons_and_eps: &[(u32, &[u32])],
) {
    store
        .upsert_title(&Title {
            id: title_id.to_owned(),
            kind,
            name: name.to_owned(),
            sort_name: name.to_ascii_lowercase(),
            year: Some(2023),
            aliases: vec![],
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("upsert show");

    for (season_num, eps) in seasons_and_eps {
        let season_id = format!("{title_id}-s{season_num:02}");
        store
            .upsert_season(&Season {
                id: season_id.clone(),
                title_id: title_id.to_owned(),
                season_number: *season_num,
                monitored: true,
            })
            .await
            .expect("upsert season");

        for ep_num in *eps {
            store
                .upsert_episode(
                    &season_id,
                    &Episode {
                        id: format!("{title_id}-s{season_num:02}e{ep_num:02}"),
                        title_id: title_id.to_owned(),
                        season_number: *season_num,
                        episode_number: *ep_num,
                        absolute_number: None,
                        name: Some(format!("Episode {ep_num}")),
                        air_date: None,
                        monitored: true,
                        canon_status: CanonStatus::Canon,
                    },
                )
                .await
                .expect("upsert episode");
        }
    }
}

struct NthPointFault {
    target: FaultPoint,
    action: FaultAction,
    trigger_on_call: usize,
    calls: AtomicUsize,
}

impl NthPointFault {
    fn new(target: FaultPoint, action: FaultAction, trigger_on_call: usize) -> Self {
        Self {
            target,
            action,
            trigger_on_call,
            calls: AtomicUsize::new(0),
        }
    }
}

impl FaultHook for NthPointFault {
    fn check(&self, point: FaultPoint) -> FaultAction {
        if point != self.target {
            return FaultAction::Continue;
        }
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if call == self.trigger_on_call {
            self.action
        } else {
            FaultAction::Continue
        }
    }
}

#[test]
fn jellyfin_provider_id_naming_examples_and_external_id_precedence() {
    let movie = MediaNaming::Movie {
        title: "The Matrix".to_owned(),
        year: Some(1999),
    };
    assert_eq!(
        jellyfin_relative_path_with_provider_id(
            &movie,
            Some(&JellyfinProviderId::Tmdb(603)),
            "mkv"
        )
        .expect("movie tmdb path"),
        PathBuf::from("The Matrix (1999) [tmdbid-603]/The Matrix (1999).mkv")
    );
    assert_eq!(
        jellyfin_relative_path_with_provider_id(
            &movie,
            Some(&JellyfinProviderId::Imdb("TT0133093".to_owned())),
            "mkv"
        )
        .expect("movie imdb path"),
        PathBuf::from("The Matrix (1999) [imdbid-tt0133093]/The Matrix (1999).mkv")
    );
    assert_eq!(
        jellyfin_relative_path_with_provider_id(&movie, None, "mkv").expect("movie none"),
        jellyfin_relative_path(&movie, "mkv").expect("legacy movie")
    );

    let episode = MediaNaming::Episode {
        show: "Show Name".to_owned(),
        season: 4,
        episodes: vec![1],
    };
    assert_eq!(
        jellyfin_relative_path_with_provider_id(
            &episode,
            Some(&JellyfinProviderId::Tvdb(331_753)),
            "mkv"
        )
        .expect("episode tvdb path"),
        PathBuf::from("Show Name [tvdbid-331753]/Season 04/Show Name - S04E01.mkv")
    );
    assert_eq!(
        jellyfin_relative_path_with_provider_id(&episode, None, "mkv").expect("episode none"),
        jellyfin_relative_path(&episode, "mkv").expect("legacy episode")
    );

    let invalid_ids = [
        JellyfinProviderId::Tmdb(0),
        JellyfinProviderId::Tvdb(0),
        JellyfinProviderId::Imdb("../etc/passwd".to_owned()),
        JellyfinProviderId::Imdb("tt0133093/../../escape".to_owned()),
        JellyfinProviderId::Imdb("tt0133093][tmdbid-1".to_owned()),
        JellyfinProviderId::Imdb("tt0000000".to_owned()),
        JellyfinProviderId::Imdb("tt123".to_owned()),
        JellyfinProviderId::Imdb("nm0000123".to_owned()),
        JellyfinProviderId::Imdb("tt0133093\0".to_owned()),
        JellyfinProviderId::Imdb("tt0133093\n".to_owned()),
    ];
    for bad in &invalid_ids {
        assert!(
            matches!(
                jellyfin_relative_path_with_provider_id(&movie, Some(bad), "mkv"),
                Err(ImportError::InvalidInput(_))
            ),
            "expected InvalidInput for {bad:?}"
        );
    }

    let full_ids = ExternalIds {
        tmdb: Some(603),
        imdb: Some("tt0133093".to_owned()),
        tvdb: Some(331_753),
        anidb: Some(100),
        anilist: Some(154_587),
        mal: Some(52_991),
        jellyfin: None,
    };
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Movie, &full_ids),
        Some(JellyfinProviderId::Tmdb(603))
    );
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Series, &full_ids),
        Some(JellyfinProviderId::Tvdb(331_753))
    );
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Anime, &full_ids),
        Some(JellyfinProviderId::Tvdb(331_753))
    );

    let movie_fallback = ExternalIds {
        tmdb: Some(0),
        imdb: Some(" TT0133093 ".to_owned()),
        tvdb: Some(999),
        ..Default::default()
    };
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Movie, &movie_fallback),
        Some(JellyfinProviderId::Imdb("tt0133093".to_owned()))
    );

    let anime_tmdb_fallback = ExternalIds {
        tvdb: Some(0),
        tmdb: Some(209_867),
        imdb: Some("tt22248376".to_owned()),
        anilist: Some(154_587),
        ..Default::default()
    };
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Anime, &anime_tmdb_fallback),
        Some(JellyfinProviderId::Tmdb(209_867))
    );

    let anime_imdb_fallback = ExternalIds {
        tvdb: None,
        tmdb: None,
        imdb: Some("tt22248376".to_owned()),
        anilist: Some(154_587),
        ..Default::default()
    };
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Anime, &anime_imdb_fallback),
        Some(JellyfinProviderId::Imdb("tt22248376".to_owned()))
    );

    let invalid_all = ExternalIds {
        tvdb: Some(0),
        tmdb: Some(0),
        imdb: Some("../escape".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        JellyfinProviderId::from_external_ids(MediaKind::Anime, &invalid_all),
        None
    );

    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    std::fs::create_dir_all(&lib_root).expect("create lib_root");
    let dest = jellyfin_destination_path_with_provider_id(
        &lib_root,
        &episode,
        Some(&JellyfinProviderId::Tvdb(331_753)),
        "mkv",
    )
    .expect("contained destination");
    assert!(dest.starts_with(std::fs::canonicalize(&lib_root).expect("canon lib")));
}

#[tokio::test]
async fn season_pack_imports_all_episodes_cleans_source_and_issues_single_jellyfin_rescan() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let pack_dir = dl_root.join("Frieren.S01.1080p.WEB-DL");
    let sample_dir = pack_dir.join("Sample");
    std::fs::create_dir_all(&lib_root).expect("create lib");
    std::fs::create_dir_all(&sample_dir).expect("create sample");

    let mut source_paths = Vec::new();
    let mut expected_crcs = Vec::new();
    for ep in 1u32..=4 {
        let mkv = build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            1920,
            1080,
            1_440_000.0,
            SyntheticHdr::Hdr10,
            (ep as usize) * 16,
        );
        let path = pack_dir.join(format!("Frieren.S01E{ep:02}.1080p.mkv"));
        std::fs::write(&path, &mkv).expect("write ep");
        expected_crcs.push(crc32_file(&path).expect("crc ep").1);
        source_paths.push(path);
    }

    std::fs::write(pack_dir.join("unselected_ep05.mkv"), b"").expect("0-byte placeholder");
    std::fs::write(
        sample_dir.join("sample.mkv"),
        build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            1280,
            720,
            10_000.0,
            SyntheticHdr::Sdr,
            0,
        ),
    )
    .expect("sample clip");
    std::fs::write(pack_dir.join("README.nfo"), b"release notes").expect("nfo");

    let discovered = discover_importable_media_files(&pack_dir).expect("discover pack");
    assert_eq!(discovered.len(), 4);

    let store = Store::connect_memory().await.expect("connect store");
    seed_show_with_episodes(
        &store,
        "frieren",
        "Frieren",
        MediaKind::Anime,
        &[(1, &[1, 2, 3, 4])],
    )
    .await;

    let provider = JellyfinProviderId::Tvdb(424_536);
    let mut items_by_path = HashMap::new();
    for ep in 1u32..=4 {
        let dest = jellyfin_destination_path_with_provider_id(
            &lib_root,
            &MediaNaming::Episode {
                show: "Frieren".to_owned(),
                season: 1,
                episodes: vec![ep],
            },
            Some(&provider),
            "mkv",
        )
        .expect("dest");
        items_by_path.insert(
            dest.to_string_lossy().into_owned(),
            format!("jf-frieren-e{ep:02}"),
        );
    }

    let token = "jf-pack-token";
    let jf_state = Arc::new(Mutex::new(MockJellyfinState {
        expected_token: token.to_owned(),
        items_by_path,
        ..Default::default()
    }));
    let jf_client = spawn_mock_jellyfin(jf_state.clone(), token).await;

    let runner = ImportRunner::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
    )
    .with_media_server(jf_client);

    let items = (1u32..=4)
        .zip(source_paths.iter())
        .map(|(ep, src)| PackImportItem {
            job_id: format!("pack-s1e{ep:02}"),
            target: MediaTarget::Episode {
                id: format!("frieren-s01e{ep:02}"),
            },
            media_file_id: format!("mf-frieren-s01e{ep:02}"),
            source_path: src.clone(),
            naming: MediaNaming::Episode {
                show: "Frieren".to_owned(),
                season: 1,
                episodes: vec![ep],
            },
            required_subtitle_languages: vec!["eng".to_owned()],
        })
        .collect();

    let outcome = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: Some(provider),
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items,
        })
        .await
        .expect("season pack import succeeds");

    assert_eq!(outcome.committed.len(), 4);
    assert!(outcome.source_cleaned);
    assert_eq!(outcome.removed_source_files.len(), 4);
    assert!(outcome.jellyfin_sync_warnings.is_empty());
    assert_eq!(outcome.rescanned_directories.len(), 1);

    let expected_season_dir = std::fs::canonicalize(&lib_root)
        .expect("canon lib")
        .join("Frieren [tvdbid-424536]/Season 01");
    assert_eq!(
        outcome.rescanned_directories,
        vec![expected_season_dir.clone()]
    );

    for (idx, item_outcome) in outcome.committed.iter().enumerate() {
        let ep = idx + 1;
        assert_eq!(item_outcome.crc32, expected_crcs[idx]);
        assert_eq!(
            item_outcome.media_file.jellyfin_item_id.as_deref(),
            Some(format!("jf-frieren-e{ep:02}").as_str())
        );
        assert!(PathBuf::from(&item_outcome.media_file.path).exists());
        let mf = store
            .get_media_file(&format!("mf-frieren-s01e{ep:02}"))
            .await
            .expect("get mf")
            .expect("mf stored");
        assert_eq!(
            mf.jellyfin_item_id.as_deref(),
            Some(format!("jf-frieren-e{ep:02}").as_str())
        );
    }

    assert!(
        !pack_dir.exists(),
        "pack source directory must be cleaned after all commits"
    );
    assert!(dl_root.exists(), "download root must remain intact");

    let guard = jf_state.lock().unwrap();
    assert_eq!(guard.full_scan_hits, 0);
    assert_eq!(
        guard.media_updates,
        vec![(
            expected_season_dir.to_string_lossy().into_owned(),
            "Created".to_owned()
        )]
    );
}

#[tokio::test]
async fn multi_season_pack_files_into_tvdb_seasons_with_one_show_rescan() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let pack_dir = dl_root.join("Dungeon.Meshi.S01-S02.1080p");
    let s1_dir = pack_dir.join("Season 01");
    let s2_dir = pack_dir.join("Season 02");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&s1_dir).expect("s1");
    std::fs::create_dir_all(&s2_dir).expect("s2");

    let plan = [
        (1u32, 1u32, s1_dir.join("S01E01.mkv")),
        (1u32, 2u32, s1_dir.join("S01E02.mkv")),
        (2u32, 1u32, s2_dir.join("S02E01.mkv")),
        (2u32, 2u32, s2_dir.join("S02E02.mkv")),
    ];
    for (idx, (_, _, path)) in plan.iter().enumerate() {
        let mkv = build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            1920,
            1080,
            1_440_000.0,
            SyntheticHdr::Sdr,
            idx * 24,
        );
        std::fs::write(path, &mkv).expect("write ep");
    }

    let store = Store::connect_memory().await.expect("store");
    seed_show_with_episodes(
        &store,
        "dunmeshi",
        "Delicious in Dungeon",
        MediaKind::Anime,
        &[(1, &[1, 2]), (2, &[1, 2])],
    )
    .await;

    let provider = JellyfinProviderId::Tvdb(423_333);
    let mut items_by_path = HashMap::new();
    for (season, ep, _) in &plan {
        let dest = jellyfin_destination_path_with_provider_id(
            &lib_root,
            &MediaNaming::Episode {
                show: "Delicious in Dungeon".to_owned(),
                season: *season,
                episodes: vec![*ep],
            },
            Some(&provider),
            "mkv",
        )
        .expect("dest");
        items_by_path.insert(
            dest.to_string_lossy().into_owned(),
            format!("jf-dm-s{season:02}e{ep:02}"),
        );
    }

    let token = "jf-multiseason-token";
    let jf_state = Arc::new(Mutex::new(MockJellyfinState {
        expected_token: token.to_owned(),
        items_by_path,
        ..Default::default()
    }));
    let jf_client = spawn_mock_jellyfin(jf_state.clone(), token).await;

    let runner = ImportRunner::new(
        store,
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
    )
    .with_media_server(jf_client);

    let items = plan
        .iter()
        .map(|(season, ep, path)| PackImportItem {
            job_id: format!("dm-s{season:02}e{ep:02}"),
            target: MediaTarget::Episode {
                id: format!("dunmeshi-s{season:02}e{ep:02}"),
            },
            media_file_id: format!("mf-dm-s{season:02}e{ep:02}"),
            source_path: path.clone(),
            naming: MediaNaming::Episode {
                show: "Delicious in Dungeon".to_owned(),
                season: *season,
                episodes: vec![*ep],
            },
            required_subtitle_languages: vec![],
        })
        .collect();

    let outcome = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: Some(provider),
            mode: ImportMode::Hardlink {
                allow_copy_fallback: false,
            },
            replace_existing: false,
            items,
        })
        .await
        .expect("multi-season hardlink pack import");

    assert_eq!(outcome.committed.len(), 4);
    assert!(!outcome.source_cleaned);
    assert!(outcome.removed_source_files.is_empty());
    assert!(outcome.jellyfin_sync_warnings.is_empty());

    let canon_lib = std::fs::canonicalize(&lib_root).expect("canon lib");
    let show_root = canon_lib.join("Delicious in Dungeon [tvdbid-423333]");
    assert!(
        show_root
            .join("Season 01/Delicious in Dungeon - S01E01.mkv")
            .exists()
    );
    assert!(
        show_root
            .join("Season 01/Delicious in Dungeon - S01E02.mkv")
            .exists()
    );
    assert!(
        show_root
            .join("Season 02/Delicious in Dungeon - S02E01.mkv")
            .exists()
    );
    assert!(
        show_root
            .join("Season 02/Delicious in Dungeon - S02E02.mkv")
            .exists()
    );
    assert!(pack_dir.exists(), "hardlink mode preserves pack source dir");
    for (_, _, src) in &plan {
        assert!(src.exists(), "hardlink mode preserves source file");
    }

    assert_eq!(outcome.rescanned_directories, vec![show_root.clone()]);
    let guard = jf_state.lock().unwrap();
    assert_eq!(guard.full_scan_hits, 0);
    assert_eq!(
        guard.media_updates,
        vec![(
            show_root.to_string_lossy().into_owned(),
            "Created".to_owned()
        )]
    );
}

#[tokio::test]
async fn mid_pack_fault_injection_preserves_sources_and_pack_dir_and_recovers() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let crc_pack = dl_root.join("Show.S01.CrcFail");
    let crash_pack = dl_root.join("Show.S02.MidCrash");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&crc_pack).expect("crc pack");
    std::fs::create_dir_all(&crash_pack).expect("crash pack");

    let mut crc_sources = Vec::new();
    let mut crash_sources = Vec::new();
    for ep in 1u32..=3 {
        let mkv = build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            1920,
            1080,
            60_000.0,
            SyntheticHdr::Sdr,
            (ep as usize) * 32,
        );
        let p1 = crc_pack.join(format!("Show.S01E{ep:02}.mkv"));
        let p2 = crash_pack.join(format!("Show.S02E{ep:02}.mkv"));
        std::fs::write(&p1, &mkv).expect("write crc ep");
        std::fs::write(&p2, &mkv).expect("write crash ep");
        crc_sources.push((p1.clone(), crc32_file(&p1).expect("crc").1));
        crash_sources.push((p2.clone(), crc32_file(&p2).expect("crc").1));
    }

    let store = Store::connect_memory().await.expect("store");
    seed_show_with_episodes(
        &store,
        "fault-show",
        "Fault Show",
        MediaKind::Series,
        &[(1, &[1, 2, 3]), (2, &[1, 2, 3])],
    )
    .await;

    let token = "jf-fault-token";
    let jf_state = Arc::new(Mutex::new(MockJellyfinState {
        expected_token: token.to_owned(),
        ..Default::default()
    }));
    let jf_client = spawn_mock_jellyfin(jf_state.clone(), token).await;
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);

    let crc_runner = ImportRunner::new(store.clone(), roots.clone())
        .with_media_server(jf_client.clone())
        .with_fault_hook(Arc::new(NthPointFault::new(
            FaultPoint::CorruptStagedFile,
            FaultAction::CorruptStageByte,
            2,
        )));

    let crc_err = crc_runner
        .import_pack_directory(PackImportRequest {
            source_dir: crc_pack.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: (1u32..=3)
                .map(|ep| PackImportItem {
                    job_id: format!("crc-s01e{ep:02}"),
                    target: MediaTarget::Episode {
                        id: format!("fault-show-s01e{ep:02}"),
                    },
                    media_file_id: format!("mf-crc-s01e{ep:02}"),
                    source_path: crc_sources[(ep - 1) as usize].0.clone(),
                    naming: MediaNaming::Episode {
                        show: "Fault Show".to_owned(),
                        season: 1,
                        episodes: vec![ep],
                    },
                    required_subtitle_languages: vec![],
                })
                .collect(),
        })
        .await
        .expect_err("item 2 crc mismatch must abort pack");

    match crc_err {
        ImportError::PackItemFailed {
            failed_job_id,
            committed,
            source,
            ..
        } => {
            assert_eq!(failed_job_id, "crc-s01e02");
            assert_eq!(committed.len(), 1);
            assert_eq!(committed[0].job_id, "crc-s01e01");
            assert!(matches!(*source, ImportError::ChecksumMismatch { .. }));
        }
        other => panic!("expected PackItemFailed, got {other:?}"),
    }

    assert!(
        crc_pack.exists(),
        "pack dir must NOT be deleted on partial failure"
    );
    for (src, expected_crc) in &crc_sources {
        assert!(
            src.exists(),
            "source {} must stay intact on partial failure",
            src.display()
        );
        assert_eq!(crc32_file(src).expect("src crc").1, *expected_crc);
    }
    assert!(
        store
            .get_media_file("mf-crc-s01e01")
            .await
            .expect("get ep1")
            .is_some()
    );
    assert!(
        store
            .get_media_file("mf-crc-s01e02")
            .await
            .expect("get ep2")
            .is_none()
    );
    assert!(
        jf_state.lock().unwrap().media_updates.is_empty(),
        "no per-item Jellyfin rescans may fire mid-pack"
    );

    let crash_runner = ImportRunner::new(store.clone(), roots.clone())
        .with_media_server(jf_client)
        .with_fault_hook(Arc::new(NthPointFault::new(
            FaultPoint::MidStageWrite,
            FaultAction::Crash,
            2,
        )));

    let crash_err = crash_runner
        .import_pack_directory(PackImportRequest {
            source_dir: crash_pack.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: (1u32..=3)
                .map(|ep| PackImportItem {
                    job_id: format!("crash-s02e{ep:02}"),
                    target: MediaTarget::Episode {
                        id: format!("fault-show-s02e{ep:02}"),
                    },
                    media_file_id: format!("mf-crash-s02e{ep:02}"),
                    source_path: crash_sources[(ep - 1) as usize].0.clone(),
                    naming: MediaNaming::Episode {
                        show: "Fault Show".to_owned(),
                        season: 2,
                        episodes: vec![ep],
                    },
                    required_subtitle_languages: vec![],
                })
                .collect(),
        })
        .await
        .expect_err("item 2 mid-stage crash must abort pack");

    match crash_err {
        ImportError::PackItemFailed {
            failed_job_id,
            committed,
            source,
            ..
        } => {
            assert_eq!(failed_job_id, "crash-s02e02");
            assert_eq!(committed.len(), 1);
            assert!(matches!(*source, ImportError::FaultInjected { .. }));
        }
        other => panic!("expected PackItemFailed, got {other:?}"),
    }

    let ep2_dest = jellyfin_destination_path_with_provider_id(
        &lib_root,
        &MediaNaming::Episode {
            show: "Fault Show".to_owned(),
            season: 2,
            episodes: vec![2],
        },
        None,
        "mkv",
    )
    .expect("ep2 dest");
    let ep2_stage = stage_path_for(&ep2_dest, "crash-s02e02").expect("ep2 stage");
    assert!(ep2_stage.exists());
    assert!(crash_pack.exists());

    let recovery_runner = ImportRunner::new(store.clone(), roots);
    let recovered = recovery_runner
        .recover_pending_imports()
        .await
        .expect("recover pending");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].job_id, "crash-s02e02");
    assert_eq!(recovered[0].action, RecoveryAction::RolledBack);
    assert_eq!(recovered[0].final_state, ImportJournalState::RolledBack);
    assert!(!ep2_stage.exists());
    assert!(crash_pack.exists());
    for (src, expected_crc) in &crash_sources {
        assert!(src.exists());
        assert_eq!(crc32_file(src).expect("src crc").1, *expected_crc);
    }
}

#[tokio::test]
async fn pack_import_rejects_invalid_and_duplicate_plans_before_any_write() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    let outside = dir.path().join("outside");
    let pack_dir = dl_root.join("Show.S01.Pack");
    let sample_dir = pack_dir.join("Sample");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&sample_dir).expect("sample");
    std::fs::create_dir_all(&outside).expect("outside");

    let mkv = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        0,
    );
    let ep1 = pack_dir.join("Show.S01E01.mkv");
    let ep2 = pack_dir.join("Show.S01E02.mkv");
    let zero_ep = pack_dir.join("Show.S01E03.mkv");
    let sample_ep = sample_dir.join("sample.mkv");
    let outside_ep = outside.join("escape.mkv");
    std::fs::write(&ep1, &mkv).expect("ep1");
    std::fs::write(&ep2, &mkv).expect("ep2");
    std::fs::write(&zero_ep, b"").expect("zero");
    std::fs::write(&sample_ep, &mkv).expect("sample");
    std::fs::write(&outside_ep, &mkv).expect("outside");

    let store = Store::connect_memory().await.expect("store");
    seed_show_with_episodes(
        &store,
        "dup-show",
        "Dup Show",
        MediaKind::Series,
        &[(1, &[1, 2])],
    )
    .await;

    let runner = ImportRunner::new(
        store.clone(),
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]),
    );

    let make_item = |job_id: &str, mf_id: &str, src: PathBuf, ep: u32| PackImportItem {
        job_id: job_id.to_owned(),
        target: MediaTarget::Episode {
            id: format!("dup-show-s01e{ep:02}"),
        },
        media_file_id: mf_id.to_owned(),
        source_path: src,
        naming: MediaNaming::Episode {
            show: "Dup Show".to_owned(),
            season: 1,
            episodes: vec![ep],
        },
        required_subtitle_languages: vec![],
    };

    let dup_dest_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![
                make_item("dup-dest-1", "mf-1", ep1.clone(), 1),
                make_item("dup-dest-2", "mf-2", ep2.clone(), 1),
            ],
        })
        .await
        .expect_err("duplicate destination must fail upfront");
    assert!(matches!(dup_dest_err, ImportError::InvalidInput(_)));

    let dup_job_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![
                make_item("same-job", "mf-1", ep1.clone(), 1),
                make_item("same-job", "mf-2", ep2.clone(), 2),
            ],
        })
        .await
        .expect_err("duplicate job_id must fail upfront");
    assert!(matches!(dup_job_err, ImportError::InvalidInput(_)));

    let dup_mf_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![
                make_item("job-1", "same-mf", ep1.clone(), 1),
                make_item("job-2", "same-mf", ep2.clone(), 2),
            ],
        })
        .await
        .expect_err("duplicate media_file_id must fail upfront");
    assert!(matches!(dup_mf_err, ImportError::InvalidInput(_)));

    let zero_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![
                make_item("job-z1", "mf-z1", ep1.clone(), 1),
                make_item("job-z2", "mf-z2", zero_ep.clone(), 2),
            ],
        })
        .await
        .expect_err("0-byte placeholder in items must fail upfront");
    assert!(matches!(zero_err, ImportError::InvalidInput(_)));

    let sample_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![
                make_item("job-s1", "mf-s1", ep1.clone(), 1),
                make_item("job-s2", "mf-s2", sample_ep.clone(), 2),
            ],
        })
        .await
        .expect_err("sample clip in items must fail upfront");
    assert!(matches!(sample_err, ImportError::InvalidInput(_)));

    let escape_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: pack_dir.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![make_item("job-esc", "mf-esc", outside_ep, 1)],
        })
        .await
        .expect_err("source outside pack dir must fail upfront");
    assert!(matches!(escape_err, ImportError::PathContainment { .. }));

    let outside_dir_err = runner
        .import_pack_directory(PackImportRequest {
            source_dir: outside.clone(),
            download_id: None,
            library_root: lib_root.clone(),
            provider_id: None,
            mode: ImportMode::MoveAndRemove,
            replace_existing: false,
            items: vec![make_item(
                "job-out",
                "mf-out",
                outside.join("escape.mkv"),
                1,
            )],
        })
        .await
        .expect_err("pack dir outside download roots must fail upfront");
    assert!(matches!(
        outside_dir_err,
        ImportError::PathContainment { .. }
    ));

    #[cfg(unix)]
    {
        let link_ep = pack_dir.join("Show.S01E04.mkv");
        std::os::unix::fs::symlink(&ep1, &link_ep).expect("symlink ep");
        let symlink_err = runner
            .import_pack_directory(PackImportRequest {
                source_dir: pack_dir.clone(),
                download_id: None,
                library_root: lib_root.clone(),
                provider_id: None,
                mode: ImportMode::MoveAndRemove,
                replace_existing: false,
                items: vec![make_item("job-sym", "mf-sym", link_ep, 1)],
            })
            .await
            .expect_err("symlink source must fail upfront");
        assert!(matches!(symlink_err, ImportError::InvalidInput(_)));
    }

    assert!(
        std::fs::read_dir(&lib_root)
            .expect("read lib_root")
            .next()
            .is_none(),
        "rejected pack imports must write zero files or directories to library"
    );
    assert!(
        store
            .list_pending_import_journals()
            .await
            .expect("list journals")
            .is_empty(),
        "rejected pack imports must create zero journal entries"
    );
    assert!(ep1.exists() && ep2.exists());
}

#[tokio::test]
async fn single_file_import_with_provider_id_files_movie_into_tmdb_folder() {
    let dir = tempdir().expect("tempdir");
    let lib_root = dir.path().join("library");
    let dl_root = dir.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");

    let mkv = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        120_000.0,
        SyntheticHdr::Hdr10,
        0,
    );
    let src = dl_root.join("The.Matrix.1999.2160p.mkv");
    std::fs::write(&src, &mkv).expect("write movie");

    let store = Store::connect_memory().await.expect("store");
    store
        .upsert_title(&Title {
            id: "movie-matrix".to_owned(),
            kind: MediaKind::Movie,
            name: "The Matrix".to_owned(),
            sort_name: "matrix".to_owned(),
            year: Some(1999),
            aliases: vec![],
            external_ids: ExternalIds {
                tmdb: Some(603),
                ..Default::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("upsert movie");

    let runner = ImportRunner::new(
        store,
        ImportRoots::new(vec![lib_root.clone()], vec![dl_root]),
    );
    let provider = JellyfinProviderId::Tmdb(603);
    let outcome = runner
        .import_file_with_provider_id(
            ImportRequest {
                job_id: "job-matrix-tmdb".to_owned(),
                target: MediaTarget::Title {
                    id: "movie-matrix".to_owned(),
                },
                download_id: None,
                media_file_id: "mf-matrix".to_owned(),
                source_path: src.clone(),
                library_root: lib_root.clone(),
                naming: MediaNaming::Movie {
                    title: "The Matrix".to_owned(),
                    year: Some(1999),
                },
                mode: ImportMode::MoveAndRemove,
                replace_existing: false,
                required_subtitle_languages: vec![],
            },
            Some(&provider),
        )
        .await
        .expect("import movie with provider id");

    let expected = std::fs::canonicalize(&lib_root)
        .expect("canon lib")
        .join("The Matrix (1999) [tmdbid-603]/The Matrix (1999).mkv");
    assert_eq!(PathBuf::from(&outcome.media_file.path), expected);
    assert!(expected.exists());
    assert!(!src.exists());
}
