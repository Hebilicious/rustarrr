use std::collections::hash_map::DefaultHasher;
use std::fs::{File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use flate2::read::ZlibDecoder;
use matroska_demuxer::{
    ContentCompAlgo, ContentEncodingValue, Frame, MatroskaFile, TrackEntry, TrackType,
};
use serde::{Deserialize, Serialize};

use crate::error::{SubtitleError, SubtitleResult};
use crate::guard::normalize_language_code;
use crate::srt::{Cue, clean_ass_text, normalize_dialogue_tokens};

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const MAX_EXTRACTED_CUE_BYTES: usize = 256 * 1024;
const MAX_MP4_BOX_SCAN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MP4_SAMPLES: usize = 50_000;
// QuickTime / 3GPP tx3g TextSampleEntry displayFlags: 0x40000000 (some forced) | 0x80000000 (all forced).
const MP4_TX3G_FORCED_FLAGS_MASK: u32 = 0xC000_0000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedTrackInfo {
    pub track_number: u64,
    pub codec: String,
    pub language: Option<String>,
    pub name: Option<String>,
    pub forced: bool,
    pub default: bool,
    pub commentary: bool,
    pub hearing_impaired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedEmbeddedSubtitle {
    pub track: EmbeddedTrackInfo,
    pub cues: Vec<Cue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedEmbeddedReference {
    pub media_path: String,
    pub file_size_bytes: u64,
    pub modified_secs: u64,
    pub language: String,
    pub track: EmbeddedTrackInfo,
    pub cues: Vec<Cue>,
    pub normalized_tokens: Vec<String>,
}

pub fn is_text_subtitle_codec(codec: &str) -> bool {
    let upper = codec.trim().to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "S_TEXT/UTF8"
            | "S_TEXT/ASCII"
            | "S_TEXT/ASS"
            | "S_TEXT/SSA"
            | "S_TEXT/WEBVTT"
            | "TX3G"
            | "WVTT"
            | "SUBRIP"
            | "SRT"
            | "ASS"
            | "SSA"
            | "WEBVTT"
            | "MOV_TEXT"
    )
}

pub fn is_disallowed_track_name(name: Option<&str>) -> bool {
    let Some(raw) = name else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    let forbidden = [
        "forced",
        "sign",
        "signs",
        "song",
        "songs",
        "s&s",
        "commentary",
        "director",
        "cast",
        "crew",
        "lyrics",
        "karaoke",
        "title",
        "titles",
        "caption",
    ];
    forbidden.iter().any(|needle| {
        lower
            .split(|c: char| !c.is_alphanumeric() && c != '&')
            .any(|tok| tok == *needle)
    })
}

pub fn is_eligible_full_dialogue_track(track: &EmbeddedTrackInfo) -> bool {
    if !is_text_subtitle_codec(&track.codec) {
        return false;
    }
    if track.forced || track.commentary {
        return false;
    }
    if is_disallowed_track_name(track.name.as_deref()) {
        return false;
    }
    true
}

fn select_best_track<'a>(
    tracks: &'a [EmbeddedTrackInfo],
    wanted_lang: &str,
) -> Option<&'a EmbeddedTrackInfo> {
    let wanted = normalize_language_code(wanted_lang);
    let mut eligible: Vec<&EmbeddedTrackInfo> = tracks
        .iter()
        .filter(|t| is_eligible_full_dialogue_track(t))
        .filter(|t| {
            t.language
                .as_deref()
                .map(normalize_language_code)
                .is_some_and(|l| l == wanted)
        })
        .collect();

    eligible.sort_by_key(|t| {
        let non_sdh_rank = u8::from(t.hearing_impaired);
        let default_rank = u8::from(!t.default);
        let codec_rank = match t.codec.to_ascii_uppercase().as_str() {
            "S_TEXT/UTF8" | "SUBRIP" | "SRT" | "TX3G" => 0u8,
            "S_TEXT/WEBVTT" | "WVTT" => 1u8,
            "S_TEXT/ASS" | "S_TEXT/SSA" => 2u8,
            _ => 3u8,
        };
        (non_sdh_rank, default_rank, codec_rank, t.track_number)
    });
    eligible.into_iter().next()
}

pub fn extract_embedded_subtitle(
    media_path: &Path,
    wanted_lang: &str,
) -> SubtitleResult<Option<ExtractedEmbeddedSubtitle>> {
    let ext = media_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "mkv" | "mka" | "mks" | "webm" => extract_from_mkv(media_path, wanted_lang),
        "mp4" | "m4v" | "mov" => extract_from_mp4(media_path, wanted_lang),
        _ => Ok(None),
    }
}

fn track_uses_zlib(track: &TrackEntry) -> bool {
    track.content_encodings().is_some_and(|encs| {
        encs.iter().any(|enc| {
            matches!(
                enc.encoding(),
                ContentEncodingValue::Compression(comp) if comp.algo() == ContentCompAlgo::Zlib
            )
        })
    })
}

fn decompress_frame(data: &[u8], zlib: bool) -> SubtitleResult<Vec<u8>> {
    if !zlib {
        return Ok(data.to_vec());
    }
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut limited = decoder.by_ref().take((MAX_EXTRACTED_CUE_BYTES + 1) as u64);
    limited.read_to_end(&mut out)?;
    if out.len() > MAX_EXTRACTED_CUE_BYTES {
        return Err(SubtitleError::EmbeddedExtraction(
            "compressed subtitle block exceeded safety cap".to_owned(),
        ));
    }
    Ok(out)
}

fn mkv_ass_block_text(raw: &str) -> String {
    // Matroska S_TEXT/ASS block payloads store ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text.
    let parts: Vec<&str> = raw.splitn(9, ',').collect();
    let text_part = if parts.len() == 9 { parts[8] } else { raw };
    clean_ass_text(text_part)
}

fn extract_from_mkv(
    media_path: &Path,
    wanted_lang: &str,
) -> SubtitleResult<Option<ExtractedEmbeddedSubtitle>> {
    let file = File::open(media_path)?;
    let mut mkv = MatroskaFile::open(BufReader::new(file))
        .map_err(|err| SubtitleError::EmbeddedExtraction(format!("mkv open failed: {err}")))?;

    let timestamp_scale_ns = mkv.info().timestamp_scale().get();
    let mut track_infos = Vec::new();
    let mut track_zlib = std::collections::HashMap::new();

    for track in mkv.tracks() {
        if track.track_type() != TrackType::Subtitle {
            continue;
        }
        let num = track.track_number().get();
        let lang = track
            .language_bcp47()
            .or_else(|| track.language())
            .map(str::to_owned);
        track_zlib.insert(num, track_uses_zlib(track));
        track_infos.push(EmbeddedTrackInfo {
            track_number: num,
            codec: track.codec_id().to_owned(),
            language: lang,
            name: track.name().map(str::to_owned),
            forced: track.flag_forced(),
            default: track.flag_default(),
            commentary: track.flag_commentary(),
            hearing_impaired: track.flag_hearing_impaired(),
        });
    }

    let Some(selected) = select_best_track(&track_infos, wanted_lang).cloned() else {
        return Ok(None);
    };
    let is_ass = matches!(
        selected.codec.to_ascii_uppercase().as_str(),
        "S_TEXT/ASS" | "S_TEXT/SSA"
    );
    let is_zlib = track_zlib
        .get(&selected.track_number)
        .copied()
        .unwrap_or(false);

    let mut cues = Vec::new();
    let mut frame = Frame::default();
    while mkv
        .next_frame(&mut frame)
        .map_err(|err| SubtitleError::EmbeddedExtraction(format!("mkv demux failed: {err}")))?
    {
        if frame.track != selected.track_number {
            continue;
        }
        let payload = decompress_frame(&frame.data, is_zlib)?;
        let raw_text = String::from_utf8_lossy(&payload);
        let text = if is_ass {
            mkv_ass_block_text(&raw_text)
        } else {
            raw_text.trim().to_owned()
        };
        if text.is_empty() {
            continue;
        }
        let start_ms =
            ((u128::from(frame.timestamp) * u128::from(timestamp_scale_ns)) / 1_000_000) as i64;
        let dur_ms = frame
            .duration
            .map(|d| ((u128::from(d) * u128::from(timestamp_scale_ns)) / 1_000_000) as i64)
            .unwrap_or(2_500)
            .max(100);
        cues.push(Cue {
            index: (cues.len() + 1) as u32,
            start_ms,
            end_ms: start_ms + dur_ms,
            text,
        });
    }

    if cues.is_empty() {
        return Ok(None);
    }
    cues.sort_by_key(|c| (c.start_ms, c.end_ms));
    for (idx, cue) in cues.iter_mut().enumerate() {
        cue.index = (idx + 1) as u32;
    }

    Ok(Some(ExtractedEmbeddedSubtitle {
        track: selected,
        cues,
    }))
}

#[derive(Debug, Clone)]
struct Mp4TrackSampleTable {
    info: EmbeddedTrackInfo,
    timescale: u32,
    sample_durations: Vec<(u32, u32)>,
    sample_to_chunk: Vec<(u32, u32)>,
    sample_sizes: Vec<u32>,
    chunk_offsets: Vec<u64>,
    oversized: bool,
}

fn read_u16_be(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn read_u64_be(buf: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(buf.get(off..off + 8)?.try_into().ok()?))
}

fn decode_iso_639_2_packed(bits: u16) -> Option<String> {
    let c1 = ((bits >> 10) & 0x1f) as u8;
    let c2 = ((bits >> 5) & 0x1f) as u8;
    let c3 = (bits & 0x1f) as u8;
    if c1 == 0 || c2 == 0 || c3 == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&[c1 + 0x60, c2 + 0x60, c3 + 0x60]).into_owned())
}

fn iter_mp4_boxes(slice: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut boxes = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= slice.len() {
        let size32 = u32::from_be_bytes(slice[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type: [u8; 4] = slice[pos + 4..pos + 8].try_into().unwrap();
        let (header_len, total_len) = if size32 == 1 {
            if pos + 16 > slice.len() {
                break;
            }
            let size64 = u64::from_be_bytes(slice[pos + 8..pos + 16].try_into().unwrap());
            (16usize, size64)
        } else if size32 == 0 {
            (8usize, (slice.len() - pos) as u64)
        } else {
            (8usize, size32)
        };
        if total_len < header_len as u64 {
            break;
        }
        let end = pos.saturating_add(total_len as usize).min(slice.len());
        boxes.push((box_type, &slice[pos + header_len..end]));
        if end <= pos {
            break;
        }
        pos = end;
    }
    boxes
}

fn read_moov_bytes(file: &mut File) -> SubtitleResult<Option<Vec<u8>>> {
    let file_len = file.metadata()?.len();
    let mut pos = 0u64;
    let mut header = [0u8; 16];
    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut header[..8])?;
        let size32 = u32::from_be_bytes(header[0..4].try_into().unwrap()) as u64;
        let box_type: [u8; 4] = header[4..8].try_into().unwrap();
        let (hdr_len, total_len) = if size32 == 1 {
            if pos + 16 > file_len {
                break;
            }
            file.read_exact(&mut header[8..16])?;
            (16u64, u64::from_be_bytes(header[8..16].try_into().unwrap()))
        } else if size32 == 0 {
            (8u64, file_len - pos)
        } else {
            (8u64, size32)
        };
        if total_len < hdr_len {
            break;
        }
        if &box_type == b"moov" {
            let payload_len = total_len - hdr_len;
            if payload_len > MAX_MP4_BOX_SCAN_BYTES {
                return Err(SubtitleError::EmbeddedExtraction(
                    "mp4 moov box exceeds bounded scan limit".to_owned(),
                ));
            }
            let mut buf = vec![0u8; payload_len as usize];
            file.read_exact(&mut buf)?;
            return Ok(Some(buf));
        }
        pos = pos.saturating_add(total_len);
    }
    Ok(None)
}

fn parse_mp4_subtitle_tracks(moov: &[u8]) -> Vec<Mp4TrackSampleTable> {
    let mut tracks = Vec::new();
    for (idx, (btype, trak)) in iter_mp4_boxes(moov).into_iter().enumerate() {
        if &btype != b"trak" {
            continue;
        }
        let mut track_id = (idx + 1) as u64;
        let mut mdia_slice = None;
        let mut udta_name: Option<String> = None;
        let mut udta_forced = false;
        let mut udta_commentary = false;
        let mut udta_hearing_impaired = false;
        for (tb, tdata) in iter_mp4_boxes(trak) {
            if &tb == b"tkhd" && tdata.len() >= 20 {
                let version = tdata[0];
                if version == 0 {
                    if let Some(id) = read_u32_be(tdata, 12) {
                        track_id = u64::from(id);
                    }
                } else if version == 1
                    && let Some(id) = read_u32_be(tdata, 20)
                {
                    track_id = u64::from(id);
                }
            } else if &tb == b"mdia" {
                mdia_slice = Some(tdata);
            } else if &tb == b"udta" {
                for (ub, udata) in iter_mp4_boxes(tdata) {
                    if &ub == b"name" {
                        let raw = udata.split(|b| *b == 0).next().unwrap_or(udata);
                        let label = String::from_utf8_lossy(raw).trim().to_owned();
                        if !label.is_empty() {
                            udta_name = Some(label);
                        }
                    } else if &ub == b"kind" && udata.len() > 4 {
                        let mut parts = udata[4..].split(|b| *b == 0);
                        let _scheme = parts.next();
                        if let Some(val_bytes) = parts.next() {
                            let val = String::from_utf8_lossy(val_bytes)
                                .trim()
                                .to_ascii_lowercase();
                            if val == "forced-subtitle" || val.contains("forced") {
                                udta_forced = true;
                            } else if val == "commentary" {
                                udta_commentary = true;
                            } else if matches!(val.as_str(), "caption" | "captions" | "description")
                            {
                                udta_hearing_impaired = true;
                            }
                        }
                    }
                }
            }
        }
        let Some(mdia) = mdia_slice else { continue };

        let mut timescale = 1000u32;
        let mut language = None;
        let mut handler = None;
        let mut name = None;
        let mut minf_slice = None;
        for (mb, mdata) in iter_mp4_boxes(mdia) {
            if &mb == b"mdhd" && mdata.len() >= 24 {
                let version = mdata[0];
                if version == 0 {
                    timescale = read_u32_be(mdata, 12).unwrap_or(1000).max(1);
                    language = read_u16_be(mdata, 20).and_then(decode_iso_639_2_packed);
                } else if version == 1 && mdata.len() >= 36 {
                    timescale = read_u32_be(mdata, 20).unwrap_or(1000).max(1);
                    language = read_u16_be(mdata, 32).and_then(decode_iso_639_2_packed);
                }
            } else if &mb == b"hdlr" && mdata.len() >= 12 {
                handler = Some(String::from_utf8_lossy(&mdata[8..12]).into_owned());
                if mdata.len() > 24 {
                    let raw_name = &mdata[24..];
                    let trimmed = raw_name.split(|b| *b == 0).next().unwrap_or_default();
                    let label = String::from_utf8_lossy(trimmed).trim().to_owned();
                    if !label.is_empty() {
                        name = Some(label);
                    }
                }
            } else if &mb == b"minf" {
                minf_slice = Some(mdata);
            }
        }
        if !matches!(handler.as_deref(), Some("sbtl" | "text" | "subt")) {
            continue;
        }
        let Some(minf) = minf_slice else { continue };
        let Some((_, stbl)) = iter_mp4_boxes(minf).into_iter().find(|(b, _)| b == b"stbl") else {
            continue;
        };

        let mut codec = String::new();
        let mut forced = false;
        let mut oversized = false;
        let mut sample_durations = Vec::new();
        let mut sample_to_chunk = Vec::new();
        let mut sample_sizes = Vec::new();
        let mut chunk_offsets = Vec::new();

        for (sb, sdata) in iter_mp4_boxes(stbl) {
            match &sb {
                b"stsd" if sdata.len() >= 16 => {
                    codec = String::from_utf8_lossy(&sdata[12..16]).into_owned();
                    if codec.eq_ignore_ascii_case("tx3g")
                        && let Some(display_flags) = read_u32_be(sdata, 24)
                    {
                        forced = (display_flags & MP4_TX3G_FORCED_FLAGS_MASK) != 0;
                    }
                }
                b"stts" if sdata.len() >= 8 => {
                    let count = read_u32_be(sdata, 4).unwrap_or(0) as usize;
                    if count > MAX_MP4_SAMPLES {
                        oversized = true;
                    } else {
                        let mut expanded_total = 0u64;
                        for i in 0..count {
                            let off = 8 + i * 8;
                            if let (Some(sc), Some(sd)) =
                                (read_u32_be(sdata, off), read_u32_be(sdata, off + 4))
                            {
                                expanded_total = expanded_total.saturating_add(u64::from(sc));
                                if expanded_total > MAX_MP4_SAMPLES as u64 {
                                    oversized = true;
                                    break;
                                }
                                sample_durations.push((sc, sd));
                            }
                        }
                    }
                }
                b"stsc" if sdata.len() >= 8 => {
                    let count = read_u32_be(sdata, 4).unwrap_or(0) as usize;
                    if count > MAX_MP4_SAMPLES {
                        oversized = true;
                    } else {
                        for i in 0..count {
                            let off = 8 + i * 12;
                            if let (Some(fc), Some(spc)) =
                                (read_u32_be(sdata, off), read_u32_be(sdata, off + 4))
                            {
                                sample_to_chunk.push((fc, spc));
                            }
                        }
                    }
                }
                b"stsz" if sdata.len() >= 12 => {
                    let fixed = read_u32_be(sdata, 4).unwrap_or(0);
                    let count = read_u32_be(sdata, 8).unwrap_or(0) as usize;
                    if count > MAX_MP4_SAMPLES {
                        oversized = true;
                    } else if fixed > 0 {
                        sample_sizes.resize(count, fixed);
                    } else {
                        for i in 0..count {
                            if let Some(sz) = read_u32_be(sdata, 12 + i * 4) {
                                sample_sizes.push(sz);
                            }
                        }
                    }
                }
                b"stco" if sdata.len() >= 8 => {
                    let count = read_u32_be(sdata, 4).unwrap_or(0) as usize;
                    if count > MAX_MP4_SAMPLES {
                        oversized = true;
                    } else {
                        for i in 0..count {
                            if let Some(off) = read_u32_be(sdata, 8 + i * 4) {
                                chunk_offsets.push(u64::from(off));
                            }
                        }
                    }
                }
                b"co64" if sdata.len() >= 8 => {
                    let count = read_u32_be(sdata, 4).unwrap_or(0) as usize;
                    if count > MAX_MP4_SAMPLES {
                        oversized = true;
                    } else {
                        for i in 0..count {
                            if let Some(off) = read_u64_be(sdata, 8 + i * 8) {
                                chunk_offsets.push(off);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if codec.is_empty() {
            continue;
        }
        let effective_name = match (udta_name, name) {
            (Some(u), Some(h))
                if !is_disallowed_track_name(Some(&u)) && is_disallowed_track_name(Some(&h)) =>
            {
                Some(h)
            }
            (Some(u), _) => Some(u),
            (None, h) => h,
        };
        tracks.push(Mp4TrackSampleTable {
            info: EmbeddedTrackInfo {
                track_number: track_id,
                codec,
                language,
                name: effective_name,
                forced: forced || udta_forced,
                default: false,
                commentary: udta_commentary,
                hearing_impaired: udta_hearing_impaired,
            },
            timescale,
            sample_durations,
            sample_to_chunk,
            sample_sizes,
            chunk_offsets,
            oversized,
        });
    }
    tracks
}

fn decode_tx3g_or_wvtt_sample(codec: &str, payload: &[u8]) -> Option<String> {
    if codec.eq_ignore_ascii_case("tx3g") {
        if payload.len() < 2 {
            return None;
        }
        let text_len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
        let text_slice = payload.get(2..2 + text_len)?;
        let text = String::from_utf8_lossy(text_slice).trim().to_owned();
        return (!text.is_empty()).then_some(text);
    }
    if codec.eq_ignore_ascii_case("wvtt") {
        for (btype, bdata) in iter_mp4_boxes(payload) {
            if &btype == b"vttc" {
                for (sub, sdata) in iter_mp4_boxes(bdata) {
                    if &sub == b"payl" {
                        let text = String::from_utf8_lossy(sdata).trim().to_owned();
                        if !text.is_empty() {
                            return Some(text);
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_from_mp4(
    media_path: &Path,
    wanted_lang: &str,
) -> SubtitleResult<Option<ExtractedEmbeddedSubtitle>> {
    let mut file = File::open(media_path)?;
    let Some(moov) = read_moov_bytes(&mut file)? else {
        return Ok(None);
    };
    let tables = parse_mp4_subtitle_tracks(&moov);
    let infos: Vec<EmbeddedTrackInfo> = tables.iter().map(|t| t.info.clone()).collect();
    let Some(selected_info) = select_best_track(&infos, wanted_lang).cloned() else {
        return Ok(None);
    };
    let Some(table) = tables
        .into_iter()
        .find(|t| t.info.track_number == selected_info.track_number)
    else {
        return Ok(None);
    };

    if table.oversized {
        return Err(SubtitleError::EmbeddedExtraction(format!(
            "MP4 subtitle track {} exceeds maximum sample limit ({MAX_MP4_SAMPLES})",
            table.info.track_number
        )));
    }

    let mut durations = Vec::with_capacity(table.sample_sizes.len());
    for (count, dur) in &table.sample_durations {
        durations.extend(std::iter::repeat_n(*dur, *count as usize));
    }

    let mut sample_positions: Vec<(u64, usize)> = Vec::with_capacity(table.sample_sizes.len());
    let mut sample_idx = 0usize;
    for (chunk_idx, &chunk_offset) in table.chunk_offsets.iter().enumerate() {
        if sample_idx >= table.sample_sizes.len() {
            break;
        }
        let chunk_num = (chunk_idx + 1) as u32;
        let spc = table
            .sample_to_chunk
            .iter()
            .rev()
            .find(|(first_chunk, _)| *first_chunk <= chunk_num)
            .map(|(_, count)| *count as usize)
            .unwrap_or(1);
        let mut cursor = chunk_offset;
        for _ in 0..spc {
            if sample_idx >= table.sample_sizes.len() {
                break;
            }
            let sz = table.sample_sizes[sample_idx] as usize;
            sample_positions.push((cursor, sz));
            cursor = cursor.saturating_add(sz as u64);
            sample_idx += 1;
        }
    }

    let mut cues = Vec::new();
    let mut current_ticks = 0u64;
    for (idx, (offset, size)) in sample_positions.into_iter().enumerate() {
        let dur_ticks = u64::from(durations.get(idx).copied().unwrap_or(table.timescale));
        let start_ms = ((u128::from(current_ticks) * 1000) / u128::from(table.timescale)) as i64;
        let end_ms =
            ((u128::from(current_ticks + dur_ticks) * 1000) / u128::from(table.timescale)) as i64;
        current_ticks = current_ticks.saturating_add(dur_ticks);

        if size == 0 || size > MAX_EXTRACTED_CUE_BYTES {
            continue;
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; size];
        file.read_exact(&mut buf)?;
        if let Some(text) = decode_tx3g_or_wvtt_sample(&table.info.codec, &buf)
            && end_ms > start_ms
        {
            cues.push(Cue {
                index: (cues.len() + 1) as u32,
                start_ms,
                end_ms,
                text,
            });
        }
    }

    if cues.is_empty() {
        return Ok(None);
    }
    Ok(Some(ExtractedEmbeddedSubtitle {
        track: selected_info,
        cues,
    }))
}

#[derive(Debug, Clone)]
pub struct EmbeddedSubtitleCache {
    cache_dir: PathBuf,
}

impl EmbeddedSubtitleCache {
    pub fn new(cache_dir: PathBuf) -> SubtitleResult<Self> {
        if cache_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(SubtitleError::PathContainment { path: cache_dir });
        }
        std::fs::create_dir_all(&cache_dir)?;
        let canonical = std::fs::canonicalize(&cache_dir)?;
        Ok(Self {
            cache_dir: canonical,
        })
    }

    fn cache_entry_path(
        &self,
        canonical_media: &Path,
        file_size: u64,
        modified_secs: u64,
        lang: &str,
    ) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        canonical_media.to_string_lossy().hash(&mut hasher);
        file_size.hash(&mut hasher);
        modified_secs.hash(&mut hasher);
        normalize_language_code(lang).hash(&mut hasher);
        let key = hasher.finish();
        self.cache_dir.join(format!(
            "embedded-{key:016x}-{}.json",
            normalize_language_code(lang)
        ))
    }

    pub fn load_or_extract(
        &self,
        media_path: &Path,
        lang: &str,
    ) -> SubtitleResult<Option<(CachedEmbeddedReference, bool)>> {
        let canonical = std::fs::canonicalize(media_path)?;
        let meta = std::fs::metadata(&canonical)?;
        let file_size = meta.len();
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let entry_path = self.cache_entry_path(&canonical, file_size, modified_secs, lang);
        if entry_path.exists()
            && let Ok(bytes) = std::fs::read(&entry_path)
            && let Ok(cached) = serde_json::from_slice::<CachedEmbeddedReference>(&bytes)
            && cached.file_size_bytes == file_size
            && cached.modified_secs == modified_secs
            && cached.media_path == canonical.to_string_lossy()
        {
            return Ok(Some((cached, true)));
        }

        let Some(extracted) = extract_embedded_subtitle(&canonical, lang)? else {
            return Ok(None);
        };
        let normalized_tokens = normalize_dialogue_tokens(&extracted.cues);
        let record = CachedEmbeddedReference {
            media_path: canonical.to_string_lossy().into_owned(),
            file_size_bytes: file_size,
            modified_secs,
            language: normalize_language_code(lang),
            track: extracted.track,
            cues: extracted.cues,
            normalized_tokens,
        };
        let encoded = serde_json::to_vec(&record)
            .map_err(|err| SubtitleError::EmbeddedExtraction(err.to_string()))?;
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = entry_path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let write_res = (|| -> std::io::Result<()> {
            file.write_all(&encoded)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, &entry_path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(Some((record, false)))
    }
}
