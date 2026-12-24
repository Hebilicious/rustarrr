use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use futures::stream::{self, StreamExt};
use reqwest::Client;
use rustarrr_domain::{MediaKind as DomainMediaKind, ParsedRelease, QualitySource, Resolution};
use rustarrr_download::{RdInstantAvailabilityResult, RdTorrentInfo, RealDebridClient};
use rustarrr_parse::parse_release;
use serde::Deserialize;
use tokio::sync::Semaphore;
use url::Url;

use crate::config::{RedactedUrl, StreamsSectionConfig};
use crate::importer::fnv1a_64_hex;
use crate::schema::CachedStream;

const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";

#[derive(Clone)]
pub struct StreamAddon {
    base_url: Url,
    redacted_url: String,
    provider_label: String,
    secret_fragments: Vec<String>,
}

impl fmt::Debug for StreamAddon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamAddon")
            .field("provider_label", &self.provider_label)
            .field("redacted_url", &self.redacted_url)
            .finish()
    }
}

impl StreamAddon {
    pub fn parse(raw: &RedactedUrl) -> Result<Self, String> {
        let trimmed = raw.as_str();
        let mut parsed =
            Url::parse(trimmed).map_err(|err| format!("invalid Stremio addon URL: {err}"))?;
        match parsed.scheme() {
            "http" | "https" => {}
            scheme => {
                return Err(format!(
                    "Stremio addon URL must use http:// or https:// (got '{scheme}')"
                ));
            }
        }
        let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
            return Err("Stremio addon URL missing host".to_owned());
        };
        let provider_label = match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let redacted_url = raw.redacted();
        let secret_fragments = collect_url_secret_fragments(&parsed);

        parsed.set_fragment(None);
        let normalized_path = normalize_addon_base_path(parsed.path());
        parsed.set_path(&normalized_path);

        Ok(Self {
            base_url: parsed,
            redacted_url,
            provider_label,
            secret_fragments,
        })
    }

    pub fn redacted_url(&self) -> &str {
        &self.redacted_url
    }

    pub fn provider_label(&self) -> &str {
        &self.provider_label
    }

    pub fn scrub(&self, text: &str) -> String {
        let mut out = text.to_owned();
        if let Some(raw_query) = self.base_url.query()
            && !raw_query.is_empty()
        {
            out = out.replace(raw_query, "[REDACTED]");
        }
        let base_str = self.base_url.as_str();
        if !base_str.is_empty() {
            out = out.replace(base_str, &self.redacted_url);
        }
        for frag in &self.secret_fragments {
            out = out.replace(frag, "[REDACTED]");
        }
        out
    }

    pub fn stream_request_url(
        &self,
        kind: DomainMediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> Result<Url, String> {
        let imdb = normalize_imdb_id(imdb_id)
            .ok_or_else(|| "invalid IMDb identifier for Stremio stream query".to_owned())?;
        let (media_type, resource_id) = match kind {
            DomainMediaKind::Movie => ("movie", imdb),
            DomainMediaKind::Series | DomainMediaKind::Anime => {
                let s = season.unwrap_or(1);
                let e = episode.unwrap_or(1);
                ("series", format!("{imdb}:{s}:{e}"))
            }
        };

        let mut url = self.base_url.clone();
        let base_path = url.path().trim_end_matches('/');
        let new_path = format!("{base_path}/stream/{media_type}/{resource_id}.json");
        url.set_path(&new_path);
        Ok(url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    Skipped,
    Healthy,
    Degraded(String),
}

impl CheckOutcome {
    pub fn is_degraded(&self) -> bool {
        matches!(self, Self::Degraded(_))
    }

    pub fn merge(&mut self, other: Self) {
        match (&*self, other) {
            (Self::Degraded(_), _) => {}
            (_, Self::Degraded(reason)) => *self = Self::Degraded(reason),
            (Self::Skipped, Self::Healthy) => *self = Self::Healthy,
            (_, Self::Skipped) | (Self::Healthy, Self::Healthy) => {}
        }
    }
}

#[derive(Clone)]
pub struct StreamResolver {
    addons: Vec<StreamAddon>,
    http: Client,
    cache_ttl: Duration,
    request_timeout: Duration,
    max_concurrency: usize,
    request_semaphore: Arc<Semaphore>,
}

impl fmt::Debug for StreamResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamResolver")
            .field("addons", &self.addons)
            .field("cache_ttl", &self.cache_ttl)
            .field("request_timeout", &self.request_timeout)
            .field("max_concurrency", &self.max_concurrency)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct AddonOutcome {
    pub component: String,
    pub outcome: CheckOutcome,
}

#[derive(Debug, Clone)]
pub struct StreamQueryReport {
    pub streams: Vec<CachedStream>,
    pub addon_outcomes: Vec<AddonOutcome>,
    pub succeeded_addons: usize,
    pub failed_addons: usize,
    pub debrid_outcome: CheckOutcome,
}

impl StreamQueryReport {
    pub fn is_complete(&self) -> bool {
        self.failed_addons == 0 && !self.debrid_outcome.is_degraded()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StremioStreamResponse {
    #[serde(default)]
    streams: Vec<StremioStream>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StremioStream {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    info_hash: Option<String>,
    #[serde(default)]
    file_idx: Option<u32>,
    #[serde(default)]
    behavior_hints: Option<StremioBehaviorHints>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StremioBehaviorHints {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    video_size: Option<u64>,
    #[serde(default)]
    cached: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheHint {
    ExplicitCached,
    ExplicitUncached,
    DirectPlayUrl,
    Unknown,
}

#[derive(Clone)]
struct CandidateStream {
    url: Option<String>,
    info_hash: Option<String>,
    file_idx: Option<u32>,
    quality: String,
    resolution: Resolution,
    audio: String,
    size_bytes: u64,
    cached: bool,
    provider: String,
    addon_label: String,
}

impl StreamResolver {
    pub fn from_config(config: &StreamsSectionConfig) -> Result<Self, String> {
        let mut addons = Vec::with_capacity(config.addon_urls.len());
        for url in &config.addon_urls {
            addons.push(StreamAddon::parse(url)?);
        }
        let request_timeout = Duration::from_secs(config.request_timeout_secs.max(1));
        let max_concurrency = usize::try_from(config.max_concurrency.clamp(1, 32)).unwrap_or(4);
        let http = Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .timeout(request_timeout)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|err| format!("failed building stream HTTP client: {}", err.without_url()))?;
        Ok(Self {
            addons,
            http,
            cache_ttl: Duration::from_secs(config.cache_ttl_secs.max(1)),
            request_timeout,
            max_concurrency,
            request_semaphore: Arc::new(Semaphore::new(max_concurrency)),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.addons.is_empty()
    }

    pub fn cache_ttl(&self) -> Duration {
        self.cache_ttl
    }

    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    pub async fn query_streams(
        &self,
        kind: DomainMediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
        real_debrid: Option<&RealDebridClient>,
    ) -> StreamQueryReport {
        self.query_streams_with_sink(kind, imdb_id, season, episode, real_debrid, None)
            .await
    }

    pub async fn query_streams_with_sink(
        &self,
        kind: DomainMediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
        real_debrid: Option<&RealDebridClient>,
        health_sink: Option<Arc<StdMutex<BTreeMap<String, CheckOutcome>>>>,
    ) -> StreamQueryReport {
        if self.addons.is_empty() {
            return StreamQueryReport {
                streams: Vec::new(),
                addon_outcomes: Vec::new(),
                succeeded_addons: 0,
                failed_addons: 0,
                debrid_outcome: CheckOutcome::Skipped,
            };
        }

        let fetches = stream::iter(self.addons.clone().into_iter().enumerate())
            .map(|(idx, addon)| {
                let http = self.http.clone();
                let sem = Arc::clone(&self.request_semaphore);
                let sink = health_sink.clone();
                let imdb = imdb_id.to_owned();
                async move {
                    let component = format!("streams:addon:{}:{}", idx + 1, addon.provider_label());
                    let record_sink = |outcome: &CheckOutcome| {
                        if let Some(sink) = &sink {
                            let mut guard =
                                sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard
                                .entry(component.clone())
                                .or_insert(CheckOutcome::Skipped)
                                .merge(outcome.clone());
                        }
                    };
                    let url = match addon.stream_request_url(kind, &imdb, season, episode) {
                        Ok(url) => url,
                        Err(err) => {
                            let outcome = CheckOutcome::Degraded(err);
                            record_sink(&outcome);
                            return (AddonOutcome { component, outcome }, Vec::new());
                        }
                    };
                    let Ok(_permit) = sem.acquire_owned().await else {
                        let outcome =
                            CheckOutcome::Degraded("stream request limiter closed".to_owned());
                        record_sink(&outcome);
                        return (AddonOutcome { component, outcome }, Vec::new());
                    };
                    match fetch_addon_streams(&http, &addon, url, kind).await {
                        Ok(candidates) => {
                            let outcome = CheckOutcome::Healthy;
                            record_sink(&outcome);
                            (AddonOutcome { component, outcome }, candidates)
                        }
                        Err(err) => {
                            let outcome = CheckOutcome::Degraded(err);
                            record_sink(&outcome);
                            (AddonOutcome { component, outcome }, Vec::new())
                        }
                    }
                }
            })
            .buffer_unordered(self.max_concurrency)
            .collect::<Vec<_>>()
            .await;

        let mut addon_outcomes = Vec::with_capacity(fetches.len());
        let mut candidates = Vec::new();
        let mut succeeded_addons = 0usize;
        let mut failed_addons = 0usize;

        for (outcome, items) in fetches {
            if outcome.outcome.is_degraded() {
                failed_addons += 1;
            } else {
                succeeded_addons += 1;
            }
            addon_outcomes.push(outcome);
            candidates.extend(items);
        }

        let debrid_outcome = if let Some(rd) = real_debrid {
            enrich_with_real_debrid(
                rd,
                &mut candidates,
                kind,
                season,
                episode,
                health_sink.as_ref(),
            )
            .await
        } else {
            CheckOutcome::Skipped
        };

        let streams = finalize_streams(candidates);
        StreamQueryReport {
            streams,
            addon_outcomes,
            succeeded_addons,
            failed_addons,
            debrid_outcome,
        }
    }
}

async fn fetch_addon_streams(
    http: &Client,
    addon: &StreamAddon,
    url: Url,
    kind: DomainMediaKind,
) -> Result<Vec<CandidateStream>, String> {
    let resp = http.get(url).send().await.map_err(|err| {
        let kind_label = if err.is_timeout() {
            "timed out"
        } else {
            "failed"
        };
        addon.scrub(&format!(
            "stream addon {} request {kind_label}: {}",
            addon.redacted_url(),
            err.without_url()
        ))
    })?;

    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "stream addon {} returned HTTP {}",
            addon.redacted_url(),
            status.as_u16()
        ));
    }

    let body = resp.text().await.map_err(|err| {
        addon.scrub(&format!(
            "stream addon {} body read failed: {}",
            addon.redacted_url(),
            err.without_url()
        ))
    })?;

    let payload: StremioStreamResponse = serde_json::from_str(&body).map_err(|err| {
        format!(
            "stream addon {} returned invalid JSON at line {} column {}",
            addon.redacted_url(),
            err.line(),
            err.column()
        )
    })?;

    let mut out = Vec::with_capacity(payload.streams.len());
    for raw in payload.streams {
        if let Some(candidate) = parse_stremio_stream(raw, addon.provider_label(), kind) {
            out.push(candidate);
        }
    }
    Ok(out)
}

fn record_health_sink(
    sink: Option<&Arc<StdMutex<BTreeMap<String, CheckOutcome>>>>,
    component: &str,
    outcome: &CheckOutcome,
) {
    if let Some(sink) = sink
        && *outcome != CheckOutcome::Skipped
    {
        let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .entry(component.to_owned())
            .or_insert(CheckOutcome::Skipped)
            .merge(outcome.clone());
    }
}

async fn enrich_with_real_debrid(
    rd: &RealDebridClient,
    candidates: &mut [CandidateStream],
    kind: DomainMediaKind,
    season: Option<u32>,
    episode: Option<u32>,
    health_sink: Option<&Arc<StdMutex<BTreeMap<String, CheckOutcome>>>>,
) -> CheckOutcome {
    let hashes: Vec<String> = candidates
        .iter()
        .filter(|c| c.url.is_none())
        .filter_map(|c| c.info_hash.clone())
        .collect();
    if hashes.is_empty() {
        return CheckOutcome::Skipped;
    }

    match rd.instant_availability(&hashes).await {
        Ok(RdInstantAvailabilityResult::Available(avail)) => {
            for cand in candidates.iter_mut() {
                if cand.url.is_some() {
                    continue;
                }
                let Some(hash) = cand.info_hash.as_deref() else {
                    continue;
                };
                if let Some(info) = avail.get(hash)
                    && info.cached
                {
                    if cand.size_bytes == 0 && info.total_bytes > 0 {
                        cand.size_bytes = info.total_bytes;
                    }
                    if cand.quality == "unknown"
                        && let Some(filename) = info.primary_filename.as_deref()
                    {
                        let parsed = parse_stream_release(filename, kind);
                        let q = format_quality(&parsed);
                        if q != "unknown" {
                            cand.quality = q;
                            cand.resolution = parsed.quality.resolution;
                        }
                        if cand.audio == "unknown" {
                            let a = format_audio(&parsed);
                            if a != "unknown" {
                                cand.audio = a;
                            }
                        }
                    }
                }
            }
        }
        Ok(RdInstantAvailabilityResult::EndpointDisabled) => {}
        Err(cause) => {
            let outcome = CheckOutcome::Degraded(cause.to_string());
            record_health_sink(health_sink, "streams:debrid", &outcome);
            return outcome;
        }
    }

    let torrents = match rd.list_torrents().await {
        Ok(list) => list,
        Err(cause) => {
            let outcome = CheckOutcome::Degraded(cause.to_string());
            record_health_sink(health_sink, "streams:debrid", &outcome);
            return outcome;
        }
    };

    let downloaded: HashMap<String, RdTorrentInfo> = torrents
        .into_iter()
        .filter(|t| t.status.eq_ignore_ascii_case("downloaded"))
        .filter_map(|t| normalize_infohash(&t.hash).map(|h| (h, t)))
        .collect();

    let mut info_cache: HashMap<String, RdTorrentInfo> = HashMap::new();
    let mut outcome = CheckOutcome::Healthy;

    for cand in candidates.iter_mut() {
        if cand.url.is_some() {
            continue;
        }
        cand.cached = false;
        let Some(hash) = cand.info_hash.as_deref() else {
            continue;
        };
        let Some(summary) = downloaded.get(hash) else {
            continue;
        };

        let detailed = if let Some(cached_info) = info_cache.get(&summary.id) {
            cached_info.clone()
        } else {
            let needs_file_details = summary.files.is_empty()
                && (summary.links.len() > 1
                    || cand.file_idx.is_some()
                    || matches!(kind, DomainMediaKind::Series | DomainMediaKind::Anime));
            let fetched = if needs_file_details {
                match rd.torrent_info(&summary.id).await {
                    Ok(info) => info,
                    Err(cause) => {
                        let degraded = CheckOutcome::Degraded(cause.to_string());
                        record_health_sink(health_sink, "streams:debrid", &degraded);
                        outcome.merge(degraded);
                        continue;
                    }
                }
            } else {
                summary.clone()
            };
            info_cache.insert(summary.id.clone(), fetched.clone());
            fetched
        };

        let Some(selected) =
            select_rd_torrent_link(&detailed, cand.file_idx, kind, season, episode)
        else {
            continue;
        };

        match rd.unrestrict_link(selected.link).await {
            Ok(unrestricted) if is_http_playback_url(&unrestricted.download) => {
                cand.url = Some(unrestricted.download);
                cand.cached = true;
                cand.provider = "real_debrid".to_owned();
                if unrestricted.filesize > 0 {
                    cand.size_bytes = unrestricted.filesize;
                } else if let Some(file_bytes) = selected.file_bytes.filter(|&b| b > 0) {
                    cand.size_bytes = file_bytes;
                } else if cand.size_bytes == 0 && detailed.links.len() == 1 && detailed.bytes > 0 {
                    cand.size_bytes = detailed.bytes;
                }
            }
            Ok(_) => {}
            Err(cause) => {
                let degraded = CheckOutcome::Degraded(cause.to_string());
                record_health_sink(health_sink, "streams:debrid", &degraded);
                outcome.merge(degraded);
            }
        }
    }

    record_health_sink(health_sink, "streams:debrid", &outcome);
    outcome
}

struct SelectedRdLink<'a> {
    link: &'a str,
    file_bytes: Option<u64>,
}

fn select_rd_torrent_link(
    info: &RdTorrentInfo,
    file_idx: Option<u32>,
    kind: DomainMediaKind,
    season: Option<u32>,
    episode: Option<u32>,
) -> Option<SelectedRdLink<'_>> {
    if info.links.is_empty() {
        return None;
    }

    let selected_files: Vec<(usize, &rustarrr_download::RdTorrentFile)> = info
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.selected == 1)
        .collect();
    let files_aligned = !selected_files.is_empty() && selected_files.len() == info.links.len();

    if let Some(target_idx) = file_idx {
        if !files_aligned {
            return None;
        }
        let pos = selected_files.iter().position(|(orig_idx, file)| {
            *orig_idx == target_idx as usize || file.id == u64::from(target_idx) + 1
        })?;
        return info.links.get(pos).map(|link| SelectedRdLink {
            link: link.as_str(),
            file_bytes: Some(selected_files[pos].1.bytes),
        });
    }

    if matches!(kind, DomainMediaKind::Series | DomainMediaKind::Anime) {
        let (target_s, target_e) = (season?, episode?);
        if !files_aligned {
            return None;
        }
        let pos = selected_files.iter().position(|(_, file)| {
            let parsed = parse_release(&file.path, kind);
            parsed.season == Some(target_s) && parsed.episodes.contains(&target_e)
        })?;
        return info.links.get(pos).map(|link| SelectedRdLink {
            link: link.as_str(),
            file_bytes: Some(selected_files[pos].1.bytes),
        });
    }

    if files_aligned {
        let best_pos = selected_files
            .iter()
            .enumerate()
            .max_by_key(|(_, (_, file))| file.bytes)
            .map(|(pos, _)| pos)?;
        return info.links.get(best_pos).map(|link| SelectedRdLink {
            link: link.as_str(),
            file_bytes: Some(selected_files[best_pos].1.bytes),
        });
    }

    if info.links.len() == 1 {
        return info.links.first().map(|link| SelectedRdLink {
            link: link.as_str(),
            file_bytes: (info.bytes > 0).then_some(info.bytes),
        });
    }

    None
}

fn parse_stremio_stream(
    raw: StremioStream,
    addon_label: &str,
    kind: DomainMediaKind,
) -> Option<CandidateStream> {
    let url = raw
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| is_valid_playback_url(u))
        .map(str::to_owned);
    let info_hash = raw.info_hash.as_deref().and_then(normalize_infohash);
    if url.is_none() && info_hash.is_none() {
        return None;
    }

    let hints = raw.behavior_hints.unwrap_or_default();
    let filename = hints
        .filename
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title_first_line = raw.title.as_deref().and_then(first_non_empty_line);
    let desc_first_line = raw.description.as_deref().and_then(first_non_empty_line);

    let primary_text = filename
        .or(title_first_line)
        .or(desc_first_line)
        .or(raw.name.as_deref())
        .unwrap_or_default();

    let mut parsed = parse_stream_release(primary_text, kind);
    let secondary_blob = [
        raw.name.as_deref().unwrap_or_default(),
        raw.title.as_deref().unwrap_or_default(),
        raw.description.as_deref().unwrap_or_default(),
    ]
    .join(" ");
    if !secondary_blob.trim().is_empty()
        && (parsed.quality.resolution == Resolution::Unknown
            || parsed.quality.source == QualitySource::Unknown
            || parsed.audio_codec.is_none()
            || parsed.audio_channels.is_none()
            || parsed.hdr.is_empty())
    {
        let fallback_input = format!("Stream 2024 {}", collapse_whitespace(&secondary_blob));
        let fallback = parse_release(&fallback_input, DomainMediaKind::Movie);
        merge_parsed_release(&mut parsed, fallback);
    }

    let size_bytes = hints
        .video_size
        .filter(|&n| n > 0)
        .or_else(|| raw.title.as_deref().and_then(parse_human_size_bytes))
        .or_else(|| raw.description.as_deref().and_then(parse_human_size_bytes))
        .or_else(|| raw.name.as_deref().and_then(parse_human_size_bytes))
        .unwrap_or(0);

    let cache_hint = detect_cache_hint(
        hints.cached,
        url.as_deref(),
        raw.name.as_deref(),
        raw.title.as_deref(),
        raw.description.as_deref(),
    );
    let cached = url.as_deref().is_some_and(is_http_playback_url)
        && matches!(
            cache_hint,
            CacheHint::ExplicitCached | CacheHint::DirectPlayUrl
        );

    Some(CandidateStream {
        url,
        info_hash,
        file_idx: raw.file_idx,
        quality: format_quality(&parsed),
        resolution: parsed.quality.resolution,
        audio: format_audio(&parsed),
        size_bytes,
        cached,
        provider: addon_label.to_owned(),
        addon_label: addon_label.to_owned(),
    })
}

fn finalize_streams(candidates: Vec<CandidateStream>) -> Vec<CachedStream> {
    let mut deduped: BTreeMap<String, CandidateStream> = BTreeMap::new();
    for cand in candidates {
        let key = if let Some(hash) = &cand.info_hash {
            format!(
                "hash:{hash}:{}",
                cand.file_idx
                    .map_or_else(|| "-".to_owned(), |i| i.to_string())
            )
        } else if let Some(url) = &cand.url {
            format!("url:{url}")
        } else {
            continue;
        };

        let should_replace = match deduped.get(&key) {
            None => true,
            Some(existing) => {
                (cand.cached, cand.url.is_some(), cand.size_bytes)
                    > (existing.cached, existing.url.is_some(), existing.size_bytes)
            }
        };
        if should_replace {
            deduped.insert(key, cand);
        }
    }

    let mut ranked: Vec<(Resolution, CachedStream)> = deduped
        .into_values()
        .filter_map(|cand| {
            let playback_url = cand.url.or_else(|| {
                cand.info_hash
                    .as_deref()
                    .map(|hash| format!("magnet:?xt=urn:btih:{hash}"))
            })?;
            let playable_cached = cand.cached && is_http_playback_url(&playback_url);
            let id_seed = format!(
                "{}|{}|{}",
                cand.addon_label,
                playback_url,
                cand.file_idx.unwrap_or(0)
            );
            let stream_id = format!("stream-{}", fnv1a_64_hex(&id_seed));
            Some((
                cand.resolution,
                CachedStream {
                    stream_id,
                    url: playback_url,
                    quality: cand.quality,
                    audio: cand.audio,
                    size_bytes: cand.size_bytes,
                    cached: playable_cached,
                    provider: cand.provider,
                },
            ))
        })
        .collect();

    ranked.sort_by(|(res_a, a), (res_b, b)| {
        b.cached
            .cmp(&a.cached)
            .then_with(|| res_b.cmp(res_a))
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| a.stream_id.cmp(&b.stream_id))
    });

    ranked.into_iter().map(|(_, s)| s).collect()
}

pub fn normalize_imdb_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("imdb:")
        .or_else(|| trimmed.strip_prefix("IMDB:"))
        .unwrap_or(trimmed);
    let lower = stripped.to_ascii_lowercase();
    let digits = lower.strip_prefix("tt")?;
    if digits.len() >= 4 && digits.chars().all(|c| c.is_ascii_digit()) {
        Some(lower)
    } else {
        None
    }
}

pub fn stream_cache_key(base_id: &str, season: Option<u32>, episode: Option<u32>) -> String {
    match (season, episode) {
        (Some(s), Some(e)) => format!("{base_id}:s{s}:e{e}"),
        (Some(s), None) => format!("{base_id}:s{s}"),
        (None, Some(e)) => format!("{base_id}:e{e}"),
        (None, None) => base_id.to_owned(),
    }
}

pub fn is_http_playback_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
}

pub fn parse_human_size_bytes(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.') {
            i += 1;
            continue;
        }

        let num_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i + 1 < len && (bytes[i] == b'.' || bytes[i] == b',') && bytes[i + 1].is_ascii_digit() {
            i += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        let num_end = i;

        let mut j = i;
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let unit_start = j;
        while j < len && bytes[j].is_ascii_alphabetic() {
            j += 1;
        }
        let unit = text[unit_start..j].to_ascii_lowercase();
        let multiplier: Option<f64> = match unit.as_str() {
            "tb" => Some(1_000_000_000_000.0),
            "tib" => Some(1_099_511_627_776.0),
            "gb" => Some(1_000_000_000.0),
            "gib" => Some(1_073_741_824.0),
            "mb" => Some(1_000_000.0),
            "mib" => Some(1_048_576.0),
            "kb" => Some(1_000.0),
            "kib" => Some(1_024.0),
            _ => None,
        };
        if let Some(mult) = multiplier {
            let normalized_num = text[num_start..num_end].replace(',', ".");
            if let Ok(val) = normalized_num.parse::<f64>()
                && val.is_finite()
                && val > 0.0
            {
                return Some((val * mult).round().clamp(0.0, u64::MAX as f64) as u64);
            }
        }
    }
    None
}

fn normalize_addon_base_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if let Some(prefix) = lower.strip_suffix("/manifest.json") {
        trimmed[..prefix.len()].trim_end_matches('/').to_owned()
    } else if lower == "manifest.json" {
        String::new()
    } else {
        trimmed.to_owned()
    }
}

fn collect_url_secret_fragments(url: &Url) -> Vec<String> {
    let mut fragments = Vec::new();
    if !url.username().is_empty() {
        fragments.push(url.username().to_owned());
    }
    if let Some(password) = url.password()
        && !password.is_empty()
    {
        fragments.push(password.to_owned());
    }
    if let Some(segments) = url.path_segments() {
        for seg in segments {
            if !seg.is_empty() && !seg.eq_ignore_ascii_case("manifest.json") {
                fragments.push(seg.to_owned());
                for sub in seg.split(['|', '&', '=', ',']) {
                    if sub.len() >= 6 {
                        fragments.push(sub.to_owned());
                    }
                }
            }
        }
    }
    for (_, val) in url.query_pairs() {
        if val.len() >= 4 {
            fragments.push(val.into_owned());
        }
    }
    fragments.sort_by_key(|s| std::cmp::Reverse(s.len()));
    fragments.dedup();
    fragments
}

fn normalize_infohash(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 40 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn is_valid_playback_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("magnet:?") || is_http_playback_url(trimmed)
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_stream_release(text: &str, kind: DomainMediaKind) -> ParsedRelease {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ParsedRelease::default();
    }
    let parsed = parse_release(trimmed, kind);
    if kind != DomainMediaKind::Movie
        && parsed.quality.resolution == Resolution::Unknown
        && parsed.quality.source == QualitySource::Unknown
        && parsed.audio_codec.is_none()
    {
        return parse_release(trimmed, DomainMediaKind::Movie);
    }
    parsed
}

fn merge_parsed_release(target: &mut ParsedRelease, fallback: ParsedRelease) {
    if target.quality.resolution == Resolution::Unknown {
        target.quality.resolution = fallback.quality.resolution;
    }
    if target.quality.source == QualitySource::Unknown {
        target.quality.source = fallback.quality.source;
    }
    if target.video_codec.is_none() {
        target.video_codec = fallback.video_codec;
    }
    if target.hdr.is_empty() {
        target.hdr = fallback.hdr;
    }
    if target.audio_codec.is_none() {
        target.audio_codec = fallback.audio_codec;
    }
    if target.audio_channels.is_none() {
        target.audio_channels = fallback.audio_channels;
    }
}

fn format_quality(parsed: &ParsedRelease) -> String {
    let mut parts: Vec<&str> = Vec::new();
    match parsed.quality.resolution {
        Resolution::Uhd2160 => parts.push("2160p"),
        Resolution::Fhd1080 => parts.push("1080p"),
        Resolution::Hd720 => parts.push("720p"),
        Resolution::Sd576 => parts.push("576p"),
        Resolution::Sd480 => parts.push("480p"),
        Resolution::Unknown => {}
    }
    match parsed.quality.source {
        QualitySource::BlurayRaw => parts.push("Remux"),
        QualitySource::Bluray => parts.push("BluRay"),
        QualitySource::BrDisk => parts.push("BR-DISK"),
        QualitySource::WebDl => parts.push("WEB-DL"),
        QualitySource::WebRip => parts.push("WEBRip"),
        QualitySource::Tv => parts.push("HDTV"),
        QualitySource::Dvd => parts.push("DVD"),
        QualitySource::Cam => parts.push("CAM"),
        QualitySource::Telesync => parts.push("TS"),
        QualitySource::Telecine => parts.push("TC"),
        QualitySource::Workprint => parts.push("Workprint"),
        QualitySource::Unknown => {}
    }
    for hdr in &parsed.hdr {
        parts.push(hdr.as_str());
    }
    if parts.is_empty() {
        "unknown".to_owned()
    } else {
        parts.join(" ")
    }
}

fn format_audio(parsed: &ParsedRelease) -> String {
    match (&parsed.audio_codec, &parsed.audio_channels) {
        (Some(codec), Some(ch)) => format!("{codec} {ch}"),
        (Some(codec), None) => codec.clone(),
        (None, Some(ch)) => ch.clone(),
        (None, None) => "unknown".to_owned(),
    }
}

fn detect_cache_hint(
    explicit_cached: Option<bool>,
    url: Option<&str>,
    name: Option<&str>,
    title: Option<&str>,
    description: Option<&str>,
) -> CacheHint {
    if let Some(flag) = explicit_cached {
        return if flag {
            CacheHint::ExplicitCached
        } else {
            CacheHint::ExplicitUncached
        };
    }

    let combined = [
        name.unwrap_or_default(),
        title.unwrap_or_default(),
        description.unwrap_or_default(),
    ]
    .join(" ");
    let lower = combined.to_ascii_lowercase();

    let uncached_markers = [
        "[rd download]",
        "[ad download]",
        "[pm download]",
        "[tb download]",
        "[dl download]",
        "uncached",
        "not cached",
        "⏳",
    ];
    if uncached_markers.iter().any(|m| lower.contains(m)) {
        return CacheHint::ExplicitUncached;
    }

    let cached_markers = ["[rd+]", "[ad+]", "[pm+]", "[tb+]", "[dl+]", "[ed+]", "⚡"];
    if cached_markers.iter().any(|m| lower.contains(m)) || has_standalone_token(&lower, "rd+") {
        return CacheHint::ExplicitCached;
    }

    if url.is_some_and(is_http_playback_url) {
        CacheHint::DirectPlayUrl
    } else {
        CacheHint::Unknown
    }
}

fn has_standalone_token(haystack: &str, token: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(token) {
        let abs = offset + pos;
        let end = abs + token.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        offset = end;
    }
    false
}
