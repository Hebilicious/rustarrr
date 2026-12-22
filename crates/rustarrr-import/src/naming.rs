use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use rustarrr_domain::{ExternalIds, MediaKind};
use serde::{Deserialize, Serialize};

use crate::error::{ImportError, ImportResult};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "_tag", content = "value", rename_all = "snake_case")]
pub enum JellyfinProviderId {
    Tmdb(u64),
    Tvdb(u64),
    Imdb(String),
}

fn normalize_imdb_id(raw: &str) -> ImportResult<String> {
    if raw.len() < 9 || raw.len() > 14 {
        return Err(ImportError::InvalidInput(format!(
            "invalid imdb id `{raw}`"
        )));
    }
    if !raw.as_bytes()[..2].eq_ignore_ascii_case(b"tt") {
        return Err(ImportError::InvalidInput(format!(
            "invalid imdb id `{raw}`"
        )));
    }
    let digits = &raw[2..];
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !digits.bytes().any(|b| b != b'0') {
        return Err(ImportError::InvalidInput(format!(
            "invalid imdb id `{raw}`"
        )));
    }
    Ok(format!("tt{digits}"))
}

impl JellyfinProviderId {
    pub fn folder_tag(&self) -> ImportResult<String> {
        match self {
            Self::Tmdb(0) => Err(ImportError::InvalidInput(
                "tmdb id must be greater than zero".to_owned(),
            )),
            Self::Tmdb(id) => Ok(format!("[tmdbid-{id}]")),
            Self::Tvdb(0) => Err(ImportError::InvalidInput(
                "tvdb id must be greater than zero".to_owned(),
            )),
            Self::Tvdb(id) => Ok(format!("[tvdbid-{id}]")),
            Self::Imdb(raw) => Ok(format!("[imdbid-{}]", normalize_imdb_id(raw)?)),
        }
    }

    pub fn from_external_ids(kind: MediaKind, ids: &ExternalIds) -> Option<Self> {
        let tmdb = ids.tmdb.filter(|&id| id > 0).map(Self::Tmdb);
        let tvdb = ids.tvdb.filter(|&id| id > 0).map(Self::Tvdb);
        let imdb = ids
            .imdb
            .as_deref()
            .and_then(|raw| normalize_imdb_id(raw.trim()).ok())
            .map(Self::Imdb);
        match kind {
            MediaKind::Movie => tmdb.or(imdb),
            MediaKind::Series | MediaKind::Anime => tvdb.or(tmdb).or(imdb),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaNaming {
    Movie {
        title: String,
        year: Option<u16>,
    },
    Episode {
        show: String,
        season: u32,
        episodes: Vec<u32>,
    },
}

pub fn sanitize_component(raw: &str) -> ImportResult<String> {
    if raw.contains('\0') {
        return Err(ImportError::InvalidInput(
            "path component contains null byte".to_owned(),
        ));
    }

    let replaced_colons = raw.replace(": ", " - ");
    let mut cleaned = String::with_capacity(replaced_colons.len());
    for ch in replaced_colons.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => cleaned.push(' '),
            other => cleaned.push(other),
        }
    }

    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(ImportError::InvalidInput(format!(
            "path component `{raw}` sanitizes to empty"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn normalize_extension(raw: &str) -> ImportResult<String> {
    let trimmed = raw.trim().trim_start_matches('.');
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ImportError::InvalidInput(format!(
            "invalid media extension `{raw}`"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn format_episode_span(season: u32, episodes: &[u32]) -> ImportResult<String> {
    if episodes.is_empty() {
        return Err(ImportError::InvalidInput(
            "episode list cannot be empty".to_owned(),
        ));
    }
    let unique: Vec<u32> = episodes
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if unique.len() == 1 {
        return Ok(format!("S{season:02}E{:02}", unique[0]));
    }
    let contiguous = unique.windows(2).all(|pair| pair[1] == pair[0] + 1);
    if contiguous {
        Ok(format!(
            "S{season:02}E{:02}-E{:02}",
            unique[0],
            unique[unique.len() - 1]
        ))
    } else {
        let mut span = format!("S{season:02}");
        for ep in unique {
            span.push_str(&format!("E{ep:02}"));
        }
        Ok(span)
    }
}

pub fn jellyfin_relative_path(naming: &MediaNaming, extension: &str) -> ImportResult<PathBuf> {
    jellyfin_relative_path_with_provider_id(naming, None, extension)
}

pub fn jellyfin_relative_path_with_provider_id(
    naming: &MediaNaming,
    provider_id: Option<&JellyfinProviderId>,
    extension: &str,
) -> ImportResult<PathBuf> {
    let ext = normalize_extension(extension)?;
    let tag = match provider_id {
        Some(id) => Some(id.folder_tag()?),
        None => None,
    };
    match naming {
        MediaNaming::Movie { title, year } => {
            let safe_title = sanitize_component(title)?;
            let label = match year {
                Some(y) => format!("{safe_title} ({y})"),
                None => safe_title,
            };
            let folder = match tag {
                Some(tag) => format!("{label} {tag}"),
                None => label.clone(),
            };
            Ok(PathBuf::from(folder).join(format!("{label}.{ext}")))
        }
        MediaNaming::Episode {
            show,
            season,
            episodes,
        } => {
            let safe_show = sanitize_component(show)?;
            let show_dir = match tag {
                Some(tag) => format!("{safe_show} {tag}"),
                None => safe_show.clone(),
            };
            let season_dir = format!("Season {season:02}");
            let ep_span = format_episode_span(*season, episodes)?;
            let filename = format!("{safe_show} - {ep_span}.{ext}");
            Ok(PathBuf::from(show_dir).join(season_dir).join(filename))
        }
    }
}

pub fn jellyfin_destination_path(
    library_root: &Path,
    naming: &MediaNaming,
    extension: &str,
) -> ImportResult<PathBuf> {
    jellyfin_destination_path_with_provider_id(library_root, naming, None, extension)
}

pub fn jellyfin_destination_path_with_provider_id(
    library_root: &Path,
    naming: &MediaNaming,
    provider_id: Option<&JellyfinProviderId>,
    extension: &str,
) -> ImportResult<PathBuf> {
    let relative = jellyfin_relative_path_with_provider_id(naming, provider_id, extension)?;
    let candidate = library_root.join(relative);
    ensure_contained_within(library_root, &candidate)
}

pub fn ensure_contained_within(root: &Path, candidate: &Path) -> ImportResult<PathBuf> {
    let canonical_root = std::fs::canonicalize(root).map_err(|_| ImportError::PathContainment {
        path: candidate.to_path_buf(),
    })?;

    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ImportError::PathContainment {
            path: candidate.to_path_buf(),
        });
    }

    if std::fs::symlink_metadata(candidate).is_ok() {
        let canonical =
            std::fs::canonicalize(candidate).map_err(|_| ImportError::PathContainment {
                path: candidate.to_path_buf(),
            })?;
        if !canonical.starts_with(&canonical_root) || canonical == canonical_root {
            return Err(ImportError::PathContainment {
                path: candidate.to_path_buf(),
            });
        }
        return Ok(canonical);
    }

    let mut tail = Vec::new();
    let mut cursor = candidate;
    loop {
        if std::fs::symlink_metadata(cursor).is_ok() {
            break;
        }
        let Some(name) = cursor.file_name() else {
            return Err(ImportError::PathContainment {
                path: candidate.to_path_buf(),
            });
        };
        tail.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return Err(ImportError::PathContainment {
                path: candidate.to_path_buf(),
            });
        };
        cursor = parent;
    }

    let mut resolved = std::fs::canonicalize(cursor).map_err(|_| ImportError::PathContainment {
        path: candidate.to_path_buf(),
    })?;
    if !resolved.starts_with(&canonical_root) {
        return Err(ImportError::PathContainment {
            path: candidate.to_path_buf(),
        });
    }

    for part in tail.into_iter().rev() {
        resolved.push(part);
    }

    if !resolved.starts_with(&canonical_root) || resolved == canonical_root {
        return Err(ImportError::PathContainment {
            path: candidate.to_path_buf(),
        });
    }

    Ok(resolved)
}

pub fn find_containing_root(roots: &[PathBuf], candidate: &Path) -> Option<(PathBuf, PathBuf)> {
    for root in roots {
        if let Ok(resolved) = ensure_contained_within(root, candidate) {
            return Some((root.clone(), resolved));
        }
    }
    None
}

pub fn ensure_contained_in_any_root(roots: &[PathBuf], candidate: &Path) -> ImportResult<PathBuf> {
    find_containing_root(roots, candidate)
        .map(|(_, resolved)| resolved)
        .ok_or_else(|| ImportError::PathContainment {
            path: candidate.to_path_buf(),
        })
}

pub fn prune_empty_ancestors(stop_root: &Path, start_dir: &Path) -> ImportResult<Vec<PathBuf>> {
    let canonical_root = std::fs::canonicalize(stop_root)?;
    let mut current = match std::fs::canonicalize(start_dir) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    let mut removed = Vec::new();
    while current.starts_with(&canonical_root) && current != canonical_root {
        let mut entries = std::fs::read_dir(&current)?;
        if entries.next().is_some() {
            break;
        }
        drop(entries);
        match std::fs::remove_dir(&current) {
            Ok(()) => {
                removed.push(current.clone());
                let Some(parent) = current.parent() else {
                    break;
                };
                current = parent.to_path_buf();
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) if err.kind() == std::io::ErrorKind::DirectoryNotEmpty => break,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(removed)
}
