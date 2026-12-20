use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use rustarrr_domain::{
    AudioStreamInfo, CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode,
    ExternalIds, IndexerRelease, MediaFile, MediaKind, MediaProbeSummary, ParsedRelease,
    PolicyDecision, Quality, QualitySource, ReleaseType, Resolution, RuleScore, Season,
    SubtitleFile, SubtitleStreamInfo, Title,
};
use rustarrr_store::{
    DeleteScope, DownloadStateUpdate, IndexerRecord, MediaTarget, ProfileRecord,
    ReleaseEvaluationInput, RulePackRecord, Store, StoreConfig, StoreCredentials, StoreResult,
};
use serde::Serialize;
use serde_json::json;

const BASE_TIMESTAMP_SECS: i64 = 1_767_225_600;
const SECONDS_PER_DAY: i64 = 86_400;
const BASE_AIR_YEAR: i32 = 2025;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchMode {
    Embedded,
    Ws,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchPhase {
    All,
    Seed,
    Idle,
    Steady,
    Verify,
}

#[derive(Debug, Clone, Copy)]
struct WorkloadScale {
    name: &'static str,
    movies: usize,
    series: usize,
    anime: usize,
    seasons_per_show: usize,
    episodes_per_season: usize,
    baseline_episode_files: usize,
    history_days: usize,
    evals_per_day: usize,
    movie_grabs_per_day: usize,
    episode_grabs_per_day: usize,
    extra_events_per_day: usize,
    indexer_updates_per_day: usize,
    fts_queries_per_day: usize,
    missing_sub_queries_per_day: usize,
    provenance_queries_per_day: usize,
    delete_preview_queries_per_day: usize,
    point_lookups_per_day: usize,
}

impl WorkloadScale {
    fn full() -> Self {
        Self {
            name: "full",
            movies: 100,
            series: 70,
            anime: 30,
            seasons_per_show: 2,
            episodes_per_season: 10,
            baseline_episode_files: 400,
            history_days: 30,
            evals_per_day: 96,
            movie_grabs_per_day: 2,
            episode_grabs_per_day: 6,
            extra_events_per_day: 8,
            indexer_updates_per_day: 4,
            fts_queries_per_day: 24,
            missing_sub_queries_per_day: 12,
            provenance_queries_per_day: 16,
            delete_preview_queries_per_day: 4,
            point_lookups_per_day: 24,
        }
    }

    fn smoke() -> Self {
        Self {
            name: "smoke",
            movies: 5,
            series: 3,
            anime: 2,
            seasons_per_show: 2,
            episodes_per_season: 3,
            baseline_episode_files: 10,
            history_days: 2,
            evals_per_day: 6,
            movie_grabs_per_day: 1,
            episode_grabs_per_day: 1,
            extra_events_per_day: 2,
            indexer_updates_per_day: 1,
            fts_queries_per_day: 4,
            missing_sub_queries_per_day: 2,
            provenance_queries_per_day: 2,
            delete_preview_queries_per_day: 2,
            point_lookups_per_day: 4,
        }
    }

    fn shows(&self) -> usize {
        self.series + self.anime
    }

    fn total_episodes(&self) -> usize {
        self.shows() * self.seasons_per_show * self.episodes_per_season
    }

    fn baseline_media_files(&self) -> usize {
        self.movies + self.baseline_episode_files
    }

    fn grabs_per_day(&self) -> usize {
        self.movie_grabs_per_day + self.episode_grabs_per_day
    }

    fn events_per_day(&self) -> usize {
        self.grabs_per_day() * 7 + self.extra_events_per_day
    }
}

#[derive(Debug)]
struct CliArgs {
    mode: BenchMode,
    phase: BenchPhase,
    scale: WorkloadScale,
    data_dir: Option<PathBuf>,
    surrealkv_query: Option<String>,
    ws_url: Option<String>,
    user: Option<String>,
    pass: Option<String>,
    namespace: String,
    database: String,
    day_index: Option<usize>,
    days: usize,
    settle_ms: u64,
    expected_days_total: Option<usize>,
}

impl CliArgs {
    fn parse() -> Result<Self, String> {
        let mut mode = BenchMode::Embedded;
        let mut phase = BenchPhase::All;
        let mut scale = WorkloadScale::full();
        let mut history_days_override = None;
        let mut data_dir = None;
        let mut surrealkv_query = None;
        let mut ws_url = None;
        let mut user = None;
        let mut pass = None;
        let mut namespace = "rustarrr".to_owned();
        let mut database = "main".to_owned();
        let mut day_index = None;
        let mut days = 1_usize;
        let mut settle_ms = 1_000_u64;
        let mut expected_days_total = None;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--mode" => {
                    let val = args.next().ok_or("--mode requires a value")?;
                    mode = match val.as_str() {
                        "embedded" => BenchMode::Embedded,
                        "ws" => BenchMode::Ws,
                        other => return Err(format!("invalid --mode `{other}`")),
                    };
                }
                "--phase" => {
                    let val = args.next().ok_or("--phase requires a value")?;
                    phase = match val.as_str() {
                        "all" => BenchPhase::All,
                        "seed" => BenchPhase::Seed,
                        "idle" => BenchPhase::Idle,
                        "steady" => BenchPhase::Steady,
                        "verify" => BenchPhase::Verify,
                        other => return Err(format!("invalid --phase `{other}`")),
                    };
                }
                "--scale" => {
                    let val = args.next().ok_or("--scale requires a value")?;
                    scale = match val.as_str() {
                        "full" => WorkloadScale::full(),
                        "smoke" => WorkloadScale::smoke(),
                        other => return Err(format!("invalid --scale `{other}`")),
                    };
                }
                "--smoke" => {
                    scale = WorkloadScale::smoke();
                }
                "--history-days" => {
                    let val = args.next().ok_or("--history-days requires a value")?;
                    history_days_override = Some(
                        val.parse::<usize>()
                            .map_err(|_| format!("invalid --history-days `{val}`"))?,
                    );
                }
                "--data-dir" => {
                    let val = args.next().ok_or("--data-dir requires a value")?;
                    data_dir = Some(PathBuf::from(val));
                }
                "--surrealkv-query" => {
                    surrealkv_query =
                        Some(args.next().ok_or("--surrealkv-query requires a value")?);
                }
                "--ws-url" => {
                    ws_url = Some(args.next().ok_or("--ws-url requires a value")?);
                }
                "--user" => {
                    user = Some(args.next().ok_or("--user requires a value")?);
                }
                "--pass" => {
                    pass = Some(args.next().ok_or("--pass requires a value")?);
                }
                "--namespace" => {
                    namespace = args.next().ok_or("--namespace requires a value")?;
                }
                "--database" => {
                    database = args.next().ok_or("--database requires a value")?;
                }
                "--day-index" => {
                    let val = args.next().ok_or("--day-index requires a value")?;
                    day_index = Some(
                        val.parse::<usize>()
                            .map_err(|_| format!("invalid --day-index `{val}`"))?,
                    );
                }
                "--days" => {
                    let val = args.next().ok_or("--days requires a value")?;
                    days = val
                        .parse::<usize>()
                        .map_err(|_| format!("invalid --days `{val}`"))?;
                    if days == 0 {
                        return Err("--days must be >= 1".to_owned());
                    }
                }
                "--settle-ms" => {
                    let val = args.next().ok_or("--settle-ms requires a value")?;
                    settle_ms = val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --settle-ms `{val}`"))?;
                }
                "--expected-days-total" => {
                    let val = args
                        .next()
                        .ok_or("--expected-days-total requires a value")?;
                    expected_days_total = Some(
                        val.parse::<usize>()
                            .map_err(|_| format!("invalid --expected-days-total `{val}`"))?,
                    );
                }
                "--help" | "-h" => {
                    eprintln!(
                        "Usage: store_bench [--mode embedded|ws] [--phase all|seed|idle|steady|verify] \
                         [--scale full|smoke|--smoke] [--data-dir PATH] [--surrealkv-query K=V&...] \
                         [--ws-url URL] [--user USER --pass PASS] [--namespace NS] [--database DB] \
                         [--history-days N] [--day-index N] [--days N] [--settle-ms MS] [--expected-days-total N]"
                    );
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument `{other}`")),
            }
        }

        if let Some(days) = history_days_override {
            scale.history_days = days;
        }

        match mode {
            BenchMode::Embedded if data_dir.is_none() => {
                return Err("--data-dir is required for --mode embedded".to_owned());
            }
            BenchMode::Ws if ws_url.is_none() => {
                return Err("--ws-url is required for --mode ws".to_owned());
            }
            _ => {}
        }

        Ok(Self {
            mode,
            phase,
            scale,
            data_dir,
            surrealkv_query,
            ws_url,
            user,
            pass,
            namespace,
            database,
            day_index,
            days,
            settle_ms,
            expected_days_total,
        })
    }

    fn store_config(&self) -> StoreConfig {
        let mut config = match self.mode {
            BenchMode::Embedded => {
                let dir = self.data_dir.as_ref().unwrap();
                match &self.surrealkv_query {
                    Some(query) if !query.is_empty() => {
                        StoreConfig::surrealkv(format!("{}?{query}", dir.display()))
                    }
                    _ => StoreConfig::surrealkv(dir),
                }
            }
            BenchMode::Ws => StoreConfig::websocket(self.ws_url.as_ref().unwrap()),
        };
        config.namespace = self.namespace.clone();
        config.database = self.database.clone();
        if let (Some(username), Some(password)) = (&self.user, &self.pass) {
            config = config.with_credentials(StoreCredentials::Root {
                username: username.clone(),
                password: password.clone(),
            });
        }
        config
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct ProcStatusSnapshot {
    vm_rss_kib: Option<u64>,
    vm_hwm_kib: Option<u64>,
    rss_anon_kib: Option<u64>,
    rss_file_kib: Option<u64>,
    rss_shmem_kib: Option<u64>,
    pss_kib: Option<u64>,
    private_dirty_kib: Option<u64>,
    private_clean_kib: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct ProcIoSnapshot {
    rchar: u64,
    wchar: u64,
    syscr: u64,
    syscw: u64,
    read_bytes: u64,
    write_bytes: u64,
    cancelled_write_bytes: u64,
}

impl ProcIoSnapshot {
    fn delta_since(&self, earlier: &Self) -> Self {
        Self {
            rchar: self.rchar.saturating_sub(earlier.rchar),
            wchar: self.wchar.saturating_sub(earlier.wchar),
            syscr: self.syscr.saturating_sub(earlier.syscr),
            syscw: self.syscw.saturating_sub(earlier.syscw),
            read_bytes: self.read_bytes.saturating_sub(earlier.read_bytes),
            write_bytes: self.write_bytes.saturating_sub(earlier.write_bytes),
            cancelled_write_bytes: self
                .cancelled_write_bytes
                .saturating_sub(earlier.cancelled_write_bytes),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct DiskUsageSnapshot {
    logical_bytes: u64,
    allocated_bytes: u64,
    file_count: u64,
}

impl DiskUsageSnapshot {
    fn delta_since(&self, earlier: &Self) -> DiskUsageDelta {
        DiskUsageDelta {
            logical_bytes: self.logical_bytes as i64 - earlier.logical_bytes as i64,
            allocated_bytes: self.allocated_bytes as i64 - earlier.allocated_bytes as i64,
            file_count: self.file_count as i64 - earlier.file_count as i64,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct DiskUsageDelta {
    logical_bytes: i64,
    allocated_bytes: i64,
    file_count: i64,
}

#[derive(Debug, Default, Serialize)]
struct DayWorkSummary {
    day_index: usize,
    release_evaluations: usize,
    grabs: usize,
    download_updates: usize,
    imports: usize,
    subtitle_upserts: usize,
    extra_events: usize,
    indexer_updates: usize,
    fts_queries: usize,
    fts_hits_total: usize,
    missing_sub_queries: usize,
    missing_sub_rows_total: usize,
    provenance_queries: usize,
    provenance_candidates_total: usize,
    delete_preview_queries: usize,
    delete_preview_records_total: usize,
    point_lookups: usize,
    expected_live_events: usize,
    received_live_events: usize,
    last_event_seq: u64,
    errors: u64,
}

fn parse_required_kib_field(
    content: &str,
    path: &str,
    key: &str,
) -> Result<u64, Box<dyn std::error::Error>> {
    let line = content
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .ok_or_else(|| format!("missing `{key}` in {path}"))?;
    let token = line
        .split_whitespace()
        .next()
        .ok_or_else(|| format!("empty `{key}` in {path}"))?;
    token
        .parse::<u64>()
        .map_err(|e| format!("invalid `{key}` value `{token}` in {path}: {e}").into())
}

fn read_proc_status() -> Result<ProcStatusSnapshot, Box<dyn std::error::Error>> {
    let status = fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("failed to read /proc/self/status: {e}"))?;
    let smaps = fs::read_to_string("/proc/self/smaps_rollup")
        .map_err(|e| format!("failed to read /proc/self/smaps_rollup: {e}"))?;
    Ok(ProcStatusSnapshot {
        vm_rss_kib: Some(parse_required_kib_field(
            &status,
            "/proc/self/status",
            "VmRSS:",
        )?),
        vm_hwm_kib: Some(parse_required_kib_field(
            &status,
            "/proc/self/status",
            "VmHWM:",
        )?),
        rss_anon_kib: Some(parse_required_kib_field(
            &status,
            "/proc/self/status",
            "RssAnon:",
        )?),
        rss_file_kib: Some(parse_required_kib_field(
            &status,
            "/proc/self/status",
            "RssFile:",
        )?),
        rss_shmem_kib: Some(parse_required_kib_field(
            &status,
            "/proc/self/status",
            "RssShmem:",
        )?),
        pss_kib: Some(parse_required_kib_field(
            &smaps,
            "/proc/self/smaps_rollup",
            "Pss:",
        )?),
        private_dirty_kib: Some(parse_required_kib_field(
            &smaps,
            "/proc/self/smaps_rollup",
            "Private_Dirty:",
        )?),
        private_clean_kib: Some(parse_required_kib_field(
            &smaps,
            "/proc/self/smaps_rollup",
            "Private_Clean:",
        )?),
    })
}

fn read_proc_io() -> Result<ProcIoSnapshot, Box<dyn std::error::Error>> {
    let content = fs::read_to_string("/proc/self/io")
        .map_err(|e| format!("failed to read /proc/self/io: {e}"))?;
    let parse_u64 = |key: &str| -> Result<u64, Box<dyn std::error::Error>> {
        let raw = content
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .ok_or_else(|| format!("missing `{key}` in /proc/self/io"))?
            .trim();
        raw.parse::<u64>()
            .map_err(|e| format!("invalid `{key}` value `{raw}` in /proc/self/io: {e}").into())
    };
    Ok(ProcIoSnapshot {
        rchar: parse_u64("rchar:")?,
        wchar: parse_u64("wchar:")?,
        syscr: parse_u64("syscr:")?,
        syscw: parse_u64("syscw:")?,
        read_bytes: parse_u64("read_bytes:")?,
        write_bytes: parse_u64("write_bytes:")?,
        cancelled_write_bytes: parse_u64("cancelled_write_bytes:")?,
    })
}

#[cfg(unix)]
fn allocated_bytes_for(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn allocated_bytes_for(meta: &fs::Metadata) -> u64 {
    meta.len()
}

fn measure_disk_usage(
    root: &Path,
    allow_missing: bool,
) -> Result<DiskUsageSnapshot, Box<dyn std::error::Error>> {
    fn walk(dir: &Path, snap: &mut DiskUsageSnapshot) -> Result<(), Box<dyn std::error::Error>> {
        for entry in fs::read_dir(dir)
            .map_err(|e| format!("failed to read directory `{}`: {e}", dir.display()))?
        {
            let entry =
                entry.map_err(|e| format!("failed to read entry in `{}`: {e}", dir.display()))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("failed to stat `{}`: {e}", path.display()))?;
            if meta.is_dir() {
                walk(&path, snap)?;
            } else if meta.is_file() {
                snap.logical_bytes = snap.logical_bytes.saturating_add(meta.len());
                snap.allocated_bytes = snap
                    .allocated_bytes
                    .saturating_add(allocated_bytes_for(&meta));
                snap.file_count = snap.file_count.saturating_add(1);
            }
        }
        Ok(())
    }

    let exists = root
        .try_exists()
        .map_err(|e| format!("failed to check `{}`: {e}", root.display()))?;
    if !exists {
        if allow_missing {
            return Ok(DiskUsageSnapshot::default());
        }
        return Err(format!("data directory `{}` does not exist", root.display()).into());
    }
    let mut snap = DiskUsageSnapshot::default();
    walk(root, &mut snap)?;
    Ok(snap)
}

fn flush_filesystem(data_dir: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(dir) = data_dir {
        let file = fs::File::open(dir)
            .map_err(|e| format!("failed to open `{}` for fsync: {e}", dir.display()))?;
        file.sync_all()
            .map_err(|e| format!("failed to fsync `{}`: {e}", dir.display()))?;
    }
    let status = Command::new("sync")
        .status()
        .map_err(|e| format!("failed to invoke `sync`: {e}"))?;
    if !status.success() {
        return Err(format!("`sync` exited with status {status}").into());
    }
    Ok(())
}

fn ts_for_day(day: usize, offset_secs: i64) -> DateTime<Utc> {
    let secs = BASE_TIMESTAMP_SECS + (day as i64) * SECONDS_PER_DAY + offset_secs;
    DateTime::from_timestamp(secs, 0).expect("valid synthetic timestamp")
}

fn movie_title_id(idx: usize) -> String {
    format!("title-m-{idx:03}")
}

fn show_title_id(idx: usize, is_anime: bool) -> String {
    if is_anime {
        format!("title-a-{idx:03}")
    } else {
        format!("title-s-{idx:03}")
    }
}

fn season_id(show_idx: usize, season_num: usize) -> String {
    format!("season-{show_idx:03}-s{season_num:02}")
}

fn episode_id(show_idx: usize, season_num: usize, ep_num: usize) -> String {
    format!("ep-{show_idx:03}-s{season_num:02}e{ep_num:02}")
}

fn episode_coords(scale: &WorkloadScale, flat_idx: usize) -> (usize, usize, usize) {
    let eps_per_show = scale.seasons_per_show * scale.episodes_per_season;
    let show_idx = (flat_idx / eps_per_show) % scale.shows();
    let within_show = flat_idx % eps_per_show;
    let season_num = (within_show / scale.episodes_per_season) + 1;
    let ep_num = (within_show % scale.episodes_per_season) + 1;
    (show_idx, season_num, ep_num)
}

fn sample_probe(is_movie: bool, idx: usize) -> MediaProbeSummary {
    MediaProbeSummary {
        container: Some("matroska".to_owned()),
        video_codec: Some(if is_movie { "hevc" } else { "h264" }.to_owned()),
        width: Some(if is_movie && idx.is_multiple_of(2) {
            3840
        } else {
            1920
        }),
        height: Some(if is_movie && idx.is_multiple_of(2) {
            2160
        } else {
            1080
        }),
        hdr_format: if is_movie && idx.is_multiple_of(2) {
            Some("Dolby Vision + HDR10".to_owned())
        } else {
            None
        },
        duration_secs: Some(if is_movie { 7_200 } else { 2_700 }),
        audio_streams: vec![
            AudioStreamInfo {
                index: 1,
                codec: "eac3".to_owned(),
                language: Some("eng".to_owned()),
                channels: Some(6),
            },
            AudioStreamInfo {
                index: 2,
                codec: "aac".to_owned(),
                language: Some("jpn".to_owned()),
                channels: Some(2),
            },
        ],
        subtitle_streams: vec![
            SubtitleStreamInfo {
                index: 3,
                codec: "subrip".to_owned(),
                language: Some("eng".to_owned()),
                title: Some("English Full".to_owned()),
                forced: false,
                default: true,
            },
            SubtitleStreamInfo {
                index: 4,
                codec: "subrip".to_owned(),
                language: Some("tha".to_owned()),
                title: Some("Thai".to_owned()),
                forced: false,
                default: false,
            },
        ],
    }
}

fn build_release_and_decision(
    day: usize,
    slot: usize,
    is_movie: bool,
    accepted: bool,
) -> (IndexerRelease, ParsedRelease, PolicyDecision) {
    let indexers = [
        "idx-knaben",
        "idx-nyaa",
        "idx-subsplease",
        "idx-limetorrents",
        "idx-yts",
        "idx-torznab",
    ];
    let indexer_id = indexers[(day * 13 + slot) % indexers.len()].to_owned();
    let release_title = if is_movie {
        format!("Synthetic.Feature.{slot:03}.2024.2160p.WEB-DL.DDP5.1.DV.HDR.H.265-GROUP{day:02}")
    } else {
        format!(
            "Synthetic.Show.{slot:03}.S01E{:02}.1080p.WEB-DL.AAC2.0.H.264-GROUP{day:02}",
            (slot % 10) + 1
        )
    };
    let release = IndexerRelease {
        guid: format!("guid-d{day:03}-s{slot:04}"),
        indexer_id,
        title: release_title.clone(),
        download_url: Some(format!(
            "https://indexer.example.invalid/dl/d{day:03}/{slot:04}"
        )),
        magnet_uri: Some(format!(
            "magnet:?xt=urn:btih:{day:08x}{slot:032x}&dn=synthetic"
        )),
        info_hash: Some(format!("{day:08x}{slot:032x}")),
        size_bytes: Some(if is_movie {
            14_500_000_000
        } else {
            2_100_000_000
        }),
        seeders: Some(25 + ((slot * 7) % 180) as u32),
        leechers: Some(4 + (slot % 20) as u32),
        published_at: Some(ts_for_day(day, (slot as i64) * 600)),
        categories: vec![if is_movie { 2045 } else { 5040 }],
    };
    let parsed = ParsedRelease {
        raw_title: release_title,
        title: format!("Synthetic Item {slot:03}"),
        year: Some(2024),
        season: if is_movie { None } else { Some(1) },
        seasons: if is_movie { vec![] } else { vec![1] },
        episodes: if is_movie {
            vec![]
        } else {
            vec![((slot % 10) + 1) as u32]
        },
        absolute_episodes: vec![],
        release_type: if is_movie {
            ReleaseType::Movie
        } else {
            ReleaseType::SingleEpisode
        },
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: if is_movie {
                Resolution::Uhd2160
            } else {
                Resolution::Fhd1080
            },
            proper: false,
            repack: slot.is_multiple_of(17),
            real: 0,
        },
        video_codec: Some(if is_movie { "x265" } else { "x264" }.to_owned()),
        hdr: if is_movie {
            vec!["DV".to_owned(), "HDR10".to_owned()]
        } else {
            vec![]
        },
        audio_codec: Some("DDP".to_owned()),
        audio_channels: Some("5.1".to_owned()),
        release_group: Some(format!("GROUP{day:02}")),
        languages: vec!["English".to_owned()],
        edition: None,
    };
    let decision = if accepted {
        PolicyDecision {
            accepted: true,
            total_score: 1_250 + ((slot % 5) as i32) * 50,
            matched_rules: vec![
                RuleScore {
                    rule_name: "trash_web_tier_01".to_owned(),
                    score: 1_000,
                },
                RuleScore {
                    rule_name: "ddplus_atmos".to_owned(),
                    score: 250,
                },
            ],
            rejections: vec![],
        }
    } else {
        PolicyDecision {
            accepted: false,
            total_score: -10_000,
            matched_rules: vec![RuleScore {
                rule_name: "lq_group".to_owned(),
                score: -10_000,
            }],
            rejections: vec!["below_minimum_custom_format_score".to_owned()],
        }
    };
    (release, parsed, decision)
}

async fn seed_baseline_library(store: &Store, scale: &WorkloadScale) -> StoreResult<()> {
    let profiles = [
        ProfileRecord {
            id: "profile-movie-uhd".to_owned(),
            name: "Movie HD/UHD".to_owned(),
            kind: MediaKind::Movie,
            cutoff_score: 1_200,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
            config: json!({ "min_score": 0, "prefer_hdr": true }),
        },
        ProfileRecord {
            id: "profile-series-hd".to_owned(),
            name: "Series 1080p".to_owned(),
            kind: MediaKind::Series,
            cutoff_score: 1_000,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
            config: json!({ "min_score": 0 }),
        },
        ProfileRecord {
            id: "profile-anime-dual".to_owned(),
            name: "Anime Dual Audio".to_owned(),
            kind: MediaKind::Anime,
            cutoff_score: 1_400,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
            config: json!({ "reject_jp_sub_only": true }),
        },
    ];
    for profile in &profiles {
        store.upsert_profile(profile).await?;
    }

    let indexers = [
        ("idx-knaben", "Knaben", "knaben", 10),
        ("idx-nyaa", "Nyaa.si", "nyaasi", 15),
        ("idx-subsplease", "SubsPlease", "subsplease", 15),
        ("idx-limetorrents", "LimeTorrents", "limetorrents", 25),
        ("idx-yts", "YTS", "yts", 30),
        ("idx-torznab", "Torznab Primary", "torznab", 20),
    ];
    for (id, name, def, priority) in indexers {
        store
            .upsert_indexer(&IndexerRecord {
                id: id.to_owned(),
                name: name.to_owned(),
                definition: def.to_owned(),
                enabled: true,
                priority,
                settings: json!({ "categories": [2000, 5000] }),
                backoff_until: None,
                last_error: None,
            })
            .await?;
    }

    for (id, name) in [
        ("pack-trash", "TRaSH Scoring Rules"),
        ("pack-lifecycle", "Plays Cache Lifecycle"),
    ] {
        store
            .upsert_rule_pack(&RulePackRecord {
                id: id.to_owned(),
                name: name.to_owned(),
                version: "1.0.0".to_owned(),
                enabled: true,
                rego_source: "package rustarrr.policy\ndefault allow := true\n".to_owned(),
                updated_at: ts_for_day(0, 0),
            })
            .await?;
    }

    let req_subs = vec!["en".to_owned(), "th".to_owned()];

    for idx in 0..scale.movies {
        let id = movie_title_id(idx);
        let year = 1995 + (idx % 31) as u16;
        let name = format!("Horizon Chronicle {idx:03}");
        let title = Title {
            id: id.clone(),
            kind: MediaKind::Movie,
            name: name.clone(),
            sort_name: name.to_lowercase(),
            year: Some(year),
            aliases: vec![
                format!("Chronicle Alias {idx:03}"),
                format!("Nebula Cut {idx:03}"),
            ],
            external_ids: ExternalIds {
                tmdb: Some(100_000 + idx as u64),
                imdb: Some(format!("tt{:07}", 1_000_000 + idx)),
                jellyfin: Some(format!("jf-movie-{idx:03}")),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("profile-movie-uhd".to_owned()),
            root_path: Some("/media/movies".to_owned()),
            aired_episode_count: None,
            added_at: ts_for_day(0, idx as i64),
        };
        store.upsert_title(&title).await?;

        let mf_id = format!("mf-base-m-{idx:03}");
        let mf_path = format!("/media/movies/{name} ({year})/{name} ({year}).mkv");
        let mf = MediaFile {
            id: mf_id.clone(),
            path: mf_path.clone(),
            size_bytes: 12_000_000_000 + (idx as u64) * 50_000_000,
            crc32: Some(0x1000_0000 + idx as u32),
            jellyfin_item_id: Some(format!("jf-mf-m-{idx:03}")),
            probe: sample_probe(true, idx),
            imported_at: ts_for_day(0, idx as i64),
        };
        store
            .import_media_file_atomic(&MediaTarget::Title { id }, None, &mf, &req_subs)
            .await?;
        store
            .upsert_subtitle_file(&SubtitleFile {
                id: format!("sub-base-m-{idx:03}-en"),
                media_file_id: mf_id,
                language: "en".to_owned(),
                path: mf_path.replace(".mkv", ".en.srt"),
                source: "embedded".to_owned(),
                verified: true,
                synced: true,
            })
            .await?;
    }

    let mut seeded_ep_files = 0usize;
    for show_idx in 0..scale.shows() {
        let is_anime = show_idx >= scale.series;
        let t_id = show_title_id(show_idx, is_anime);
        let name = if is_anime {
            format!("Starlight Blade Saga {show_idx:03}")
        } else {
            format!("Meridian Precinct {show_idx:03}")
        };
        let aliases = if is_anime {
            vec![
                format!("Hoshikari Yaiba {show_idx:03}"),
                format!("Blade Cour {show_idx:03}"),
            ]
        } else {
            vec![format!("Precinct Files {show_idx:03}")]
        };
        let title = Title {
            id: t_id.clone(),
            kind: if is_anime {
                MediaKind::Anime
            } else {
                MediaKind::Series
            },
            name: name.clone(),
            sort_name: name.to_lowercase(),
            year: Some(2015 + (show_idx % 12) as u16),
            aliases,
            external_ids: ExternalIds {
                tvdb: Some(200_000 + show_idx as u64),
                tmdb: Some(300_000 + show_idx as u64),
                anidb: is_anime.then_some(15_000 + show_idx as u64),
                anilist: is_anime.then_some(140_000 + show_idx as u64),
                mal: is_anime.then_some(50_000 + show_idx as u64),
                jellyfin: Some(format!("jf-show-{show_idx:03}")),
                imdb: None,
            },
            monitored: true,
            profile_id: Some(if is_anime {
                "profile-anime-dual".to_owned()
            } else {
                "profile-series-hd".to_owned()
            }),
            root_path: Some(if is_anime {
                "/media/anime".to_owned()
            } else {
                "/media/tv".to_owned()
            }),
            aired_episode_count: Some((scale.seasons_per_show * scale.episodes_per_season) as u32),
            added_at: ts_for_day(0, (scale.movies + show_idx) as i64),
        };
        store.upsert_title(&title).await?;

        let mut abs_num = 1u32;
        for s in 1..=scale.seasons_per_show {
            let s_id = season_id(show_idx, s);
            store
                .upsert_season(&Season {
                    id: s_id.clone(),
                    title_id: t_id.clone(),
                    season_number: s as u32,
                    monitored: true,
                })
                .await?;

            for e in 1..=scale.episodes_per_season {
                let e_id = episode_id(show_idx, s, e);
                let air_date = NaiveDate::from_ymd_opt(
                    BASE_AIR_YEAR,
                    ((s - 1) * 5 + ((e - 1) / 2) + 1).min(12) as u32,
                    ((e * 2) % 28 + 1) as u32,
                );
                let ep = Episode {
                    id: e_id.clone(),
                    title_id: t_id.clone(),
                    season_number: s as u32,
                    episode_number: e as u32,
                    absolute_number: is_anime.then_some(abs_num),
                    name: Some(format!("Episode {s:02}x{e:02}")),
                    air_date,
                    monitored: true,
                    canon_status: if is_anime && e.is_multiple_of(5) {
                        CanonStatus::Filler
                    } else {
                        CanonStatus::Canon
                    },
                };
                abs_num += 1;
                store.upsert_episode(&s_id, &ep).await?;

                if seeded_ep_files < scale.baseline_episode_files {
                    let mf_id = format!("mf-base-ep-{seeded_ep_files:04}");
                    let mf_path =
                        format!("/media/tv/{name}/Season {s:02}/{name} - S{s:02}E{e:02}.mkv");
                    let mf = MediaFile {
                        id: mf_id.clone(),
                        path: mf_path.clone(),
                        size_bytes: 2_200_000_000 + (seeded_ep_files as u64) * 10_000_000,
                        crc32: Some(0x2000_0000 + seeded_ep_files as u32),
                        jellyfin_item_id: Some(format!("jf-mf-ep-{seeded_ep_files:04}")),
                        probe: sample_probe(false, seeded_ep_files),
                        imported_at: ts_for_day(0, seeded_ep_files as i64),
                    };
                    store
                        .import_media_file_atomic(
                            &MediaTarget::Episode { id: e_id },
                            None,
                            &mf,
                            &req_subs,
                        )
                        .await?;
                    store
                        .upsert_subtitle_file(&SubtitleFile {
                            id: format!("sub-base-ep-{seeded_ep_files:04}-en"),
                            media_file_id: mf_id,
                            language: "en".to_owned(),
                            path: mf_path.replace(".mkv", ".en.srt"),
                            source: "opensubtitles".to_owned(),
                            verified: true,
                            synced: true,
                        })
                        .await?;
                    seeded_ep_files += 1;
                }
            }
        }
    }

    Ok(())
}

async fn simulate_day(
    store: &Store,
    scale: &WorkloadScale,
    day: usize,
    run_reads: bool,
    with_live_subscriber: bool,
) -> StoreResult<DayWorkSummary> {
    let mut summary = DayWorkSummary {
        day_index: day,
        expected_live_events: scale.events_per_day(),
        ..DayWorkSummary::default()
    };

    let mut live_sub = if with_live_subscriber {
        let existing = store.events_after(0).await?;
        let after_seq = existing.last().map_or(0, |e| e.seq);
        Some(store.subscribe_events(after_seq).await?)
    } else {
        None
    };

    let req_subs = vec!["en".to_owned(), "th".to_owned()];
    let mut grab_targets: Vec<(String, MediaTarget, bool, usize)> =
        Vec::with_capacity(scale.grabs_per_day());
    let mut eval_batch: Vec<ReleaseEvaluationInput> = Vec::with_capacity(scale.evals_per_day);

    for slot in 0..scale.evals_per_day {
        let is_grab_candidate = slot < scale.grabs_per_day();
        let target = if is_grab_candidate && slot < scale.movie_grabs_per_day {
            let m_idx = ((day - 1) * scale.movie_grabs_per_day + slot) % scale.movies;
            MediaTarget::Title {
                id: movie_title_id(m_idx),
            }
        } else if is_grab_candidate {
            let ep_slot = slot - scale.movie_grabs_per_day;
            let flat =
                scale.baseline_episode_files + (day - 1) * scale.episode_grabs_per_day + ep_slot;
            let (show_idx, s_num, e_num) = episode_coords(scale, flat);
            MediaTarget::Episode {
                id: episode_id(show_idx, s_num, e_num),
            }
        } else if slot.is_multiple_of(4) {
            MediaTarget::Title {
                id: movie_title_id((day * 7 + slot) % scale.movies),
            }
        } else {
            let flat = (day * 19 + slot) % scale.total_episodes();
            let (show_idx, s_num, e_num) = episode_coords(scale, flat);
            MediaTarget::Episode {
                id: episode_id(show_idx, s_num, e_num),
            }
        };

        let is_movie_target = matches!(target, MediaTarget::Title { .. });
        let rel_id = format!("rel-d{day:03}-{slot:04}");
        let accepted = is_grab_candidate || slot % 3 != 0;
        let (release, parsed, decision) =
            build_release_and_decision(day, slot, is_movie_target, accepted);

        if is_grab_candidate {
            grab_targets.push((rel_id.clone(), target.clone(), is_movie_target, slot));
        }
        eval_batch.push(ReleaseEvaluationInput {
            release_id: rel_id,
            release,
            parsed: Some(parsed),
            target,
            decision,
        });
    }
    store.record_release_evaluations_batch(&eval_batch).await?;
    summary.release_evaluations += eval_batch.len();

    for i in 0..scale.indexer_updates_per_day {
        let idx_name = if i.is_multiple_of(2) {
            "idx-knaben"
        } else {
            "idx-nyaa"
        };
        store
            .upsert_indexer(&IndexerRecord {
                id: idx_name.to_owned(),
                name: idx_name.to_owned(),
                definition: idx_name.trim_start_matches("idx-").to_owned(),
                enabled: true,
                priority: 15,
                settings: json!({ "last_rss_day": day, "tick": i }),
                backoff_until: if i.is_multiple_of(2) {
                    Some(ts_for_day(day, 900))
                } else {
                    None
                },
                last_error: if i.is_multiple_of(2) {
                    Some("HTTP 429 rate limited".to_owned())
                } else {
                    None
                },
            })
            .await?;
        summary.indexer_updates += 1;
    }

    for (rel_id, target, is_movie, slot) in &grab_targets {
        let dl_id = format!("dl-d{day:03}-{slot:02}");
        let total_bytes = if *is_movie {
            14_500_000_000_u64
        } else {
            2_100_000_000_u64
        };
        let dl_item = DownloadItem {
            id: dl_id.clone(),
            protocol: if slot.is_multiple_of(3) {
                DownloadProtocol::BitTorrent
            } else {
                DownloadProtocol::RealDebrid
            },
            name: format!("Grab d{day:03} #{slot:02}"),
            state: DownloadState::Queued,
            progress_bps: 0,
            total_bytes,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        };
        let (_dl, ev) = store
            .grab_release_atomic(
                rel_id,
                target,
                &dl_item,
                json!({ "day": day, "release_id": rel_id, "score": 1250 }),
            )
            .await?;
        summary.grabs += 1;
        summary.last_event_seq = ev.seq;

        let progress_steps = [
            (
                DownloadState::Resolving,
                500_u16,
                total_bytes / 20,
                "download.progressed",
            ),
            (
                DownloadState::Downloading,
                2_500_u16,
                total_bytes / 4,
                "download.progressed",
            ),
            (
                DownloadState::Downloading,
                7_500_u16,
                (total_bytes * 3) / 4,
                "download.progressed",
            ),
            (
                DownloadState::Completed,
                10_000_u16,
                total_bytes,
                "download.completed",
            ),
        ];
        for (state, bps, bytes, event_type) in progress_steps {
            let output_path = (state == DownloadState::Completed)
                .then(|| format!("/downloads/complete/{dl_id}.mkv"));
            let (_dl, ev) = store
                .update_download_state_atomic(
                    &dl_id,
                    &DownloadStateUpdate {
                        state,
                        progress_bps: bps,
                        downloaded_bytes: bytes,
                        output_path,
                        error: None,
                        event_type: event_type.to_owned(),
                        payload: json!({ "day": day, "progress_bps": bps }),
                    },
                )
                .await?;
            summary.download_updates += 1;
            summary.last_event_seq = ev.seq;
        }

        let mf_id = format!("mf-d{day:03}-{slot:02}");
        let mf_path = format!("/media/imported/day{day:03}/item-{slot:02}.mkv");
        let mf = MediaFile {
            id: mf_id.clone(),
            path: mf_path.clone(),
            size_bytes: total_bytes,
            crc32: Some(0x3000_0000 + (day as u32) * 100 + *slot as u32),
            jellyfin_item_id: Some(format!("jf-d{day:03}-{slot:02}")),
            probe: sample_probe(*is_movie, day * 10 + *slot),
            imported_at: ts_for_day(day, (*slot as i64) * 3_600),
        };
        let (_mf, ev) = store
            .import_media_file_atomic(target, Some(&dl_id), &mf, &req_subs)
            .await?;
        summary.imports += 1;
        summary.last_event_seq = ev.seq;

        for lang in ["en", "th"] {
            store
                .upsert_subtitle_file(&SubtitleFile {
                    id: format!("sub-d{day:03}-{slot:02}-{lang}"),
                    media_file_id: mf_id.clone(),
                    language: lang.to_owned(),
                    path: mf_path.replace(".mkv", &format!(".{lang}.srt")),
                    source: if lang == "en" {
                        "embedded".to_owned()
                    } else {
                        "llm_translate".to_owned()
                    },
                    verified: true,
                    synced: true,
                })
                .await?;
            summary.subtitle_upserts += 1;
        }
    }

    for i in 0..scale.extra_events_per_day {
        let ev_type = if i.is_multiple_of(2) {
            "episode.aired"
        } else {
            "health.changed"
        };
        let ev = store
            .append_event(
                ev_type,
                Some(&format!("entity-d{day:03}-{i:02}")),
                json!({ "day": day, "index": i }),
                Some(ts_for_day(day, (i as i64) * 1_800)),
            )
            .await?;
        summary.extra_events += 1;
        summary.last_event_seq = ev.seq;
    }

    if run_reads {
        let queries = [
            "Horizon Chronicle",
            "Meridian Precinct",
            "Starlight Blade",
            "Hoshikari Yaiba",
            "Nebula Cut",
            "Precinct Files",
        ];
        for i in 0..scale.fts_queries_per_day {
            let hits = store.search_titles(queries[i % queries.len()], 10).await?;
            if hits.is_empty() {
                summary.errors += 1;
            }
            summary.fts_queries += 1;
            summary.fts_hits_total += hits.len();
        }

        let as_of = NaiveDate::from_ymd_opt(2026, 12, 31).expect("valid date");
        for i in 0..scale.missing_sub_queries_per_day {
            let scoped = if i.is_multiple_of(3) {
                None
            } else {
                let s_idx = i % scale.shows();
                Some(show_title_id(s_idx, s_idx >= scale.series))
            };
            let missing = store
                .missing_subtitles_for_aired_episodes(as_of, scoped.as_deref())
                .await?;
            if scoped.is_none() && missing.is_empty() {
                summary.errors += 1;
            }
            summary.missing_sub_queries += 1;
            summary.missing_sub_rows_total += missing.len();
        }

        for i in 0..scale.provenance_queries_per_day {
            let (_, target, _, _) = &grab_targets[i % grab_targets.len()];
            let prov = store.grab_provenance(target).await?;
            if prov.winner.is_none() || prov.candidates.is_empty() {
                summary.errors += 1;
            }
            summary.provenance_queries += 1;
            summary.provenance_candidates_total += prov.candidates.len();
        }

        for i in 0..scale.delete_preview_queries_per_day {
            let scope = if i.is_multiple_of(2) {
                DeleteScope::Title {
                    id: movie_title_id(i % scale.movies),
                }
            } else {
                let s_idx = i % scale.shows();
                DeleteScope::Title {
                    id: show_title_id(s_idx, s_idx >= scale.series),
                }
            };
            let targets = store.delete_targets(&scope).await?;
            if targets.db_records.is_empty() {
                summary.errors += 1;
            }
            summary.delete_preview_queries += 1;
            summary.delete_preview_records_total += targets.db_records.len();
        }

        for i in 0..scale.point_lookups_per_day {
            let id = if i.is_multiple_of(2) {
                movie_title_id(i % scale.movies)
            } else {
                let s_idx = i % scale.shows();
                show_title_id(s_idx, s_idx >= scale.series)
            };
            if store.get_title(&id).await?.is_none() {
                summary.errors += 1;
            }
            summary.point_lookups += 1;
        }
    }

    if let Some(mut sub) = live_sub.take() {
        let mut prev_seq = 0u64;
        for _ in 0..summary.expected_live_events {
            match tokio::time::timeout(Duration::from_secs(10), sub.next_event()).await {
                Ok(Ok(Some(ev))) => {
                    if ev.seq <= prev_seq {
                        summary.errors += 1;
                    }
                    prev_seq = ev.seq;
                    summary.received_live_events += 1;
                    summary.last_event_seq = ev.seq;
                }
                _ => {
                    summary.errors += 1;
                    break;
                }
            }
        }
        sub.close();
    }

    Ok(summary)
}

async fn run_seed(args: &CliArgs) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let io_start = read_proc_io()?;
    let allow_missing_before_seed = args.mode == BenchMode::Embedded;
    let disk_before = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, allow_missing_before_seed))
        .transpose()?;
    let started = Instant::now();

    let store = Store::open(&args.store_config()).await?;
    seed_baseline_library(&store, &args.scale).await?;

    let mut total_evals = 0usize;
    let mut total_grabs = 0usize;
    let mut total_errors = 0u64;
    for day in 1..=args.scale.history_days {
        let day_sum = simulate_day(&store, &args.scale, day, false, false).await?;
        total_evals += day_sum.release_evaluations;
        total_grabs += day_sum.grabs;
        total_errors += day_sum.errors;
    }

    let status_before_shutdown = read_proc_status()?;
    let io_before_shutdown = read_proc_io()?;
    store.shutdown().await?;
    let io_after_shutdown = read_proc_io()?;
    if args.mode == BenchMode::Embedded {
        flush_filesystem(args.data_dir.as_deref())?;
    }
    let io_after_sync = read_proc_io()?;
    let disk_after = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;
    let elapsed_ms = started.elapsed().as_millis();

    Ok(json!({
        "phase": "seed",
        "mode": match args.mode { BenchMode::Embedded => "embedded", BenchMode::Ws => "ws" },
        "scale": args.scale.name,
        "history_days": args.scale.history_days,
        "seeded": {
            "titles": args.scale.movies + args.scale.shows(),
            "episodes": args.scale.total_episodes(),
            "baseline_media_files": args.scale.baseline_media_files(),
            "history_release_evaluations": total_evals,
            "history_grabs": total_grabs,
            "expected_events_total": args.scale.baseline_media_files() + args.scale.history_days * args.scale.events_per_day(),
        },
        "errors": total_errors,
        "elapsed_ms": elapsed_ms,
        "rss_before_shutdown": status_before_shutdown,
        "io_before_shutdown_delta": io_before_shutdown.delta_since(&io_start),
        "io_after_shutdown_delta": io_after_shutdown.delta_since(&io_start),
        "io_after_sync_delta": io_after_sync.delta_since(&io_start),
        "disk_before": disk_before,
        "disk_after": disk_after,
    }))
}

async fn run_idle(args: &CliArgs) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let _ = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;
    let io_start = read_proc_io()?;
    let started = Instant::now();

    let store = Store::open(&args.store_config()).await?;
    let (events_present, after_seq) = {
        let existing = store.events_after(0).await?;
        (existing.len(), existing.last().map_or(0, |e| e.seq))
    };
    let mut sub = store.subscribe_events(after_seq).await?;
    let found = store.get_title(&movie_title_id(0)).await?.is_some();

    tokio::time::sleep(Duration::from_millis(args.settle_ms)).await;
    let rss_idle = read_proc_status()?;
    let io_idle = read_proc_io()?;
    let disk = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;

    sub.close();
    store.shutdown().await?;
    let elapsed_ms = started.elapsed().as_millis();

    Ok(json!({
        "phase": "idle",
        "mode": match args.mode { BenchMode::Embedded => "embedded", BenchMode::Ws => "ws" },
        "scale": args.scale.name,
        "settle_ms": args.settle_ms,
        "events_present": events_present,
        "last_seq": after_seq,
        "spot_check_found": found,
        "errors": if found { 0 } else { 1 },
        "elapsed_ms": elapsed_ms,
        "rss_idle": rss_idle,
        "io_open_idle_delta": io_idle.delta_since(&io_start),
        "disk": disk,
    }))
}

async fn run_steady(args: &CliArgs) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let start_day = args.day_index.unwrap_or(args.scale.history_days + 1);
    let io_proc_start = read_proc_io()?;
    let disk_before = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;
    let started = Instant::now();

    let store = Store::open(&args.store_config()).await?;
    if args.mode == BenchMode::Embedded {
        flush_filesystem(args.data_dir.as_deref())?;
    }
    let io_after_open = read_proc_io()?;
    let rss_after_open = read_proc_status()?;

    let mut per_day = Vec::with_capacity(args.days);
    let mut total_errors = 0u64;
    let work_started = Instant::now();

    for offset in 0..args.days {
        let day = start_day + offset;
        let day_io_start = read_proc_io()?;
        let day_disk_start = args
            .data_dir
            .as_deref()
            .map(|p| measure_disk_usage(p, false))
            .transpose()?;
        let day_started = Instant::now();

        let summary = simulate_day(&store, &args.scale, day, true, true).await?;
        let day_work_ms = day_started.elapsed().as_millis();
        let day_rss_active = read_proc_status()?;
        let day_io_before_sync = read_proc_io()?;
        if args.mode == BenchMode::Embedded {
            flush_filesystem(args.data_dir.as_deref())?;
        }
        let day_io_after_sync = read_proc_io()?;
        let day_disk_end = args
            .data_dir
            .as_deref()
            .map(|p| measure_disk_usage(p, false))
            .transpose()?;
        let day_disk_delta = match (&day_disk_start, &day_disk_end) {
            (Some(b), Some(a)) => Some(a.delta_since(b)),
            _ => None,
        };
        total_errors += summary.errors;

        per_day.push(json!({
            "day_index": day,
            "work": summary,
            "work_elapsed_ms": day_work_ms,
            "rss_active": day_rss_active,
            "io_before_sync": day_io_before_sync.delta_since(&day_io_start),
            "io_after_sync": day_io_after_sync.delta_since(&day_io_start),
            "disk_after": day_disk_end,
            "disk_delta": day_disk_delta,
        }));
    }

    let work_elapsed_ms = work_started.elapsed().as_millis();
    let rss_active_final = read_proc_status()?;
    let io_before_shutdown = read_proc_io()?;
    store.shutdown().await?;
    let io_after_shutdown = read_proc_io()?;
    if args.mode == BenchMode::Embedded {
        flush_filesystem(args.data_dir.as_deref())?;
    }
    let io_after_sync = read_proc_io()?;
    let disk_after = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;
    let disk_delta = match (&disk_before, &disk_after) {
        (Some(before), Some(after)) => Some(after.delta_since(before)),
        _ => None,
    };
    let total_elapsed_ms = started.elapsed().as_millis();

    Ok(json!({
        "phase": "steady",
        "mode": match args.mode { BenchMode::Embedded => "embedded", BenchMode::Ws => "ws" },
        "scale": args.scale.name,
        "start_day": start_day,
        "days_simulated": args.days,
        "errors": total_errors,
        "work_elapsed_ms": work_elapsed_ms,
        "total_elapsed_ms": total_elapsed_ms,
        "rss_after_open": rss_after_open,
        "rss_active_final": rss_active_final,
        "io_workload_before_shutdown": io_before_shutdown.delta_since(&io_after_open),
        "io_workload_after_shutdown": io_after_shutdown.delta_since(&io_after_open),
        "io_workload_after_sync": io_after_sync.delta_since(&io_after_open),
        "io_process_total_after_sync": io_after_sync.delta_since(&io_proc_start),
        "disk_before": disk_before,
        "disk_after": disk_after,
        "disk_delta": disk_delta,
        "days": per_day,
    }))
}

async fn run_verify(args: &CliArgs) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let _ = args
        .data_dir
        .as_deref()
        .map(|p| measure_disk_usage(p, false))
        .transpose()?;
    let days_total = args
        .expected_days_total
        .unwrap_or(args.scale.history_days + args.days);
    let store = Store::open(&args.store_config()).await?;

    let mut errors = 0u64;
    let movie_ok = store.get_title(&movie_title_id(0)).await?.is_some();
    let series_ok = store.get_title(&show_title_id(0, false)).await?.is_some();
    let anime_ok = store
        .get_title(&show_title_id(args.scale.series, true))
        .await?
        .is_some();
    if !(movie_ok && series_ok && anime_ok) {
        errors += 1;
    }

    let fts_hits = store.search_titles("Hoshikari Yaiba", 5).await?;
    if fts_hits.is_empty() {
        errors += 1;
    }

    let last_day_movie_idx =
        ((days_total - 1) * args.scale.movie_grabs_per_day) % args.scale.movies;
    let prov = store
        .grab_provenance(&MediaTarget::Title {
            id: movie_title_id(last_day_movie_idx),
        })
        .await?;
    if prov.winner.is_none() {
        errors += 1;
    }

    let as_of = NaiveDate::from_ymd_opt(2026, 12, 31).expect("valid date");
    let missing_subs = store
        .missing_subtitles_for_aired_episodes(as_of, None)
        .await?;
    if missing_subs.is_empty() {
        errors += 1;
    }

    let events = store.events_after(0).await?;
    let expected_events =
        args.scale.baseline_media_files() + days_total * args.scale.events_per_day();
    let mut contiguous = events.len() == expected_events;
    for (idx, ev) in events.iter().enumerate() {
        if ev.seq != (idx as u64) + 1 {
            contiguous = false;
            break;
        }
    }
    if !contiguous {
        errors += 1;
    }

    let rss = read_proc_status()?;
    store.shutdown().await?;

    Ok(json!({
        "phase": "verify",
        "mode": match args.mode { BenchMode::Embedded => "embedded", BenchMode::Ws => "ws" },
        "scale": args.scale.name,
        "expected_days_total": days_total,
        "movie_ok": movie_ok,
        "series_ok": series_ok,
        "anime_ok": anime_ok,
        "fts_hits": fts_hits.len(),
        "latest_day_provenance_winner": prov.winner.is_some(),
        "missing_subtitle_episodes": missing_subs.len(),
        "events_count": events.len(),
        "expected_events": expected_events,
        "events_contiguous": contiguous,
        "errors": errors,
        "rss": rss,
    }))
}

#[tokio::main]
async fn main() {
    let args = match CliArgs::parse() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    let result = match args.phase {
        BenchPhase::Seed => run_seed(&args).await,
        BenchPhase::Idle => run_idle(&args).await,
        BenchPhase::Steady => run_steady(&args).await,
        BenchPhase::Verify => run_verify(&args).await,
        BenchPhase::All => {
            async {
                let seed = run_seed(&args).await?;
                let idle = run_idle(&args).await?;
                let steady = run_steady(&args).await?;
                let verify = run_verify(&args).await?;
                let total_errors = seed["errors"].as_u64().unwrap_or(0)
                    + idle["errors"].as_u64().unwrap_or(0)
                    + steady["errors"].as_u64().unwrap_or(0)
                    + verify["errors"].as_u64().unwrap_or(0);
                Ok(json!({
                    "phase": "all",
                    "errors": total_errors,
                    "seed": seed,
                    "idle": idle,
                    "steady": steady,
                    "verify": verify,
                }))
            }
            .await
        }
    };

    match result {
        Ok(value) => {
            println!("{}", serde_json::to_string_pretty(&value).unwrap());
            if value["errors"].as_u64().unwrap_or(0) > 0 {
                std::process::exit(1);
            }
        }
        Err(err) => {
            eprintln!("benchmark failed: {err}");
            std::process::exit(1);
        }
    }
}
