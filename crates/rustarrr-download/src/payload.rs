use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use librqbit::ValidatedTorrentMetaV1Info;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES: u64 = 25 * 1024 * 1024;

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "ts", "m2ts", "mov", "wmv", "webm", "flv", "mpg", "mpeg",
];

const EXECUTABLE_TRAP_EXTENSIONS: &[&str] = &[
    "exe", "bat", "cmd", "com", "scr", "pif", "lnk", "msi", "vbs", "js", "ps1", "apk", "dmg",
];

const ARCHIVE_EXTENSIONS: &[&str] = &["rar", "zip", "7z"];

const SAMPLE_MARKERS: &[&str] = &[
    "sample",
    "samples",
    "trailer",
    "trailers",
    "featurette",
    "featurettes",
    "preview",
    "previews",
];

const PROMO_CLIP_STEMS: &[&str] = &["rarbg", "rarbg.com", "rarbg.to", "rarbg_do_not_mirror"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFileEntry {
    pub id: u64,
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum PayloadExpectation {
    #[default]
    AnyVideo,
    SingleMedia,
    SeasonPack {
        min_episodes: usize,
    },
}

impl fmt::Display for PayloadExpectation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AnyVideo => write!(f, "any playable video"),
            Self::SingleMedia => write!(f, "single playable media file"),
            Self::SeasonPack { min_episodes } => {
                write!(f, "season pack with at least {min_episodes} episodes")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum PayloadRejection {
    EmptyTorrent,
    MalwareTrap {
        files: Vec<String>,
    },
    ArchiveOnly {
        archives: Vec<String>,
    },
    NoPlayableVideo {
        sample_count: usize,
        total_files: usize,
    },
    ExpectationMismatch {
        expectation: PayloadExpectation,
        playable_video_count: usize,
    },
    MalformedTorrent {
        detail: String,
    },
}

impl fmt::Display for PayloadRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTorrent => write!(f, "torrent contains no files"),
            Self::MalwareTrap { files } => {
                write!(
                    f,
                    "torrent contains executable/malware trap files: {}",
                    files.join(", ")
                )
            }
            Self::ArchiveOnly { archives } => {
                write!(
                    f,
                    "torrent contains only archives with no playable video: {}",
                    archives.join(", ")
                )
            }
            Self::NoPlayableVideo {
                sample_count,
                total_files,
            } => write!(
                f,
                "torrent contains no playable video files (samples={sample_count}, total_files={total_files})"
            ),
            Self::ExpectationMismatch {
                expectation,
                playable_video_count,
            } => write!(
                f,
                "torrent payload mismatch: expected {expectation}, found {playable_video_count} playable video file(s)"
            ),
            Self::MalformedTorrent { detail } => {
                write!(f, "malformed torrent metadata: {detail}")
            }
        }
    }
}

impl std::error::Error for PayloadRejection {}

pub fn inspect_torrent_files(
    files: &[TorrentFileEntry],
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
) -> Result<Vec<u64>, PayloadRejection> {
    if files.is_empty() {
        return Err(PayloadRejection::EmptyTorrent);
    }

    let trap_files: Vec<String> = files
        .iter()
        .filter(|f| has_extension(&f.path, EXECUTABLE_TRAP_EXTENSIONS))
        .map(|f| f.path.clone())
        .collect();
    if !trap_files.is_empty() {
        return Err(PayloadRejection::MalwareTrap { files: trap_files });
    }

    let mut sample_count = 0usize;
    let mut playable: Vec<&TorrentFileEntry> = Vec::new();
    for file in files {
        if !has_extension(&file.path, VIDEO_EXTENSIONS) {
            continue;
        }
        if is_sample_or_promo_path(&file.path) {
            sample_count += 1;
            continue;
        }
        if file.bytes > 0 {
            playable.push(file);
        }
    }

    if playable.is_empty() {
        let iso_files: Vec<String> = files
            .iter()
            .filter(|f| has_extension(&f.path, &["iso"]))
            .map(|f| f.path.clone())
            .collect();
        if !iso_files.is_empty() {
            return Err(PayloadRejection::MalwareTrap { files: iso_files });
        }

        let archives: Vec<String> = files
            .iter()
            .filter(|f| is_archive_path(&f.path))
            .map(|f| f.path.clone())
            .collect();
        if !archives.is_empty() {
            return Err(PayloadRejection::ArchiveOnly { archives });
        }

        return Err(PayloadRejection::NoPlayableVideo {
            sample_count,
            total_files: files.len(),
        });
    }

    let max_bytes = playable.iter().map(|f| f.bytes).max().unwrap_or(0);
    let selected: Vec<&TorrentFileEntry> =
        if playable.len() > 1 && max_bytes >= min_large_pack_video_bytes.saturating_mul(2) {
            let floor = min_large_pack_video_bytes.min(max_bytes / 10);
            let kept: Vec<&TorrentFileEntry> = playable
                .iter()
                .copied()
                .filter(|f| f.bytes >= floor)
                .collect();
            if kept.is_empty() { playable } else { kept }
        } else {
            playable
        };

    let playable_video_count = selected.len();
    match expectation {
        PayloadExpectation::AnyVideo => {}
        PayloadExpectation::SingleMedia => {
            if playable_video_count != 1 {
                return Err(PayloadRejection::ExpectationMismatch {
                    expectation,
                    playable_video_count,
                });
            }
        }
        PayloadExpectation::SeasonPack { min_episodes } => {
            if playable_video_count < min_episodes.max(1) {
                return Err(PayloadRejection::ExpectationMismatch {
                    expectation,
                    playable_video_count,
                });
            }
        }
    }

    Ok(selected.into_iter().map(|f| f.id).collect())
}

pub(crate) struct InspectedTorrentBytes {
    pub info_hash: String,
    pub unselected_ids: Vec<u64>,
}

pub(crate) fn unselected_file_ids(files: &[TorrentFileEntry], selected_ids: &[u64]) -> Vec<u64> {
    let selected: HashSet<u64> = selected_ids.iter().copied().collect();
    files
        .iter()
        .map(|f| f.id)
        .filter(|id| !selected.contains(id))
        .collect()
}

pub(crate) fn inspect_torrent_bytes_detailed(
    bytes: &[u8],
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
) -> Result<InspectedTorrentBytes, PayloadRejection> {
    let parsed =
        librqbit::torrent_from_bytes(bytes).map_err(|err| PayloadRejection::MalformedTorrent {
            detail: err.to_string(),
        })?;
    let validated =
        parsed
            .info
            .data
            .validate()
            .map_err(|err| PayloadRejection::MalformedTorrent {
                detail: err.to_string(),
            })?;
    let files = collect_validated_torrent_files(&validated);
    let selected_ids = inspect_torrent_files(&files, expectation, min_large_pack_video_bytes)?;
    let unselected_ids = unselected_file_ids(&files, &selected_ids);
    Ok(InspectedTorrentBytes {
        info_hash: parsed.info_hash.as_string(),
        unselected_ids,
    })
}

pub fn inspect_torrent_bytes(
    bytes: &[u8],
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
) -> Result<Vec<u64>, PayloadRejection> {
    let parsed =
        librqbit::torrent_from_bytes(bytes).map_err(|err| PayloadRejection::MalformedTorrent {
            detail: err.to_string(),
        })?;
    let validated =
        parsed
            .info
            .data
            .validate()
            .map_err(|err| PayloadRejection::MalformedTorrent {
                detail: err.to_string(),
            })?;
    inspect_validated_torrent_info(&validated, expectation, min_large_pack_video_bytes)
}

pub(crate) fn inspect_validated_torrent_info<BufType: AsRef<[u8]>>(
    info: &ValidatedTorrentMetaV1Info<BufType>,
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
) -> Result<Vec<u64>, PayloadRejection> {
    let files = collect_validated_torrent_files(info);
    inspect_torrent_files(&files, expectation, min_large_pack_video_bytes)
}

fn collect_validated_torrent_files<BufType: AsRef<[u8]>>(
    info: &ValidatedTorrentMetaV1Info<BufType>,
) -> Vec<TorrentFileEntry> {
    info.iter_file_details()
        .enumerate()
        .filter(|(_, fd)| !fd.attrs().padding)
        .map(|(idx, fd)| TorrentFileEntry {
            id: idx as u64,
            path: fd.filename.to_pathbuf().to_string_lossy().into_owned(),
            bytes: fd.len,
        })
        .collect()
}

fn extension_lower(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

fn has_extension(path: &str, allowed: &[&str]) -> bool {
    let Some(ext) = extension_lower(path) else {
        return false;
    };
    allowed.iter().any(|candidate| ext == *candidate)
}

fn is_archive_path(path: &str) -> bool {
    let Some(ext) = extension_lower(path) else {
        return false;
    };
    if ARCHIVE_EXTENSIONS.iter().any(|candidate| ext == *candidate) {
        return true;
    }
    let bytes = ext.as_bytes();
    bytes.len() == 3 && bytes[0] == b'r' && bytes[1].is_ascii_digit() && bytes[2].is_ascii_digit()
}

fn is_sample_or_promo_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let components: Vec<&str> = lower.split(['/', '\\']).filter(|c| !c.is_empty()).collect();
    let Some((filename, dirs)) = components.split_last() else {
        return false;
    };

    for dir in dirs {
        if dir
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| SAMPLE_MARKERS.contains(&token))
        {
            return true;
        }
    }

    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    if PROMO_CLIP_STEMS.contains(&stem) {
        return true;
    }
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| SAMPLE_MARKERS.contains(&token))
}
