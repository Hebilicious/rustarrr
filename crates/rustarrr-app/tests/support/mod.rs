#![allow(dead_code)]

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::{
    Json, Router,
    extract::Path as AxumPath,
    http::StatusCode,
    routing::{delete, get, post},
};
use chrono::{Duration, Utc};
use rustarrr_app::AppContext;
use rustarrr_app::schema::CachedStream;
use rustarrr_domain::{
    AudioStreamInfo, DownloadClient, DownloadItem, DownloadProtocol, DownloadState, ExtensionError,
    ExternalIds, Indexer, IndexerQuery, IndexerRelease, MediaFile, MediaKind, MediaProbeSummary,
    MetadataMatch, MetadataQuery, MetadataSource, PolicyDecision, RuleScore, SubtitleCandidate,
    SubtitleFile, SubtitleProvider, SubtitleQuery, Title, TitleMetadata,
};
use rustarrr_download::{
    DownloadOrchestrator, QBittorrentClient, QBittorrentConfig, RealDebridClient, RealDebridConfig,
};
use rustarrr_store::{
    DownloadCheckpoint, IndexerRecord, MediaTarget, MetadataCacheEntry, ProfileRecord,
    RulePackRecord, Store,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

fn ebml_vint_size(len: usize) -> Vec<u8> {
    if len < 0x7f {
        vec![0x80 | (len as u8)]
    } else if len < 0x3fff {
        let v = 0x4000u16 | (len as u16);
        v.to_be_bytes().to_vec()
    } else {
        let v = 0x20_0000u32 | (len as u32);
        v.to_be_bytes()[1..].to_vec()
    }
}

fn ebml_elem(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint_size(payload.len()));
    out.extend_from_slice(payload);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    ebml_elem(id, &bytes[first_nz..])
}

fn ebml_str(id: &[u8], s: &str) -> Vec<u8> {
    ebml_elem(id, s.as_bytes())
}

pub fn build_test_mkv() -> Vec<u8> {
    let mut header_body = Vec::new();
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x86], 1));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf7], 1));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf2], 4));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf3], 8));
    header_body.extend_from_slice(&ebml_str(&[0x42, 0x82], "matroska"));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x87], 4));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x85], 2));
    let ebml_hdr = ebml_elem(&[0x1a, 0x45, 0xdf, 0xa3], &header_body);

    let mut info_body = Vec::new();
    info_body.extend_from_slice(&ebml_uint(&[0x2a, 0xd7, 0xb1], 1_000_000));
    info_body.extend_from_slice(&ebml_str(&[0x4d, 0x80], "rustarrr-test"));
    info_body.extend_from_slice(&ebml_str(&[0x57, 0x41], "rustarrr-test"));
    let info = ebml_elem(&[0x15, 0x49, 0xa9, 0x66], &info_body);

    let mut video_track = Vec::new();
    video_track.extend_from_slice(&ebml_uint(&[0xd7], 1));
    video_track.extend_from_slice(&ebml_uint(&[0x73, 0xc5], 101));
    video_track.extend_from_slice(&ebml_uint(&[0x83], 1));
    video_track.extend_from_slice(&ebml_str(&[0x86], "V_MPEGH/ISO/HEVC"));
    let mut video_cfg = Vec::new();
    video_cfg.extend_from_slice(&ebml_uint(&[0xb0], 1920));
    video_cfg.extend_from_slice(&ebml_uint(&[0xba], 1080));
    video_track.extend_from_slice(&ebml_elem(&[0xe0], &video_cfg));

    let mut audio_track = Vec::new();
    audio_track.extend_from_slice(&ebml_uint(&[0xd7], 2));
    audio_track.extend_from_slice(&ebml_uint(&[0x73, 0xc5], 102));
    audio_track.extend_from_slice(&ebml_uint(&[0x83], 2));
    audio_track.extend_from_slice(&ebml_str(&[0x86], "A_EAC3"));
    audio_track.extend_from_slice(&ebml_str(&[0x22, 0xb5, 0x9c], "eng"));
    let audio_cfg = ebml_uint(&[0x9f], 6);
    audio_track.extend_from_slice(&ebml_elem(&[0xe1], &audio_cfg));

    let mut sub_track = Vec::new();
    sub_track.extend_from_slice(&ebml_uint(&[0xd7], 3));
    sub_track.extend_from_slice(&ebml_uint(&[0x73, 0xc5], 103));
    sub_track.extend_from_slice(&ebml_uint(&[0x83], 17));
    sub_track.extend_from_slice(&ebml_str(&[0x86], "S_TEXT/UTF8"));
    sub_track.extend_from_slice(&ebml_str(&[0x22, 0xb5, 0x9c], "eng"));
    sub_track.extend_from_slice(&ebml_uint(&[0x88], 1));
    sub_track.extend_from_slice(&ebml_uint(&[0x55, 0xaa], 0));
    sub_track.extend_from_slice(&ebml_str(&[0x53, 0x6e], "English"));

    let mut tracks_body = Vec::new();
    tracks_body.extend_from_slice(&ebml_elem(&[0xae], &video_track));
    tracks_body.extend_from_slice(&ebml_elem(&[0xae], &audio_track));
    tracks_body.extend_from_slice(&ebml_elem(&[0xae], &sub_track));
    let tracks_el = ebml_elem(&[0x16, 0x54, 0xae, 0x6b], &tracks_body);

    let cues = [
        (
            1000u64,
            2000u64,
            "Welcome to the mission briefing everyone.",
        ),
        (4000, 2500, "We leave at sunrise for the northern ridge."),
        (7500, 2000, "Check your equipment and stay on channel four."),
        (
            10500,
            2200,
            "Every team member must report before departure.",
        ),
    ];
    let mut clusters = Vec::new();
    for (start_ms, dur_ms, text) in cues {
        let mut block_bytes = Vec::with_capacity(4 + text.len());
        block_bytes.push(0x80 | 3u8);
        block_bytes.extend_from_slice(&0i16.to_be_bytes());
        block_bytes.push(0x00);
        block_bytes.extend_from_slice(text.as_bytes());

        let mut bg = Vec::new();
        bg.extend_from_slice(&ebml_elem(&[0xa1], &block_bytes));
        bg.extend_from_slice(&ebml_uint(&[0x9b], dur_ms));

        let mut cluster = Vec::new();
        cluster.extend_from_slice(&ebml_uint(&[0xe7], start_ms));
        cluster.extend_from_slice(&ebml_elem(&[0xa0], &bg));
        clusters.extend_from_slice(&ebml_elem(&[0x1f, 0x43, 0xb6, 0x75], &cluster));
    }

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks_el);
    seg_body.extend_from_slice(&clusters);
    let segment = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body);

    let mut out = ebml_hdr;
    out.extend_from_slice(&segment);
    out
}

pub const ENGLISH_SRT: &str = "\
1
00:00:01,000 --> 00:00:03,000
Welcome to the mission briefing everyone.

2
00:00:04,000 --> 00:00:06,500
We leave at sunrise for the northern ridge.

3
00:00:07,500 --> 00:00:09,500
Check your equipment and stay on channel four.

4
00:00:10,500 --> 00:00:12,700
Every team member must report before departure.
";

pub const THAI_SRT: &str = "\
1
00:00:01,000 --> 00:00:03,000
ยินดีต้อนรับทุกคนเข้าสู่การสรุปภารกิจ

2
00:00:04,000 --> 00:00:06,500
เราจะออกเดินทางตอนพระอาทิตย์ขึ้นไปยังสันเขาทางเหนือ

3
00:00:07,500 --> 00:00:09,500
ตรวจสอบอุปกรณ์ของคุณและอยู่ในช่องสี่

4
00:00:10,500 --> 00:00:12,700
สมาชิกทุกคนต้องรายงานตัวก่อนออกเดินทาง
";

pub struct MockSubtitleProvider;

impl SubtitleProvider for MockSubtitleProvider {
    fn id(&self) -> &str {
        "mock-subs"
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        query: &'life1 SubtitleQuery,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<Vec<SubtitleCandidate>, ExtensionError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let langs = query.languages.clone();
        Box::pin(async move {
            let mut out = Vec::new();
            for lang in langs {
                if lang.eq_ignore_ascii_case("en") || lang.eq_ignore_ascii_case("th") {
                    out.push(SubtitleCandidate {
                        id: format!("cand-{lang}"),
                        provider: "mock-subs".to_owned(),
                        language: lang.to_ascii_lowercase(),
                        release_name: Some("Example.Film.2024.1080p.WEB-DL-GRP".to_owned()),
                        hearing_impaired: false,
                        hash_matched: true,
                        score: 95,
                    });
                }
            }
            Ok(out)
        })
    }

    fn download<'life0, 'life1, 'async_trait>(
        &'life0 self,
        candidate_id: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let id = candidate_id.to_owned();
        Box::pin(async move {
            match id.as_str() {
                "cand-en" => Ok(ENGLISH_SRT.as_bytes().to_vec()),
                "cand-th" => Ok(THAI_SRT.as_bytes().to_vec()),
                _ => Err(ExtensionError::NotFound {
                    message: format!("unknown candidate {id}"),
                }),
            }
        })
    }
}

pub struct MockIndexer {
    pub id: String,
    pub releases: Vec<IndexerRelease>,
    pub fail: Arc<AtomicBool>,
}

impl Indexer for MockIndexer {
    fn id(&self) -> &str {
        &self.id
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        query: &'life1 IndexerQuery,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<IndexerRelease>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let fail = self.fail.load(Ordering::Acquire);
        let releases = self.releases.clone();
        let needle = query.text.clone().unwrap_or_default().to_ascii_lowercase();
        Box::pin(async move {
            if fail {
                return Err(ExtensionError::RateLimited {
                    message: "HTTP 429 rate limited".to_owned(),
                    retry_after_secs: Some(60),
                });
            }
            let normalized_needle = needle.replace(['.', '_', '-'], " ");
            Ok(releases
                .into_iter()
                .filter(|r| {
                    normalized_needle.is_empty()
                        || r.title
                            .to_ascii_lowercase()
                            .replace(['.', '_', '-'], " ")
                            .contains(&normalized_needle)
                })
                .collect())
        })
    }

    fn feed<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<IndexerRelease>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let fail = self.fail.load(Ordering::Acquire);
        let releases = self.releases.clone();
        Box::pin(async move {
            if fail {
                return Err(ExtensionError::Unavailable {
                    message: "feed offline".to_owned(),
                });
            }
            Ok(releases)
        })
    }

    fn test<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let fail = self.fail.load(Ordering::Acquire);
        Box::pin(async move {
            if fail {
                return Err(ExtensionError::Unavailable {
                    message: "test failed".to_owned(),
                });
            }
            Ok(())
        })
    }
}

pub struct MockMetadataSource {
    pub matches: Vec<MetadataMatch>,
}

impl MetadataSource for MockMetadataSource {
    fn id(&self) -> &str {
        "mock-meta"
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        query: &'life1 MetadataQuery,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<MetadataMatch>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let needle = query.text.to_ascii_lowercase();
        let kind = query.kind;
        let matches = self.matches.clone();
        Box::pin(async move {
            Ok(matches
                .into_iter()
                .filter(|m| {
                    m.name.to_ascii_lowercase().contains(&needle)
                        && kind.is_none_or(|k| k == m.kind)
                })
                .collect())
        })
    }

    fn fetch_title<'life0, 'life1, 'async_trait>(
        &'life0 self,
        ids: &'life1 ExternalIds,
        kind: MediaKind,
    ) -> Pin<Box<dyn Future<Output = Result<TitleMetadata, ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let ids = ids.clone();
        Box::pin(async move {
            Ok(TitleMetadata {
                name: "External Title".to_owned(),
                kind,
                year: Some(2025),
                aliases: vec!["External Alias".to_owned()],
                external_ids: ids,
                aired_episode_count: None,
                episodes: Vec::new(),
            })
        })
    }
}

pub async fn seed_fixture_store(
    store: &Store,
    library_root: &Path,
    download_root: &Path,
) -> (String, String) {
    let now = Utc::now();
    let movie_dir = library_root.join("Example Film (2024)");
    std::fs::create_dir_all(&movie_dir).expect("create movie dir");
    let media_path = movie_dir.join("Example Film (2024).mkv");
    std::fs::write(&media_path, build_test_mkv()).expect("write media mkv");
    let sub_path = movie_dir.join("Example Film (2024).en.srt");
    std::fs::write(&sub_path, ENGLISH_SRT).expect("write en srt");

    let import_src = download_root.join("added.s01e01.mkv");
    std::fs::write(&import_src, build_test_mkv()).expect("write download source mkv");

    store
        .upsert_profile(&ProfileRecord {
            id: "default-1080p".to_owned(),
            name: "HD-1080p".to_owned(),
            kind: MediaKind::Movie,
            cutoff_score: 0,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned()],
            config: json!({
                "cutoff": "web_dl_1080p",
                "min_format_score": 0,
            }),
        })
        .await
        .expect("seed profile");

    store
        .upsert_rule_pack(&RulePackRecord {
            id: "default-scoring".to_owned(),
            name: "Default Scoring".to_owned(),
            version: "scoring-v1".to_owned(),
            enabled: true,
            rego_source: "package rustarrr.custom\nimport rego.v1\ndefault ok := true".to_owned(),
            updated_at: now,
        })
        .await
        .expect("seed rule pack");

    store
        .upsert_indexer(&IndexerRecord {
            id: "idx-nyaa".to_owned(),
            name: "Nyaa".to_owned(),
            definition: "nyaasi".to_owned(),
            enabled: true,
            priority: 25,
            settings: json!({ "base_url": "https://nyaa.si" }),
            backoff_until: None,
            last_error: None,
        })
        .await
        .expect("seed indexer");

    store
        .upsert_title(&Title {
            id: "title-1".to_owned(),
            kind: MediaKind::Movie,
            name: "Example Film".to_owned(),
            sort_name: "example film".to_owned(),
            year: Some(2024),
            aliases: vec!["Sample Movie".to_owned()],
            external_ids: ExternalIds {
                tmdb: Some(1001),
                imdb: Some("tt0001001".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("default-1080p".to_owned()),
            root_path: Some(library_root.to_string_lossy().into_owned()),
            aired_episode_count: None,
            added_at: now,
        })
        .await
        .expect("seed title");

    let media_size = std::fs::metadata(&media_path).expect("media meta").len();
    store
        .upsert_media_file(
            &MediaTarget::Title {
                id: "title-1".to_owned(),
            },
            &MediaFile {
                id: "file-1".to_owned(),
                path: media_path.to_string_lossy().into_owned(),
                size_bytes: media_size,
                crc32: Some(0x1a2b_3c4d),
                jellyfin_item_id: None,
                probe: MediaProbeSummary {
                    container: Some("matroska".to_owned()),
                    video_codec: Some("hevc".to_owned()),
                    width: Some(1280),
                    height: Some(720),
                    hdr_format: None,
                    duration_secs: Some(15),
                    audio_streams: vec![AudioStreamInfo {
                        index: 1,
                        codec: "eac3".to_owned(),
                        language: Some("en".to_owned()),
                        channels: Some(6),
                    }],
                    subtitle_streams: Vec::new(),
                },
                imported_at: now,
            },
            &["en".to_owned()],
            true,
        )
        .await
        .expect("seed media file");

    store
        .upsert_subtitle_file(&SubtitleFile {
            id: "sub-1".to_owned(),
            media_file_id: "file-1".to_owned(),
            language: "en".to_owned(),
            path: sub_path.to_string_lossy().into_owned(),
            source: "embedded".to_owned(),
            verified: true,
            synced: true,
        })
        .await
        .expect("seed subtitle");

    let rel = IndexerRelease {
        guid: "rel-1".to_owned(),
        indexer_id: "idx-nyaa".to_owned(),
        title: "Example.Film.2024.1080p.WEB-DL.H265-GRP".to_owned(),
        download_url: None,
        magnet_uri: Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned()),
        info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        size_bytes: Some(4_200_000_000),
        seeders: Some(42),
        leechers: Some(3),
        published_at: Some(now),
        categories: vec![2000],
    };
    store
        .record_release_evaluation(
            "rel-1",
            &rel,
            None,
            &MediaTarget::Title {
                id: "title-1".to_owned(),
            },
            &PolicyDecision {
                accepted: true,
                total_score: 120,
                matched_rules: vec![RuleScore {
                    rule_name: "web_dl_1080p".to_owned(),
                    score: 120,
                }],
                rejections: Vec::new(),
            },
        )
        .await
        .expect("seed release");

    store
        .grab_release_atomic(
            "rel-1",
            &MediaTarget::Title {
                id: "title-1".to_owned(),
            },
            &DownloadItem {
                id: "dl-1".to_owned(),
                protocol: DownloadProtocol::RealDebrid,
                name: rel.title.clone(),
                state: DownloadState::Downloading,
                progress_bps: 5000,
                total_bytes: 4_200_000_000,
                downloaded_bytes: 2_100_000_000,
                output_path: None,
                error: None,
            },
            json!({
                "downloadId": "dl-1",
                "titleId": "title-1",
                "releaseGuid": "rel-1",
                "releaseTitle": rel.title,
                "indexerId": "idx-nyaa",
                "protocol": "real_debrid",
                "decision": { "accepted": true, "totalScore": 120, "matchedRules": [], "rejections": [] },
                "reason": "seeded"
            }),
        )
        .await
        .expect("seed download");

    let _ = store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: DownloadItem {
                    id: "dl-1".to_owned(),
                    protocol: DownloadProtocol::RealDebrid,
                    name: rel.title,
                    state: DownloadState::Downloading,
                    progress_bps: 5000,
                    total_bytes: 4_200_000_000,
                    downloaded_bytes: 2_100_000_000,
                    output_path: None,
                    error: None,
                },
                imported: false,
                external_id: Some("rd-seeded-1".to_owned()),
                orchestrator_state: Some("downloading".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("seed download checkpoint");

    let streams = vec![CachedStream {
        stream_id: "stream-1".to_owned(),
        url: "https://debrid.invalid/streams/stream-1".to_owned(),
        quality: "1080p WEB-DL".to_owned(),
        audio: "EAC3 5.1".to_owned(),
        size_bytes: 4_200_000_000,
        cached: true,
        provider: "real_debrid".to_owned(),
    }];
    store
        .put_metadata_cache(&MetadataCacheEntry {
            namespace: "streams".to_owned(),
            cache_key: "title-1".to_owned(),
            payload: serde_json::to_string(&streams).expect("serialize streams"),
            cached_at: now,
            expires_at: now + Duration::hours(1),
        })
        .await
        .expect("seed cached stream");

    (
        media_path.to_string_lossy().into_owned(),
        import_src.to_string_lossy().into_owned(),
    )
}

pub type PollGate = Arc<AsyncMutex<Option<(Arc<Notify>, Arc<Notify>)>>>;

pub struct MockDownloadBackend {
    pub orch: Arc<DownloadOrchestrator>,
    pub rd_submits: Arc<AtomicUsize>,
    pub rd_cancels: Arc<AtomicUsize>,
    pub qb_submits: Arc<AtomicUsize>,
    pub qb_cancels: Arc<AtomicUsize>,
    pub qb_delete_files_cancels: Arc<AtomicUsize>,
    pub qb_completed: Arc<AtomicBool>,
    pub qb_poll_gate: PollGate,
    pub rd_base_url: String,
    pub qb_base_url: String,
    _server: JoinHandle<()>,
}

impl Drop for MockDownloadBackend {
    fn drop(&mut self) {
        self._server.abort();
    }
}

pub async fn attach_mock_downloads(
    ctx: AppContext,
    dl_root: PathBuf,
    resume: bool,
) -> (AppContext, MockDownloadBackend) {
    let rd_submits = Arc::new(AtomicUsize::new(0));
    let rd_cancels = Arc::new(AtomicUsize::new(0));
    let qb_submits = Arc::new(AtomicUsize::new(0));
    let qb_cancels = Arc::new(AtomicUsize::new(0));
    let qb_delete_files_cancels = Arc::new(AtomicUsize::new(0));
    let qb_completed = Arc::new(AtomicBool::new(false));
    let qb_poll_gate: PollGate = Arc::new(AsyncMutex::new(None));
    let content_file = dl_root.join("completed.mkv");
    let _ = std::fs::write(&content_file, b"mock-media-payload");
    let content_path_str = content_file.to_string_lossy().into_owned();

    let rd_sub_c = Arc::clone(&rd_submits);
    let rd_del_c = Arc::clone(&rd_cancels);
    let qb_sub_c = Arc::clone(&qb_submits);
    let qb_del_c = Arc::clone(&qb_cancels);
    let qb_del_files_c = Arc::clone(&qb_delete_files_cancels);
    let qb_done_c = Arc::clone(&qb_completed);
    let qb_gate_c = Arc::clone(&qb_poll_gate);

    let router = Router::new()
        .route("/torrents", get(|| async { (StatusCode::OK, Json(json!([]))) }))
        .route(
            "/torrents/addMagnet",
            post(move || {
                let c = Arc::clone(&rd_sub_c);
                async move {
                    let n = c.fetch_add(1, Ordering::AcqRel) + 1;
                    (
                        StatusCode::CREATED,
                        Json(json!({ "id": format!("rd-job-{n}"), "uri": "" })),
                    )
                }
            }),
        )
        .route(
            "/torrents/selectFiles/{id}",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/torrents/info/{id}",
            get(|AxumPath(id): AxumPath<String>| async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": id,
                        "filename": "Example.Film.2024.1080p.WEB-DL.mkv",
                        "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "bytes": 4_200_000_000u64,
                        "status": "downloading",
                        "progress": 50.0,
                        "files": [{ "id": 1, "path": "/Example.Film.2024.1080p.WEB-DL.mkv", "bytes": 4_200_000_000u64, "selected": 1 }],
                        "links": []
                    })),
                )
            }),
        )
        .route(
            "/torrents/delete/{id}",
            delete(move || {
                let c = Arc::clone(&rd_del_c);
                async move {
                    c.fetch_add(1, Ordering::AcqRel);
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route("/api/v2/auth/login", post(|| async { (StatusCode::OK, "Ok.") }))
        .route(
            "/api/v2/torrents/add",
            post(move || {
                let c = Arc::clone(&qb_sub_c);
                async move {
                    c.fetch_add(1, Ordering::AcqRel);
                    (StatusCode::OK, "Ok.")
                }
            }),
        )
        .route(
            "/api/v2/torrents/info",
            get(move || {
                let done = Arc::clone(&qb_done_c);
                let gate = Arc::clone(&qb_gate_c);
                let path = content_path_str.clone();
                async move {
                    let maybe_gate = gate.lock().await.take();
                    if let Some((entered, release)) = maybe_gate {
                        entered.notify_one();
                        release.notified().await;
                    }
                    let is_done = done.load(Ordering::Acquire);
                    (
                        StatusCode::OK,
                        Json(json!([{
                            "hash": "0123456789abcdef0123456789abcdef01234567",
                            "name": "Example.Magnet.2024.1080p",
                            "state": if is_done { "uploading" } else { "downloading" },
                            "progress": if is_done { 1.0 } else { 0.5 },
                            "size": 2_000_000_000u64,
                            "total_size": 2_000_000_000u64,
                            "downloaded": if is_done { 2_000_000_000u64 } else { 1_000_000_000u64 },
                            "completed": if is_done { 2_000_000_000u64 } else { 1_000_000_000u64 },
                            "amount_left": if is_done { 0u64 } else { 1_000_000_000u64 },
                            "content_path": path,
                            "save_path": path
                        }])),
                    )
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
                        "name": "Example.Magnet.2024.1080p.WEB-DL.mkv",
                        "size": 2_000_000_000u64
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
            post(move |body: String| {
                let c = Arc::clone(&qb_del_c);
                let df = Arc::clone(&qb_del_files_c);
                async move {
                    c.fetch_add(1, Ordering::AcqRel);
                    if body.contains("deleteFiles=true") {
                        df.fetch_add(1, Ordering::AcqRel);
                    }
                    (StatusCode::OK, "Ok.")
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock dl");
    let addr = listener.local_addr().expect("mock dl addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base_url = format!("http://{addr}");

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("mock-rd-token", dl_root.clone())
                .with_base_url(base_url.clone())
                .with_allow_insecure_http_for_tests(true),
        )
        .expect("mock rd client"),
    );
    let qb = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(base_url.clone(), "", ""))
            .expect("mock qb client"),
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((**ctx.store()).clone(), dl_root)
            .with_real_debrid(Arc::clone(&rd))
            .with_qbittorrent(Arc::clone(&qb))
            .with_fallback_protocol(Some(DownloadProtocol::QBittorrent)),
    );
    let mut clients: HashMap<DownloadProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    clients.insert(DownloadProtocol::RealDebrid, rd);
    clients.insert(DownloadProtocol::QBittorrent, qb);

    let ctx = ctx.with_download_backend(Arc::clone(&orch), clients);
    if resume {
        ctx.resume_downloads_if_allowed().await;
    }

    (
        ctx,
        MockDownloadBackend {
            orch,
            rd_submits,
            rd_cancels,
            qb_submits,
            qb_cancels,
            qb_delete_files_cancels,
            qb_completed,
            qb_poll_gate,
            rd_base_url: base_url.clone(),
            qb_base_url: base_url,
            _server: server,
        },
    )
}
