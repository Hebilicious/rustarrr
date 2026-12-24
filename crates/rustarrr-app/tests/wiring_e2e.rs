mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use acid_cat_core::{Outcome, Session, SubscribeOptions};
use axum::extract::{Path as AxumPath, Query};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use rustarrr_app::schema::{
    DownloadCancelInput, DownloadGrabFailure, DownloadGrabInput, DownloadListInput,
    DownloadMagnetInput, DownloadProtocol, DownloadReleasesInput, IndexerSearchInput,
    LibraryAddInput, LibraryImportInput, LibraryRemoveInput, MediaKind, PolicyKind, PolicySetInput,
    ProfileSetInput, SubtitleGetInput, TitleFindInput,
};
use rustarrr_app::surfaces::TARGET_API;
use rustarrr_app::{AppContext, build_app};
use rustarrr_domain::{
    CanonStatus as DomainCanonStatus, DownloadClient, DownloadProtocol as DomainProtocol, Episode,
    ExternalIds, IndexerRelease, MediaKind as DomainMediaKind, MetadataMatch, PolicyDecision,
    Season,
};
use rustarrr_download::{
    DownloadOrchestrator, QBittorrentClient, QBittorrentConfig, RealDebridClient, RealDebridConfig,
};
use rustarrr_import::{ImportRoots, JellyfinClient, JellyfinConfig};
use rustarrr_meta::{MetadataRouter, MetadataRouterConfig, SurrealMetadataCache};
use rustarrr_store::{IndexerRecord, MediaTarget, RecordRef, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use support::{
    MockIndexer, MockMetadataSource, MockSubtitleProvider, attach_mock_downloads, build_test_mkv,
};

const HANG_GUARD: Duration = Duration::from_secs(15);

#[tokio::test]
async fn surrealkv_restart_persists_state_and_replays_missed_define_event_library_ready() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("surrealkv");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    let cache_dir = tmp.path().join("sub-cache");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let src_mkv = dl_root.join("restart-film.mkv");
    std::fs::write(&src_mkv, build_test_mkv()).expect("write mkv");

    let app = build_app().expect("build app");
    let (import_cursor, imported_file_id) = {
        let store = Arc::new(
            Store::connect_surrealkv(&db_path)
                .await
                .expect("open surrealkv #1"),
        );
        let ctx = Arc::new(
            AppContext::from_store(Arc::clone(&store), true)
                .await
                .expect("ctx #1")
                .with_import_roots(ImportRoots::new(
                    vec![lib_root.clone()],
                    vec![dl_root.clone()],
                ))
                .with_subtitle_providers(vec![Arc::new(MockSubtitleProvider)])
                .with_subtitle_cache_dir(cache_dir.clone()),
        );
        let session = Session::open(&app, TARGET_API, ctx.clone());

        ctx.profile_set(ProfileSetInput {
            profile_id: "bilingual".to_owned(),
            name: "Bilingual".to_owned(),
            cutoff: "web_dl_1080p".to_owned(),
            upgrade_allowed: true,
            min_custom_format_score: 0,
            wanted_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
        })
        .await
        .expect("profile_set");

        ctx.library_add(LibraryAddInput {
            title_id: "restart-movie".to_owned(),
            kind: MediaKind::Movie,
            name: "Restart Odyssey".to_owned(),
            year: Some(2026),
            profile_id: Some("bilingual".to_owned()),
            seasons: None,
            monitored: Some(true),
            search_now: Some(false),
        })
        .await
        .expect("library_add");

        let mut import_sub = session
            .subscribe(
                "library.imported",
                json!({ "titleId": "restart-movie" }),
                SubscribeOptions::default(),
            )
            .expect("subscribe library.imported");

        let imported = ctx
            .library_import(LibraryImportInput {
                title_id: "restart-movie".to_owned(),
                source_path: src_mkv.to_string_lossy().into_owned(),
                season: None,
                episode: None,
                hardlink: None,
            })
            .await
            .expect("library_import");

        let imp_occ = tokio::time::timeout(HANG_GUARD, import_sub.next())
            .await
            .expect("import event timeout")
            .expect("import stream item")
            .expect("import occ");
        assert_eq!(imp_occ.data["mediaFileId"], json!(imported.media_file_id));
        let cursor_after_import = imp_occ.cursor.expect("import event cursor");
        import_sub.cancel();

        let en = ctx
            .subtitle_get(SubtitleGetInput {
                media_file_id: imported.media_file_id.clone(),
                language: "en".to_owned(),
                candidate_id: None,
                extract_embedded: None,
                allow_translate: None,
            })
            .await
            .expect("subtitle en");
        assert!(!en.ready);

        let th = ctx
            .subtitle_get(SubtitleGetInput {
                media_file_id: imported.media_file_id.clone(),
                language: "th".to_owned(),
                candidate_id: None,
                extract_embedded: None,
                allow_translate: None,
            })
            .await
            .expect("subtitle th");
        assert!(th.ready);

        session.close();
        drop(session);
        ctx.shutdown().await;
        drop(ctx);
        Arc::try_unwrap(store)
            .ok()
            .expect("sole store owner")
            .shutdown()
            .await
            .expect("shutdown surrealkv #1");
        (cursor_after_import, imported.media_file_id)
    };

    let reopened = Arc::new(
        Store::connect_surrealkv(&db_path)
            .await
            .expect("reopen surrealkv #2"),
    );
    let ctx2 = Arc::new(
        AppContext::from_store(Arc::clone(&reopened), true)
            .await
            .expect("ctx #2")
            .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]))
            .with_subtitle_cache_dir(cache_dir),
    );
    let session2 = Session::open(&app, TARGET_API, ctx2.clone());
    let cancel = CancellationToken::new();

    let found = ctx2
        .title_find(TitleFindInput {
            query: "Odyssey".to_owned(),
            kind: Some(MediaKind::Movie),
            year: Some(2026),
            limit: Some(10),
        })
        .await
        .expect("FTS search after restart");
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].title_id, "restart-movie");
    assert!(found.items[0].in_library);

    let got = session2
        .invoke("title.get", json!({ "titleId": "restart-movie" }), &cancel)
        .await;
    match got {
        Outcome::Value(val) => {
            assert_eq!(val["files"].as_array().map(Vec::len), Some(1));
            assert_eq!(val["subtitles"].as_array().map(Vec::len), Some(2));
        }
        other => panic!("expected title.get value after restart, got {other:?}"),
    }

    let mut resumed_ready = session2
        .subscribe(
            "library.ready",
            json!({ "titleId": "restart-movie" }),
            SubscribeOptions {
                cursor: Some(import_cursor),
                ..SubscribeOptions::default()
            },
        )
        .expect("subscribe library.ready with pre-restart cursor");

    let replayed = tokio::time::timeout(HANG_GUARD, resumed_ready.next())
        .await
        .expect("replay timeout after restart")
        .expect("replay item")
        .expect("replay occurrence");
    assert_eq!(replayed.data["mediaFileId"], json!(imported_file_id));
    assert_eq!(replayed.data["titleId"], json!("restart-movie"));
    assert_eq!(replayed.data["verifiedLanguages"], json!(["en", "th"]));
    assert!(!replayed.truncated);

    resumed_ready.cancel();
    session2.close();
}

#[tokio::test]
async fn regorus_policy_scoring_persists_all_candidates_on_grab_and_health_reflects_backoff() {
    let tmp = TempDir::new().expect("policy tmp");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_root).expect("dl root");
    let unbacked_ctx = AppContext::in_memory().await.expect("mem ctx");
    let (wired_ctx, _dl_backend) =
        attach_mock_downloads(unbacked_ctx.clone(), dl_root, false).await;
    let ctx = Arc::new(wired_ctx);

    ctx.profile_set(ProfileSetInput {
        profile_id: "strict-1080p".to_owned(),
        name: "Strict 1080p".to_owned(),
        cutoff: "web_dl_1080p".to_owned(),
        upgrade_allowed: true,
        min_custom_format_score: 0,
        wanted_subtitle_languages: vec!["en".to_owned()],
    })
    .await
    .expect("set profile");

    ctx.policy_set(PolicySetInput {
        policy_id: "reject-cam-rule".to_owned(),
        name: "Reject Bad Group".to_owned(),
        kind: PolicyKind::Scoring,
        rego_source: r#"package rustarrr.rules
import rego.v1

rule_scores contains {"rule_name": "preferred_ntb", "score": 150} if {
    input.release.release_group == "NTb"
}

custom_rejections contains "blocked_group_bad" if {
    input.release.release_group == "BADGRP"
}
"#
        .to_owned(),
        enabled: true,
    })
    .await
    .expect("set rego scoring policy");

    ctx.library_add(LibraryAddInput {
        title_id: "film-policy".to_owned(),
        kind: MediaKind::Movie,
        name: "Policy Proof".to_owned(),
        year: Some(2025),
        profile_id: Some("strict-1080p".to_owned()),
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add title");

    ctx.store()
        .upsert_indexer(&IndexerRecord {
            id: "idx-live".to_owned(),
            name: "Live Mock".to_owned(),
            definition: "torznab".to_owned(),
            enabled: true,
            priority: 10,
            settings: json!({}),
            backoff_until: None,
            last_error: None,
        })
        .await
        .expect("seed indexer");

    let fail_flag = Arc::new(AtomicBool::new(false));
    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-live".to_owned(),
        releases: vec![
            IndexerRelease {
                guid: "guid-good".to_owned(),
                indexer_id: "idx-live".to_owned(),
                title: "Policy.Proof.2025.1080p.WEB-DL.H265-NTb".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                ),
                info_hash: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
                size_bytes: Some(3_000_000_000),
                seeders: Some(50),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "guid-bad".to_owned(),
                indexer_id: "idx-live".to_owned(),
                title: "Policy.Proof.2025.1080p.WEB-DL.H265-BADGRP".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                ),
                info_hash: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()),
                size_bytes: Some(2_000_000_000),
                seeders: Some(10),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
        ],
        fail: Arc::clone(&fail_flag),
    }))
    .await;

    let listed = ctx
        .download_releases(DownloadReleasesInput {
            title_id: "film-policy".to_owned(),
            season: None,
            episode: None,
            include_rejected: Some(true),
        })
        .await
        .expect("download_releases");
    assert_eq!(listed.releases.len(), 2);
    let good = listed
        .releases
        .iter()
        .find(|r| r.release_guid == "guid-good")
        .expect("good candidate");
    assert!(good.decision.accepted);
    assert_eq!(good.decision.total_score, 150);

    let bad = listed
        .releases
        .iter()
        .find(|r| r.release_guid == "guid-bad")
        .expect("bad candidate");
    assert!(!bad.decision.accepted);
    assert!(
        bad.decision
            .rejections
            .contains(&"blocked_group_bad".to_owned())
    );

    let unbacked_grab = unbacked_ctx
        .download_grab(DownloadGrabInput {
            title_id: "film-policy".to_owned(),
            release_guid: "guid-good".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await;
    assert!(
        matches!(
            unbacked_grab,
            Err(DownloadGrabFailure::ClientUnavailable { .. })
        ),
        "grabbing without a configured download client must fail with ClientUnavailable, got {unbacked_grab:?}"
    );

    ctx.policy_set(PolicySetInput {
        policy_id: "reject-cam-rule".to_owned(),
        name: "Reject Bad Group v2".to_owned(),
        kind: PolicyKind::Scoring,
        rego_source: r#"package rustarrr.rules
import rego.v1

rule_scores contains {"rule_name": "preferred_ntb", "score": 220} if {
    input.release.release_group == "NTb"
}

custom_rejections contains "blocked_group_bad_v2" if {
    input.release.release_group == "BADGRP"
}
"#
        .to_owned(),
        enabled: true,
    })
    .await
    .expect("update policy between list and grab");

    let rejected_grab = ctx
        .download_grab(DownloadGrabInput {
            title_id: "film-policy".to_owned(),
            release_guid: "guid-bad".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: Some(false),
        })
        .await;
    assert!(rejected_grab.is_err(), "policy-rejected grab must fail");

    let grabbed = ctx
        .download_grab(DownloadGrabInput {
            title_id: "film-policy".to_owned(),
            release_guid: "guid-good".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await
        .expect("grab accepted release");
    assert_eq!(grabbed.decision.total_score, 220);

    let provenance = ctx
        .store()
        .grab_provenance(&MediaTarget::Title {
            id: "film-policy".to_owned(),
        })
        .await
        .expect("grab_provenance");
    assert_eq!(
        provenance.candidates.len(),
        2,
        "PRD R2: every candidate evaluation and rejection must persist in SurrealDB on grab"
    );
    let winner = provenance.winner.expect("grabbed winner");
    assert_eq!(
        winner.score, 220,
        "grab must re-evaluate and persist the updated policy score at grab time"
    );
    assert_eq!(
        winner.download_id.as_deref(),
        Some(grabbed.download_id.as_str())
    );
    let rejected_persisted = provenance
        .candidates
        .iter()
        .find(|c| !c.accepted)
        .expect("persisted rejection");
    assert!(
        rejected_persisted
            .rejections
            .contains(&"blocked_group_bad_v2".to_owned()),
        "PRD R2: grab must persist updated grab-time rejections for non-selected candidates, got {:?}",
        rejected_persisted.rejections
    );

    fail_flag.store(true, Ordering::Release);
    let _ = ctx
        .indexer_search(IndexerSearchInput {
            query: "Policy".to_owned(),
            indexer_ids: Some(vec!["idx-live".to_owned()]),
            categories: None,
            limit: Some(10),
        })
        .await;

    let health = ctx.health_get().await.expect("health_get");
    assert!(!health.healthy, "backed-off indexer must degrade health");
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component == "indexer:idx-live" && i.retry_after.is_some()),
        "expected indexer:idx-live backoff issue, got {:?}",
        health.issues
    );
}

#[tokio::test]
async fn library_remove_cleans_db_files_jellyfin_and_downloads_and_title_find_merges_meta() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    let cache_dir = tmp.path().join("sub-cache");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let src_mkv = dl_root.join("clean-me.mkv");
    std::fs::write(&src_mkv, build_test_mkv()).expect("write mkv");

    let deleted_jf_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let jf_items_path = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    let jf_router = Router::new()
        .route(
            "/Library/Media/Updated",
            post({
                let items = Arc::clone(&jf_items_path);
                move |Json(body): Json<Value>| {
                    let items = Arc::clone(&items);
                    async move {
                        if let Some(updates) = body["Updates"].as_array() {
                            let mut guard = items.lock().await;
                            for u in updates {
                                if let Some(path) = u["Path"].as_str() {
                                    guard
                                        .entry(path.to_owned())
                                        .or_insert_with(|| "jf-item-42".to_owned());
                                }
                            }
                        }
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        )
        .route(
            "/Items",
            get({
                let items = Arc::clone(&jf_items_path);
                move |Query(_params): Query<HashMap<String, String>>| {
                    let items = Arc::clone(&items);
                    async move {
                        let guard = items.lock().await;
                        let list: Vec<Value> = guard
                            .iter()
                            .map(|(path, id)| json!({ "Id": id, "Path": path }))
                            .collect();
                        Json(json!({ "Items": list }))
                    }
                }
            }),
        )
        .route(
            "/Items/{id}",
            delete({
                let deleted = Arc::clone(&deleted_jf_ids);
                move |AxumPath(id): AxumPath<String>| {
                    let deleted = Arc::clone(&deleted);
                    async move {
                        deleted.lock().await.push(id);
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind jf");
    let jf_addr = listener.local_addr().expect("jf addr");
    let jf_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, jf_router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("mem store"));
    let meta_source = Arc::new(MockMetadataSource {
        matches: vec![
            MetadataMatch {
                name: "Clean Target".to_owned(),
                kind: DomainMediaKind::Movie,
                year: Some(2025),
                external_ids: ExternalIds {
                    tmdb: Some(777),
                    ..ExternalIds::default()
                },
                overview: None,
            },
            MetadataMatch {
                name: "Clean External".to_owned(),
                kind: DomainMediaKind::Movie,
                year: Some(2026),
                external_ids: ExternalIds {
                    tmdb: Some(888),
                    ..ExternalIds::default()
                },
                overview: None,
            },
        ],
    });
    let meta_router = Arc::new(MetadataRouter::new(
        MetadataRouterConfig::empty().with_sources_for(DomainMediaKind::Movie, vec![meta_source]),
        Arc::new(SurrealMetadataCache::new((*store).clone())),
    ));
    let jf_client = Arc::new(
        JellyfinClient::new(JellyfinConfig::new(format!("http://{jf_addr}"), "jf-key"))
            .expect("jf client"),
    );

    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]))
            .with_media_server(jf_client)
            .with_metadata_router(meta_router)
            .with_subtitle_providers(vec![Arc::new(MockSubtitleProvider)])
            .with_subtitle_cache_dir(cache_dir),
    );

    ctx.library_add(LibraryAddInput {
        title_id: "tmdb:777".to_owned(),
        kind: MediaKind::Movie,
        name: "Clean Target".to_owned(),
        year: Some(2025),
        profile_id: None,
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add movie");

    let search = ctx
        .title_find(TitleFindInput {
            query: "Clean".to_owned(),
            kind: Some(MediaKind::Movie),
            year: None,
            limit: Some(10),
        })
        .await
        .expect("title.find merged");
    assert_eq!(search.items.len(), 2, "must merge & dedup by tmdb id");
    let lib_hit = search
        .items
        .iter()
        .find(|i| i.title_id == "tmdb:777")
        .expect("lib hit");
    assert!(lib_hit.in_library);
    assert!(lib_hit.monitored);
    let ext_hit = search
        .items
        .iter()
        .find(|i| i.title_id == "tmdb:888")
        .expect("ext hit");
    assert!(!ext_hit.in_library);
    assert!(!ext_hit.monitored);

    let imported = ctx
        .library_import(LibraryImportInput {
            title_id: "tmdb:777".to_owned(),
            source_path: src_mkv.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: None,
        })
        .await
        .expect("import with jellyfin");
    assert!(imported.jellyfin_notified);
    let dest_path = std::path::PathBuf::from(&imported.destination_path);
    assert!(dest_path.exists());

    let sub = ctx
        .subtitle_get(SubtitleGetInput {
            media_file_id: imported.media_file_id.clone(),
            language: "en".to_owned(),
            candidate_id: None,
            extract_embedded: None,
            allow_translate: None,
        })
        .await
        .expect("subtitle_get");
    let sub_path = std::path::PathBuf::from(&sub.subtitle.path);
    assert!(sub_path.exists());

    let removed = ctx
        .library_remove(LibraryRemoveInput {
            title_id: "tmdb:777".to_owned(),
            delete_files: Some(true),
            cancel_downloads: Some(true),
        })
        .await
        .expect("4-place library_remove");
    assert!(removed.removed_from_db);
    assert!(removed.deleted_files >= 2, "must delete mkv + srt");
    assert!(removed.removed_from_jellyfin);
    assert!(!dest_path.exists());
    assert!(!sub_path.exists());
    assert!(
        store
            .get_title("tmdb:777")
            .await
            .expect("check db")
            .is_none()
    );
    assert_eq!(deleted_jf_ids.lock().await.as_slice(), &["jf-item-42"]);

    store
        .upsert_title(&rustarrr_domain::Title {
            id: "sonarr:series:55".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Migrated Show".to_owned(),
            sort_name: "migrated show".to_owned(),
            year: Some(2024),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: Some(1),
            added_at: Utc::now(),
        })
        .await
        .expect("seed migrated show");
    store
        .upsert_season(&Season {
            id: "sonarr:season:55:1".to_owned(),
            title_id: "sonarr:series:55".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed migrated season");
    store
        .upsert_episode(
            "sonarr:season:55:1",
            &Episode {
                id: "sonarr:episode:999".to_owned(),
                title_id: "sonarr:series:55".to_owned(),
                season_number: 1,
                episode_number: 3,
                absolute_number: None,
                name: Some("Migrated Ep".to_owned()),
                air_date: None,
                monitored: true,
                canon_status: DomainCanonStatus::Unknown,
            },
        )
        .await
        .expect("seed migrated episode");
    let ep_src = dl_root.join("migrated-ep.mkv");
    std::fs::write(&ep_src, build_test_mkv()).expect("write ep mkv");
    let ep_imp = ctx
        .library_import(LibraryImportInput {
            title_id: "sonarr:series:55".to_owned(),
            source_path: ep_src.to_string_lossy().into_owned(),
            season: Some(1),
            episode: Some(3),
            hardlink: None,
        })
        .await
        .expect("import into migrated episode");
    let imported_rec = store
        .get_media_file_record(&ep_imp.media_file_id)
        .await
        .expect("load imported file")
        .expect("imported file exists");
    assert_eq!(
        imported_rec.episode_id.as_deref(),
        Some("sonarr:episode:999"),
        "library.import must link onto existing migrated episode ID"
    );

    let (dl_ctx, dl_backend) = attach_mock_downloads((*ctx).clone(), dl_root.clone(), false).await;
    dl_ctx
        .library_add(LibraryAddInput {
            title_id: "keep-dl-film".to_owned(),
            kind: MediaKind::Movie,
            name: "Keep Download Film".to_owned(),
            year: Some(2025),
            profile_id: None,
            seasons: None,
            monitored: Some(true),
            search_now: Some(false),
        })
        .await
        .expect("add keep-dl title");
    let keep_dl = dl_ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("keep-dl-film".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start download for keep-dl-film");
    let removed_no_cancel = dl_ctx
        .library_remove(LibraryRemoveInput {
            title_id: "keep-dl-film".to_owned(),
            delete_files: Some(true),
            cancel_downloads: Some(false),
        })
        .await
        .expect("remove with cancel_downloads=false");
    assert!(removed_no_cancel.removed_from_db);
    assert_eq!(removed_no_cancel.cancelled_downloads, 0);
    assert_eq!(
        dl_backend.qb_cancels.load(Ordering::Acquire),
        0,
        "library.remove with cancelDownloads=false must not cancel remote downloads"
    );
    dl_ctx.poll_downloads_once().await;
    assert!(
        store
            .get_download(&keep_dl.download_id)
            .await
            .expect("check deleted download after poll")
            .is_none(),
        "subsequent poll must not resurrect a download deleted by library.remove(cancelDownloads=false)"
    );

    dl_ctx
        .library_add(LibraryAddInput {
            title_id: "failed-dl-film".to_owned(),
            kind: MediaKind::Movie,
            name: "Failed Download Film".to_owned(),
            year: Some(2025),
            profile_id: None,
            seasons: None,
            monitored: Some(true),
            search_now: Some(false),
        })
        .await
        .expect("add failed-dl title");
    let failed_dl = dl_ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("failed-dl-film".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start download for failed-dl-film");
    dl_ctx
        .download_cancel(DownloadCancelInput {
            download_id: failed_dl.download_id.clone(),
            delete_data: Some(false),
        })
        .await
        .expect("cancel download so it is terminal before library.remove");
    let removed_with_failed = dl_ctx
        .library_remove(LibraryRemoveInput {
            title_id: "failed-dl-film".to_owned(),
            delete_files: Some(true),
            cancel_downloads: Some(true),
        })
        .await
        .expect(
            "default library.remove must succeed when title has already-cancelled/failed downloads",
        );
    assert!(removed_with_failed.removed_from_db);
    assert_eq!(removed_with_failed.cancelled_downloads, 0);

    dl_ctx
        .library_add(LibraryAddInput {
            title_id: "inflight-remove-film".to_owned(),
            kind: MediaKind::Movie,
            name: "Inflight Remove Film".to_owned(),
            year: Some(2025),
            profile_id: None,
            seasons: None,
            monitored: Some(true),
            search_now: Some(false),
        })
        .await
        .expect("add inflight-remove title");
    let inflight_dl = dl_ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("inflight-remove-film".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start inflight download");

    let poll_entered = Arc::new(tokio::sync::Notify::new());
    let release_poll = Arc::new(tokio::sync::Notify::new());
    *dl_backend.qb_poll_gate.lock().await =
        Some((Arc::clone(&poll_entered), Arc::clone(&release_poll)));
    let inflight_poll = tokio::spawn({
        let dl_ctx = dl_ctx.clone();
        async move {
            dl_ctx.poll_downloads_once().await;
        }
    });
    tokio::time::timeout(HANG_GUARD, poll_entered.notified())
        .await
        .expect("inflight poll must reach backend barrier");

    let cancels_before = dl_backend.qb_cancels.load(Ordering::Acquire);
    let removed_during_poll = dl_ctx
        .library_remove(LibraryRemoveInput {
            title_id: "inflight-remove-film".to_owned(),
            delete_files: Some(true),
            cancel_downloads: Some(false),
        })
        .await
        .expect("library.remove(cancelDownloads=false) during in-flight poll");
    assert!(removed_during_poll.removed_from_db);
    assert_eq!(removed_during_poll.cancelled_downloads, 0);
    assert_eq!(
        dl_backend.qb_cancels.load(Ordering::Acquire),
        cancels_before,
        "cancelDownloads=false during in-flight poll must not cancel remote download"
    );

    release_poll.notify_one();
    tokio::time::timeout(HANG_GUARD, inflight_poll)
        .await
        .expect("inflight poll join timeout")
        .expect("inflight poll join");

    assert!(
        store
            .get_download(&inflight_dl.download_id)
            .await
            .expect("check store after inflight poll settled")
            .is_none(),
        "settling an in-flight poll must never resurrect a download deleted by library.remove(cancelDownloads=false)"
    );
    let dl_list_after = dl_ctx
        .download_list(DownloadListInput::default())
        .await
        .expect("download.list after inflight remove");
    assert!(
        !dl_list_after
            .items
            .iter()
            .any(|item| item.download_id == inflight_dl.download_id),
        "deleted download must remain absent from download.list after in-flight poll settles"
    );

    jf_handle.abort();
}

#[tokio::test]
async fn download_grab_routes_through_orchestrator_with_rd_dmca_reroute_and_live_event() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_root).expect("dl root");

    let rd_router = Router::new().route(
        "/torrents/addMagnet",
        post(|| async {
            (
                StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
                Json(json!({ "error": "infringing_file", "error_code": 35 })),
            )
        }),
    );
    let rd_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rd");
    let rd_addr = rd_listener.local_addr().expect("rd addr");
    let rd_handle = tokio::spawn(async move {
        let _ = axum::serve(rd_listener, rd_router).await;
    });

    let qbit_added = Arc::new(AtomicBool::new(false));
    let qbit_completed = Arc::new(AtomicBool::new(false));
    let qb_done_file = dl_root.join("dmca-rerouted.mkv");
    std::fs::write(&qb_done_file, build_test_mkv()).expect("write qb done mkv");
    let qb_done_path = qb_done_file.to_string_lossy().into_owned();
    let qbit_router = Router::new()
        .route(
            "/api/v2/auth/login",
            post(|| async { (StatusCode::OK, "Ok.") }),
        )
        .route(
            "/api/v2/torrents/add",
            post({
                let added = Arc::clone(&qbit_added);
                move || {
                    let added = Arc::clone(&added);
                    async move {
                        added.store(true, Ordering::Release);
                        (StatusCode::OK, "Ok.")
                    }
                }
            }),
        )
        .route(
            "/api/v2/torrents/files",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!([{
                        "index": 0,
                        "name": "Dmca.Proof.2025.1080p.WEB-DL.H265-GRP.mkv",
                        "size": 2_500_000_000u64
                    }])),
                )
            }),
        )
        .route(
            "/api/v2/torrents/filePrio",
            post(|| async { (StatusCode::OK, "Ok.") }),
        )
        .route(
            "/api/v2/torrents/start",
            post(|| async { (StatusCode::OK, "Ok.") }),
        )
        .route(
            "/api/v2/torrents/stop",
            post(|| async { (StatusCode::OK, "Ok.") }),
        )
        .route(
            "/api/v2/torrents/delete",
            post(|| async { (StatusCode::OK, "Ok.") }),
        )
        .route(
            "/api/v2/torrents/info",
            get({
                let done = Arc::clone(&qbit_completed);
                let path = qb_done_path.clone();
                move || {
                    let done = Arc::clone(&done);
                    let path = path.clone();
                    async move {
                        let is_done = done.load(Ordering::Acquire);
                        (
                            StatusCode::OK,
                            Json(json!([{
                                "hash": "cccccccccccccccccccccccccccccccccccccccc",
                                "name": "Dmca.Proof.2025.1080p.WEB-DL.H265-GRP",
                                "state": if is_done { "uploading" } else { "downloading" },
                                "progress": if is_done { 1.0 } else { 0.4 },
                                "size": 2_500_000_000u64,
                                "total_size": 2_500_000_000u64,
                                "downloaded": if is_done { 2_500_000_000u64 } else { 1_000_000_000u64 },
                                "completed": if is_done { 2_500_000_000u64 } else { 1_000_000_000u64 },
                                "amount_left": if is_done { 0u64 } else { 1_500_000_000u64 },
                                "content_path": path,
                                "save_path": path
                            }])),
                        )
                    }
                }
            }),
        );
    let qb_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind qb");
    let qb_addr = qb_listener.local_addr().expect("qb addr");
    let qb_handle = tokio::spawn(async move {
        let _ = axum::serve(qb_listener, qbit_router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let rd_client = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-test-token", dl_root.clone())
                .with_base_url(format!("http://{rd_addr}")),
        )
        .expect("rd client"),
    );
    let qb_client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(format!("http://{qb_addr}"), "", ""))
            .expect("qb client"),
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((*store).clone(), dl_root.clone())
            .with_real_debrid(Arc::clone(&rd_client))
            .with_qbittorrent(Arc::clone(&qb_client))
            .with_fallback_protocol(Some(DomainProtocol::QBittorrent)),
    );
    let mut clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    clients.insert(DomainProtocol::RealDebrid, rd_client);
    clients.insert(DomainProtocol::QBittorrent, qb_client);

    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_import_roots(ImportRoots::new(vec![], vec![dl_root]))
            .with_download_backend(orch, clients),
    );
    let app = build_app().expect("build app");
    let session = Session::open(&app, TARGET_API, ctx.clone());

    ctx.library_add(LibraryAddInput {
        title_id: "dmca-film".to_owned(),
        kind: MediaKind::Movie,
        name: "Dmca Proof".to_owned(),
        year: Some(2025),
        profile_id: None,
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add title");

    let rel = IndexerRelease {
        guid: "dmca-guid-1".to_owned(),
        indexer_id: "idx-1".to_owned(),
        title: "Dmca.Proof.2025.1080p.WEB-DL.H265-GRP".to_owned(),
        download_url: None,
        magnet_uri: Some("magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc".to_owned()),
        info_hash: Some("cccccccccccccccccccccccccccccccccccccccc".to_owned()),
        size_bytes: Some(2_500_000_000),
        seeders: Some(25),
        leechers: Some(2),
        published_at: Some(Utc::now()),
        categories: vec![2000],
    };
    store
        .record_release_evaluation(
            "dmca-rel-1",
            &rel,
            None,
            &MediaTarget::Title {
                id: "dmca-film".to_owned(),
            },
            &PolicyDecision {
                accepted: true,
                total_score: 0,
                matched_rules: Vec::new(),
                rejections: Vec::new(),
            },
        )
        .await
        .expect("seed candidate");

    let mut failed_sub = session
        .subscribe(
            "download.failed",
            json!({ "titleId": "dmca-film" }),
            SubscribeOptions::default(),
        )
        .expect("subscribe download.failed");

    let grabbed = ctx
        .download_grab(DownloadGrabInput {
            title_id: "dmca-film".to_owned(),
            release_guid: "dmca-guid-1".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await
        .expect("grab with RD DMCA reroute");

    assert_eq!(
        grabbed.protocol,
        DownloadProtocol::QBittorrent,
        "DMCA infringing refusal must reroute to fallback BT/qBit protocol"
    );
    assert!(
        qbit_added.load(Ordering::Acquire),
        "fallback client must receive torrent"
    );

    let failed_occ = tokio::time::timeout(HANG_GUARD, failed_sub.next())
        .await
        .expect("download.failed timeout")
        .expect("download.failed item")
        .expect("download.failed occ");
    assert_eq!(failed_occ.data["downloadId"], json!(grabbed.download_id));
    assert_eq!(failed_occ.data["reroutedToBitTorrent"], json!(true));
    assert_eq!(failed_occ.data["protocol"], json!("real_debrid"));

    let listed = ctx
        .download_list(DownloadListInput::default())
        .await
        .expect("download.list");
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].protocol, DownloadProtocol::QBittorrent);

    let mut completed_sub = session
        .subscribe(
            "download.completed",
            json!({ "downloadId": grabbed.download_id }),
            SubscribeOptions::default(),
        )
        .expect("subscribe download.completed");

    ctx.poll_downloads_once().await;
    qbit_completed.store(true, Ordering::Release);
    ctx.poll_downloads_once().await;

    let completed_occ = tokio::time::timeout(HANG_GUARD, completed_sub.next())
        .await
        .expect("download.completed timeout")
        .expect("download.completed item")
        .expect("download.completed occ");
    assert_eq!(completed_occ.data["downloadId"], json!(grabbed.download_id));
    assert_eq!(completed_occ.data["protocol"], json!("q_bittorrent"));
    assert_eq!(completed_occ.data["outputPath"], json!(qb_done_path));

    let mut replay_prog = session
        .subscribe(
            "download.progressed",
            json!({ "downloadId": grabbed.download_id }),
            SubscribeOptions {
                cursor: Some("0".to_owned()),
                ..SubscribeOptions::default()
            },
        )
        .expect("replay download.progressed");
    let first_hist = tokio::time::timeout(HANG_GUARD, replay_prog.next())
        .await
        .expect("hist replay timeout")
        .expect("hist replay item")
        .expect("hist replay occ");
    assert_ne!(
        first_hist.data["state"],
        json!("completed"),
        "historical download.progressed replay must preserve original state, not overwrite with final Completed state"
    );

    let qb_mag = ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:dddddddddddddddddddddddddddddddddddddddd".to_owned(),
            title_id: Some("dmca-film".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start qb magnet for cancel replay test");
    ctx.download_cancel(DownloadCancelInput {
        download_id: qb_mag.download_id.clone(),
        delete_data: Some(false),
    })
    .await
    .expect("cancel qb magnet");
    store
        .delete_records_atomic(
            &[RecordRef {
                table: "download".to_owned(),
                id: qb_mag.download_id.clone(),
            }],
            None,
        )
        .await
        .expect("delete cancelled download row before replay");
    let mut replay_cancel = session
        .subscribe(
            "download.failed",
            json!({ "downloadId": qb_mag.download_id }),
            SubscribeOptions {
                cursor: Some("0".to_owned()),
                ..SubscribeOptions::default()
            },
        )
        .expect("replay cancelled download.failed");
    let replayed_cancel = tokio::time::timeout(HANG_GUARD, replay_cancel.next())
        .await
        .expect("cancel replay timeout")
        .expect("cancel replay item")
        .expect("cancel replay occ");
    assert_eq!(
        replayed_cancel.data["protocol"],
        json!("q_bittorrent"),
        "historical cancellation replay must preserve original protocol after download row deletion"
    );

    replay_cancel.cancel();
    replay_prog.cancel();
    completed_sub.cancel();
    failed_sub.cancel();
    session.close();
    rd_handle.abort();
    qb_handle.abort();
}

#[tokio::test]
async fn imported_profile_original_language_dialect_isolation_and_redacted_indexer_health() {
    let store = Arc::new(Store::connect_memory().await.expect("mem store"));
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx"),
    );

    let uhd_profile = rustarrr_policy::QualityProfile {
        name: "Ultra-HD".to_owned(),
        upgrade_allowed: false,
        cutoff_name: Some("Bluray-2160p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: 0,
        min_upgrade_format_score: 1,
        items: vec![
            rustarrr_policy::QualityProfileItem::leaf("WEBDL-1080p", false),
            rustarrr_policy::QualityProfileItem::leaf("WEBDL-2160p", true),
            rustarrr_policy::QualityProfileItem::leaf("Bluray-2160p", true),
        ],
        format_scores: [("Not the original language".to_owned(), -10_000)]
            .into_iter()
            .collect(),
    };
    store
        .upsert_profile(&rustarrr_store::ProfileRecord {
            id: "radarr:profile:5".to_owned(),
            name: "Ultra-HD".to_owned(),
            kind: DomainMediaKind::Movie,
            cutoff_score: 0,
            upgrade_allowed: false,
            required_subtitle_languages: Vec::new(),
            config: json!({
                "source_app": "radarr",
                "source_id": 5,
                "policy_profile": uhd_profile,
            }),
        })
        .await
        .expect("upsert imported profile");

    let radarr_cf_pack = rustarrr_policy::compile_rule_pack(&rustarrr_policy::RulePackSpec {
        id: "imported_radarr_cfs".to_owned(),
        name: "Imported radarr Custom Formats".to_owned(),
        version: "imported-1".to_owned(),
        dialect: rustarrr_policy::AppDialect::Radarr,
        custom_formats: vec![rustarrr_policy::CustomFormatSpec {
            app: rustarrr_policy::AppDialect::Radarr,
            name: "Not the original language".to_owned(),
            specifications: vec![rustarrr_policy::CfSpecification {
                name: "Not Original".to_owned(),
                implementation: "LanguageSpecification".to_owned(),
                negate: true,
                required: false,
                fields: [("value".to_owned(), json!(-2))].into_iter().collect(),
            }],
        }],
        default_scores: Default::default(),
    })
    .expect("compile radarr cf");
    let sonarr_cf_pack = rustarrr_policy::compile_rule_pack(&rustarrr_policy::RulePackSpec {
        id: "imported_sonarr_cfs".to_owned(),
        name: "Imported sonarr Custom Formats".to_owned(),
        version: "imported-1".to_owned(),
        dialect: rustarrr_policy::AppDialect::Sonarr,
        custom_formats: vec![rustarrr_policy::CustomFormatSpec {
            app: rustarrr_policy::AppDialect::Sonarr,
            name: "Not the original language".to_owned(),
            specifications: vec![rustarrr_policy::CfSpecification {
                name: "Always Match In Sonarr Only".to_owned(),
                implementation: "ReleaseTitleSpecification".to_owned(),
                negate: false,
                required: true,
                fields: [("value".to_owned(), json!("WEB-DL"))]
                    .into_iter()
                    .collect(),
            }],
        }],
        default_scores: Default::default(),
    })
    .expect("compile sonarr cf");
    for pack in [radarr_cf_pack, sonarr_cf_pack] {
        store
            .upsert_rule_pack(&rustarrr_store::RulePackRecord {
                id: pack.id,
                name: pack.name,
                version: pack.version,
                enabled: true,
                rego_source: pack.rego_source,
                updated_at: Utc::now(),
            })
            .await
            .expect("upsert rule pack");
    }

    store
        .upsert_indexer(&IndexerRecord {
            id: "radarr:indexer:1".to_owned(),
            name: "Legacy Proxy Indexer".to_owned(),
            definition: "Torznab".to_owned(),
            enabled: true,
            priority: 25,
            settings: json!({
                "source_app": "radarr",
                "fields": { "apiKey": "[REDACTED]" }
            }),
            backoff_until: None,
            last_error: None,
        })
        .await
        .expect("upsert redacted legacy indexer");
    ctx.sync_indexers_from_store().await;

    let health = ctx.health_get().await.expect("health.get");
    assert!(
        health.healthy,
        "redacted legacy imported Torznab indexers must not break health.get: {:?}",
        health.issues
    );

    let profiles = ctx.profile_list().await.expect("profile.list");
    let uhd = profiles
        .items
        .iter()
        .find(|p| p.profile_id == "radarr:profile:5")
        .expect("imported Ultra-HD profile");
    assert_eq!(uhd.cutoff, "Bluray-2160p");

    ctx.library_add(LibraryAddInput {
        title_id: "radarr:movie:42".to_owned(),
        kind: MediaKind::Movie,
        name: "Orbital Horizon".to_owned(),
        year: Some(2026),
        profile_id: Some("radarr:profile:5".to_owned()),
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add movie");
    store
        .upsert_title_original_language("radarr:movie:42", "English")
        .await
        .expect("set original language");

    ctx.register_indexer(Arc::new(MockIndexer {
        id: "mock-live".to_owned(),
        fail: Arc::new(AtomicBool::new(false)),
        releases: vec![
            IndexerRelease {
                guid: "rel-4k-orig".to_owned(),
                indexer_id: "mock-live".to_owned(),
                title: "Orbital.Horizon.2026.2160p.WEB-DL.DDP5.1.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(20_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: None,
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rel-4k-french-only".to_owned(),
                indexer_id: "mock-live".to_owned(),
                title: "Orbital.Horizon.2026.FRENCH.2160p.WEB-DL.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(20_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: None,
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rel-1080p-disallowed".to_owned(),
                indexer_id: "mock-live".to_owned(),
                title: "Orbital.Horizon.2026.1080p.WEB-DL.H264-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(4_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: None,
                categories: vec![2000],
            },
        ],
    }))
    .await;

    let res = ctx
        .download_releases(DownloadReleasesInput {
            title_id: "radarr:movie:42".to_owned(),
            season: None,
            episode: None,
            include_rejected: Some(true),
        })
        .await
        .expect("download.releases");
    let find_rel = |guid: &str| {
        res.releases
            .iter()
            .find(|r| r.release_guid == guid)
            .expect(guid)
    };
    assert!(
        find_rel("rel-4k-orig").decision.accepted,
        "4K original-language release must be accepted (and not tainted by Sonarr CF pack): {:?}",
        find_rel("rel-4k-orig").decision
    );
    assert_eq!(find_rel("rel-4k-french-only").decision.total_score, -10_000);
    assert!(!find_rel("rel-4k-french-only").decision.accepted);
    assert!(
        find_rel("rel-1080p-disallowed")
            .decision
            .rejections
            .iter()
            .any(|r| r == "quality_not_allowed"),
        "imported Ultra-HD profile must reject disallowed 1080p quality"
    );

    ctx.shutdown().await;
}

#[tokio::test]
async fn title_find_prefers_tvdb_for_series_and_anime() {
    let store = Arc::new(Store::connect_memory().await.expect("mem store"));
    let meta_source = Arc::new(MockMetadataSource {
        matches: vec![
            MetadataMatch {
                kind: DomainMediaKind::Series,
                name: "Starlight Protocol".to_owned(),
                year: Some(2025),
                overview: None,
                external_ids: ExternalIds {
                    tmdb: Some(11111),
                    tvdb: Some(22222),
                    ..ExternalIds::default()
                },
            },
            MetadataMatch {
                kind: DomainMediaKind::Anime,
                name: "Starlight Chronicles".to_owned(),
                year: Some(2025),
                overview: None,
                external_ids: ExternalIds {
                    tmdb: Some(55555),
                    tvdb: Some(66666),
                    anidb: Some(77777),
                    ..ExternalIds::default()
                },
            },
            MetadataMatch {
                kind: DomainMediaKind::Movie,
                name: "Starlight Protocol Film".to_owned(),
                year: Some(2025),
                overview: None,
                external_ids: ExternalIds {
                    tmdb: Some(33333),
                    tvdb: Some(44444),
                    ..ExternalIds::default()
                },
            },
        ],
    });
    let cache = Arc::new(SurrealMetadataCache::new((*store).clone()));
    let router = MetadataRouter::new(
        MetadataRouterConfig::empty()
            .with_sources_for(DomainMediaKind::Series, vec![meta_source.clone()])
            .with_sources_for(DomainMediaKind::Anime, vec![meta_source.clone()])
            .with_sources_for(DomainMediaKind::Movie, vec![meta_source]),
        cache,
    );
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_metadata_router(Arc::new(router)),
    );

    let series_hits = ctx
        .title_find(TitleFindInput {
            query: "Starlight".to_owned(),
            kind: Some(MediaKind::Series),
            year: None,
            limit: Some(5),
        })
        .await
        .expect("series title.find");
    assert_eq!(series_hits.items[0].title_id, "tvdb:22222");

    let anime_hits = ctx
        .title_find(TitleFindInput {
            query: "Starlight".to_owned(),
            kind: Some(MediaKind::Anime),
            year: None,
            limit: Some(5),
        })
        .await
        .expect("anime title.find");
    assert_eq!(anime_hits.items[0].title_id, "tvdb:66666");

    let movie_hits = ctx
        .title_find(TitleFindInput {
            query: "Starlight".to_owned(),
            kind: Some(MediaKind::Movie),
            year: None,
            limit: Some(5),
        })
        .await
        .expect("movie title.find");
    assert_eq!(movie_hits.items[0].title_id, "tmdb:33333");

    ctx.shutdown().await;
}

fn build_single_file_torrent(name: &str, len: usize) -> Vec<u8> {
    let mut out = format!(
        "d4:infod6:lengthi{len}e4:name{}:{name}12:piece lengthi16384e6:pieces20:",
        name.len()
    )
    .into_bytes();
    out.extend_from_slice(&[0u8; 20]);
    out.extend_from_slice(b"ee");
    out
}

fn build_multi_file_torrent(dir_name: &str, files: &[(&str, usize)]) -> Vec<u8> {
    let mut out = b"d4:infod5:filesl".to_vec();
    for (path, len) in files {
        out.extend_from_slice(format!("d6:lengthi{len}e4:pathl").as_bytes());
        for comp in path.split('/') {
            out.extend_from_slice(format!("{}:{comp}", comp.len()).as_bytes());
        }
        out.extend_from_slice(b"ee");
    }
    out.extend_from_slice(
        format!(
            "e4:name{}:{dir_name}12:piece lengthi16384e6:pieces20:",
            dir_name.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&[0u8; 20]);
    out.extend_from_slice(b"ee");
    out
}

#[tokio::test]
async fn mediaprobe_ground_truth_drives_existing_release_upgrades_in_releases_and_grab() {
    let ctx = Arc::new(AppContext::in_memory().await.expect("mem ctx"));
    ctx.seed_native_defaults()
        .await
        .expect("seed native defaults");

    ctx.library_add(LibraryAddInput {
        title_id: "movie-probed-dv".to_owned(),
        kind: MediaKind::Movie,
        name: "Probed Horizon".to_owned(),
        year: Some(2025),
        profile_id: Some("native-media".to_owned()),
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add probed dv movie");

    ctx.store()
        .upsert_media_file(
            &MediaTarget::Title {
                id: "movie-probed-dv".to_owned(),
            },
            &rustarrr_domain::MediaFile {
                id: "mf-probed-dv".to_owned(),
                path: "/media/movies/Probed Horizon (2025)/Probed Horizon (2025).mkv".to_owned(),
                size_bytes: 18_000_000_000,
                crc32: Some(12345),
                jellyfin_item_id: None,
                probe: rustarrr_domain::MediaProbeSummary {
                    container: Some("matroska".to_owned()),
                    video_codec: Some("hevc".to_owned()),
                    width: Some(3840),
                    height: Some(2160),
                    hdr_format: Some("Dolby Vision".to_owned()),
                    duration_secs: Some(7200),
                    audio_streams: vec![rustarrr_domain::AudioStreamInfo {
                        index: 1,
                        codec: "truehd atmos".to_owned(),
                        language: Some("eng".to_owned()),
                        channels: Some(8),
                    }],
                    subtitle_streams: vec![rustarrr_domain::SubtitleStreamInfo {
                        index: 2,
                        codec: "subrip".to_owned(),
                        language: Some("eng".to_owned()),
                        title: Some("English".to_owned()),
                        forced: false,
                        default: true,
                    }],
                },
                imported_at: Utc::now(),
            },
            &["en".to_owned()],
            false,
        )
        .await
        .expect("persist probed dv media file");

    ctx.library_add(LibraryAddInput {
        title_id: "movie-fake-4k".to_owned(),
        kind: MediaKind::Movie,
        name: "Mislabeled File".to_owned(),
        year: Some(2025),
        profile_id: Some("native-media".to_owned()),
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add mislabeled movie");

    ctx.store()
        .upsert_media_file(
            &MediaTarget::Title {
                id: "movie-fake-4k".to_owned(),
            },
            &rustarrr_domain::MediaFile {
                id: "mf-fake-4k".to_owned(),
                path: "/media/movies/Mislabeled.File.2025.2160p.WEB-DL.HDR-GRP.mkv".to_owned(),
                size_bytes: 3_000_000_000,
                crc32: None,
                jellyfin_item_id: None,
                probe: rustarrr_domain::MediaProbeSummary {
                    container: Some("matroska".to_owned()),
                    video_codec: Some("h264".to_owned()),
                    width: Some(1920),
                    height: Some(1080),
                    hdr_format: None,
                    duration_secs: Some(5400),
                    audio_streams: vec![rustarrr_domain::AudioStreamInfo {
                        index: 1,
                        codec: "aac".to_owned(),
                        language: Some("eng".to_owned()),
                        channels: Some(2),
                    }],
                    subtitle_streams: Vec::new(),
                },
                imported_at: Utc::now(),
            },
            &["en".to_owned()],
            false,
        )
        .await
        .expect("persist mislabeled probed file");

    let fail = Arc::new(AtomicBool::new(false));
    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-probe".to_owned(),
        releases: vec![
            IndexerRelease {
                guid: "rel-1080p-downgrade".to_owned(),
                indexer_id: "idx-probe".to_owned(),
                title: "Probed.Horizon.2025.1080p.WEB-DL.H264-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(4_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rel-2160p-sdr".to_owned(),
                indexer_id: "idx-probe".to_owned(),
                title: "Probed.Horizon.2025.2160p.WEB-DL.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(14_000_000_000),
                seeders: Some(30),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rel-2160p-remux-dv".to_owned(),
                indexer_id: "idx-probe".to_owned(),
                title: "Probed.Horizon.2025.2160p.BluRay.REMUX.DV.TrueHD.7.1.Atmos-FraMeSToR"
                    .to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(65_000_000_000),
                seeders: Some(50),
                leechers: Some(5),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rel-fake-4k-upgrade".to_owned(),
                indexer_id: "idx-probe".to_owned(),
                title: "Mislabeled.File.2025.2160p.WEB-DL.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(14_000_000_000),
                seeders: Some(30),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
        ],
        fail: Arc::clone(&fail),
    }))
    .await;

    let listed = ctx
        .download_releases(DownloadReleasesInput {
            title_id: "movie-probed-dv".to_owned(),
            season: None,
            episode: None,
            include_rejected: Some(true),
        })
        .await
        .expect("download_releases probed dv");

    let downgrade = listed
        .releases
        .iter()
        .find(|r| r.release_guid == "rel-1080p-downgrade")
        .expect("1080p candidate");
    assert!(
        !downgrade.decision.accepted,
        "mediaprobe 2160p DV TrueHD Atmos file must reject 1080p downgrade: {:?}",
        downgrade.decision
    );
    let sdr = listed
        .releases
        .iter()
        .find(|r| r.release_guid == "rel-2160p-sdr")
        .expect("2160p sdr candidate");
    assert!(
        !sdr.decision.accepted,
        "mediaprobe 2160p DV TrueHD Atmos file must reject 2160p SDR non-upgrade: {:?}",
        sdr.decision
    );
    let remux_dv = listed
        .releases
        .iter()
        .find(|r| r.release_guid == "rel-2160p-remux-dv")
        .expect("remux dv candidate");
    assert!(
        remux_dv.decision.accepted,
        "higher-scoring Remux Tier 01 DV Atmos must upgrade over probed Bluray-2160p: {:?}",
        remux_dv.decision
    );

    let grab_rejected = ctx
        .download_grab(DownloadGrabInput {
            title_id: "movie-probed-dv".to_owned(),
            release_guid: "rel-2160p-sdr".to_owned(),
            protocol: None,
            force: Some(false),
        })
        .await;
    assert!(
        matches!(
            grab_rejected,
            Err(DownloadGrabFailure::RejectedByPolicy { .. })
        ),
        "download.grab must also enforce mediaprobe existing release upgrade rejection: {grab_rejected:?}"
    );

    let fake_listed = ctx
        .download_releases(DownloadReleasesInput {
            title_id: "movie-fake-4k".to_owned(),
            season: None,
            episode: None,
            include_rejected: Some(true),
        })
        .await
        .expect("download_releases mislabeled 4k");
    let fake_upgrade = fake_listed
        .releases
        .iter()
        .find(|r| r.release_guid == "rel-fake-4k-upgrade")
        .expect("2160p candidate for fake 4k");
    assert!(
        fake_upgrade.decision.accepted,
        "file mislabeled 2160p HDR that mediaprobe reveals is 1080p SDR must accept 2160p upgrade: {:?}",
        fake_upgrade.decision
    );

    ctx.shutdown().await;
}

#[tokio::test]
async fn multi_season_packs_native_anime_and_payload_verification_wire_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    let bt_dir = tmp.path().join("bt");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    std::fs::create_dir_all(&bt_dir).expect("bt");

    let malware_bytes = build_multi_file_torrent(
        "Fake.Release",
        &[("Movie.2026.mkv", 1_000_000), ("CodecSetup.exe", 4096)],
    );
    let bad_pack_bytes = build_single_file_torrent("Only.One.Episode.mkv", 500_000_000);

    let rd_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rd_hits_srv = Arc::clone(&rd_hits);
    let malware_srv = malware_bytes.clone();
    let bad_pack_srv = bad_pack_bytes.clone();
    let router = Router::new()
        .route(
            "/malware.torrent",
            get(move || {
                let bytes = malware_srv.clone();
                async move { (StatusCode::OK, bytes) }
            }),
        )
        .route(
            "/bad-pack.torrent",
            get(move || {
                let bytes = bad_pack_srv.clone();
                async move { (StatusCode::OK, bytes) }
            }),
        )
        .route(
            "/torrents/addTorrent",
            axum::routing::put(move || {
                let hits = Arc::clone(&rd_hits_srv);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::CREATED,
                        Json(json!({ "id": "rd-unexpected", "uri": "" })),
                    )
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let rd_client = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("test-token", &dl_root)
                .with_base_url(format!("http://{addr}"))
                .with_allow_insecure_http_for_tests(true),
        )
        .expect("rd client"),
    );
    let bt_client = Arc::new(
        rustarrr_download::BitTorrentClient::new(
            rustarrr_download::BitTorrentConfig::new(&bt_dir)
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true),
        )
        .await
        .expect("bt client"),
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((*store).clone(), &dl_root)
            .with_real_debrid(Arc::clone(&rd_client))
            .with_bittorrent(Arc::clone(&bt_client)),
    );
    let mut clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    clients.insert(DomainProtocol::RealDebrid, rd_client);
    clients.insert(DomainProtocol::BitTorrent, bt_client);

    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_import_roots(ImportRoots::new(
                vec![lib_root.clone()],
                vec![dl_root.clone()],
            ))
            .with_download_backend(Arc::clone(&orch), clients),
    );
    ctx.seed_native_defaults()
        .await
        .expect("seed native defaults");

    ctx.policy_set(PolicySetInput {
        policy_id: "native_seadex_anime".to_owned(),
        name: "Native SeaDex Anime".to_owned(),
        kind: PolicyKind::Scoring,
        rego_source: "builtin:native_seadex_anime".to_owned(),
        enabled: true,
    })
    .await
    .expect("policy.set builtin preset");

    ctx.library_add(LibraryAddInput {
        title_id: "anime-multi".to_owned(),
        kind: MediaKind::Anime,
        name: "Chronicle Blade".to_owned(),
        year: Some(2025),
        profile_id: Some("native-anime".to_owned()),
        seasons: Some(vec![1, 2, 3]),
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .expect("add anime");

    for s in 1..=3u32 {
        let season_id = format!("anime-multi-s{s:02}");
        for ep in 1..=4u32 {
            let ep_id = format!("anime-multi-s{s:02}e{ep:02}");
            store
                .upsert_episode(
                    &season_id,
                    &Episode {
                        id: ep_id.clone(),
                        title_id: "anime-multi".to_owned(),
                        season_number: s,
                        episode_number: ep,
                        absolute_number: Some((s - 1) * 4 + ep),
                        name: Some(format!("Ep {ep}")),
                        air_date: chrono::NaiveDate::from_ymd_opt(2025, s, ep),
                        monitored: true,
                        canon_status: DomainCanonStatus::Canon,
                    },
                )
                .await
                .expect("upsert ep");
            if s == 1 {
                store
                    .upsert_media_file(
                        &MediaTarget::Episode { id: ep_id.clone() },
                        &rustarrr_domain::MediaFile {
                            id: format!("mf-{ep_id}"),
                            path: format!("/media/anime/Chronicle Blade/Season 01/S01E{ep:02}.mkv"),
                            size_bytes: 1_200_000_000,
                            crc32: None,
                            jellyfin_item_id: None,
                            probe: Default::default(),
                            imported_at: Utc::now(),
                        },
                        &["en".to_owned()],
                        true,
                    )
                    .await
                    .expect("mark s1 owned");
            }
        }
    }

    let fail = Arc::new(AtomicBool::new(false));
    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-anime".to_owned(),
        releases: vec![
            IndexerRelease {
                guid: "pack-s2-s3".to_owned(),
                indexer_id: "idx-anime".to_owned(),
                title: "[SubsPlease] Chronicle Blade S02-S03 (1080p)".to_owned(),
                download_url: Some(format!("http://{addr}/bad-pack.torrent")),
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(12_000_000_000),
                seeders: Some(40),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![5070],
            },
            IndexerRelease {
                guid: "pack-s1-s3-unwanted".to_owned(),
                indexer_id: "idx-anime".to_owned(),
                title: "[SubsPlease] Chronicle Blade S01-S03 (1080p)".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(18_000_000_000),
                seeders: Some(40),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![5070],
            },
            IndexerRelease {
                guid: "unknown-src-ep".to_owned(),
                indexer_id: "idx-anime".to_owned(),
                title: "[RandomGroup] Chronicle Blade - S02E01 (1080p).mkv".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(1_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![5070],
            },
            IndexerRelease {
                guid: "jpsub-ep".to_owned(),
                indexer_id: "idx-anime".to_owned(),
                title: "[SubsPlease] Chronicle Blade - S02E01 (1080p) Japanese Sub.mkv".to_owned(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(1_000_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![5070],
            },
            IndexerRelease {
                guid: "malware-ep".to_owned(),
                indexer_id: "idx-anime".to_owned(),
                title: "[SubsPlease] Chronicle Blade - S02E01 (1080p).mkv".to_owned(),
                download_url: Some(format!("http://{addr}/malware.torrent")),
                magnet_uri: None,
                info_hash: None,
                size_bytes: Some(1_000_000_000),
                seeders: Some(50),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![5070],
            },
        ],
        fail,
    }))
    .await;

    let listed = ctx
        .download_releases(DownloadReleasesInput {
            title_id: "anime-multi".to_owned(),
            season: None,
            episode: None,
            include_rejected: Some(true),
        })
        .await
        .expect("list anime releases");

    let by_guid = |guid: &str| {
        listed
            .releases
            .iter()
            .find(|r| r.release_guid == guid)
            .unwrap_or_else(|| panic!("missing {guid}"))
    };
    assert!(
        by_guid("pack-s2-s3").decision.accepted,
        "S02-S03 pack should match wanted seasons [2, 3]: {:?}",
        by_guid("pack-s2-s3").decision
    );
    assert!(
        by_guid("pack-s1-s3-unwanted")
            .decision
            .rejections
            .contains(&"pack_contains_unwanted_seasons".to_owned()),
        "S01-S03 pack must reject because S01 is already owned: {:?}",
        by_guid("pack-s1-s3-unwanted").decision
    );
    assert!(
        by_guid("unknown-src-ep")
            .decision
            .rejections
            .contains(&"quality_not_allowed".to_owned()),
        "untrusted resolution-only anime group must stay unknown: {:?}",
        by_guid("unknown-src-ep").decision
    );
    assert!(
        by_guid("jpsub-ep")
            .decision
            .rejections
            .contains(&"japanese_sub_only".to_owned()),
        "Japanese Sub release must be rejected by clean Rego custom_rejections: {:?}",
        by_guid("jpsub-ep").decision
    );

    let malware_grab = ctx
        .download_grab(DownloadGrabInput {
            title_id: "anime-multi".to_owned(),
            release_guid: "malware-ep".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await
        .expect("grab returns failed state on InvalidPayload");
    assert_eq!(
        malware_grab.state,
        rustarrr_app::schema::DownloadState::Failed
    );
    assert_eq!(
        malware_grab.protocol,
        DownloadProtocol::RealDebrid,
        "InvalidPayload must never reroute RD -> BitTorrent"
    );

    let bad_pack_grab = ctx
        .download_grab(DownloadGrabInput {
            title_id: "anime-multi".to_owned(),
            release_guid: "pack-s2-s3".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await
        .expect("grab returns failed state on season pack mismatch");
    assert_eq!(
        bad_pack_grab.state,
        rustarrr_app::schema::DownloadState::Failed
    );
    assert_eq!(bad_pack_grab.protocol, DownloadProtocol::RealDebrid);
    assert_eq!(
        rd_hits.load(Ordering::SeqCst),
        0,
        "invalid payloads must be rejected pre-download before submitting to Real-Debrid"
    );

    let multifile_dir = dl_root.join("Chronicle.Blade.S02E02.1080p");
    std::fs::create_dir_all(multifile_dir.join("Sample")).expect("sample dir");
    std::fs::write(multifile_dir.join("Sample/sample.mkv"), b"").expect("0-byte sample");
    std::fs::write(multifile_dir.join("README.nfo"), b"").expect("0-byte nfo");
    std::fs::write(
        multifile_dir.join("Chronicle.Blade.S02E02.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("real mkv");

    let imported = ctx
        .library_import(LibraryImportInput {
            title_id: "anime-multi".to_owned(),
            source_path: multifile_dir.to_string_lossy().into_owned(),
            season: Some(2),
            episode: Some(2),
            hardlink: Some(false),
        })
        .await
        .expect("library.import must resolve non-zero video inside multi-file BT folder");
    assert!(imported.crc32.is_some());
    assert!(imported.destination_path.contains("Season 02"));

    srv_handle.abort();
    ctx.shutdown().await;
}

#[tokio::test]
async fn anilist_first_anime_title_find_prefers_anilist_id_and_preserves_cross_ids() {
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let meta_source = Arc::new(MockMetadataSource {
        matches: vec![MetadataMatch {
            kind: DomainMediaKind::Anime,
            name: "Frieren: Beyond Journey's End".to_owned(),
            year: Some(2023),
            overview: None,
            external_ids: ExternalIds {
                anilist: Some(154587),
                mal: Some(52991),
                tvdb: Some(424536),
                tmdb: Some(209867),
                ..ExternalIds::default()
            },
        }],
    });
    let cache = Arc::new(SurrealMetadataCache::new((*store).clone()));
    let router = MetadataRouter::new(
        MetadataRouterConfig::empty().with_sources_for(DomainMediaKind::Anime, vec![meta_source]),
        cache,
    );
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_metadata_router(Arc::new(router)),
    );

    let hits = ctx
        .title_find(TitleFindInput {
            query: "Frieren".to_owned(),
            kind: Some(MediaKind::Anime),
            year: None,
            limit: Some(5),
        })
        .await
        .expect("anime find");
    assert_eq!(hits.items[0].title_id, "anilist:154587");
    assert_eq!(hits.items[0].external_ids.anilist, Some(154587));
    assert_eq!(hits.items[0].external_ids.tvdb, Some(424536));
    assert_eq!(hits.items[0].external_ids.mal, Some(52991));

    ctx.shutdown().await;
}

#[tokio::test]
async fn directory_import_never_replaces_wrong_episode_when_target_is_zero_byte_placeholder() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    let pack_dir = dl_root.join("Show.S01.1080p");
    std::fs::create_dir_all(&pack_dir).expect("mkdir pack");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    std::fs::write(pack_dir.join("Show.S01E01.1080p.WEB-DL-GRP.mkv"), b"").expect("placeholder e1");
    std::fs::write(
        pack_dir.join("Show.S01E02.1080p.WEB-DL-GRP.mkv"),
        b"not-empty-episode-two-payload",
    )
    .expect("real e2");

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_import_roots(roots),
    );
    ctx.library_add(LibraryAddInput {
        title_id: "tvdb:99001".to_owned(),
        kind: MediaKind::Series,
        name: "Placeholder Guard Show".to_owned(),
        year: Some(2025),
        profile_id: None,
        monitored: Some(true),
        seasons: None,
        search_now: None,
    })
    .await
    .expect("add series");

    let err = ctx
        .library_import(LibraryImportInput {
            title_id: "tvdb:99001".to_owned(),
            source_path: pack_dir.to_string_lossy().into_owned(),
            season: Some(1),
            episode: Some(1),
            hardlink: Some(false),
        })
        .await
        .expect_err("importing S01E01 when only S01E02 is non-empty must fail");
    assert!(
        format!("{err:?}").contains("S01E01"),
        "expected S01E01 mismatch error, got {err:?}"
    );

    ctx.shutdown().await;
}

#[tokio::test]
async fn native_profile_edits_release_provenance_and_embedded_subtitles_affect_policy() {
    use rustarrr_app::engines::{
        ReleaseEvalContext, build_scoring_engine_for_profile, derive_existing_release,
        evaluate_release_for_title_with_context, profile_record_to_effective_profile,
        recorded_release_title_for_media_file,
    };
    use rustarrr_domain::{
        AudioStreamInfo, MediaFile, MediaProbeSummary, QualitySource, SubtitleStreamInfo,
    };

    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    std::fs::create_dir_all(&dl_root).expect("mkdir dl");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    let src_file = dl_root.join("Origin.Film.2025.1080p.BluRay.x264-KeepGrp.mkv");
    std::fs::write(&src_file, build_test_mkv()).expect("write src");

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let roots = ImportRoots::new(vec![lib_root.clone()], vec![dl_root.clone()]);
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), false)
            .await
            .expect("ctx")
            .with_import_roots(roots),
    );
    ctx.seed_native_defaults().await.expect("seed native");

    let updated = ctx
        .profile_set(ProfileSetInput {
            profile_id: "native-media".to_owned(),
            name: "Native Media Locked".to_owned(),
            cutoff: "Bluray-1080p".to_owned(),
            upgrade_allowed: false,
            min_custom_format_score: 500,
            wanted_subtitle_languages: vec!["en".to_owned()],
        })
        .await
        .expect("profile_set");
    assert!(!updated.profile.upgrade_allowed);

    let saved_profile = store
        .get_profile("native-media")
        .await
        .expect("get profile")
        .expect("native-media exists");
    let eff = profile_record_to_effective_profile(&saved_profile, DomainMediaKind::Movie);
    assert!(!eff.policy_profile().upgrade_allowed);
    assert_eq!(eff.policy_profile().min_format_score, 500);
    assert_eq!(
        eff.policy_profile().cutoff_name.as_deref(),
        Some("Bluray-1080p")
    );

    ctx.library_add(LibraryAddInput {
        title_id: "tmdb:77001".to_owned(),
        kind: MediaKind::Movie,
        name: "Origin Film".to_owned(),
        year: Some(2025),
        profile_id: Some("native-media".to_owned()),
        monitored: Some(true),
        seasons: None,
        search_now: None,
    })
    .await
    .expect("add movie");

    ctx.library_import(LibraryImportInput {
        title_id: "tmdb:77001".to_owned(),
        source_path: src_file.to_string_lossy().into_owned(),
        season: None,
        episode: None,
        hardlink: Some(false),
    })
    .await
    .expect("import movie");

    let mfs = store
        .list_media_files_for_title("tmdb:77001")
        .await
        .expect("list media files");
    let history = store
        .list_history_for_title("tmdb:77001", 50)
        .await
        .expect("list history");
    let recorded = recorded_release_title_for_media_file(&mfs[0], &history);
    assert_eq!(
        recorded,
        Some("Origin.Film.2025.1080p.BluRay.x264-KeepGrp.mkv")
    );

    let sub_rego = r#"package rustarrr.rules
import rego.v1

rule_scores contains {"rule_name": "Has Embedded Thai Sub", "score": 300} if {
    "thai" in input.release.embedded_subtitle_languages
}

custom_rejections contains "existing_already_has_thai_sub" if {
    input.existing != null
    "thai" in input.existing.embedded_subtitle_languages
}
"#;
    ctx.policy_set(PolicySetInput {
        policy_id: "embedded_sub_rule".to_owned(),
        name: "Embedded Sub Rule".to_owned(),
        kind: PolicyKind::Scoring,
        rego_source: sub_rego.to_owned(),
        enabled: true,
    })
    .await
    .expect("policy_set");

    let packs = store.list_rule_packs().await.expect("packs");
    let engine = build_scoring_engine_for_profile(&eff, DomainMediaKind::Movie, &packs)
        .expect("build engine");

    let mut probed_mf = mfs[0].file.clone();
    probed_mf.probe = MediaProbeSummary {
        container: Some("matroska".to_owned()),
        video_codec: Some("h264".to_owned()),
        width: Some(1920),
        height: Some(1080),
        hdr_format: None,
        duration_secs: Some(6000),
        audio_streams: vec![AudioStreamInfo {
            index: 1,
            codec: "aac".to_owned(),
            language: Some("eng".to_owned()),
            channels: Some(2),
        }],
        subtitle_streams: vec![SubtitleStreamInfo {
            index: 2,
            codec: "subrip".to_owned(),
            language: Some("tha".to_owned()),
            title: Some("Thai".to_owned()),
            forced: false,
            default: true,
        }],
    };

    let derived_with_prov = derive_existing_release(
        &engine,
        &eff,
        DomainMediaKind::Movie,
        &probed_mf,
        Some("English"),
        recorded,
    )
    .expect("derive with provenance");
    assert_eq!(derived_with_prov.release_group.as_deref(), Some("KeepGrp"));
    assert_eq!(
        derived_with_prov.parsed.quality.source,
        QualitySource::Bluray
    );
    assert_eq!(
        derived_with_prov.existing.embedded_subtitle_languages,
        vec!["Thai".to_owned()]
    );

    let unknown_source_file = MediaFile {
        path: "/library/Mystery (2025)/Mystery (2025).mkv".to_owned(),
        ..probed_mf.clone()
    };
    let derived_no_prov = derive_existing_release(
        &engine,
        &eff,
        DomainMediaKind::Movie,
        &unknown_source_file,
        Some("English"),
        None,
    )
    .expect("derive without provenance");
    assert_eq!(
        derived_no_prov.parsed.quality.source,
        QualitySource::Unknown,
        "lossy-audio file without provenance must stay QualitySource::Unknown, not fabricate WebDl"
    );

    let title = store
        .get_title("tmdb:77001")
        .await
        .expect("get title")
        .expect("title");
    let (_, cand_dec) = evaluate_release_for_title_with_context(
        &engine,
        &eff,
        &title,
        &[],
        &ReleaseEvalContext {
            release_title: "Origin.Film.2025.2160p.WEB-DL.DV.H265-NTb",
            size_bytes: Some(15_000_000_000),
            original_language: Some("English"),
            existing: Some(&derived_with_prov),
            wanted_seasons: &[],
        },
    )
    .expect("eval candidate");
    assert!(!cand_dec.accepted);
    assert!(
        cand_dec
            .rejections
            .iter()
            .any(|r| r == "upgrades_not_allowed"),
        "profile_set upgrade_allowed=false must block upgrades: {:?}",
        cand_dec.rejections
    );
    assert!(
        cand_dec
            .rejections
            .iter()
            .any(|r| r == "existing_already_has_thai_sub"),
        "embedded subtitle ground truth must reach policy evaluation: {:?}",
        cand_dec.rejections
    );

    let base_time = Utc::now();
    for i in 0..250u32 {
        store
            .upsert_history_entry(&rustarrr_store::HistoryEntryRecord {
                id: format!("noise:event:{i}"),
                source_app: "rustarrr".to_owned(),
                source_id: format!("noise:{i}"),
                event_type: "subtitle.verified".to_owned(),
                title_id: Some("tmdb:77001".to_owned()),
                episode_id: None,
                source_title: None,
                quality: None,
                languages: Vec::new(),
                custom_format_score: None,
                download_id: None,
                occurred_at: base_time + chrono::Duration::seconds(i64::from(i) + 10),
                payload: serde_json::json!({}),
            })
            .await
            .expect("insert noise history");
    }
    let provenance_history = store
        .list_provenance_history_for_title("tmdb:77001")
        .await
        .expect("list provenance history");
    assert_eq!(
        recorded_release_title_for_media_file(&mfs[0], &provenance_history),
        Some("Origin.Film.2025.1080p.BluRay.x264-KeepGrp.mkv"),
        "provenance must survive beyond 200 later title history events"
    );

    let anime_profile_rec = store
        .get_profile("native-anime")
        .await
        .expect("get native-anime")
        .expect("native-anime exists");
    let anime_eff = profile_record_to_effective_profile(&anime_profile_rec, DomainMediaKind::Anime);
    let anime_engine = build_scoring_engine_for_profile(&anime_eff, DomainMediaKind::Anime, &packs)
        .expect("build anime engine");
    let subsplease_existing_mf = MediaFile {
        id: "mf-subsplease-ep1".to_owned(),
        path: "/library/Anime Hero/Season 01/Anime Hero - S01E01.mkv".to_owned(),
        size_bytes: 1_200_000_000,
        crc32: None,
        jellyfin_item_id: None,
        probe: MediaProbeSummary {
            container: Some("matroska".to_owned()),
            video_codec: Some("h264".to_owned()),
            width: Some(1920),
            height: Some(1080),
            hdr_format: None,
            duration_secs: Some(1440),
            audio_streams: vec![AudioStreamInfo {
                index: 1,
                codec: "aac".to_owned(),
                language: Some("jpn".to_owned()),
                channels: Some(2),
            }],
            subtitle_streams: Vec::new(),
        },
        imported_at: base_time,
    };
    let derived_subsplease = derive_existing_release(
        &anime_engine,
        &anime_eff,
        DomainMediaKind::Anime,
        &subsplease_existing_mf,
        Some("Japanese"),
        Some("[SubsPlease] Anime Hero - 01 (1080p).mkv"),
    )
    .expect("derive subsplease existing");
    assert_eq!(
        derived_subsplease.existing.quality_name, "webdl-1080p",
        "Rego source_overrides must be reflected in derived ExistingRelease quality_name"
    );
    assert_eq!(
        derived_subsplease.release_group.as_deref(),
        Some("SubsPlease")
    );

    let anime_title = rustarrr_domain::Title {
        id: "anilist:88001".to_owned(),
        kind: DomainMediaKind::Anime,
        name: "Anime Hero".to_owned(),
        sort_name: "anime hero".to_owned(),
        year: Some(2025),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        monitored: true,
        profile_id: Some("native-anime".to_owned()),
        root_path: None,
        aired_episode_count: None,
        added_at: base_time,
    };
    let (_, same_group_v2) = evaluate_release_for_title_with_context(
        &anime_engine,
        &anime_eff,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Anime Hero - 01v2 (1080p).mkv",
            size_bytes: Some(1_200_000_000),
            original_language: Some("Japanese"),
            existing: Some(&derived_subsplease),
            wanted_seasons: &[],
        },
    )
    .expect("eval same group v2");
    assert!(
        same_group_v2.accepted,
        "same-group v2 PROPER must be accepted at equal rank: {:?}",
        same_group_v2.rejections
    );

    let (_, other_group_proper) = evaluate_release_for_title_with_context(
        &anime_engine,
        &anime_eff,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[Erai-raws] Anime Hero - 01v2 (1080p).mkv",
            size_bytes: Some(1_200_000_000),
            original_language: Some("Japanese"),
            existing: Some(&derived_subsplease),
            wanted_seasons: &[],
        },
    )
    .expect("eval other group v2");
    assert!(
        !other_group_proper.accepted,
        "different-group equal-score PROPER must be rejected under SameGroupOrHigherScore"
    );

    ctx.shutdown().await;
}

#[tokio::test]
async fn sync_indexers_from_store_hydrates_concurrently_without_holding_lock() {
    use tokio::sync::{Barrier, Notify};

    let arrived = Arc::new(Barrier::new(3));
    let release = Arc::new(Notify::new());
    let def_fetches: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let arrived_srv = Arc::clone(&arrived);
    let release_srv = Arc::clone(&release);
    let fetches_srv = Arc::clone(&def_fetches);
    let router = Router::new()
        .route(
            "/defs/{file}",
            get(move |AxumPath(file): AxumPath<String>| {
                let arrived = Arc::clone(&arrived_srv);
                let release = Arc::clone(&release_srv);
                let fetches = Arc::clone(&fetches_srv);
                async move {
                    fetches.lock().await.push(file.clone());
                    if file == "missing_def.yml" {
                        return (StatusCode::NOT_FOUND, "not found".to_owned());
                    }
                    let id = file.trim_end_matches(".yml");
                    let released = release.notified();
                    arrived.wait().await;
                    released.await;
                    let yaml = format!(
                        r#"
id: {id}
name: Tracker {id}
links:
  - http://{addr}/site/{id}/
caps:
  categorymappings:
    - {{id: 1, cat: Movies}}
  modes:
    search: [q]
search:
  paths:
    - path: search
  rows:
    selector: tr.row
  fields:
    title:
      selector: td.title
    category:
      text: 1
    magnet:
      selector: a.mag
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#
                    );
                    (StatusCode::OK, yaml)
                }
            }),
        )
        .route(
            "/site/{id}/search",
            get(|AxumPath(id): AxumPath<String>| async move {
                format!(
                    r#"<table><tr class="row">
                        <td class="title">Concurrent.Film.2026.1080p-{id}</td>
                        <td><a class="mag" href="magnet:?xt=urn:btih:1111111111111111111111111111111111111111">m</a></td>
                        <td class="size">1.2 GB</td>
                        <td class="seed">42</td>
                    </tr></table>"#
                )
            }),
        );

    let server_cancel = CancellationToken::new();
    let srv_cancel = server_cancel.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move { srv_cancel.cancelled().await })
            .await
            .expect("serve");
    });

    let tmp = TempDir::new().expect("tempdir");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx");
    let loader = rustarrr_indexers::DefinitionLoader::with_base_urls(
        vec![format!("http://{addr}/defs")],
        Some(tmp.path().join("cardigann-cache")),
        Duration::from_secs(5),
    )
    .expect("loader");
    ctx.set_definition_loader(loader).await;

    let backoff_until = Utc::now() + chrono::Duration::minutes(10);
    store
        .upsert_indexer(&IndexerRecord {
            id: "idx-slow-a".to_owned(),
            name: "Slow A".to_owned(),
            definition: "slow_a".to_owned(),
            enabled: true,
            priority: 10,
            settings: json!({}),
            backoff_until: Some(backoff_until),
            last_error: Some("rate limited".to_owned()),
        })
        .await
        .expect("upsert slow_a");
    store
        .upsert_indexer(&IndexerRecord {
            id: "idx-slow-b".to_owned(),
            name: "Slow B".to_owned(),
            definition: "slow_b".to_owned(),
            enabled: true,
            priority: 10,
            settings: json!({}),
            backoff_until: None,
            last_error: None,
        })
        .await
        .expect("upsert slow_b");
    store
        .upsert_indexer(&IndexerRecord {
            id: "idx-missing".to_owned(),
            name: "Missing Def".to_owned(),
            definition: "missing_def".to_owned(),
            enabled: true,
            priority: 25,
            settings: json!({}),
            backoff_until: None,
            last_error: None,
        })
        .await
        .expect("upsert missing");

    let sync_ctx = ctx.clone();
    let sync_handle = tokio::spawn(async move {
        sync_ctx.sync_indexers_from_store().await;
    });

    tokio::time::timeout(Duration::from_secs(5), arrived.wait())
        .await
        .expect("both Cardigann definitions must be fetched concurrently");

    let health_mid_sync = tokio::time::timeout(Duration::from_secs(2), ctx.health_get())
        .await
        .expect("health_get must not block while sync_indexers_from_store awaits I/O")
        .expect("health_get ok");
    assert!(
        health_mid_sync
            .issues
            .iter()
            .any(|i| i.component == "indexer:idx-slow-a" && i.cause.contains("rate limited")),
        "mid-sync health_get must reflect store backoff without waiting for write lock: {:?}",
        health_mid_sync.issues
    );

    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), sync_handle)
        .await
        .expect("sync finishes promptly")
        .expect("sync task ok");

    let health = ctx.health_get().await.expect("health after sync");
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component == "indexer:idx-missing"),
        "missing definition must record startup warning: {:?}",
        health.issues
    );
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component == "indexer:idx-slow-a" && i.cause.contains("rate limited")),
        "persisted backoff must be seeded for concurrently hydrated indexer: {:?}",
        health.issues
    );

    let search = ctx
        .indexer_search(IndexerSearchInput {
            query: "Concurrent".to_owned(),
            indexer_ids: Some(vec!["idx-slow-b".to_owned()]),
            categories: None,
            limit: Some(10),
        })
        .await
        .expect("search slow_b");
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].title, "Concurrent.Film.2026.1080p-slow_b");

    let backed_off_search = ctx
        .indexer_search(IndexerSearchInput {
            query: "Concurrent".to_owned(),
            indexer_ids: Some(vec!["idx-slow-a".to_owned()]),
            categories: None,
            limit: Some(10),
        })
        .await;
    assert!(
        matches!(
            backed_off_search,
            Err(rustarrr_app::schema::IndexerSearchFailure::IndexerUnavailable { ref message })
                if message.contains("rate limited")
        ),
        "seeded backoff on slow_a must fail search with persisted error: {backed_off_search:?}"
    );

    def_fetches.lock().await.clear();
    ctx.sync_indexers_from_store().await;
    let resync_fetches = def_fetches.lock().await.clone();
    assert_eq!(
        resync_fetches,
        vec!["missing_def.yml".to_owned()],
        "resync must only retry unhydrated definitions and never re-fetch slow_a or slow_b"
    );

    server_cancel.cancel();
    let _ = srv_task.await;
    ctx.shutdown().await;
}
