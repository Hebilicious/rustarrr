use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustarrr_domain::{DownloadClient, DownloadProtocol, ExtensionError, MediaServer};
use rustarrr_store::{DeleteScope, ImportJournalState, RecordRef, Store};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{ImportError, ImportResult};
use crate::importer::{ImportRoots, crc32_file, files_share_inode};
use crate::jellyfin::{JellyfinClient, JellyfinUpdateType};
use crate::naming::{ensure_contained_within, prune_empty_ancestors};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletePlace {
    Download,
    Filesystem,
    MediaServer,
    Database,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteFailure {
    pub place: DeletePlace,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteReport {
    pub cancelled_downloads: Vec<String>,
    pub deleted_files: Vec<String>,
    pub pruned_directories: Vec<String>,
    pub deleted_jellyfin_items: Vec<String>,
    pub notified_jellyfin_paths: Vec<String>,
    pub deleted_db_records: Vec<RecordRef>,
    pub db_deleted: bool,
    pub failures: Vec<DeleteFailure>,
}

#[derive(Default, Clone)]
pub struct DownloadClientRegistry {
    by_protocol: HashMap<DownloadProtocol, Arc<dyn DownloadClient>>,
}

impl DownloadClientRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        protocol: DownloadProtocol,
        client: Arc<dyn DownloadClient>,
    ) -> &mut Self {
        self.by_protocol.insert(protocol, client);
        self
    }

    pub fn get(&self, protocol: DownloadProtocol) -> Option<&Arc<dyn DownloadClient>> {
        self.by_protocol.get(&protocol)
    }
}

#[derive(Clone)]
pub enum MediaServerHandle {
    Jellyfin(Arc<JellyfinClient>),
    Generic(Arc<dyn MediaServer>),
}

impl MediaServerHandle {
    async fn delete_item(&self, item_id: &str) -> Result<(), ExtensionError> {
        match self {
            Self::Jellyfin(client) => client.delete_item(item_id).await,
            Self::Generic(server) => server.delete_item(item_id).await,
        }
    }

    async fn notify_deleted_path(&self, path: &str) -> Result<(), ExtensionError> {
        match self {
            Self::Jellyfin(client) => {
                client
                    .notify_path_updated(path, JellyfinUpdateType::Deleted)
                    .await
            }
            Self::Generic(server) => server.rescan_path(path).await,
        }
    }
}

enum OrphanDestStatus {
    MatchesThisJob,
    AbsentOrOtherFile,
    EscapesRoots,
    VerificationFailed(String),
}

fn is_stage_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".rustarrr-stage.") && name.ends_with(".part"))
}

pub struct LibraryDeleter {
    store: Store,
    roots: ImportRoots,
    downloads: DownloadClientRegistry,
    media_server: Option<MediaServerHandle>,
}

impl LibraryDeleter {
    pub fn new(
        store: Store,
        roots: ImportRoots,
        downloads: DownloadClientRegistry,
        media_server: Option<MediaServerHandle>,
    ) -> Self {
        Self {
            store,
            roots,
            downloads,
            media_server,
        }
    }

    fn scope_id(scope: &DeleteScope) -> &str {
        match scope {
            DeleteScope::Title { id }
            | DeleteScope::Episode { id }
            | DeleteScope::MediaFile { id } => id,
        }
    }

    fn find_containing_root(roots: &[PathBuf], candidate: &Path) -> Option<(PathBuf, PathBuf)> {
        for root in roots {
            if let Ok(resolved) = ensure_contained_within(root, candidate) {
                return Some((root.clone(), resolved));
            }
        }
        None
    }

    fn check_journal_dest_orphan(
        &self,
        stage_path: &str,
        dest_path: &str,
        expected_size: Option<u64>,
        expected_crc: Option<u32>,
    ) -> OrphanDestStatus {
        let Some((_, resolved)) =
            Self::find_containing_root(&self.roots.library_roots, Path::new(dest_path))
        else {
            return OrphanDestStatus::EscapesRoots;
        };
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return OrphanDestStatus::AbsentOrOtherFile;
            }
            Err(err) => {
                return OrphanDestStatus::VerificationFailed(format!(
                    "failed inspecting orphaned destination: {err}"
                ));
            }
        }
        if let Some((_, stage_resolved)) =
            Self::find_containing_root(&self.roots.library_roots, Path::new(stage_path))
            && std::fs::symlink_metadata(&stage_resolved).is_ok()
            && !files_share_inode(&stage_resolved, &resolved)
        {
            return OrphanDestStatus::AbsentOrOtherFile;
        }
        match (expected_size, expected_crc) {
            (Some(exp_sz), Some(exp_crc)) => match crc32_file(&resolved) {
                Ok((sz, crc)) if sz == exp_sz && crc == exp_crc => OrphanDestStatus::MatchesThisJob,
                Ok(_) => OrphanDestStatus::AbsentOrOtherFile,
                Err(err) => OrphanDestStatus::VerificationFailed(format!(
                    "failed verifying orphaned destination crc32: {err}"
                )),
            },
            _ => OrphanDestStatus::AbsentOrOtherFile,
        }
    }

    pub async fn remove(
        &self,
        scope: &DeleteScope,
        delete_files: bool,
    ) -> ImportResult<DeleteReport> {
        let targets = self.store.delete_targets(scope).await?;
        let title_ids: Vec<String> = targets
            .db_records
            .iter()
            .filter(|r| r.table == "title")
            .map(|r| r.id.clone())
            .collect();
        let episode_ids: Vec<String> = targets
            .db_records
            .iter()
            .filter(|r| r.table == "episode")
            .map(|r| r.id.clone())
            .collect();
        let media_file_ids: Vec<String> = targets
            .db_records
            .iter()
            .filter(|r| r.table == "media_file")
            .map(|r| r.id.clone())
            .collect();
        let journals = self
            .store
            .list_import_journals_for_targets(
                &title_ids,
                &episode_ids,
                &media_file_ids,
                &targets.active_download_ids,
            )
            .await?;

        let mut report = DeleteReport::default();

        let mut all_db_records: BTreeSet<RecordRef> = targets.db_records.into_iter().collect();
        let mut all_file_paths: BTreeSet<String> = targets.file_paths.into_iter().collect();
        for journal in &journals {
            all_db_records.insert(RecordRef {
                table: "import_journal".to_owned(),
                id: journal.id.clone(),
            });
            let mut stage_can_be_deleted = matches!(
                journal.state,
                ImportJournalState::Staging
                    | ImportJournalState::Verifying
                    | ImportJournalState::Committing
                    | ImportJournalState::Aborting
                    | ImportJournalState::RollingBack
            );
            if delete_files
                && matches!(
                    journal.state,
                    ImportJournalState::Committing | ImportJournalState::Committed
                )
                && !all_file_paths.contains(&journal.dest_path)
            {
                match self.check_journal_dest_orphan(
                    &journal.stage_path,
                    &journal.dest_path,
                    journal.source_size_bytes,
                    journal.source_crc32,
                ) {
                    OrphanDestStatus::MatchesThisJob | OrphanDestStatus::EscapesRoots => {
                        all_file_paths.insert(journal.dest_path.clone());
                    }
                    OrphanDestStatus::AbsentOrOtherFile => {
                        if journal.state == ImportJournalState::Committing {
                            let mut aborted = journal.clone();
                            aborted.state = ImportJournalState::Aborting;
                            aborted.error =
                                Some("aborted unpublished import during library delete".to_owned());
                            if let Err(err) = self.store.upsert_import_journal(&aborted).await {
                                stage_can_be_deleted = false;
                                report.failures.push(DeleteFailure {
                                    place: DeletePlace::Database,
                                    target: journal.id.clone(),
                                    message: err.to_string(),
                                });
                            }
                        }
                    }
                    OrphanDestStatus::VerificationFailed(message) => {
                        stage_can_be_deleted = false;
                        report.failures.push(DeleteFailure {
                            place: DeletePlace::Filesystem,
                            target: journal.dest_path.clone(),
                            message,
                        });
                    }
                }
            }
            if stage_can_be_deleted {
                all_file_paths.insert(journal.stage_path.clone());
            }
        }

        if delete_files {
            for dl_id in &targets.active_download_ids {
                match self.store.get_download_checkpoint(dl_id).await {
                    Ok(Some(checkpoint)) => {
                        let cancel_id = checkpoint.external_id.as_deref().unwrap_or(dl_id.as_str());
                        match self.downloads.get(checkpoint.item.protocol) {
                            Some(client) => match client.cancel(cancel_id, true).await {
                                Ok(()) | Err(ExtensionError::NotFound { .. }) => {
                                    report.cancelled_downloads.push(dl_id.clone());
                                }
                                Err(err) => {
                                    report.failures.push(DeleteFailure {
                                        place: DeletePlace::Download,
                                        target: dl_id.clone(),
                                        message: err.to_string(),
                                    });
                                }
                            },
                            None => {
                                report.failures.push(DeleteFailure {
                                    place: DeletePlace::Download,
                                    target: dl_id.clone(),
                                    message: format!(
                                        "no download client registered for protocol {:?}",
                                        checkpoint.item.protocol
                                    ),
                                });
                            }
                        }
                    }
                    Ok(None) => {
                        report.cancelled_downloads.push(dl_id.clone());
                    }
                    Err(err) => {
                        report.failures.push(DeleteFailure {
                            place: DeletePlace::Download,
                            target: dl_id.clone(),
                            message: err.to_string(),
                        });
                    }
                }
            }

            let all_roots = self.roots.all_roots();
            let mut library_deleted_paths = Vec::new();
            let mut prune_candidates: Vec<(PathBuf, PathBuf)> = Vec::new();

            for raw_path in &all_file_paths {
                let path = Path::new(raw_path);
                if is_stage_file(path)
                    && let Ok(meta) = std::fs::symlink_metadata(path)
                    && meta.file_type().is_symlink()
                {
                    report.failures.push(DeleteFailure {
                        place: DeletePlace::Filesystem,
                        target: raw_path.clone(),
                        message: "refusing to delete symlink at stage path".to_owned(),
                    });
                    continue;
                }
                let contained_library = Self::find_containing_root(&self.roots.library_roots, path);
                let contained_any = contained_library
                    .clone()
                    .or_else(|| Self::find_containing_root(&all_roots, path));

                let Some((root, resolved)) = contained_any else {
                    report.failures.push(DeleteFailure {
                        place: DeletePlace::Filesystem,
                        target: raw_path.clone(),
                        message: "path escapes configured library/download roots".to_owned(),
                    });
                    continue;
                };

                match std::fs::remove_file(&resolved) {
                    Ok(()) => {
                        report.deleted_files.push(raw_path.clone());
                        if contained_library.is_some() && !is_stage_file(path) {
                            library_deleted_paths.push(raw_path.clone());
                        }
                        if let Some(parent) = resolved.parent() {
                            prune_candidates.push((root, parent.to_path_buf()));
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        if contained_library.is_some() && !is_stage_file(path) {
                            library_deleted_paths.push(raw_path.clone());
                        }
                        if let Some(parent) = resolved.parent() {
                            prune_candidates.push((root, parent.to_path_buf()));
                        }
                    }
                    Err(err) => {
                        report.failures.push(DeleteFailure {
                            place: DeletePlace::Filesystem,
                            target: raw_path.clone(),
                            message: err.to_string(),
                        });
                    }
                }
            }

            let mut pruned_set = BTreeSet::new();
            for (root, dir) in prune_candidates {
                match prune_empty_ancestors(&root, &dir) {
                    Ok(pruned) => {
                        for p in pruned {
                            pruned_set.insert(p.to_string_lossy().into_owned());
                        }
                    }
                    Err(err) => {
                        report.failures.push(DeleteFailure {
                            place: DeletePlace::Filesystem,
                            target: dir.to_string_lossy().into_owned(),
                            message: err.to_string(),
                        });
                    }
                }
            }
            report.pruned_directories = pruned_set.into_iter().collect();

            if let Some(server) = &self.media_server {
                for jf_id in &targets.jellyfin_item_ids {
                    match server.delete_item(jf_id).await {
                        Ok(()) | Err(ExtensionError::NotFound { .. }) => {
                            report.deleted_jellyfin_items.push(jf_id.clone());
                        }
                        Err(err) => {
                            report.failures.push(DeleteFailure {
                                place: DeletePlace::MediaServer,
                                target: jf_id.clone(),
                                message: err.to_string(),
                            });
                        }
                    }
                }

                for deleted_path in &library_deleted_paths {
                    match server.notify_deleted_path(deleted_path).await {
                        Ok(()) => {
                            report.notified_jellyfin_paths.push(deleted_path.clone());
                        }
                        Err(err) => {
                            report.failures.push(DeleteFailure {
                                place: DeletePlace::MediaServer,
                                target: deleted_path.clone(),
                                message: err.to_string(),
                            });
                        }
                    }
                }
            } else if !targets.jellyfin_item_ids.is_empty() {
                for jf_id in &targets.jellyfin_item_ids {
                    report.failures.push(DeleteFailure {
                        place: DeletePlace::MediaServer,
                        target: jf_id.clone(),
                        message: "no media server configured to remove jellyfin item".to_owned(),
                    });
                }
            }
        }

        if !report.failures.is_empty() {
            return Err(ImportError::PartialDelete {
                report: Box::new(report),
            });
        }

        let db_records_vec: Vec<RecordRef> = all_db_records.into_iter().collect();
        let payload = json!({
            "scope": scope,
            "delete_files": delete_files,
            "deleted_record_count": db_records_vec.len(),
            "deleted_file_count": report.deleted_files.len(),
            "deleted_jellyfin_count": report.deleted_jellyfin_items.len(),
            "cancelled_download_count": report.cancelled_downloads.len(),
        });

        self.store
            .delete_records_atomic(
                &db_records_vec,
                Some(("library.removed", Some(Self::scope_id(scope)), payload)),
            )
            .await?;

        report.deleted_db_records = db_records_vec;
        report.db_deleted = true;
        Ok(report)
    }
}
