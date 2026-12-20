use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};

static SIDECAR_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static SIDECAR_LOCKS: OnceLock<StdMutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

use rustarrr_domain::{SubtitleCandidate, SubtitleFile, SubtitleProvider, SubtitleQuery};
use rustarrr_store::Store;
use serde::{Deserialize, Serialize};

use crate::embedded::{EmbeddedSubtitleCache, extract_embedded_subtitle};
use crate::error::{SubtitleError, SubtitleResult};
use crate::guard::{
    GuardConfig, decode_parse_and_guard, normalize_language_code, verify_english_against_reference,
    verify_script_share,
};
use crate::machine::{SubtitleJobEvent, SubtitleJobMachine, SubtitleJobState};
use crate::providers::compute_opensubtitles_hash;
use crate::srt::{Cue, format_srt};
use crate::sync::{SyncConfig, align_cues_to_audio, align_cues_to_reference};
use crate::translate::LlmTranslator;

#[derive(Debug, Clone)]
pub struct SubtitlePipelineConfig {
    pub library_roots: Vec<PathBuf>,
    pub cache_dir: PathBuf,
    pub guard: GuardConfig,
    pub sync: SyncConfig,
    pub enable_audio_sync: bool,
}

#[derive(Debug, Clone)]
pub struct EnsureSubtitlesRequest {
    pub media_file_id: String,
    pub media_path: PathBuf,
    pub query: SubtitleQuery,
    pub wanted_languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageOutcome {
    pub language: String,
    pub state: SubtitleJobState,
    pub subtitle_file: Option<SubtitleFile>,
    pub repaired_encoding: Option<String>,
    pub embedded_cache_hit: bool,
    pub rejections: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsureSubtitlesReport {
    pub media_file_id: String,
    pub outcomes: Vec<LanguageOutcome>,
}

pub struct SubtitlePipeline {
    store: Store,
    config: SubtitlePipelineConfig,
    cache: EmbeddedSubtitleCache,
    providers: Vec<Arc<dyn SubtitleProvider>>,
    translator: Option<Arc<LlmTranslator>>,
}

impl SubtitlePipeline {
    pub fn new(
        store: Store,
        config: SubtitlePipelineConfig,
        providers: Vec<Arc<dyn SubtitleProvider>>,
        translator: Option<Arc<LlmTranslator>>,
    ) -> SubtitleResult<Self> {
        let cache = EmbeddedSubtitleCache::new(config.cache_dir.clone())?;
        Ok(Self {
            store,
            config,
            cache,
            providers,
            translator,
        })
    }

    fn acquire_sidecar_lock(sidecar_path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let registry = SIDECAR_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
        let mut guard = registry.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = guard.get(sidecar_path).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        guard.insert(sidecar_path.to_path_buf(), Arc::downgrade(&lock));
        lock
    }

    fn resolve_contained_media_path(&self, candidate: &Path) -> SubtitleResult<(PathBuf, PathBuf)> {
        if candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(SubtitleError::PathContainment {
                path: candidate.to_path_buf(),
            });
        }
        let canonical =
            std::fs::canonicalize(candidate).map_err(|_| SubtitleError::PathContainment {
                path: candidate.to_path_buf(),
            })?;
        for root in &self.config.library_roots {
            if let Ok(canon_root) = std::fs::canonicalize(root)
                && canonical.starts_with(&canon_root)
                && canonical != canon_root
            {
                return Ok((canon_root, canonical));
            }
        }
        Err(SubtitleError::PathContainment {
            path: candidate.to_path_buf(),
        })
    }

    pub fn sidecar_path_for(
        library_root: &Path,
        canonical_media: &Path,
        lang: &str,
    ) -> SubtitleResult<PathBuf> {
        let norm_lang = normalize_language_code(lang);
        if norm_lang.is_empty()
            || !norm_lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(SubtitleError::InvalidInput(format!(
                "invalid subtitle language code `{lang}`"
            )));
        }
        let parent = canonical_media
            .parent()
            .ok_or_else(|| SubtitleError::PathContainment {
                path: canonical_media.to_path_buf(),
            })?;
        let stem = canonical_media
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| {
                SubtitleError::InvalidInput("media file path has no valid file stem".to_owned())
            })?;
        let sidecar = parent.join(format!("{stem}.{norm_lang}.srt"));
        let canonical_root = std::fs::canonicalize(library_root)?;
        let canonical_parent = std::fs::canonicalize(parent)?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(SubtitleError::PathContainment { path: sidecar });
        }
        Ok(sidecar)
    }

    fn write_sidecar_atomic(sidecar_path: &Path, content: &[u8]) -> SubtitleResult<()> {
        if let Ok(meta) = std::fs::symlink_metadata(sidecar_path)
            && meta.file_type().is_symlink()
        {
            return Err(SubtitleError::PathContainment {
                path: sidecar_path.to_path_buf(),
            });
        }
        let parent = sidecar_path
            .parent()
            .ok_or_else(|| SubtitleError::PathContainment {
                path: sidecar_path.to_path_buf(),
            })?;
        let file_name = sidecar_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| SubtitleError::PathContainment {
                path: sidecar_path.to_path_buf(),
            })?;
        let seq = SIDECAR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(
            ".rustarrr-sub.{}.{seq}.{file_name}.tmp",
            std::process::id()
        ));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let write_res = (|| -> std::io::Result<()> {
            f.write_all(content)?;
            f.flush()?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp_path, sidecar_path)?;
            let dir = File::open(parent)?;
            dir.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }

    fn snapshot_existing_sidecar(sidecar_path: &Path) -> SubtitleResult<Option<Vec<u8>>> {
        match std::fs::symlink_metadata(sidecar_path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(SubtitleError::PathContainment {
                path: sidecar_path.to_path_buf(),
            }),
            Ok(_) => Ok(Some(std::fs::read(sidecar_path)?)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    fn rollback_sidecar(sidecar_path: &Path, previous: Option<&[u8]>) -> SubtitleResult<()> {
        match previous {
            Some(bytes) => Self::write_sidecar_atomic(sidecar_path, bytes),
            None => match std::fs::remove_file(sidecar_path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err.into()),
            },
        }
    }

    pub async fn ensure_subtitles(
        &self,
        request: EnsureSubtitlesRequest,
    ) -> SubtitleResult<EnsureSubtitlesReport> {
        let (library_root, canonical_media) =
            self.resolve_contained_media_path(&request.media_path)?;
        let stored_media = self
            .store
            .get_media_file(&request.media_file_id)
            .await?
            .ok_or_else(|| {
                SubtitleError::InvalidInput(format!(
                    "media_file `{}` does not exist",
                    request.media_file_id
                ))
            })?;
        let canonical_stored = std::fs::canonicalize(&stored_media.path).map_err(|_| {
            SubtitleError::InvalidInput(format!(
                "stored media_file `{}` path is inaccessible",
                request.media_file_id
            ))
        })?;
        if canonical_stored != canonical_media {
            return Err(SubtitleError::InvalidInput(format!(
                "media_path `{}` does not match stored media_file `{}`",
                canonical_media.display(),
                request.media_file_id
            )));
        }

        let mut ordered_langs: Vec<String> = Vec::new();
        for raw_lang in &request.wanted_languages {
            let norm = normalize_language_code(raw_lang);
            if !norm.is_empty() && !ordered_langs.contains(&norm) {
                ordered_langs.push(norm);
            }
        }
        if let Some(en_pos) = ordered_langs.iter().position(|l| l == "en")
            && en_pos > 0
        {
            let en = ordered_langs.remove(en_pos);
            ordered_langs.insert(0, en);
        }

        let embedded_en_loaded = {
            let cache = self.cache.clone();
            let media = canonical_media.clone();
            tokio::task::spawn_blocking(move || cache.load_or_extract(&media, "en"))
                .await
                .map_err(|err| SubtitleError::EmbeddedExtraction(err.to_string()))??
        };
        let (embedded_en_cues, embedded_cache_hit) = match embedded_en_loaded {
            Some((cached, hit)) => {
                if verify_script_share(&cached.cues, "en", &self.config.guard).is_ok() {
                    (Some(cached.cues), hit)
                } else {
                    (None, hit)
                }
            }
            None => (None, false),
        };

        let mut base_query = request.query.clone();
        if base_query.file_hash.is_none()
            && let Ok(hash) = compute_opensubtitles_hash(&canonical_media)
        {
            base_query.file_hash = Some(hash);
        }
        if base_query.file_size_bytes.is_none()
            && let Ok(meta) = std::fs::metadata(&canonical_media)
        {
            base_query.file_size_bytes = Some(meta.len());
        }

        let mut verified_by_lang: HashMap<String, Vec<Cue>> = HashMap::new();
        let mut outcomes = Vec::with_capacity(ordered_langs.len());

        for lang in ordered_langs {
            let outcome = self
                .ensure_one_language(
                    &request.media_file_id,
                    &library_root,
                    &canonical_media,
                    &base_query,
                    &lang,
                    embedded_en_cues.as_deref(),
                    embedded_cache_hit,
                    &mut verified_by_lang,
                )
                .await?;
            outcomes.push(outcome);
        }

        Ok(EnsureSubtitlesReport {
            media_file_id: request.media_file_id,
            outcomes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn ensure_one_language(
        &self,
        media_file_id: &str,
        library_root: &Path,
        canonical_media: &Path,
        base_query: &SubtitleQuery,
        lang: &str,
        embedded_en_cues: Option<&[Cue]>,
        embedded_cache_hit: bool,
        verified_by_lang: &mut HashMap<String, Vec<Cue>>,
    ) -> SubtitleResult<LanguageOutcome> {
        let mut machine = SubtitleJobMachine::new(media_file_id, lang);
        machine
            .transition(SubtitleJobEvent::StartSearch)
            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;

        let mut lang_query = base_query.clone();
        lang_query.languages = vec![lang.to_owned()];

        let mut provider_candidates: Vec<(Arc<dyn SubtitleProvider>, SubtitleCandidate)> =
            Vec::new();
        for provider in &self.providers {
            match provider.search(&lang_query).await {
                Ok(found) => {
                    for cand in found {
                        if normalize_language_code(&cand.language) == lang {
                            provider_candidates.push((Arc::clone(provider), cand));
                        }
                    }
                }
                Err(err) => {
                    machine
                        .rejections
                        .push(format!("{}: search failed: {err}", provider.id()));
                }
            }
        }
        provider_candidates.sort_by(|a, b| {
            b.1.hash_matched
                .cmp(&a.1.hash_matched)
                .then_with(|| b.1.score.cmp(&a.1.score))
        });

        let mut chosen_cues: Option<Vec<Cue>> = None;
        let mut repaired_encoding: Option<String> = None;

        for (provider, cand) in provider_candidates {
            let source_label = format!("provider:{}:{}", provider.id(), cand.id);
            let raw = match provider.download(&cand.id).await {
                Ok(bytes) => bytes,
                Err(err) => {
                    machine
                        .rejections
                        .push(format!("{source_label}: download failed: {err}"));
                    continue;
                }
            };
            machine
                .transition(SubtitleJobEvent::CandidateDownloaded {
                    source: source_label.clone(),
                })
                .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;

            match decode_parse_and_guard(&raw, lang, &self.config.guard) {
                Ok((cues, decoded, _)) => {
                    if lang == "en"
                        && let Some(en_ref) = embedded_en_cues
                        && let Err(err) =
                            verify_english_against_reference(&cues, en_ref, &self.config.guard)
                    {
                        machine
                            .transition(SubtitleJobEvent::GuardRejected {
                                reason: err.to_string(),
                            })
                            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                        continue;
                    }
                    machine
                        .transition(SubtitleJobEvent::GuardPassed)
                        .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                    repaired_encoding = decoded.repaired_encoding;
                    chosen_cues = Some(cues);
                    break;
                }
                Err(err) => {
                    machine
                        .transition(SubtitleJobEvent::GuardRejected {
                            reason: err.to_string(),
                        })
                        .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                }
            }
        }

        if chosen_cues.is_none() {
            machine
                .transition(SubtitleJobEvent::ProvidersExhausted)
                .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;

            let embedded_attempt = if lang == "en" {
                embedded_en_cues.map(|c| ("embedded:cached-en".to_owned(), c.to_vec()))
            } else {
                let media_clone = canonical_media.to_path_buf();
                let lang_owned = lang.to_owned();
                tokio::task::spawn_blocking(move || {
                    extract_embedded_subtitle(&media_clone, &lang_owned)
                })
                .await
                .map_err(|err| SubtitleError::EmbeddedExtraction(err.to_string()))??
                .map(|ext| {
                    (
                        format!("embedded:track-{}", ext.track.track_number),
                        ext.cues,
                    )
                })
            };

            if let Some((emb_source, emb_cues)) = embedded_attempt {
                machine
                    .transition(SubtitleJobEvent::EmbeddedExtracted { source: emb_source })
                    .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                match verify_script_share(&emb_cues, lang, &self.config.guard) {
                    Ok(_) => {
                        machine
                            .transition(SubtitleJobEvent::GuardPassed)
                            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                        chosen_cues = Some(emb_cues);
                    }
                    Err(err) => {
                        machine
                            .transition(SubtitleJobEvent::GuardRejected {
                                reason: err.to_string(),
                            })
                            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                    }
                }
            } else {
                machine
                    .transition(SubtitleJobEvent::EmbeddedUnavailable)
                    .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
            }
        }

        let (final_cues, source_for_db, synced_for_db) = match &machine.state {
            SubtitleJobState::Syncing { source } => {
                let source = source.clone();
                let raw_cues = chosen_cues.expect("chosen_cues set before Syncing");
                let (synced_cues, did_sync) = if source.starts_with("embedded:") {
                    (raw_cues, true)
                } else {
                    let sync_ref =
                        embedded_en_cues.or_else(|| verified_by_lang.get("en").map(Vec::as_slice));
                    if let Some(reference) = sync_ref {
                        match align_cues_to_reference(&raw_cues, reference, &self.config.sync) {
                            Ok(res) => (res.cues, res.applied),
                            Err(_) => (raw_cues, false),
                        }
                    } else if self.config.enable_audio_sync {
                        let media_clone = canonical_media.to_path_buf();
                        let cues_clone = raw_cues.clone();
                        let sync_cfg = self.config.sync.clone();
                        match tokio::task::spawn_blocking(move || {
                            align_cues_to_audio(&cues_clone, &media_clone, &sync_cfg)
                        })
                        .await
                        {
                            Ok(Ok(res)) => (res.cues, res.applied),
                            _ => (raw_cues, false),
                        }
                    } else {
                        (raw_cues, false)
                    }
                };
                machine
                    .transition(SubtitleJobEvent::SyncCompleted { synced: did_sync })
                    .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                (synced_cues, source, did_sync)
            }
            SubtitleJobState::TranslatingFallback => {
                let english_source = verified_by_lang
                    .get("en")
                    .map(Vec::as_slice)
                    .or(embedded_en_cues);
                match (&self.translator, english_source) {
                    (Some(translator), Some(en_cues)) if lang != "en" => {
                        match translator
                            .translate_cues(en_cues, "en", lang, &self.config.guard)
                            .await
                        {
                            Ok(translated) => {
                                machine
                                    .transition(SubtitleJobEvent::TranslationCompleted)
                                    .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                                (translated, "llm-translate".to_owned(), true)
                            }
                            Err(err) => {
                                machine
                                    .transition(SubtitleJobEvent::TranslationUnavailable {
                                        reason: err.to_string(),
                                    })
                                    .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                                return Ok(LanguageOutcome {
                                    language: lang.to_owned(),
                                    state: machine.state,
                                    subtitle_file: None,
                                    repaired_encoding,
                                    embedded_cache_hit,
                                    rejections: machine.rejections,
                                });
                            }
                        }
                    }
                    _ => {
                        machine
                            .transition(SubtitleJobEvent::TranslationUnavailable {
                                reason: "no verified subtitle candidate and translation fallback unavailable"
                                    .to_owned(),
                            })
                            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;
                        return Ok(LanguageOutcome {
                            language: lang.to_owned(),
                            state: machine.state,
                            subtitle_file: None,
                            repaired_encoding,
                            embedded_cache_hit,
                            rejections: machine.rejections,
                        });
                    }
                }
            }
            _ => {
                return Ok(LanguageOutcome {
                    language: lang.to_owned(),
                    state: machine.state,
                    subtitle_file: None,
                    repaired_encoding,
                    embedded_cache_hit,
                    rejections: machine.rejections,
                });
            }
        };

        let sidecar_path = Self::sidecar_path_for(library_root, canonical_media, lang)?;
        let sidecar_lock = Self::acquire_sidecar_lock(&sidecar_path);
        let _pub_guard = sidecar_lock.lock().await;

        let previous_sidecar = Self::snapshot_existing_sidecar(&sidecar_path)?;
        let formatted = format_srt(&final_cues);
        if let Err(err) = Self::write_sidecar_atomic(&sidecar_path, formatted.as_bytes()) {
            let _ = machine.transition(SubtitleJobEvent::StepFailed {
                reason: err.to_string(),
            });
            return Err(err);
        }
        let sidecar_path_str = sidecar_path.to_string_lossy().into_owned();
        machine
            .transition(SubtitleJobEvent::SidecarWritten {
                path: sidecar_path_str.clone(),
            })
            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;

        let sub_record = SubtitleFile {
            id: format!("sub-{media_file_id}-{lang}"),
            media_file_id: media_file_id.to_owned(),
            language: lang.to_owned(),
            path: sidecar_path_str,
            source: source_for_db,
            verified: true,
            synced: synced_for_db,
        };
        let saved = match self.store.upsert_subtitle_file(&sub_record).await {
            Ok(saved) => saved,
            Err(err) => {
                let _ = machine.transition(SubtitleJobEvent::RecordCommitFailed {
                    reason: err.to_string(),
                });
                match Self::rollback_sidecar(&sidecar_path, previous_sidecar.as_deref()) {
                    Ok(()) => {
                        let _ = machine.transition(SubtitleJobEvent::RollbackCompleted);
                        return Err(err.into());
                    }
                    Err(rollback_err) => {
                        let _ = machine.transition(SubtitleJobEvent::RollbackFailed {
                            reason: rollback_err.to_string(),
                        });
                        return Err(SubtitleError::InvalidInput(format!(
                            "subtitle commit failed ({err}) and sidecar rollback failed ({rollback_err})"
                        )));
                    }
                }
            }
        };
        machine
            .transition(SubtitleJobEvent::RecordCommitted)
            .map_err(|e| SubtitleError::InvalidInput(e.to_string()))?;

        verified_by_lang.insert(lang.to_owned(), final_cues);

        Ok(LanguageOutcome {
            language: lang.to_owned(),
            state: machine.state,
            subtitle_file: Some(saved),
            repaired_encoding,
            embedded_cache_hit,
            rejections: machine.rejections,
        })
    }
}
