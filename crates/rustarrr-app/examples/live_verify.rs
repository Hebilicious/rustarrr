use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acid_cat_core::capnp::{CapnpMode, DialOptions, dial};
use acid_cat_core::http::HttpClient;
use acid_cat_core::{Outcome, Session, SubscribeOptions};
use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{NaiveDate, Utc};
use reqwest::Client;
use rustarrr_app::engines::{build_scoring_engine, profile_record_to_policy_profile};
use rustarrr_app::schema::{
    LibraryAddInput, LibraryImportInput, LibraryRemoveInput, MediaKind, ProfileSetInput,
    SubtitleCheckInput, SubtitleGetInput, SubtitleSyncInput, SubtitleSyncMode,
};
use rustarrr_app::shadow::{ShadowAppScope, ShadowCycleConfig, build_shadow_diff_report};
use rustarrr_app::surfaces::{TARGET_API, run_daemon_serve};
use rustarrr_app::{
    AppContext, AppEndpointConfig, AuthContext, SCOPE_ADMIN, SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE,
    build_app, run_shadow_cycle,
};
use rustarrr_domain::{
    CanonStatus, DownloadClient, DownloadProtocol as DomainProtocol, DownloadRequest,
    EpisodeMetadata, ExternalIds, Indexer, MediaKind as DomainMediaKind, TitleMetadata,
};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadOrchestrator, PlayEntryRecord, PlaysCacheManager,
    RealDebridClient, RealDebridConfig, StartDownloadSpec,
};
use rustarrr_import::{ImportRoots, JellyfinClient, JellyfinConfig, probe_file};
use rustarrr_indexers::{BackoffPolicy, IndexerManager, TorznabConfig, TorznabIndexer};
use rustarrr_meta::evaluate_aired_guard;
use rustarrr_parse::parse_release;
use rustarrr_policy::{AppDialect, ExistingRelease, ReleaseEvaluationInput};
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
    radarr: Vec<RadarrReleaseBatch>,
    sonarr: Vec<SonarrReleaseBatch>,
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
struct RadarrReleaseBatch {
    quality_profile_id: i64,
    original_language: String,
    #[serde(default)]
    existing: Option<ExistingFileInfo>,
    releases: Vec<LiveReleaseItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SonarrReleaseBatch {
    series_type: String,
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
    #[serde(default)]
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

    let mut radarr_total = 0u64;
    let mut radarr_matched_title_total = 0u64;
    let mut radarr_approval_domain_total = 0u64;
    let mut radarr_quality_ok = 0u64;
    let mut radarr_cf_ok = 0u64;
    let mut radarr_score_ok = 0u64;
    let mut radarr_policy_rej_ok = 0u64;
    let mut radarr_approval_ok = 0u64;
    let mut radarr_mismatch_buckets: BTreeMap<String, u64> = BTreeMap::new();

    for batch in &data.radarr {
        let pid = format!("radarr:profile:{}", batch.quality_profile_id);
        let profile_rec = profiles
            .get(&pid)
            .ok_or_else(|| format!("missing profile {pid}"))?;
        let profile = profile_record_to_policy_profile(profile_rec, DomainMediaKind::Movie);

        for rel in &batch.releases {
            radarr_total += 1;
            let parsed = parse_release(&rel.title, DomainMediaKind::Movie);
            let mut input = ReleaseEvaluationInput::new(AppDialect::Radarr, parsed.clone());
            input.size_bytes = Some(rel.size);
            input.original_language = Some(batch.original_language.clone());
            input.assume_original_language_if_unknown = true;
            input.existing = batch.existing.as_ref().map(|ex| ExistingRelease {
                quality_name: ex.quality_name.clone(),
                cf_score: ex.cf_score,
                proper: ex.proper,
                repack: ex.repack,
                real: ex.real,
            });

            let dec = radarr_engine
                .evaluate(&profile, &input)
                .map_err(|e| e.to_string())?;

            let actual_quality = input.effective_quality_name();
            if actual_quality.eq_ignore_ascii_case(&rel.quality) {
                radarr_quality_ok += 1;
            } else {
                *radarr_mismatch_buckets
                    .entry(format!(
                        "radarr:quality:{}->{}",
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
                radarr_cf_ok += 1;
            } else {
                *radarr_mismatch_buckets
                    .entry(format!("radarr:cf:{:?}->{:?}", expected_cfs, actual_cfs))
                    .or_insert(0) += 1;
            }

            if dec.total_score == rel.custom_format_score {
                radarr_score_ok += 1;
            } else {
                *radarr_mismatch_buckets
                    .entry(format!(
                        "radarr:score:{}->{}",
                        rel.custom_format_score, dec.total_score
                    ))
                    .or_insert(0) += 1;
            }

            if !rel
                .rejections
                .iter()
                .any(|r| is_unmatched_title_rejection(r))
            {
                radarr_matched_title_total += 1;
                let exp_q_rej = rel.rejections.iter().any(|r| is_quality_rejection(r));
                let act_q_rej = dec.rejections.iter().any(|r| r == "quality_not_allowed");
                let exp_cf_rej = rel.rejections.iter().any(|r| is_cf_score_rejection(r));
                let act_cf_rej = dec.rejections.iter().any(|r| r == "below_min_format_score");
                if exp_q_rej == act_q_rej && exp_cf_rej == act_cf_rej {
                    radarr_policy_rej_ok += 1;
                } else {
                    *radarr_mismatch_buckets
                        .entry(format!(
                            "radarr:rej:q({exp_q_rej}->{act_q_rej}),cf({exp_cf_rej}->{act_cf_rej})"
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
                radarr_approval_domain_total += 1;
                if dec.accepted == rel.approved {
                    radarr_approval_ok += 1;
                } else {
                    *radarr_mismatch_buckets
                        .entry(format!(
                            "radarr:approved:{}->{}",
                            rel.approved, dec.accepted
                        ))
                        .or_insert(0) += 1;
                }
            }
        }
    }

    let mut sonarr_total = 0u64;
    let mut sonarr_matched_title_total = 0u64;
    let mut sonarr_approval_domain_total = 0u64;
    let mut sonarr_quality_ok = 0u64;
    let mut sonarr_cf_ok = 0u64;
    let mut sonarr_score_ok = 0u64;
    let mut sonarr_policy_rej_ok = 0u64;
    let mut sonarr_approval_ok = 0u64;
    let mut sonarr_mismatch_buckets: BTreeMap<String, u64> = BTreeMap::new();

    for batch in &data.sonarr {
        let pid = format!("sonarr:profile:{}", batch.quality_profile_id);
        let kind = if batch.series_type.eq_ignore_ascii_case("anime") {
            DomainMediaKind::Anime
        } else {
            DomainMediaKind::Series
        };
        let profile_rec = profiles
            .get(&pid)
            .ok_or_else(|| format!("missing profile {pid}"))?;
        let profile = profile_record_to_policy_profile(profile_rec, kind);

        for rel in &batch.releases {
            sonarr_total += 1;
            let parsed = parse_release(&rel.title, kind);
            let mut input = ReleaseEvaluationInput::new(AppDialect::Sonarr, parsed.clone());
            input.size_bytes = Some(rel.size);
            input.original_language = Some(batch.original_language.clone());
            input.assume_original_language_if_unknown = true;
            input.existing = batch.existing.as_ref().map(|ex| ExistingRelease {
                quality_name: ex.quality_name.clone(),
                cf_score: ex.cf_score,
                proper: ex.proper,
                repack: ex.repack,
                real: ex.real,
            });

            let dec = sonarr_engine
                .evaluate(&profile, &input)
                .map_err(|e| e.to_string())?;

            let actual_quality = input.effective_quality_name();
            if actual_quality.eq_ignore_ascii_case(&rel.quality) {
                sonarr_quality_ok += 1;
            } else {
                *sonarr_mismatch_buckets
                    .entry(format!(
                        "sonarr:quality:{}->{}",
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
                sonarr_cf_ok += 1;
            } else {
                *sonarr_mismatch_buckets
                    .entry(format!("sonarr:cf:{:?}->{:?}", expected_cfs, actual_cfs))
                    .or_insert(0) += 1;
            }

            if dec.total_score == rel.custom_format_score {
                sonarr_score_ok += 1;
            } else {
                *sonarr_mismatch_buckets
                    .entry(format!(
                        "sonarr:score:{}->{}",
                        rel.custom_format_score, dec.total_score
                    ))
                    .or_insert(0) += 1;
            }

            if !rel
                .rejections
                .iter()
                .any(|r| is_unmatched_title_rejection(r))
            {
                sonarr_matched_title_total += 1;
                let exp_q_rej = rel.rejections.iter().any(|r| is_quality_rejection(r));
                let act_q_rej = dec.rejections.iter().any(|r| r == "quality_not_allowed");
                let exp_cf_rej = rel.rejections.iter().any(|r| is_cf_score_rejection(r));
                let act_cf_rej = dec.rejections.iter().any(|r| r == "below_min_format_score");
                if exp_q_rej == act_q_rej && exp_cf_rej == act_cf_rej {
                    sonarr_policy_rej_ok += 1;
                } else {
                    *sonarr_mismatch_buckets
                        .entry(format!(
                            "sonarr:rej:q({exp_q_rej}->{act_q_rej}),cf({exp_cf_rej}->{act_cf_rej})"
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
                sonarr_approval_domain_total += 1;
                if dec.accepted == rel.approved {
                    sonarr_approval_ok += 1;
                } else {
                    *sonarr_mismatch_buckets
                        .entry(format!(
                            "sonarr:approved:{}->{}",
                            rel.approved, dec.accepted
                        ))
                        .or_insert(0) += 1;
                }
            }
        }
    }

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

    let pct = |ok: u64, total: u64| -> f64 {
        if total == 0 {
            0.0
        } else {
            ((ok as f64) * 10000.0 / (total as f64)).round() / 100.0
        }
    };

    let out = json!({
        "radarr": {
            "total": radarr_total,
            "matchedTitleTotal": radarr_matched_title_total,
            "approvalDomainTotal": radarr_approval_domain_total,
            "qualityMatch": radarr_quality_ok,
            "qualityPct": pct(radarr_quality_ok, radarr_total),
            "cfMatch": radarr_cf_ok,
            "cfPct": pct(radarr_cf_ok, radarr_total),
            "scoreMatch": radarr_score_ok,
            "scorePct": pct(radarr_score_ok, radarr_total),
            "policyRejectionMatch": radarr_policy_rej_ok,
            "policyRejectionPct": pct(radarr_policy_rej_ok, radarr_matched_title_total),
            "approvalMatch": radarr_approval_ok,
            "approvalParityPct": pct(radarr_approval_ok, radarr_approval_domain_total),
            "mismatchBuckets": radarr_mismatch_buckets,
        },
        "sonarr": {
            "total": sonarr_total,
            "matchedTitleTotal": sonarr_matched_title_total,
            "approvalDomainTotal": sonarr_approval_domain_total,
            "qualityMatch": sonarr_quality_ok,
            "qualityPct": pct(sonarr_quality_ok, sonarr_total),
            "cfMatch": sonarr_cf_ok,
            "cfPct": pct(sonarr_cf_ok, sonarr_total),
            "scoreMatch": sonarr_score_ok,
            "scorePct": pct(sonarr_score_ok, sonarr_total),
            "policyRejectionMatch": sonarr_policy_rej_ok,
            "policyRejectionPct": pct(sonarr_policy_rej_ok, sonarr_matched_title_total),
            "approvalMatch": sonarr_approval_ok,
            "approvalParityPct": pct(sonarr_approval_ok, sonarr_approval_domain_total),
            "mismatchBuckets": sonarr_mismatch_buckets,
        },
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

    let divergence_summary: Vec<Value> = diff
        .divergences
        .iter()
        .map(|d| {
            json!({
                "app": d.app,
                "targetKind": d.target_kind,
                "rustarrrDecision": d.rustarrr_decision,
                "legacyAction": d.legacy_action,
                "divergenceKind": d.divergence_kind,
                "score": d.score,
                "rejections": d.rejections,
            })
        })
        .collect();

    let out = json!({
        "configuredTorznabIndexers": configured_torznab,
        "runId": cycle.run.id,
        "grabsIssued": cycle.run.summary.get("grabs_issued").cloned().unwrap_or(json!(0)),
        "totalEvaluated": diff.total_evaluated,
        "totalMatches": diff.total_matches,
        "totalDivergences": diff.total_divergences,
        "totalFeedEvaluated": diff.total_feed_evaluated,
        "totalHistoryReplayEvaluated": diff.total_history_replay_evaluated,
        "feedIndexersOk": diff.total_feed_indexers_ok,
        "feedIndexersFailed": diff.total_feed_indexers_failed,
        "byKind": diff.by_kind,
        "byApp": cycle.run.summary.get("by_app").cloned().unwrap_or(json!({})),
        "divergencesSample": divergence_summary,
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

    let torrent_payload = Arc::new(synthetic_single_file_torrent_bytes());
    let torrent_payload_srv = Arc::clone(&torrent_payload);
    let dmca_router = Router::new()
        .route(
            "/torrents/addMagnet",
            post(|| async {
                (
                    StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
                    Json(json!({ "error": "infringing_file", "error_code": 35 })),
                )
            }),
        )
        .route(
            "/torrents/addTorrent",
            axum::routing::put(|| async {
                (
                    StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
                    Json(json!({ "error": "infringing_file", "error_code": 35 })),
                )
            }),
        )
        .route(
            "/sample.torrent",
            get(move || {
                let data = Arc::clone(&torrent_payload_srv);
                async move { (StatusCode::OK, (*data).clone()) }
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
        dmca_orch.start_download(StartDownloadSpec::new(
            "e2e-dmca-fallback",
            DomainProtocol::RealDebrid,
            DownloadRequest {
                release_guid: "e2e-dmca-1".to_owned(),
                title: "Sandbox.DMCA.Fallback.Test.2026.1080p".to_owned(),
                magnet_uri: None,
                torrent_url: Some(format!("http://{addr}/sample.torrent")),
                info_hash: None,
                save_dir: Some(offline_bt_dir.to_string_lossy().into_owned()),
                sequential: false,
            },
        )),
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
            "/Items",
            get(|| async {
                Json(json!({
                    "Items": [{
                        "Id": "jf-e2e-item-1",
                        "Name": "Open Movie Sandbox",
                        "Path": "/sandbox/Open Movie Sandbox (2026)/Open Movie Sandbox (2026).mkv"
                    }]
                }))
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
                capnp_port: Some(0),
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

    let torrent_payload = Arc::new(synthetic_single_file_torrent_bytes());
    let torrent_srv = Router::new().route(
        "/active.torrent",
        get(move || {
            let data = Arc::clone(&torrent_payload);
            async move { (StatusCode::OK, (*data).clone()) }
        }),
    );
    let torrent_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let torrent_addr = torrent_listener.local_addr().map_err(|e| e.to_string())?;
    let torrent_task = tokio::spawn(async move {
        let _ = axum::serve(torrent_listener, torrent_srv).await;
    });

    let active_snap = orch
        .start_download(StartDownloadSpec::new(
            "e2e-active-dl-1",
            DomainProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "e2e-active-guid".to_owned(),
                title: "Open.Movie.Sandbox.2026.2160p".to_owned(),
                magnet_uri: None,
                torrent_url: Some(format!("http://{torrent_addr}/active.torrent")),
                info_hash: None,
                save_dir: Some(offline_bt_dir.to_string_lossy().into_owned()),
                sequential: false,
            },
        ))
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
    torrent_task.abort();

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
