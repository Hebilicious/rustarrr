use std::path::{Path, PathBuf};

use mediaprobe::{AnalysisDetails, ProbeDepth, ProbeOptions, StreamDetail, StreamKind};
use rustarrr_domain::{AudioStreamInfo, MediaProbeSummary, SubtitleStreamInfo};
use serde::{Deserialize, Serialize};

use crate::error::{ImportError, ImportResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeConfig {
    pub depth: ProbeDepth,
    pub read_budget_bytes: u64,
    pub io_limit: u64,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            depth: ProbeDepth::Full,
            read_budget_bytes: 16 * 1024 * 1024,
            io_limit: 512,
        }
    }
}

impl ProbeConfig {
    fn to_mediaprobe_options(self) -> ProbeOptions {
        ProbeOptions::new()
            .with_depth(self.depth)
            .with_read_budget_bytes(self.read_budget_bytes)
            .with_io_limit(self.io_limit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOutput {
    pub summary: MediaProbeSummary,
    pub dolby_vision_profile: Option<u8>,
    pub bytes_read: u64,
    pub seeks: u64,
    pub budget_exhausted: bool,
}

pub fn probe_file(path: &Path, config: &ProbeConfig) -> ImportResult<ProbeOutput> {
    let details = mediaprobe::probe_path(path, &config.to_mediaprobe_options())
        .map_err(|err| ImportError::Probe(err.to_string()))?;
    Ok(map_analysis_details(&details))
}

pub async fn probe_file_async(path: PathBuf, config: ProbeConfig) -> ImportResult<ProbeOutput> {
    tokio::task::spawn_blocking(move || probe_file(&path, &config))
        .await
        .map_err(|err| ImportError::Probe(format!("probe task failed: {err}")))?
}

fn stream_index(stream: &StreamDetail, fallback_pos: usize) -> u32 {
    stream
        .metadata
        .container_index
        .unwrap_or(fallback_pos as u32)
}

fn codec_label(stream: &StreamDetail) -> String {
    stream
        .codec
        .as_ref()
        .map(|codec| codec.as_str().to_owned())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn positive_dimension(value: Option<i32>) -> Option<u32> {
    value.and_then(|dim| (dim > 0).then_some(dim as u32))
}

fn map_analysis_details(details: &AnalysisDetails) -> ProbeOutput {
    let selected_video = details.selected_video();
    let (raw_width, raw_height) = selected_video
        .map(StreamDetail::picture_size)
        .unwrap_or((None, None));
    let video_codec = selected_video
        .and_then(|v| v.codec.as_ref())
        .map(|c| c.as_str().to_owned());
    let hdr_format = selected_video
        .and_then(StreamDetail::hdr_format)
        .map(|hdr| hdr.as_str().to_owned());
    let dolby_vision_profile = selected_video
        .and_then(|v| v.metadata.hdr.dovi.as_ref())
        .and_then(|dovi| dovi.profile);
    let duration_secs = details.duration().map(|d| d.as_secs());

    let mut audio_streams = Vec::new();
    let mut subtitle_streams = Vec::new();

    for (pos, stream) in details.streams.iter().enumerate() {
        let index = stream_index(stream, pos);
        match stream.kind {
            StreamKind::Audio => audio_streams.push(AudioStreamInfo {
                index,
                codec: codec_label(stream),
                language: stream.language.clone(),
                channels: stream.channels.and_then(|c| u8::try_from(c).ok()),
            }),
            StreamKind::Subtitle => subtitle_streams.push(SubtitleStreamInfo {
                index,
                codec: codec_label(stream),
                language: stream.language.clone(),
                title: stream.name.clone(),
                forced: stream.metadata.disposition.forced == Some(true),
                default: stream.is_default(),
            }),
            StreamKind::Video => {}
        }
    }

    let summary = MediaProbeSummary {
        container: details.container_format.clone(),
        video_codec,
        width: positive_dimension(raw_width),
        height: positive_dimension(raw_height),
        hdr_format,
        duration_secs,
        audio_streams,
        subtitle_streams,
    };

    ProbeOutput {
        summary,
        dolby_vision_profile,
        bytes_read: details.report.bytes_read,
        seeks: details.report.seeks,
        budget_exhausted: details.report.budget_exhausted,
    }
}
