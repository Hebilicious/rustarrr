use std::fs::File;
use std::path::Path;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::error::{SubtitleError, SubtitleResult};
use crate::srt::Cue;

const DEFAULT_FRAME_MS: i64 = 100;
const MAX_AUDIO_DURATION_MS: i64 = 4 * 3_600_000;

#[derive(Debug, Clone, PartialEq)]
pub struct SyncConfig {
    pub frame_ms: i64,
    pub max_offset_ms: i64,
    pub min_confidence: f64,
    pub candidate_scales: Vec<f64>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            frame_ms: DEFAULT_FRAME_MS,
            max_offset_ms: 60_000,
            min_confidence: 2.0,
            candidate_scales: vec![1.0, 23.976 / 25.0, 25.0 / 23.976],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncOutcome {
    pub offset_ms: i64,
    pub scale: f64,
    pub confidence: f64,
    pub applied: bool,
    pub cues: Vec<Cue>,
}

pub fn shift_and_scale_cues(cues: &[Cue], scale: f64, offset_ms: i64) -> Vec<Cue> {
    cues.iter()
        .enumerate()
        .map(|(idx, cue)| {
            let scaled_start = ((cue.start_ms as f64) * scale).round() as i64 + offset_ms;
            let scaled_end = ((cue.end_ms as f64) * scale).round() as i64 + offset_ms;
            let start_ms = scaled_start.max(0);
            let end_ms = scaled_end.max(start_ms + 100);
            Cue {
                index: (idx + 1) as u32,
                start_ms,
                end_ms,
                text: cue.text.clone(),
            }
        })
        .collect()
}

fn build_cue_activity_envelope(cues: &[Cue], frame_ms: i64, total_frames: usize) -> Vec<f32> {
    let mut env = vec![0.0f32; total_frames];
    for cue in cues {
        let start = (cue.start_ms.max(0) / frame_ms) as usize;
        let end = ((cue.end_ms.max(cue.start_ms + frame_ms) + frame_ms - 1) / frame_ms) as usize;
        for slot in env.iter_mut().take(end.min(total_frames)).skip(start) {
            *slot = 1.0;
        }
    }
    zero_mean_normalize(&mut env);
    env
}

fn zero_mean_normalize(signal: &mut [f32]) {
    if signal.is_empty() {
        return;
    }
    let mean = signal.iter().copied().sum::<f32>() / (signal.len() as f32);
    let mut energy = 0.0f32;
    for v in signal.iter_mut() {
        *v -= mean;
        energy += *v * *v;
    }
    let norm = energy.sqrt();
    if norm > 1e-6 {
        for v in signal.iter_mut() {
            *v /= norm;
        }
    }
}

fn fft_best_lag(reference: &[f32], target: &[f32], max_lag_frames: usize) -> (i64, f64) {
    if reference.is_empty() || target.is_empty() {
        return (0, 0.0);
    }
    let min_len = reference.len() + target.len();
    let fft_len = min_len.next_power_of_two().max(64);

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);

    let mut ref_buf = vec![Complex::new(0.0f32, 0.0f32); fft_len];
    let mut tgt_buf = vec![Complex::new(0.0f32, 0.0f32); fft_len];

    for (i, &v) in reference.iter().enumerate() {
        ref_buf[i].re = v;
    }
    for (i, &v) in target.iter().enumerate() {
        tgt_buf[i].re = v;
    }

    fft.process(&mut ref_buf);
    fft.process(&mut tgt_buf);

    for (r, t) in ref_buf.iter_mut().zip(tgt_buf.iter()) {
        *r *= t.conj();
    }
    ifft.process(&mut ref_buf);

    let inv_n = 1.0 / (fft_len as f32);
    let clamped_max = max_lag_frames.min(fft_len / 2);

    let mut best_lag: i64 = 0;
    let mut best_val = f64::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;

    for lag in -(clamped_max as i64)..=(clamped_max as i64) {
        let idx = if lag >= 0 {
            lag as usize
        } else {
            (fft_len as i64 + lag) as usize
        };
        let val = f64::from(ref_buf[idx].re * inv_n);
        if val > best_val {
            best_val = val;
            best_lag = lag;
        }
        sum += val;
        sum_sq += val * val;
        count += 1;
    }

    if count <= 1 || !best_val.is_finite() {
        return (0, 0.0);
    }
    let mean = sum / (count as f64);
    let var = ((sum_sq / (count as f64)) - mean * mean).max(1e-12);
    let std = var.sqrt();
    let z_score = (best_val - mean) / std;
    (best_lag, z_score.max(0.0))
}

pub fn align_cues_to_reference(
    target: &[Cue],
    reference: &[Cue],
    config: &SyncConfig,
) -> SubtitleResult<SyncOutcome> {
    if target.is_empty() || reference.is_empty() {
        return Err(SubtitleError::Sync(
            "cannot align empty cue sequence".to_owned(),
        ));
    }
    let frame_ms = config.frame_ms.max(10);
    let max_frames = (MAX_AUDIO_DURATION_MS / frame_ms) as usize;
    let max_ref_ms = reference
        .iter()
        .map(|c| c.end_ms.clamp(0, MAX_AUDIO_DURATION_MS))
        .max()
        .unwrap_or(0);
    let max_tgt_ms = target
        .iter()
        .map(|c| c.end_ms.clamp(0, MAX_AUDIO_DURATION_MS))
        .max()
        .unwrap_or(0);
    let max_lag_frames = (config.max_offset_ms.clamp(0, MAX_AUDIO_DURATION_MS) / frame_ms) as usize;

    let mut best = (0i64, 1.0f64, 0.0f64);
    let scales: Vec<f64> = if config.candidate_scales.is_empty() {
        vec![1.0]
    } else {
        config.candidate_scales.clone()
    };

    for scale in scales {
        let scaled = shift_and_scale_cues(target, scale, 0);
        let scaled_max_ms = scaled
            .iter()
            .map(|c| c.end_ms.clamp(0, MAX_AUDIO_DURATION_MS))
            .max()
            .unwrap_or(max_tgt_ms);
        let total_frames = (((max_ref_ms.max(scaled_max_ms) + frame_ms) / frame_ms).max(16)
            as usize)
            .min(max_frames);
        let ref_env = build_cue_activity_envelope(reference, frame_ms, total_frames);
        let tgt_env = build_cue_activity_envelope(&scaled, frame_ms, total_frames);
        let (lag_frames, confidence) = fft_best_lag(&ref_env, &tgt_env, max_lag_frames);
        if confidence > best.2 {
            best = (lag_frames * frame_ms, scale, confidence);
        }
    }

    let (offset_ms, scale, confidence) = best;
    let applied = confidence >= config.min_confidence;
    let cues = if applied {
        shift_and_scale_cues(target, scale, offset_ms)
    } else {
        target.to_vec()
    };

    Ok(SyncOutcome {
        offset_ms: if applied { offset_ms } else { 0 },
        scale: if applied { scale } else { 1.0 },
        confidence,
        applied,
        cues,
    })
}

pub fn extract_audio_vad_envelope(media_path: &Path, frame_ms: i64) -> SubtitleResult<Vec<f32>> {
    let frame_ms = frame_ms.max(10);
    let file = File::open(media_path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = media_path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| SubtitleError::Sync(format!("audio probe failed: {err}")))?;

    let (track_id, audio_params) = format
        .tracks()
        .iter()
        .find_map(|t| match t.codec_params.as_ref() {
            Some(CodecParameters::Audio(params)) => Some((t.id, params.clone())),
            _ => None,
        })
        .ok_or_else(|| SubtitleError::Sync("no decodable audio track found".to_owned()))?;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|err| SubtitleError::Sync(format!("audio decoder init failed: {err}")))?;

    let mut frame_energies: Vec<f32> = Vec::new();
    let mut cur_sum_sq = 0.0f64;
    let mut cur_count = 0usize;
    let mut samples_per_frame: Option<usize> = None;
    let mut interleaved = Vec::<f32>::new();
    let max_frames = (MAX_AUDIO_DURATION_MS / frame_ms) as usize;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(err) => {
                return Err(SubtitleError::Sync(format!("audio demux error: {err}")));
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(SubtitleError::Sync(format!("audio decode error: {err}"))),
        };

        let spec = decoded.spec();
        let channels = spec.channels().count().max(1);
        let rate = spec.rate().max(1);
        let target_samples = *samples_per_frame.get_or_insert_with(|| {
            (((u64::from(rate) * (frame_ms as u64)) / 1000) as usize).max(1)
        });

        interleaved.clear();
        decoded.copy_to_vec_interleaved(&mut interleaved);

        for chunk in interleaved.chunks(channels) {
            let mono = chunk.iter().copied().sum::<f32>() / (channels as f32);
            cur_sum_sq += f64::from(mono) * f64::from(mono);
            cur_count += 1;
            if cur_count >= target_samples {
                let rms = (cur_sum_sq / (cur_count as f64)).sqrt() as f32;
                frame_energies.push(rms);
                cur_sum_sq = 0.0;
                cur_count = 0;
                if frame_energies.len() >= max_frames {
                    break;
                }
            }
        }
        if frame_energies.len() >= max_frames {
            break;
        }
    }

    if cur_count > 0 && frame_energies.len() < max_frames {
        let rms = (cur_sum_sq / (cur_count as f64)).sqrt() as f32;
        frame_energies.push(rms);
    }

    if frame_energies.is_empty() {
        return Err(SubtitleError::Sync(
            "decoded audio stream contained zero frames".to_owned(),
        ));
    }

    let mut sorted = frame_energies.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let noise_floor = sorted[sorted.len() / 3];
    let peak = sorted[sorted.len().saturating_sub(1)];
    let vad_threshold = (noise_floor * 2.0).max(peak * 0.12).max(1e-4);

    let mut vad: Vec<f32> = frame_energies
        .into_iter()
        .map(|rms| if rms >= vad_threshold { 1.0 } else { 0.0 })
        .collect();
    zero_mean_normalize(&mut vad);
    Ok(vad)
}

pub fn align_cues_to_audio(
    cues: &[Cue],
    media_path: &Path,
    config: &SyncConfig,
) -> SubtitleResult<SyncOutcome> {
    if cues.is_empty() {
        return Err(SubtitleError::Sync(
            "cannot align empty cue sequence to audio".to_owned(),
        ));
    }
    let frame_ms = config.frame_ms.max(10);
    let max_frames = (MAX_AUDIO_DURATION_MS / frame_ms) as usize;
    let vad = extract_audio_vad_envelope(media_path, frame_ms)?;
    let max_cue_ms = cues
        .iter()
        .map(|c| c.end_ms.clamp(0, MAX_AUDIO_DURATION_MS))
        .max()
        .unwrap_or(0);
    let cue_frames = (((max_cue_ms + frame_ms) / frame_ms).max(16) as usize).min(max_frames);
    let total_frames = vad.len().max(cue_frames).min(max_frames);

    let mut ref_env = vec![0.0f32; total_frames];
    ref_env[..vad.len()].copy_from_slice(&vad);
    let tgt_env = build_cue_activity_envelope(cues, frame_ms, total_frames);

    let max_lag_frames = (config.max_offset_ms.max(0) / frame_ms) as usize;
    let (lag_frames, confidence) = fft_best_lag(&ref_env, &tgt_env, max_lag_frames);
    let offset_ms = lag_frames * frame_ms;
    let applied = confidence >= config.min_confidence;

    let synced_cues = if applied {
        shift_and_scale_cues(cues, 1.0, offset_ms)
    } else {
        cues.to_vec()
    };

    Ok(SyncOutcome {
        offset_ms: if applied { offset_ms } else { 0 },
        scale: 1.0,
        confidence,
        applied,
        cues: synced_cues,
    })
}
