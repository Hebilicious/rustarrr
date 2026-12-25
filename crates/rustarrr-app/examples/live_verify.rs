use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acid_cat_core::capnp::{CapnpMode, DialOptions, dial};
use acid_cat_core::http::HttpClient;
use acid_cat_core::{Outcome, Session, SubscribeOptions};
use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::routing::{delete, post, put};
use axum::{Json, Router};
use chrono::{NaiveDate, Utc};
use reqwest::Client;
use rustarrr_app::engines::{
    ReleaseEvalContext, build_scoring_engine, build_unified_scoring_engine,
    default_native_anime_profile_record, default_native_media_profile_record,
    default_native_rule_packs, derive_existing_release, evaluate_release_for_title_with_context,
    profile_record_to_effective_profile, profile_record_to_policy_profile,
};
use rustarrr_app::scheduler::run_aired_episode_check_once;
use rustarrr_app::schema::{
    LibraryAddInput, LibraryImportInput, LibraryRemoveInput, MediaKind, ProfileSetInput,
    SubtitleCheckInput, SubtitleGetInput, SubtitleSyncInput, SubtitleSyncMode,
};
use rustarrr_app::shadow::{
    LegacyAction, LegacyDecision, ShadowAppScope, ShadowCycleConfig, build_shadow_diff_report,
};
use rustarrr_app::surfaces::{TARGET_API, run_daemon_serve};
use rustarrr_app::{
    AppContext, AppEndpointConfig, AuthContext, RustarrrConfig, SCOPE_ADMIN, SCOPE_MEDIA_READ,
    SCOPE_MEDIA_WRITE, build_app, render_config_schema, run_shadow_cycle,
};
use rustarrr_domain::{
    AudioStreamInfo, CanonStatus, DownloadClient, DownloadProtocol as DomainProtocol,
    DownloadRequest, Episode, EpisodeMetadata, ExternalIds, Indexer, IndexerRelease, MediaFile,
    MediaKind as DomainMediaKind, MediaProbeSummary, QualitySource, Season, Title, TitleMetadata,
};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadFailureCause, DownloadOrchestrator,
    OrchestratorState, PayloadExpectation, PlayEntryRecord, PlaysCacheManager, RealDebridClient,
    RealDebridConfig, StartDownloadSpec,
};
use rustarrr_import::{ImportRoots, JellyfinClient, JellyfinConfig, probe_file};
use rustarrr_indexers::{BackoffPolicy, IndexerManager, TorznabConfig, TorznabIndexer};
use rustarrr_meta::evaluate_aired_guard;
use rustarrr_parse::parse_release;
use rustarrr_policy::{AppDialect, ExistingRelease, ReleaseEvaluationInput, ScoringEngine};
use rustarrr_store::{MediaTarget, ProfileRecord, Store};
use rustarrr_subtitles::{
    GuardConfig, decode_and_repair_subtitle, embedded::is_text_subtitle_codec,
    extract_embedded_subtitle, parse_subtitles, verify_script_share,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveReleasesFile {
    radarr: Vec<ReleaseBatch>,
    sonarr: Vec<ReleaseBatch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExistingFileInfo {
    quality_name: String,
    #[serde(default)]
    cf_score: i32,
    #[serde(default)]
    proper: bool,
    #[serde(default)]
    repack: bool,
    #[serde(default)]
    real: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseBatch {
    #[serde(default)]
    series_type: Option<String>,
    quality_profile_id: i64,
    original_language: String,
    #[serde(default)]
    existing: Option<ExistingFileInfo>,
    releases: Vec<LiveReleaseItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveReleaseItem {
    title: String,
    size: u64,
    quality: String,
    custom_formats: Vec<String>,
    custom_format_score: i32,
    rejections: Vec<String>,
    approved: bool,
}

fn synthetic_single_file_torrent_bytes() -> Vec<u8> {
    let mut out = Vec::from(
        b"d4:infod6:lengthi1024e4:name11:sandbox.mkv12:piece lengthi16384e6:pieces20:" as &[u8],
    );
    out.extend_from_slice(&[0u8; 20]);
    out.extend_from_slice(b"ee");
    out
}

fn is_quality_rejection(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("not wanted in profile") || lower.contains("quality not wanted")
}

fn is_cf_score_rejection(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    (lower.contains("custom format score") || lower.contains("custom formats"))
        && lower.contains("below")
}

fn is_cutoff_or_upgrade_rejection(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("existing file meets cutoff")
        || lower.contains("existing file on disk")
        || lower.contains("not an upgrade")
        || lower.contains("not a custom format upgrade")
        || lower.contains("upgrades are not allowed")
}

fn is_unmatched_title_rejection(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("unknown movie") || lower.contains("unknown series")
}

async fn cmd_release_parity(releases_path: &Path, db_path: &Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(releases_path).map_err(|_| "failed reading releases json")?;
    let data: LiveReleasesFile =
        serde_json::from_str(&raw).map_err(|e| format!("parse releases json: {e}"))?;

    let store = Store::connect_surrealkv(db_path)
        .await
        .map_err(|e| format!("open store: {e}"))?;
    let profiles: HashMap<String, ProfileRecord> = store
        .list_profiles()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let packs = store.list_rule_packs().await.map_err(|e| e.to_string())?;
    let radarr_engine = build_scoring_engine(AppDialect::Radarr, &packs)?;
    let sonarr_engine = build_scoring_engine(AppDialect::Sonarr, &packs)?;

    let radarr_summary = evaluate_release_batches(
        AppDialect::Radarr,
        "radarr",
        &radarr_engine,
        &profiles,
        &data.radarr,
    )?;
    let sonarr_summary = evaluate_release_batches(
        AppDialect::Sonarr,
        "sonarr",
        &sonarr_engine,
        &profiles,
        &data.sonarr,
    )?;

    let meta = TitleMetadata {
        kind: DomainMediaKind::Anime,
        name: "Synthetic Seasonal Anime".to_owned(),
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        aired_episode_count: Some(8),
        episodes: (1..=8)
            .map(|ep| EpisodeMetadata {
                season_number: 2,
                episode_number: ep,
                absolute_number: Some(170 + ep),
                name: Some(format!("Ep {ep}")),
                air_date: NaiveDate::from_ymd_opt(2026, 10, ep),
                canon_status: CanonStatus::Canon,
            })
            .collect(),
    };
    let future_ep = parse_release(
        "Synthetic.Seasonal.Anime.S02E09.1080p.WEB-DL-GRP",
        DomainMediaKind::Anime,
    );
    let aired_ep = parse_release(
        "Synthetic.Seasonal.Anime.S02E08.1080p.WEB-DL-GRP",
        DomainMediaKind::Anime,
    );
    let guard_future = evaluate_aired_guard(&future_ep, &meta, None, Utc::now());
    let guard_aired = evaluate_aired_guard(&aired_ep, &meta, None, Utc::now());

    let out = json!({
        "radarr": radarr_summary,
        "sonarr": sonarr_summary,
        "syntheticAiredGuard": {
            "unairedRejected": !guard_future.allowed,
            "airedAllowed": guard_aired.allowed,
            "futureRejections": guard_future.rejections,
        }
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    let _ = store.shutdown().await;
    Ok(())
}

fn evaluate_release_batches(
    dialect: AppDialect,
    app_name: &str,
    engine: &ScoringEngine,
    profiles: &HashMap<String, ProfileRecord>,
    batches: &[ReleaseBatch],
) -> Result<Value, String> {
    let mut total = 0u64;
    let mut matched_title_total = 0u64;
    let mut approval_domain_total = 0u64;
    let mut quality_ok = 0u64;
    let mut cf_ok = 0u64;
    let mut score_ok = 0u64;
    let mut policy_rej_ok = 0u64;
    let mut intentional_honest_source_rej = 0u64;
    let mut approval_ok = 0u64;
    let mut mismatch_buckets: BTreeMap<String, u64> = BTreeMap::new();

    for batch in batches {
        let pid = format!("{app_name}:profile:{}", batch.quality_profile_id);
        let kind = match dialect {
            AppDialect::Radarr => DomainMediaKind::Movie,
            AppDialect::Sonarr => {
                if batch
                    .series_type
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case("anime"))
                {
                    DomainMediaKind::Anime
                } else {
                    DomainMediaKind::Series
                }
            }
        };
        let profile_rec = profiles
            .get(&pid)
            .ok_or_else(|| format!("missing profile {pid}"))?;
        let profile = profile_record_to_policy_profile(profile_rec, kind);

        for rel in &batch.releases {
            total += 1;
            let parsed = parse_release(&rel.title, kind);
            let mut input = ReleaseEvaluationInput::new(dialect, parsed);
            input.size_bytes = Some(rel.size);
            input.original_language = Some(batch.original_language.clone());
            input.assume_original_language_if_unknown = true;
            input.existing = batch.existing.as_ref().map(|ex| ExistingRelease {
                quality_name: ex.quality_name.clone(),
                cf_score: ex.cf_score,
                proper: ex.proper,
                repack: ex.repack,
                real: ex.real,
                embedded_subtitle_languages: Vec::new(),
            });

            let dec = engine
                .evaluate(&profile, &input)
                .map_err(|e| e.to_string())?;

            let actual_quality = input.effective_quality_name();
            if actual_quality.eq_ignore_ascii_case(&rel.quality) {
                quality_ok += 1;
            } else {
                *mismatch_buckets
                    .entry(format!(
                        "{app_name}:quality:{}->{}",
                        rel.quality, actual_quality
                    ))
                    .or_insert(0) += 1;
            }

            let expected_cfs: BTreeSet<String> = rel.custom_formats.iter().cloned().collect();
            let actual_cfs: BTreeSet<String> = dec
                .matched_rules
                .iter()
                .map(|r| r.rule_name.clone())
                .collect();
            if expected_cfs == actual_cfs {
                cf_ok += 1;
            } else {
                *mismatch_buckets
                    .entry(format!(
                        "{app_name}:cf:{:?}->{:?}",
                        expected_cfs, actual_cfs
                    ))
                    .or_insert(0) += 1;
            }

            if dec.total_score == rel.custom_format_score {
                score_ok += 1;
            } else {
                *mismatch_buckets
                    .entry(format!(
                        "{app_name}:score:{}->{}",
                        rel.custom_format_score, dec.total_score
                    ))
                    .or_insert(0) += 1;
            }

            if !rel
                .rejections
                .iter()
                .any(|r| is_unmatched_title_rejection(r))
            {
                matched_title_total += 1;
                let exp_q_rej = rel.rejections.iter().any(|r| is_quality_rejection(r));
                let act_q_rej = dec.rejections.iter().any(|r| r == "quality_not_allowed");
                let exp_cf_rej = rel.rejections.iter().any(|r| is_cf_score_rejection(r));
                let act_cf_rej = dec.rejections.iter().any(|r| r == "below_min_format_score");
                if exp_q_rej == act_q_rej && exp_cf_rej == act_cf_rej {
                    policy_rej_ok += 1;
                } else if !exp_q_rej
                    && act_q_rej
                    && exp_cf_rej == act_cf_rej
                    && input.release.quality.source == QualitySource::Unknown
                    && (rel.quality.starts_with("HDTV-")
                        || rel.quality.eq_ignore_ascii_case("SDTV"))
                {
                    intentional_honest_source_rej += 1;
                } else {
                    *mismatch_buckets
                        .entry(format!(
                            "{app_name}:rej:q({exp_q_rej}->{act_q_rej}),cf({exp_cf_rej}->{act_cf_rej})"
                        ))
                        .or_insert(0) += 1;
                }
            }

            let policy_domain = rel.approved
                || (!rel.rejections.is_empty()
                    && rel.rejections.iter().all(|r| {
                        is_quality_rejection(r)
                            || is_cf_score_rejection(r)
                            || is_cutoff_or_upgrade_rejection(r)
                    }));
            if policy_domain {
                approval_domain_total += 1;
                if dec.accepted == rel.approved {
                    approval_ok += 1;
                } else {
                    *mismatch_buckets
                        .entry(format!(
                            "{app_name}:approved:{}->{}",
                            rel.approved, dec.accepted
                        ))
                        .or_insert(0) += 1;
                }
            }
        }
    }

    let pct = |ok: u64, denom: u64| -> f64 {
        if denom == 0 {
            0.0
        } else {
            ((ok as f64) * 10000.0 / (denom as f64)).round() / 100.0
        }
    };

    Ok(json!({
        "total": total,
        "matchedTitleTotal": matched_title_total,
        "approvalDomainTotal": approval_domain_total,
        "qualityMatch": quality_ok,
        "qualityPct": pct(quality_ok, total),
        "cfMatch": cf_ok,
        "cfPct": pct(cf_ok, total),
        "scoreMatch": score_ok,
        "scorePct": pct(score_ok, total),
        "policyRejectionMatch": policy_rej_ok,
        "policyRejectionPct": pct(policy_rej_ok, matched_title_total),
        "intentionalHonestSourceRejections": intentional_honest_source_rej,
        "effectivePolicyRejectionPct": pct(
            policy_rej_ok + intentional_honest_source_rej,
            matched_title_total,
        ),
        "approvalMatch": approval_ok,
        "approvalParityPct": pct(approval_ok, approval_domain_total),
        "mismatchBuckets": mismatch_buckets,
    }))
}

#[derive(Deserialize)]
struct ProwlarrIdx {
    id: i64,
    name: String,
    enable: bool,
    #[serde(default)]
    protocol: String,
}

async fn cmd_shadow_live(db_path: &Path) -> Result<(), String> {
    let store = Store::connect_surrealkv(db_path)
        .await
        .map_err(|e| format!("open store: {e}"))?;

    let mut manager = IndexerManager::new(BackoffPolicy::default(), Duration::from_secs(20));
    let mut configured_torznab = 0usize;

    if let (Ok(prowlarr_url), Ok(prowlarr_key)) = (
        std::env::var("PROWLARR_URL"),
        std::env::var("PROWLARR_API_KEY"),
    ) && !prowlarr_url.trim().is_empty()
        && !prowlarr_key.trim().is_empty()
    {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let url = format!("{}/api/v1/indexer", prowlarr_url.trim_end_matches('/'));
        let list: Vec<ProwlarrIdx> = http
            .get(&url)
            .header("X-Api-Key", prowlarr_key.trim())
            .send()
            .await
            .map_err(|e| format!("prowlarr list: {}", e.without_url()))?
            .json()
            .await
            .map_err(|e| format!("prowlarr decode: {e}"))?;

        for idx in list
            .into_iter()
            .filter(|i| i.enable && i.protocol == "torrent")
        {
            let mut cfg = TorznabConfig::new(
                format!("prowlarr-torznab-{}", idx.id),
                format!("{}/{}/api", prowlarr_url.trim_end_matches('/'), idx.id),
            );
            cfg.name = idx.name;
            cfg.api_key = Some(prowlarr_key.trim().to_owned());
            cfg.timeout = Duration::from_secs(20);
            if let Ok(torz) = TorznabIndexer::new(cfg) {
                manager.upsert(Arc::new(torz) as Arc<dyn Indexer>);
                configured_torznab += 1;
            }
        }
    }

    let radarr_source = match (std::env::var("RADARR_URL"), std::env::var("RADARR_API_KEY")) {
        (Ok(u), Ok(k)) if !u.trim().is_empty() && !k.trim().is_empty() => {
            Some(AppEndpointConfig::new(u, k))
        }
        _ => None,
    };
    let sonarr_source = match (std::env::var("SONARR_URL"), std::env::var("SONARR_API_KEY")) {
        (Ok(u), Ok(k)) if !u.trim().is_empty() && !k.trim().is_empty() => {
            Some(AppEndpointConfig::new(u, k))
        }
        _ => None,
    };

    let cfg = ShadowCycleConfig {
        app: ShadowAppScope::All,
        radarr_history_source: radarr_source,
        sonarr_history_source: sonarr_source,
        history_limit: 100,
        use_stored_history: true,
        timeout_secs: 25,
        ..ShadowCycleConfig::default()
    };

    let mgr_ref = (configured_torznab > 0).then_some(&manager);
    let cycle = run_shadow_cycle(&store, mgr_ref, &cfg)
        .await
        .map_err(|e| format!("shadow cycle failed: {e}"))?;
    let diff = build_shadow_diff_report(&store, Some(&cycle.run.id), None, Some(50))
        .await
        .map_err(|e| format!("shadow diff failed: {e}"))?;

    let out = json!({
        "configuredTorznabIndexers": configured_torznab,
        "runId": cycle.run.id,
        "totalRuns": diff.runs.len(),
        "grabsIssued": cycle.run.summary.get("grabs_issued").cloned().unwrap_or(json!(0)),
        "totalEvaluated": diff.total_evaluated,
        "totalMatches": diff.total_matches,
        "totalDivergences": diff.total_divergences,
        "totalIntentionalImprovements": diff.total_intentional_improvements,
        "totalRegressions": diff.total_regressions,
        "feedIndexersOk": diff.total_feed_indexers_ok,
        "feedIndexersFailed": diff.total_feed_indexers_failed,
        "byKind": diff.by_kind,
        "byImprovementReason": diff.by_improvement_reason,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    let _ = store.shutdown().await;
    Ok(())
}

async fn check_real_debrid_readonly() -> Result<Value, String> {
    let Ok(token) = std::env::var("REAL_DEBRID_API_TOKEN") else {
        return Ok(json!({ "checked": false, "reason": "REAL_DEBRID_API_TOKEN unset" }));
    };
    if token.trim().is_empty() {
        return Ok(json!({ "checked": false, "reason": "REAL_DEBRID_API_TOKEN unset" }));
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get("https://api.real-debrid.com/rest/1.0/user")
        .header("Authorization", format!("Bearer {}", token.trim()))
        .send()
        .await
        .map_err(|e| format!("rd user check: {}", e.without_url()))?;
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap_or(json!({}));
    Ok(json!({
        "checked": true,
        "httpStatus": status,
        "accountType": body.get("type").cloned().unwrap_or(json!(null)),
        "mutationsSent": 0,
    }))
}

async fn check_live_bittorrent(
    bt_client: &BitTorrentClient,
    bt_dir: &Path,
    torrent_source: Option<&str>,
) -> Value {
    let Some(source) = torrent_source else {
        return json!({ "attempted": false });
    };
    let submit_fut = async {
        if source.starts_with("magnet:") {
            let req = DownloadRequest {
                release_guid: "e2e-live-bt".to_owned(),
                title: "Public Domain Open Movie".to_owned(),
                magnet_uri: Some(source.to_owned()),
                torrent_url: None,
                info_hash: rustarrr_indexers::extract_infohash_from_magnet(source),
                save_dir: Some(bt_dir.to_string_lossy().into_owned()),
                sequential: true,
            };
            bt_client
                .submit(&req)
                .await
                .map_err(|_| "librqbit magnet submit failed".to_owned())
        } else {
            let bytes =
                std::fs::read(source).map_err(|_| "failed reading torrent input".to_owned())?;
            bt_client
                .submit_torrent_bytes(bytes.into(), Some(&bt_dir.to_string_lossy()), None)
                .await
                .map_err(|_| "librqbit torrent submit failed".to_owned())
        }
    };
    match tokio::time::timeout(Duration::from_secs(20), submit_fut).await {
        Ok(Ok(submitted)) => {
            let started = std::time::Instant::now();
            let mut last_item = submitted.clone();
            while started.elapsed() < Duration::from_secs(25) {
                if let Ok(items) = bt_client.list().await
                    && let Some(cur) = items.into_iter().find(|i| i.id == submitted.id)
                {
                    let live_transfer = matches!(
                        cur.state,
                        rustarrr_domain::DownloadState::Downloading
                            | rustarrr_domain::DownloadState::Completed
                            | rustarrr_domain::DownloadState::Seeding
                    );
                    let done = live_transfer
                        && cur.downloaded_bytes > 0
                        && (cur.state == rustarrr_domain::DownloadState::Completed
                            || cur.downloaded_bytes >= 128 * 1024);
                    last_item = cur;
                    if done {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            let _ = bt_client.cancel(&submitted.id, true).await;
            let transferred_real_bytes = matches!(
                last_item.state,
                rustarrr_domain::DownloadState::Downloading
                    | rustarrr_domain::DownloadState::Completed
                    | rustarrr_domain::DownloadState::Seeding
            ) && last_item.downloaded_bytes > 0;
            json!({
                "attempted": true,
                "timedOut": false,
                "state": format!("{:?}", last_item.state),
                "downloadedBytes": last_item.downloaded_bytes,
                "totalBytes": last_item.total_bytes,
                "transferredRealBytes": transferred_real_bytes,
            })
        }
        Ok(Err(err)) => json!({
            "attempted": true,
            "timedOut": false,
            "error": err,
            "transferredRealBytes": false,
        }),
        Err(_) => json!({
            "attempted": true,
            "timedOut": true,
            "transferredRealBytes": false,
        }),
    }
}

async fn check_dmca_fallback_to_offline_bittorrent(
    sandbox_dir: &Path,
    dl_root: &Path,
) -> Result<bool, String> {
    let offline_bt_dir = sandbox_dir.join("dmca-bt");
    std::fs::create_dir_all(&offline_bt_dir).map_err(|e| e.to_string())?;
    let offline_bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(&offline_bt_dir)
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true),
        )
        .await
        .map_err(|e| format!("init offline dmca librqbit: {e}"))?,
    );

    let dmca_router = Router::new().route(
        "/torrents/addTorrent",
        put(|| async {
            (
                StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
                Json(json!({ "error": "infringing_file", "error_code": 35 })),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let srv_task = tokio::spawn(async move {
        let _ = axum::serve(listener, dmca_router).await;
    });

    let dmca_store = Store::connect_memory().await.map_err(|e| e.to_string())?;
    let rd_mock = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("sandbox-token", dl_root)
                .with_base_url(format!("http://{addr}"))
                .with_allow_insecure_http_for_tests(true),
        )
        .map_err(|e| e.to_string())?,
    );
    let dmca_orch = DownloadOrchestrator::new(dmca_store.clone(), dl_root)
        .with_real_debrid(rd_mock)
        .with_bittorrent(offline_bt);
    let snap = tokio::time::timeout(
        Duration::from_secs(15),
        dmca_orch.start_download(
            StartDownloadSpec::new(
                "e2e-dmca-fallback",
                DomainProtocol::RealDebrid,
                DownloadRequest {
                    release_guid: "e2e-dmca-1".to_owned(),
                    title: "Sandbox.DMCA.Fallback.Test.2026.1080p".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: None,
                    save_dir: Some(offline_bt_dir.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_torrent_bytes(synthetic_single_file_torrent_bytes()),
        ),
    )
    .await
    .map_err(|_| "dmca fallback timed out".to_owned())?
    .map_err(|e| format!("dmca fallback start: {e}"))?;
    let ok = snap.protocol == DomainProtocol::BitTorrent;
    let _ = dmca_orch
        .cancel_download("e2e-dmca-fallback", true, Some("cleanup".to_owned()))
        .await;
    srv_task.abort();
    let _ = dmca_store.shutdown().await;
    Ok(ok)
}

async fn check_plays_cache_eviction(
    plays_dir: &Path,
    bt_client: Arc<BitTorrentClient>,
) -> Result<bool, String> {
    let p1 = plays_dir.join("old-play.mkv");
    let p2 = plays_dir.join("kept-play.mkv");
    let p3 = plays_dir.join("recent-play.mkv");
    std::fs::write(&p1, vec![1u8; 6_000]).map_err(|e| e.to_string())?;
    std::fs::write(&p2, vec![2u8; 6_000]).map_err(|e| e.to_string())?;
    std::fs::write(&p3, vec![3u8; 6_000]).map_err(|e| e.to_string())?;
    let plays_mgr =
        PlaysCacheManager::new(plays_dir, bt_client, Some(13_000)).map_err(|e| e.to_string())?;
    for entry in [
        PlayEntryRecord {
            id: "old".to_owned(),
            torrent_id: None,
            file_path: p1.clone(),
            size_bytes: 6_000,
            last_watched_at: 100,
            kept: false,
            actively_playing: false,
        },
        PlayEntryRecord {
            id: "kept".to_owned(),
            torrent_id: None,
            file_path: p2.clone(),
            size_bytes: 6_000,
            last_watched_at: 200,
            kept: true,
            actively_playing: false,
        },
        PlayEntryRecord {
            id: "recent".to_owned(),
            torrent_id: None,
            file_path: p3.clone(),
            size_bytes: 6_000,
            last_watched_at: 300,
            kept: false,
            actively_playing: false,
        },
    ] {
        plays_mgr
            .register_entry(entry)
            .await
            .map_err(|e| e.to_string())?;
    }
    plays_mgr
        .mark_watched("recent", 300)
        .await
        .map_err(|e| e.to_string())?;
    let eviction = plays_mgr
        .enforce_cap()
        .await
        .map_err(|e| format!("plays eviction: {e}"))?;
    Ok(!p1.exists() && p2.exists() && p3.exists() && !eviction.deleted_paths.is_empty())
}

struct MockJellyfinHandle {
    addr: std::net::SocketAddr,
    refreshed: Arc<Mutex<Vec<Value>>>,
    deleted: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

async fn spawn_mock_jellyfin() -> Result<MockJellyfinHandle, String> {
    let refreshed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let deleted = Arc::new(Mutex::new(Vec::<String>::new()));
    let refreshed_srv = Arc::clone(&refreshed);
    let deleted_srv = Arc::clone(&deleted);
    let router = Router::new()
        .route(
            "/Library/Media/Updated",
            post(move |Json(body): Json<Value>| {
                let log = Arc::clone(&refreshed_srv);
                async move {
                    log.lock().await.push(body);
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/Items/{id}",
            delete(move |AxumPath(id): AxumPath<String>| {
                let log = Arc::clone(&deleted_srv);
                async move {
                    log.lock().await.push(id);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(MockJellyfinHandle {
        addr,
        refreshed,
        deleted,
        task,
    })
}

fn check_media_probes_and_embedded_rules(
    mkv_path: &Path,
    mp4_path: Option<&Path>,
    staged_mkv: &Path,
) -> Result<(Value, Value, Value), String> {
    let mkv_probe =
        probe_file(mkv_path, &Default::default()).map_err(|e| format!("mediaprobe mkv: {e}"))?;
    let mkv_summary = json!({
        "container": mkv_probe.summary.container,
        "videoCodec": mkv_probe.summary.video_codec,
        "audioStreams": mkv_probe.summary.audio_streams.len(),
        "subtitleStreams": mkv_probe.summary.subtitle_streams.len(),
    });
    let mp4_summary = if let Some(mp4) = mp4_path {
        let p = probe_file(mp4, &Default::default()).map_err(|e| format!("mediaprobe mp4: {e}"))?;
        let mp4_en =
            extract_embedded_subtitle(mp4, "en").map_err(|e| format!("mp4 extract en: {e}"))?;
        let mp4_fr =
            extract_embedded_subtitle(mp4, "fr").map_err(|e| format!("mp4 extract fr: {e}"))?;
        json!({
            "checked": true,
            "container": p.summary.container,
            "audioStreams": p.summary.audio_streams.len(),
            "subtitleStreams": p.summary.subtitle_streams.len(),
            "enExtractedCues": mp4_en.as_ref().map(|e| e.cues.len()).unwrap_or(0),
            "forcedFrSkipped": mp4_fr.is_none(),
        })
    } else {
        json!({ "checked": false })
    };

    let mkv_en =
        extract_embedded_subtitle(staged_mkv, "en").map_err(|e| format!("mkv extract en: {e}"))?;
    let mkv_th =
        extract_embedded_subtitle(staged_mkv, "th").map_err(|e| format!("mkv extract th: {e}"))?;
    let mkv_fr =
        extract_embedded_subtitle(staged_mkv, "fr").map_err(|e| format!("mkv extract fr: {e}"))?;
    let mkv_de =
        extract_embedded_subtitle(staged_mkv, "de").map_err(|e| format!("mkv extract de: {e}"))?;
    let mkv_ja =
        extract_embedded_subtitle(staged_mkv, "ja").map_err(|e| format!("mkv extract ja: {e}"))?;
    let rules = json!({
        "enFullDialogueExtracted": mkv_en.as_ref().is_some_and(|e| !e.cues.is_empty()),
        "thFullDialogueExtracted": mkv_th.as_ref().is_some_and(|e| !e.cues.is_empty()),
        "forcedTrackSkipped": mkv_fr.is_none(),
        "commentaryTrackSkipped": mkv_de.is_none(),
        "signsTrackSkipped": mkv_ja.is_none(),
        "imageCodecsRejected": !is_text_subtitle_codec("S_HDMV/PGS") && !is_text_subtitle_codec("S_VOBSUB"),
    });
    Ok((mkv_summary, mp4_summary, rules))
}

struct SandboxPaths {
    db_path: PathBuf,
    lib_root: PathBuf,
    dl_root: PathBuf,
    sub_cache: PathBuf,
}

struct PipelineFirstRunResult {
    media_file_id: String,
    dest_path: String,
    crc32: Option<u32>,
    cursor_before_ready: String,
    surfaces: Value,
    subtitles: Value,
}

fn status_reports_ready(value: &Value, media_file_id: &str) -> bool {
    value
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("mediaFileId").and_then(Value::as_str) == Some(media_file_id)
                    && item.get("ready") == Some(&json!(true))
            })
        })
}

async fn verify_daemon_surfaces_ready(
    app: &Arc<acid_cat_core::Application<AppContext>>,
    ctx: &Arc<AppContext>,
    base_url: &str,
    token: &str,
    title_id: &str,
    media_file_id: &str,
) -> Result<(bool, bool, bool, bool, bool), String> {
    let api_url = format!("{base_url}/api");
    let mcp_url = format!("{base_url}/mcp");

    let http_client = HttpClient::new(&api_url)
        .map_err(|e| format!("http client: {e}"))?
        .header("Authorization", &format!("Bearer {token}"))
        .map_err(|e| format!("http header: {e}"))?;
    let http_health = http_client.invoke("health.get", &json!({})).await;
    let health_ok = matches!(
        &http_health,
        Outcome::Value(v) if v.get("healthy") == Some(&json!(true))
    );
    let http_status = http_client
        .invoke("library.status", &json!({ "titleId": title_id }))
        .await;
    let http_ok = health_ok
        && matches!(
            &http_status,
            Outcome::Value(v) if status_reports_ready(v, media_file_id)
        );

    let reqwest_client = Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let init_resp = reqwest_client
        .post(&mcp_url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "live-verify", "version": "0.1" }
            }
        }))
        .send()
        .await
        .map_err(|e| format!("mcp init: {e}"))?;
    let mcp_session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let init_ok = init_resp.status().is_success();
    let mut call_req = reqwest_client
        .post(&mcp_url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "library.status",
                "arguments": { "titleId": title_id }
            }
        }));
    if let Some(sid) = &mcp_session_id {
        call_req = call_req.header("mcp-session-id", sid);
    }
    let call_resp = call_req
        .send()
        .await
        .map_err(|e| format!("mcp tools/call: {e}"))?;
    let call_body = call_resp.text().await.unwrap_or_default();
    let mcp_ok = init_ok
        && call_body.contains(media_file_id)
        && call_body.contains("\\\"ready\\\":true")
        || (init_ok && call_body.contains(media_file_id) && call_body.contains("\"ready\":true"));

    let capnp_srv = rustarrr_app::surfaces::capnp_server(Arc::clone(app), Arc::clone(ctx));
    let capnp_served = acid_cat_core::capnp::serve(
        capnp_srv,
        acid_cat_core::capnp::ServeOptions {
            address: "127.0.0.1:0".to_owned(),
            ..Default::default()
        },
    )
    .await
    .map_err(|e| format!("capnp serve: {e}"))?;
    let capnp_cancel = CancellationToken::new();
    let capnp_client = dial(DialOptions {
        address: Some(capnp_served.address.clone()),
        mode: CapnpMode::Gate,
        bearer_token: token.to_owned(),
        ..DialOptions::default()
    })
    .await
    .map_err(|e| format!("capnp dial: {e}"))?;
    let capnp_status = capnp_client
        .invoke(
            "library.status",
            json!({ "titleId": title_id }),
            &capnp_cancel,
        )
        .await;
    let capnp_ok = matches!(
        &capnp_status,
        Outcome::Value(v) if status_reports_ready(v, media_file_id)
    );
    drop(capnp_client);
    capnp_served.close().await;

    let rustarrr_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent()?.parent().map(|d| d.join("rustarrr")))
        .unwrap_or_else(|| PathBuf::from("./target/debug/rustarrr"));
    let mut cli_cmd = tokio::process::Command::new(&rustarrr_bin);
    cli_cmd
        .env_clear()
        .args([
            "call",
            "library.status",
            &json!({ "titleId": title_id }).to_string(),
        ])
        .env("RUSTARRR_URL", &api_url)
        .env("RUSTARRR_TOKEN", token);
    if let Ok(path) = std::env::var("PATH") {
        cli_cmd.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        cli_cmd.env("HOME", home);
    }
    let cli_out = cli_cmd
        .output()
        .await
        .map_err(|e| format!("cli status: {e}"))?;
    let cli_val: Value = serde_json::from_slice(&cli_out.stdout).unwrap_or(json!({}));
    let cli_ok = cli_out.status.success() && status_reports_ready(&cli_val, media_file_id);

    Ok((cli_ok, http_ok, mcp_ok, capnp_ok, health_ok))
}

async fn verify_import_subtitles_and_surfaces(
    app: &Arc<acid_cat_core::Application<AppContext>>,
    paths: &SandboxPaths,
    staged_src_mkv: &Path,
    jf_addr: std::net::SocketAddr,
) -> Result<PipelineFirstRunResult, String> {
    let token = "e2e-sandbox-token";
    let store = Arc::new(
        Store::connect_surrealkv(&paths.db_path)
            .await
            .map_err(|e| format!("open surrealkv #1: {e}"))?,
    );
    let jf = Arc::new(
        JellyfinClient::new(JellyfinConfig::new(format!("http://{jf_addr}"), "jf-key"))
            .map_err(|e| e.to_string())?,
    );
    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), true)
            .await
            .map_err(|e| e.to_string())?
            .with_import_roots(ImportRoots::new(
                vec![paths.lib_root.clone()],
                vec![paths.dl_root.clone()],
            ))
            .with_media_server(jf)
            .with_subtitle_cache_dir(paths.sub_cache.clone()),
    );
    ctx.register_token(
        token,
        AuthContext::with_scopes(
            Some("e2e-admin".to_owned()),
            [SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN],
        ),
    );

    let daemon_cancel = CancellationToken::new();
    let daemon_app = Arc::clone(app);
    let daemon_ctx = Arc::clone(&ctx);
    let daemon_token = daemon_cancel.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = run_daemon_serve(
            daemon_app,
            daemon_ctx,
            rustarrr_app::schema::DaemonServeInput {
                host: Some("127.0.0.1".to_owned()),
                port: Some(0),
                capnp_port: None,
            },
            daemon_token,
        )
        .await;
    });

    let base_url = tokio::time::timeout(Duration::from_secs(10), ctx.wait_serving_url())
        .await
        .map_err(|_| "daemon did not bind in time".to_owned())?;

    ctx.profile_set(ProfileSetInput {
        profile_id: "e2e-bilingual".to_owned(),
        name: "E2E Bilingual".to_owned(),
        cutoff: "web_dl_1080p".to_owned(),
        upgrade_allowed: true,
        min_custom_format_score: 0,
        wanted_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
    })
    .await
    .map_err(|e| format!("profile_set: {e:?}"))?;

    ctx.library_add(LibraryAddInput {
        title_id: "e2e:movie:1".to_owned(),
        kind: MediaKind::Movie,
        name: "Open Movie Sandbox".to_owned(),
        year: Some(2026),
        profile_id: Some("e2e-bilingual".to_owned()),
        seasons: None,
        monitored: Some(true),
        search_now: Some(false),
    })
    .await
    .map_err(|e| format!("library_add: {e:?}"))?;

    let session = Session::open(app, TARGET_API, Arc::clone(&ctx));
    let mut imported_sub = session
        .subscribe(
            "library.imported",
            json!({ "titleId": "e2e:movie:1" }),
            SubscribeOptions::default(),
        )
        .map_err(|e| format!("subscribe library.imported: {e:?}"))?;
    let mut ready_sub = session
        .subscribe(
            "library.ready",
            json!({ "titleId": "e2e:movie:1" }),
            SubscribeOptions::default(),
        )
        .map_err(|e| format!("subscribe library.ready: {e:?}"))?;
    ctx.store_bus().wait_for_subscribers(2).await;

    let imp = ctx
        .library_import(LibraryImportInput {
            title_id: "e2e:movie:1".to_owned(),
            source_path: staged_src_mkv.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .map_err(|e| format!("library_import: {e:?}"))?;

    let imported_evt = tokio::time::timeout(Duration::from_secs(10), imported_sub.next())
        .await
        .map_err(|_| "timed out waiting for LIVE SELECT library.imported".to_owned())?;
    let cursor_before_ready = match imported_evt {
        Some(Ok(emitted)) => emitted.cursor.clone().unwrap_or_default(),
        other => return Err(format!("unexpected imported event: {other:?}")),
    };
    drop(imported_sub);

    let en_got = ctx
        .subtitle_get(SubtitleGetInput {
            media_file_id: imp.media_file_id.clone(),
            language: "en".to_owned(),
            candidate_id: None,
            extract_embedded: Some(true),
            allow_translate: Some(false),
        })
        .await
        .map_err(|e| format!("subtitle_get en: {e:?}"))?;
    let th_got = ctx
        .subtitle_get(SubtitleGetInput {
            media_file_id: imp.media_file_id.clone(),
            language: "th".to_owned(),
            candidate_id: None,
            extract_embedded: Some(true),
            allow_translate: Some(false),
        })
        .await
        .map_err(|e| format!("subtitle_get th: {e:?}"))?;

    let ready_evt = tokio::time::timeout(Duration::from_secs(10), ready_sub.next())
        .await
        .map_err(|_| "timed out waiting for LIVE SELECT library.ready".to_owned())?;
    let watch_ready_ok = match ready_evt {
        Some(Ok(emitted)) => {
            emitted.data.get("mediaFileId").and_then(Value::as_str)
                == Some(imp.media_file_id.as_str())
        }
        other => return Err(format!("unexpected ready event: {other:?}")),
    };
    drop(ready_sub);

    let (cli_ok, http_ok, mcp_ok, capnp_ok, health_ok) = verify_daemon_surfaces_ready(
        app,
        &ctx,
        &base_url,
        token,
        "e2e:movie:1",
        &imp.media_file_id,
    )
    .await?;

    let th_chk = ctx
        .subtitle_check(SubtitleCheckInput {
            subtitle_id: th_got.subtitle.subtitle_id.clone(),
        })
        .await
        .map_err(|e| format!("subtitle_check th: {e:?}"))?;
    let th_check_ok = th_chk.passed && th_chk.script_share_pct >= 50;

    let thai_srt_text = "1\n00:00:01,000 --> 00:00:03,000\nสวัสดีชาวโลก นี่คือการทดสอบซับไตเติลภาษาไทย\n\n2\n00:00:04,000 --> 00:00:06,000\nยินดีต้อนรับสู่การทดสอบระบบเสียงและคำบรรยาย\n";
    let win874_bytes: Vec<u8> = thai_srt_text
        .chars()
        .map(|ch| {
            if ch.is_ascii() {
                ch as u8
            } else {
                let cp = ch as u32;
                assert!((0x0E01..=0x0E5B).contains(&cp));
                (cp - 0x0E00 + 0xA0) as u8
            }
        })
        .collect();
    let decoded_874 = decode_and_repair_subtitle(&win874_bytes, "th")
        .map_err(|e| format!("win874 decode: {e}"))?;
    let cues_874 = parse_subtitles(&decoded_874.text).map_err(|e| e.to_string())?;
    let win874_repaired_ok = decoded_874.repaired_encoding.is_some()
        && verify_script_share(&cues_874, "th", &GuardConfig::default()).is_ok();

    let original_th_bytes = std::fs::read(&th_got.subtitle.path).map_err(|e| e.to_string())?;
    std::fs::write(
        &th_got.subtitle.path,
        "1\n00:00:01,000 --> 00:00:03,000\nThis is pure English text pretending to be Thai subtitles.\n",
    )
    .map_err(|e| e.to_string())?;
    let fake_chk = ctx
        .subtitle_check(SubtitleCheckInput {
            subtitle_id: th_got.subtitle.subtitle_id.clone(),
        })
        .await
        .map_err(|e| format!("subtitle_check fake th: {e:?}"))?;
    let fake_th_rejected_ok = !fake_chk.passed;
    std::fs::write(&th_got.subtitle.path, &original_th_bytes).map_err(|e| e.to_string())?;

    let shifted_th = "1\n00:00:02,500 --> 00:00:04,500\nสวัสดีชาวโลก บรรทัดที่หนึ่ง\n\n2\n00:00:06,500 --> 00:00:08,500\nทดสอบการซิงค์เวลาซับไตเติลบรรทัดที่สอง\n\n3\n00:00:10,500 --> 00:00:12,500\nทดสอบการซิงค์เวลาซับไตเติลบรรทัดที่สาม\n";
    std::fs::write(&th_got.subtitle.path, shifted_th).map_err(|e| e.to_string())?;
    let cue_sync = ctx
        .subtitle_sync(SubtitleSyncInput {
            subtitle_id: th_got.subtitle.subtitle_id.clone(),
            mode: Some(SubtitleSyncMode::Cue),
        })
        .await
        .map_err(|e| format!("subtitle_sync cue: {e:?}"))?;
    let cue_sync_ok = cue_sync.synced && (-2_500..=-1_000).contains(&cue_sync.offset_ms);

    let shifted_en = "1\n00:00:02,500 --> 00:00:04,500\nHello world, this is the first dialogue line.\n\n2\n00:00:06,500 --> 00:00:08,500\nWelcome to the second full dialogue line.\n\n3\n00:00:10,500 --> 00:00:12,500\nTesting real container extraction and sync.\n";
    std::fs::write(&en_got.subtitle.path, shifted_en).map_err(|e| e.to_string())?;
    let audio_sync = ctx
        .subtitle_sync(SubtitleSyncInput {
            subtitle_id: en_got.subtitle.subtitle_id.clone(),
            mode: Some(SubtitleSyncMode::Audio),
        })
        .await
        .map_err(|e| format!("subtitle_sync audio: {e:?}"))?;
    let audio_sync_ok = audio_sync.synced
        && audio_sync.mode_used == SubtitleSyncMode::Audio
        && (-2_500..=-1_000).contains(&audio_sync.offset_ms);

    session.close();
    daemon_cancel.cancel();
    let _ = daemon_task.await;
    ctx.shutdown().await;
    drop(ctx);
    let _ = (*store).clone().shutdown().await;
    drop(store);

    Ok(PipelineFirstRunResult {
        media_file_id: imp.media_file_id,
        dest_path: imp.destination_path,
        crc32: imp.crc32,
        cursor_before_ready,
        surfaces: json!({
            "cli": cli_ok,
            "http": http_ok,
            "mcp": mcp_ok,
            "capnp": capnp_ok,
            "watchLibraryReady": watch_ready_ok,
            "healthGet": health_ok,
        }),
        subtitles: json!({
            "thaiScriptCheckPassed": th_check_ok,
            "windows874Repaired": win874_repaired_ok,
            "englishDisguisedAsThaiRejected": fake_th_rejected_ok,
            "cueSyncApplied": cue_sync_ok,
            "cueSyncOffsetMs": cue_sync.offset_ms,
            "audioFftSyncApplied": audio_sync_ok,
            "audioSyncOffsetMs": audio_sync.offset_ms,
        }),
    })
}

async fn verify_restart_and_four_place_delete(
    app: &Arc<acid_cat_core::Application<AppContext>>,
    paths: &SandboxPaths,
    jf_mock: &MockJellyfinHandle,
    first: &PipelineFirstRunResult,
) -> Result<(bool, bool, bool, u32), String> {
    let store = Arc::new(
        Store::connect_surrealkv(&paths.db_path)
            .await
            .map_err(|e| format!("reopen surrealkv #2: {e}"))?,
    );
    let jf = Arc::new(
        JellyfinClient::new(JellyfinConfig::new(
            format!("http://{}", jf_mock.addr),
            "jf-key",
        ))
        .map_err(|e| e.to_string())?,
    );

    let offline_bt_dir = paths.dl_root.join("active-dl-bt");
    std::fs::create_dir_all(&offline_bt_dir).map_err(|e| e.to_string())?;
    let offline_bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(&offline_bt_dir)
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true),
        )
        .await
        .map_err(|e| format!("init restart offline bt: {e}"))?,
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((*store).clone(), &paths.dl_root)
            .with_bittorrent(Arc::clone(&offline_bt)),
    );
    let mut dl_clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    dl_clients.insert(
        DomainProtocol::BitTorrent,
        Arc::clone(&offline_bt) as Arc<dyn DownloadClient>,
    );

    let ctx = Arc::new(
        AppContext::from_store(Arc::clone(&store), true)
            .await
            .map_err(|e| e.to_string())?
            .with_import_roots(ImportRoots::new(
                vec![paths.lib_root.clone()],
                vec![paths.dl_root.clone()],
            ))
            .with_media_server(jf)
            .with_download_backend(Arc::clone(&orch), dl_clients)
            .with_subtitle_cache_dir(paths.sub_cache.clone()),
    );

    let session = Session::open(app, TARGET_API, Arc::clone(&ctx));
    let mut replay_sub = session
        .subscribe(
            "library.ready",
            json!({ "titleId": "e2e:movie:1" }),
            SubscribeOptions {
                cursor: Some(first.cursor_before_ready.clone()),
                ..SubscribeOptions::default()
            },
        )
        .map_err(|e| format!("subscribe restart cursor: {e:?}"))?;
    let replayed = tokio::time::timeout(Duration::from_secs(10), replay_sub.next())
        .await
        .map_err(|_| "timed out waiting for post-restart library.ready cursor replay".to_owned())?;
    let restart_cursor_recovery_ok = matches!(
        replayed,
        Some(Ok(emitted)) if emitted.data.get("mediaFileId").and_then(Value::as_str) == Some(first.media_file_id.as_str())
    );
    drop(replay_sub);

    let active_snap = orch
        .start_download(
            StartDownloadSpec::new(
                "e2e-active-dl-1",
                DomainProtocol::BitTorrent,
                DownloadRequest {
                    release_guid: "e2e-active-guid".to_owned(),
                    title: "Open.Movie.Sandbox.2026.2160p".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: None,
                    save_dir: Some(offline_bt_dir.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_torrent_bytes(synthetic_single_file_torrent_bytes()),
        )
        .await
        .map_err(|e| format!("start active download for 4-place delete: {e}"))?;
    store
        .link_download_target(
            &active_snap.download_id,
            &MediaTarget::Title {
                id: "e2e:movie:1".to_owned(),
            },
        )
        .await
        .map_err(|e| format!("link active download: {e}"))?;

    let mut mf = store
        .get_media_file_record(&first.media_file_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "imported media file missing after surrealkv restart".to_owned())?;
    mf.file.jellyfin_item_id = Some("jf-e2e-item-1".to_owned());
    store
        .upsert_media_file(
            &MediaTarget::Title {
                id: "e2e:movie:1".to_owned(),
            },
            &mf.file,
            &mf.required_subtitle_languages,
            mf.ready_emitted,
        )
        .await
        .map_err(|e| format!("step6 upsert_media_file: {e}"))?;

    let rm = ctx
        .library_remove(LibraryRemoveInput {
            title_id: "e2e:movie:1".to_owned(),
            delete_files: Some(true),
            cancel_downloads: Some(true),
        })
        .await
        .map_err(|e| format!("library_remove: {e:?}"))?;
    let db_gone = store
        .get_title("e2e:movie:1")
        .await
        .map_err(|e| e.to_string())?
        .is_none();
    let file_gone = !Path::new(&first.dest_path).exists();
    let jf_del_ids = jf_mock.deleted.lock().await.clone();
    let jf_delete_called = jf_del_ids.iter().any(|id| id == "jf-e2e-item-1");
    let four_place_delete_ok = rm.removed_from_db
        && rm.deleted_files >= 1
        && rm.cancelled_downloads >= 1
        && db_gone
        && file_gone
        && jf_delete_called;

    session.close();
    ctx.shutdown().await;
    drop(ctx);
    let _ = (*store).clone().shutdown().await;
    drop(store);
    Ok((
        restart_cursor_recovery_ok,
        four_place_delete_ok,
        jf_delete_called,
        rm.cancelled_downloads,
    ))
}

fn synthetic_multi_file_torrent_bytes(dir_name: &str, files: &[(&str, usize)]) -> Vec<u8> {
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

async fn check_shift_left_native_engine(
    sandbox_dir: &Path,
    dl_root: &Path,
    mkv_path: &Path,
) -> Result<Value, String> {
    let packs = default_native_rule_packs();
    let unified_engine = build_unified_scoring_engine(&packs)?;
    let media_profile = profile_record_to_effective_profile(
        &default_native_media_profile_record(),
        DomainMediaKind::Movie,
    );
    let anime_profile = profile_record_to_effective_profile(
        &default_native_anime_profile_record(),
        DomainMediaKind::Anime,
    );

    let probed_dv_file = MediaFile {
        id: "live-verify-probed-dv".to_owned(),
        path: "/media/movies/Sandbox Probe (2026)/Sandbox Probe (2026).mkv".to_owned(),
        size_bytes: 18_000_000_000,
        crc32: None,
        jellyfin_item_id: None,
        probe: MediaProbeSummary {
            container: Some("matroska".to_owned()),
            video_codec: Some("hevc".to_owned()),
            width: Some(3840),
            height: Some(2160),
            hdr_format: Some("Dolby Vision".to_owned()),
            duration_secs: Some(7200),
            audio_streams: vec![AudioStreamInfo {
                index: 1,
                codec: "truehd atmos".to_owned(),
                language: Some("eng".to_owned()),
                channels: Some(8),
            }],
            subtitle_streams: Vec::new(),
        },
        imported_at: Utc::now(),
    };
    let derived_dv = derive_existing_release(
        &unified_engine,
        &media_profile,
        DomainMediaKind::Movie,
        &probed_dv_file,
        Some("English"),
        None,
    )?;
    let movie_title = Title {
        id: "sl-movie".to_owned(),
        kind: DomainMediaKind::Movie,
        name: "Sandbox Probe".to_owned(),
        sort_name: "sandbox probe".to_owned(),
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        monitored: true,
        profile_id: Some("native-media".to_owned()),
        root_path: None,
        aired_episode_count: None,
        added_at: Utc::now(),
    };
    let (_, downgrade_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &media_profile,
        &movie_title,
        &[],
        &ReleaseEvalContext {
            release_title: "Sandbox.Probe.2026.1080p.WEB-DL.H264-GRP",
            size_bytes: Some(4_000_000_000),
            original_language: Some("English"),
            existing: Some(&derived_dv),
            wanted_seasons: &[],
        },
    )?;
    let (_, upgrade_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &media_profile,
        &movie_title,
        &[],
        &ReleaseEvalContext {
            release_title: "Sandbox.Probe.2026.2160p.BluRay.REMUX.DV.TrueHD.7.1.Atmos-FraMeSToR",
            size_bytes: Some(65_000_000_000),
            original_language: Some("English"),
            existing: Some(&derived_dv),
            wanted_seasons: &[],
        },
    )?;
    let mediaprobe_ground_truth_upgrades =
        derived_dv.used_mediaprobe && !downgrade_dec.accepted && upgrade_dec.accepted;

    let anime_title = Title {
        id: "sl-anime".to_owned(),
        kind: DomainMediaKind::Anime,
        name: "Sandbox Blade".to_owned(),
        sort_name: "sandbox blade".to_owned(),
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        monitored: true,
        profile_id: Some("native-anime".to_owned()),
        root_path: None,
        aired_episode_count: Some(24),
        added_at: Utc::now(),
    };
    let (_, subsplease_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &anime_profile,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Sandbox Blade - S02E01 (1080p).mkv",
            size_bytes: Some(1_200_000_000),
            original_language: Some("Japanese"),
            existing: None,
            wanted_seasons: &[2, 3],
        },
    )?;
    let (_, random_grp_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &anime_profile,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[RandomGroup] Sandbox Blade - S02E01 (1080p).mkv",
            size_bytes: Some(1_200_000_000),
            original_language: Some("Japanese"),
            existing: None,
            wanted_seasons: &[2, 3],
        },
    )?;
    let (_, jpsub_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &anime_profile,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Sandbox Blade - S02E01 (1080p) Japanese Sub.mkv",
            size_bytes: Some(1_200_000_000),
            original_language: Some("Japanese"),
            existing: None,
            wanted_seasons: &[2, 3],
        },
    )?;
    let (_, pack_wanted_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &anime_profile,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Sandbox Blade S02-S03 (1080p)",
            size_bytes: Some(24_000_000_000),
            original_language: Some("Japanese"),
            existing: None,
            wanted_seasons: &[2, 3],
        },
    )?;
    let (_, pack_unwanted_dec) = evaluate_release_for_title_with_context(
        &unified_engine,
        &anime_profile,
        &anime_title,
        &[],
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Sandbox Blade S01-S03 (1080p)",
            size_bytes: Some(36_000_000_000),
            original_language: Some("Japanese"),
            existing: None,
            wanted_seasons: &[2, 3],
        },
    )?;
    let dialect_free_native_scoring = subsplease_dec.accepted
        && jpsub_dec
            .rejections
            .contains(&"japanese_sub_only".to_owned())
        && pack_wanted_dec.accepted
        && pack_unwanted_dec
            .rejections
            .contains(&"pack_contains_unwanted_seasons".to_owned());
    let honest_anime_source_handling = !random_grp_dec.accepted
        && random_grp_dec
            .rejections
            .contains(&"quality_not_allowed".to_owned());

    let payload_bt_dir = sandbox_dir.join("payload-bt");
    std::fs::create_dir_all(&payload_bt_dir).map_err(|e| e.to_string())?;
    let payload_bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(&payload_bt_dir)
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true),
        )
        .await
        .map_err(|e| format!("init payload bt: {e}"))?,
    );
    let payload_store = Store::connect_memory().await.map_err(|e| e.to_string())?;
    let rd_mock = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("sandbox-token", dl_root)
                .with_base_url("http://127.0.0.1:9")
                .with_allow_insecure_http_for_tests(true),
        )
        .map_err(|e| e.to_string())?,
    );
    let payload_orch = DownloadOrchestrator::new(payload_store.clone(), dl_root)
        .with_real_debrid(rd_mock)
        .with_bittorrent(payload_bt);

    let malware_snap = payload_orch
        .start_download(
            StartDownloadSpec::new(
                "sl-malware",
                DomainProtocol::RealDebrid,
                DownloadRequest {
                    release_guid: "sl-malware".to_owned(),
                    title: "Sandbox.Malware.2026.1080p".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: None,
                    save_dir: Some(dl_root.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_payload_expectation(PayloadExpectation::SingleMedia)
            .with_torrent_bytes(synthetic_multi_file_torrent_bytes(
                "MalwarePack",
                &[("Movie.mkv", 2_000_000), ("CodecSetup.exe", 4096)],
            )),
        )
        .await
        .map_err(|e| format!("malware payload check: {e}"))?;
    let malware_rejected_no_reroute = malware_snap.state == OrchestratorState::Failed
        && malware_snap.protocol == DomainProtocol::RealDebrid
        && malware_snap.rerouted_from.is_none()
        && matches!(
            malware_snap.failure_cause,
            Some(DownloadFailureCause::InvalidPayload { .. })
        );

    let zero_video_snap = payload_orch
        .start_download(
            StartDownloadSpec::new(
                "sl-zero-video",
                DomainProtocol::RealDebrid,
                DownloadRequest {
                    release_guid: "sl-zero-video".to_owned(),
                    title: "Sandbox.ArchiveOnly.2026.1080p".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: None,
                    save_dir: Some(dl_root.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_payload_expectation(PayloadExpectation::AnyVideo)
            .with_torrent_bytes(synthetic_multi_file_torrent_bytes(
                "ArchiveOnly",
                &[("movie.part1.rar", 5_000_000), ("README.txt", 256)],
            )),
        )
        .await
        .map_err(|e| format!("zero-video payload check: {e}"))?;
    let zero_video_rejected_no_reroute = zero_video_snap.state == OrchestratorState::Failed
        && zero_video_snap.protocol == DomainProtocol::RealDebrid
        && zero_video_snap.rerouted_from.is_none()
        && matches!(
            zero_video_snap.failure_cause,
            Some(DownloadFailureCause::InvalidPayload { .. })
        );

    let bad_pack_snap = payload_orch
        .start_download(
            StartDownloadSpec::new(
                "sl-bad-pack",
                DomainProtocol::RealDebrid,
                DownloadRequest {
                    release_guid: "sl-bad-pack".to_owned(),
                    title: "Sandbox.Show.S01.1080p.WEB-DL".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: None,
                    save_dir: Some(dl_root.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 4 })
            .with_torrent_bytes(synthetic_single_file_torrent_bytes()),
        )
        .await
        .map_err(|e| format!("bad-pack payload check: {e}"))?;
    let bad_pack_rejected_no_reroute = bad_pack_snap.state == OrchestratorState::Failed
        && bad_pack_snap.protocol == DomainProtocol::RealDebrid
        && bad_pack_snap.rerouted_from.is_none()
        && matches!(
            bad_pack_snap.failure_cause,
            Some(DownloadFailureCause::InvalidPayload { .. })
        );
    let _ = payload_store.shutdown().await;

    let shadow_store = Store::connect_memory().await.map_err(|e| e.to_string())?;
    let shadow_ctx = AppContext::from_store(Arc::new(shadow_store.clone()), false)
        .await
        .map_err(|e| e.to_string())?;
    shadow_ctx
        .seed_native_defaults()
        .await
        .map_err(|e| e.to_string())?;
    let now = Utc::now();
    let earlier = now - chrono::Duration::days(10);
    let mut movie_for_shadow = movie_title;
    movie_for_shadow.added_at = earlier;
    shadow_store
        .upsert_title(&movie_for_shadow)
        .await
        .map_err(|e| e.to_string())?;
    let mut probed_for_shadow = probed_dv_file;
    probed_for_shadow.imported_at = earlier;
    shadow_store
        .upsert_media_file(
            &MediaTarget::Title {
                id: "sl-movie".to_owned(),
            },
            &probed_for_shadow,
            &["en".to_owned()],
            true,
        )
        .await
        .map_err(|e| e.to_string())?;
    let mut anime_for_shadow = anime_title;
    anime_for_shadow.added_at = earlier;
    shadow_store
        .upsert_title(&anime_for_shadow)
        .await
        .map_err(|e| e.to_string())?;
    for s in 1..=2u32 {
        let sid = format!("sl-anime-s{s:02}");
        shadow_store
            .upsert_season(&Season {
                id: sid.clone(),
                title_id: "sl-anime".to_owned(),
                season_number: s,
                monitored: true,
            })
            .await
            .map_err(|e| e.to_string())?;
        for ep in 1..=4u32 {
            shadow_store
                .upsert_episode(
                    &sid,
                    &Episode {
                        id: format!("sl-anime-s{s:02}e{ep:02}"),
                        title_id: "sl-anime".to_owned(),
                        season_number: s,
                        episode_number: ep,
                        absolute_number: Some((s - 1) * 4 + ep),
                        name: Some(format!("Ep {ep}")),
                        air_date: NaiveDate::from_ymd_opt(2025, s, ep),
                        monitored: true,
                        canon_status: CanonStatus::Canon,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    let shadow_cycle = run_shadow_cycle(
        &shadow_store,
        None,
        &ShadowCycleConfig {
            run_id: Some("sl-shadow-run".to_owned()),
            app: ShadowAppScope::All,
            use_stored_history: false,
            feed_releases: vec![
                IndexerRelease {
                    guid: "sl-f1".to_owned(),
                    indexer_id: "sl-idx".to_owned(),
                    title: "Sandbox.Probe.2026.1080p.WEB-DL.H264-GRP".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(4_000_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(now),
                    categories: vec![2000],
                },
                IndexerRelease {
                    guid: "sl-f2".to_owned(),
                    indexer_id: "sl-idx".to_owned(),
                    title: "[RandomGroup] Sandbox Blade - S01E01 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "sl-f3".to_owned(),
                    indexer_id: "sl-idx".to_owned(),
                    title: "[SubsPlease] Sandbox Blade - S01E02 (1080p) Japanese Sub.mkv"
                        .to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "sl-f4".to_owned(),
                    indexer_id: "sl-idx".to_owned(),
                    title: "[SubsPlease] Sandbox Blade S01-S02 (1080p)".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(12_000_000_000),
                    seeders: Some(40),
                    leechers: Some(2),
                    published_at: Some(now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "sl-f5-malware".to_owned(),
                    indexer_id: "sl-idx".to_owned(),
                    title: "[SubsPlease] Sandbox Blade - S01E03 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(25),
                    leechers: Some(1),
                    published_at: Some(now),
                    categories: vec![5070],
                },
            ],
            legacy_decisions: vec![
                LegacyDecision {
                    app: "radarr".to_owned(),
                    release_title: "Sandbox.Probe.2026.1080p.WEB-DL.H264-GRP".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("sl-movie".to_owned()),
                    episode_id: None,
                    custom_format_score: None,
                    occurred_at: Some(now),
                    event_id: Some("sl-ev-1".to_owned()),
                    size_bytes: Some(4_000_000_000),
                    indexer_id: Some("sl-idx".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[RandomGroup] Sandbox Blade - S01E01 (1080p).mkv".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("sl-anime".to_owned()),
                    episode_id: Some("sl-anime-s01e01".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(now),
                    event_id: Some("sl-ev-2".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("sl-idx".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[SubsPlease] Sandbox Blade - S01E02 (1080p) Japanese Sub.mkv"
                        .to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("sl-anime".to_owned()),
                    episode_id: Some("sl-anime-s01e02".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(now),
                    event_id: Some("sl-ev-3".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("sl-idx".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[SubsPlease] Sandbox Blade - S01E03 (1080p).mkv".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("sl-anime".to_owned()),
                    episode_id: Some("sl-anime-s01e03".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(now),
                    event_id: Some("sl-ev-4".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("sl-idx".to_owned()),
                },
            ],
            candidate_torrent_bytes: BTreeMap::from([(
                "sl-f5-malware".to_owned(),
                synthetic_multi_file_torrent_bytes("malware_pkg", &[("install.exe", 1024)]),
            )]),
            now: Some(now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .map_err(|e| format!("shift-left shadow cycle: {e}"))?;
    let batched_evals_persisted = shadow_store
        .list_releases_for_target(&MediaTarget::Title {
            id: "sl-movie".to_owned(),
        })
        .await
        .map_err(|e| e.to_string())?
        .len()
        == 1
        && shadow_store
            .list_releases_for_target(&MediaTarget::Title {
                id: "sl-anime".to_owned(),
            })
            .await
            .map_err(|e| e.to_string())?
            .len()
            == 1;
    let outcome_classified_shadow_diffs = shadow_cycle.total_intentional_improvements == 5
        && shadow_cycle.total_regressions == 0
        && shadow_cycle
            .by_improvement_reason
            .contains_key("mediaprobe_ground_truth")
        && shadow_cycle
            .by_improvement_reason
            .contains_key("honest_anime_source")
        && shadow_cycle
            .by_improvement_reason
            .contains_key("clean_rego_rejection")
        && shadow_cycle
            .by_improvement_reason
            .contains_key("multi_season_pack")
        && shadow_cycle
            .by_improvement_reason
            .contains_key("payload_rejected");
    shadow_ctx.shutdown().await;
    drop(shadow_ctx);
    let _ = shadow_store.shutdown().await;

    let uhd_parsed = parse_release(
        "Sandbox.Movie.2026.4K.UHD.BluRay.x265.Eng-Subs.Japanese-GRP",
        DomainMediaKind::Movie,
    );
    let uhd_and_lang_split_ok = uhd_parsed.quality.resolution
        == rustarrr_domain::Resolution::Uhd2160
        && uhd_parsed.languages == vec!["Japanese".to_owned()];

    let cfg_loaded = RustarrrConfig::load_from_str(
        "[daemon]\nrss_interval_secs = 420\nauto_import = false\n[import]\njellyfin_provider_id_tags = false\n",
        "sandbox.toml",
    )
    .map_err(|e| format!("schematic config load: {e}"))?;
    let schema_a = render_config_schema().map_err(|e| e.to_string())?;
    let committed_schema = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog/rustarrr.config.schema.json"),
    )
    .map_err(|e| format!("read committed config schema: {e}"))?;
    let schematic_config_ok = cfg_loaded.daemon.rss_interval_secs == 420
        && !cfg_loaded.daemon.auto_import
        && !cfg_loaded.import.jellyfin_provider_id_tags
        && schema_a == committed_schema;

    let pack_tmp = sandbox_dir.join("pack-import-check");
    let pack_dl_root = pack_tmp.join("dl");
    let pack_lib_root = pack_tmp.join("lib");
    let pack_src_dir = pack_dl_root.join("Sandbox.Pack.S01.1080p");
    std::fs::create_dir_all(&pack_src_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&pack_lib_root).map_err(|e| e.to_string())?;
    std::fs::copy(
        mkv_path,
        pack_src_dir.join("Sandbox.Pack.S01E01.1080p.WEB-DL.mkv"),
    )
    .map_err(|e| e.to_string())?;
    std::fs::copy(
        mkv_path,
        pack_src_dir.join("Sandbox.Pack.S01E02.1080p.WEB-DL.mkv"),
    )
    .map_err(|e| e.to_string())?;

    let aired_store = Store::connect_memory().await.map_err(|e| e.to_string())?;
    let aired_ctx = AppContext::from_store(Arc::new(aired_store.clone()), false)
        .await
        .map_err(|e| e.to_string())?
        .with_import_roots(ImportRoots::new(vec![pack_lib_root], vec![pack_dl_root]))
        .with_jellyfin_provider_id_tags(true);
    aired_store
        .upsert_title(&Title {
            id: "tvdb:991122".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Sandbox Aired Check".to_owned(),
            sort_name: "sandbox aired check".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(991122),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: Some(2),
            added_at: Utc::now(),
        })
        .await
        .map_err(|e| e.to_string())?;
    aired_store
        .upsert_season(&Season {
            id: "tvdb:991122-s01".to_owned(),
            title_id: "tvdb:991122".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .map_err(|e| e.to_string())?;
    aired_store
        .upsert_episode(
            "tvdb:991122-s01",
            &Episode {
                id: "tvdb:991122-s01e01".to_owned(),
                title_id: "tvdb:991122".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: None,
                name: Some("Ep 1".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 1),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    let aired_first = run_aired_episode_check_once(&aired_ctx, Utc::now().date_naive()).await?;
    let aired_second = run_aired_episode_check_once(&aired_ctx, Utc::now().date_naive()).await?;
    let aired_monitor_deduped_ok = aired_first.newly_emitted_episodes == vec!["tvdb:991122-s01e01"]
        && aired_second.newly_emitted_episodes.is_empty();

    let pack_out = aired_ctx
        .library_import(LibraryImportInput {
            title_id: "tvdb:991122".to_owned(),
            source_path: pack_src_dir.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .map_err(|e| format!("sandbox pack import: {e:?}"))?;
    let pack_import_and_provider_id_tags_ok = pack_out.imported_files.len() == 2
        && pack_out.imported_files.iter().all(|f| {
            f.destination_path
                .contains("Sandbox Aired Check [tvdbid-991122]/Season 01/")
        })
        && !pack_src_dir.exists();
    aired_ctx.shutdown().await;
    drop(aired_ctx);
    let _ = aired_store.shutdown().await;

    Ok(json!({
        "mediaprobeGroundTruthUpgrades": mediaprobe_ground_truth_upgrades,
        "invalidPayloadMalwareRejectedNoReroute": malware_rejected_no_reroute,
        "invalidPayloadZeroVideoRejectedNoReroute": zero_video_rejected_no_reroute,
        "invalidPayloadBadPackRejectedNoReroute": bad_pack_rejected_no_reroute,
        "dialectFreeNativeScoring": dialect_free_native_scoring,
        "honestAnimeSourceHandling": honest_anime_source_handling,
        "outcomeClassifiedShadowDiffs": outcome_classified_shadow_diffs,
        "batchedEvaluationsPersisted": batched_evals_persisted,
        "uhdAndAudioSubtitleSplit": uhd_and_lang_split_ok,
        "schematicConfigAndSchema": schematic_config_ok,
        "packImportAndProviderIdTags": pack_import_and_provider_id_tags_ok,
        "airedMonitorDeduped": aired_monitor_deduped_ok,
        "shadowImprovementReasons": shadow_cycle.by_improvement_reason,
    }))
}

async fn cmd_e2e_sandbox(
    sandbox_dir: &Path,
    mkv_path: &Path,
    mp4_path: Option<&Path>,
    torrent_source: Option<&str>,
) -> Result<(), String> {
    std::fs::create_dir_all(sandbox_dir).map_err(|e| e.to_string())?;
    let lib_root = sandbox_dir.join("library");
    let dl_root = sandbox_dir.join("downloads");
    let bt_dir = sandbox_dir.join("bt-downloads");
    let plays_dir = sandbox_dir.join("plays-cache");
    let sub_cache = sandbox_dir.join("sub-cache");
    let db_path = sandbox_dir.join("surrealkv-db");
    for dir in [&lib_root, &dl_root, &bt_dir, &plays_dir, &sub_cache] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }

    let rd_readonly = check_real_debrid_readonly().await?;
    let bt_client = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(&bt_dir)
                .with_disable_dht(torrent_source.is_none())
                .with_disable_trackers(torrent_source.is_none())
                .with_disable_lsd(true),
        )
        .await
        .map_err(|e| format!("init librqbit: {e}"))?,
    );
    let live_bt_result = check_live_bittorrent(&bt_client, &bt_dir, torrent_source).await;
    let dmca_fell_back = check_dmca_fallback_to_offline_bittorrent(sandbox_dir, &dl_root).await?;
    let plays_eviction_ok = check_plays_cache_eviction(&plays_dir, Arc::clone(&bt_client)).await?;
    let shift_left_native = check_shift_left_native_engine(sandbox_dir, &dl_root, mkv_path).await?;

    let staged_src_mkv = dl_root.join("Open.Movie.Sandbox.2026.1080p.WEB-DL.mkv");
    std::fs::copy(mkv_path, &staged_src_mkv).map_err(|e| e.to_string())?;
    let (mkv_summary, mp4_summary, embedded_rules) =
        check_media_probes_and_embedded_rules(mkv_path, mp4_path, &staged_src_mkv)?;

    let jf_mock = spawn_mock_jellyfin().await?;
    let app = build_app().map_err(|e| format!("build app: {e:?}"))?;
    let paths = SandboxPaths {
        db_path,
        lib_root,
        dl_root,
        sub_cache,
    };
    let first =
        verify_import_subtitles_and_surfaces(&app, &paths, &staged_src_mkv, jf_mock.addr).await?;
    let (restart_cursor_recovery_ok, four_place_delete_ok, jf_delete_called, cancelled_downloads) =
        verify_restart_and_four_place_delete(&app, &paths, &jf_mock, &first).await?;

    jf_mock.task.abort();
    let jf_refresh_count = jf_mock.refreshed.lock().await.len();

    let mut surfaces = first.surfaces;
    if let Some(obj) = surfaces.as_object_mut() {
        obj.insert(
            "restartCursorRecovery".to_owned(),
            json!(restart_cursor_recovery_ok),
        );
    }

    let report = json!({
        "realDebridReadOnly": rd_readonly,
        "liveBitTorrent": live_bt_result,
        "dmcaFallbackToBitTorrent": dmca_fell_back,
        "playsCacheEviction": plays_eviction_ok,
        "shiftLeftNative": shift_left_native,
        "mkvProbe": mkv_summary,
        "mp4Probe": mp4_summary,
        "embeddedTrackRules": embedded_rules,
        "import": {
            "mediaFileId": first.media_file_id,
            "crc32Present": first.crc32.is_some(),
            "jellyfinRefreshed": jf_refresh_count > 0,
            "jellyfinNaming": first.dest_path.contains("Open Movie Sandbox (2026)"),
        },
        "subtitles": first.subtitles,
        "surfaces": surfaces,
        "fourPlaceDelete": {
            "passed": four_place_delete_ok,
            "jellyfinDeleteCalled": jf_delete_called,
            "cancelledDownloads": cancelled_downloads,
        },
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let res = match args.get(1).map(String::as_str) {
        Some("release-parity") => {
            if args.len() < 4 {
                Err("usage: live_verify release-parity <releases.json> <import-db>".to_owned())
            } else {
                cmd_release_parity(Path::new(&args[2]), Path::new(&args[3])).await
            }
        }
        Some("shadow-live") => {
            if args.len() < 3 {
                Err("usage: live_verify shadow-live <import-db>".to_owned())
            } else {
                cmd_shadow_live(Path::new(&args[2])).await
            }
        }
        Some("e2e-sandbox") => {
            if args.len() < 4 {
                Err("usage: live_verify e2e-sandbox <sandbox-dir> <mkv-path> [mp4-path] [torrent-source]".to_owned())
            } else {
                let mp4 = args
                    .get(4)
                    .map(String::as_str)
                    .filter(|s| !s.is_empty() && *s != "-")
                    .map(Path::new);
                let torrent = args
                    .get(5)
                    .map(String::as_str)
                    .filter(|s| !s.is_empty() && *s != "-");
                cmd_e2e_sandbox(Path::new(&args[2]), Path::new(&args[3]), mp4, torrent).await
            }
        }
        _ => Err("usage: live_verify <release-parity|shadow-live|e2e-sandbox> ...".to_owned()),
    };

    if let Err(err) = res {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
