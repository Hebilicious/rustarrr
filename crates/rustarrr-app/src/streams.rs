use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::Duration;

use futures::stream::{self, StreamExt};
use reqwest::Client;
use rustarrr_domain::{MediaKind as DomainMediaKind, ParsedRelease, QualitySource, Resolution};
use rustarrr_download::{RdInstantAvailabilityResult, RealDebridClient};
use rustarrr_parse::parse_release;
use serde::Deserialize;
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

#[derive(Clone)]
pub struct StreamResolver {
    addons: Vec<StreamAddon>,
    http: Client,
    cache_ttl: Duration,
    max_concurrency: usize,
}

impl fmt::Debug for StreamResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamResolver")
            .field("addons", &self.addons)
            .field("cache_ttl", &self.cache_ttl)
            .field("max_concurrency", &self.max_concurrency)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct AddonOutcome {
    pub component: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StreamQueryReport {
    pub streams: Vec<CachedStream>,
    pub addon_outcomes: Vec<AddonOutcome>,
    pub succeeded_addons: usize,
    pub failed_addons: usize,
    pub debrid_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StremioStreamResponse {
    #[serde(default)]
    streams: Vec<StremioStream>,
}

#[derive(Debug, Clone, Deserialize)]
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

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StremioBehaviorHints {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    video_size: Option<u64>,
    #[serde(default)]
    cached: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheHint {
    ExplicitCached,
    ExplicitUncached,
    DirectPlayUrl,
    Unknown,
}

#[derive(Debug, Clone)]
struct CandidateStream {
    url: Option<String>,
    info_hash: Option<String>,
    file_idx: Option<u32>,
    quality: String,
    resolution: Resolution,
    audio: String,
    size_bytes: u64,
    cache_hint: CacheHint,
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
        let http = Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .timeout(Duration::from_secs(config.request_timeout_secs.max(1)))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|err| format!("failed building stream HTTP client: {}", err.without_url()))?;
        Ok(Self {
            addons,
            http,
            cache_ttl: Duration::from_secs(config.cache_ttl_secs.max(1)),
            max_concurrency: usize::try_from(config.max_concurrency.clamp(1, 32)).unwrap_or(4),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.addons.is_empty()
    }

    pub fn cache_ttl(&self) -> Duration {
        self.cache_ttl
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
        if self.addons.is_empty() {
            return StreamQueryReport {
                streams: Vec::new(),
                addon_outcomes: Vec::new(),
                succeeded_addons: 0,
                failed_addons: 0,
                debrid_error: None,
            };
        }

        let fetches = stream::iter(self.addons.clone().into_iter().enumerate())
            .map(|(idx, addon)| {
                let http = self.http.clone();
                let imdb = imdb_id.to_owned();
                async move {
                    let component = format!("streams:addon:{}:{}", idx + 1, addon.provider_label());
                    let url = match addon.stream_request_url(kind, &imdb, season, episode) {
                        Ok(url) => url,
                        Err(err) => {
                            return (
                                AddonOutcome {
                                    component,
                                    error: Some(err),
                                },
                                Vec::new(),
                            );
                        }
                    };
                    match fetch_addon_streams(&http, &addon, url, kind).await {
                        Ok(candidates) => (
                            AddonOutcome {
                                component,
                                error: None,
                            },
                            candidates,
                        ),
                        Err(err) => (
                            AddonOutcome {
                                component,
                                error: Some(err),
                            },
                            Vec::new(),
                        ),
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
            if outcome.error.is_some() {
                failed_addons += 1;
            } else {
                succeeded_addons += 1;
            }
            addon_outcomes.push(outcome);
            candidates.extend(items);
        }

        let debrid_error = if let Some(rd) = real_debrid {
            enrich_with_real_debrid(rd, &mut candidates, kind).await
        } else {
            None
        };

        let streams = finalize_streams(candidates);
        StreamQueryReport {
            streams,
            addon_outcomes,
            succeeded_addons,
            failed_addons,
            debrid_error,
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
            "stream addon {} returned invalid JSON: {err}",
            addon.redacted_url()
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

async fn enrich_with_real_debrid(
    rd: &RealDebridClient,
    candidates: &mut [CandidateStream],
    kind: DomainMediaKind,
) -> Option<String> {
    let hashes: Vec<String> = candidates
        .iter()
        .filter(|c| c.url.is_none())
        .filter_map(|c| c.info_hash.clone())
        .collect();
    if hashes.is_empty() {
        return None;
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
                if let Some(info) = avail.get(hash) {
                    cand.cached = info.cached;
                    if info.cached {
                        cand.provider = "real_debrid".to_owned();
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
                } else {
                    cand.cached = false;
                }
            }
            None
        }
        Ok(RdInstantAvailabilityResult::EndpointDisabled) => {
            let torrents = match rd.list_torrents().await {
                Ok(list) => list,
                Err(cause) => return Some(cause.to_string()),
            };
            let downloaded: HashMap<String, _> = torrents
                .into_iter()
                .filter(|t| t.status.eq_ignore_ascii_case("downloaded"))
                .filter_map(|t| normalize_infohash(&t.hash).map(|h| (h, t)))
                .collect();
            for cand in candidates.iter_mut() {
                if cand.url.is_some() {
                    continue;
                }
                let Some(hash) = cand.info_hash.as_deref() else {
                    continue;
                };
                if let Some(torrent) = downloaded.get(hash) {
                    cand.cached = true;
                    cand.provider = "real_debrid".to_owned();
                    if cand.size_bytes == 0 && torrent.bytes > 0 {
                        cand.size_bytes = torrent.bytes;
                    }
                    if let Some(link) = torrent.links.first()
                        && let Ok(unrestricted) = rd.unrestrict_link(link).await
                        && is_valid_playback_url(&unrestricted.download)
                    {
                        cand.url = Some(unrestricted.download);
                    }
                } else if cand.cache_hint == CacheHint::Unknown {
                    cand.cached = false;
                }
            }
            None
        }
        Err(cause) => Some(cause.to_string()),
    }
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
    let cached = matches!(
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
        cache_hint,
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
                    cached: cand.cached,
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
    if trimmed.starts_with("magnet:?") {
        return true;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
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

    if url.is_some_and(|u| u.starts_with("http://") || u.starts_with("https://")) {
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
