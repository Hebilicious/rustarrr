use async_trait::async_trait;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::download::{DownloadItem, DownloadRequest};
use crate::error::ExtensionError;
use crate::media::{CanonStatus, ExternalIds, MediaKind};
use crate::release::IndexerRelease;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerQuery {
    pub text: Option<String>,
    pub kind: Option<MediaKind>,
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<u64>,
    pub tvdb_id: Option<u64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub categories: Vec<u32>,
    pub limit: Option<u32>,
}

#[async_trait]
pub trait Indexer: Send + Sync {
    fn id(&self) -> &str;
    async fn search(&self, query: &IndexerQuery) -> Result<Vec<IndexerRelease>, ExtensionError>;
    async fn feed(&self) -> Result<Vec<IndexerRelease>, ExtensionError>;
    async fn test(&self) -> Result<(), ExtensionError>;
}

#[async_trait]
pub trait DownloadClient: Send + Sync {
    fn id(&self) -> &str;
    async fn submit(&self, request: &DownloadRequest) -> Result<DownloadItem, ExtensionError>;
    async fn list(&self) -> Result<Vec<DownloadItem>, ExtensionError>;
    async fn cancel(&self, id: &str, delete_files: bool) -> Result<(), ExtensionError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleQuery {
    pub title: String,
    pub kind: MediaKind,
    pub external_ids: ExternalIds,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub file_hash: Option<String>,
    pub file_size_bytes: Option<u64>,
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleCandidate {
    pub id: String,
    pub provider: String,
    pub language: String,
    pub release_name: Option<String>,
    pub hearing_impaired: bool,
    pub hash_matched: bool,
    pub score: i32,
}

#[async_trait]
pub trait SubtitleProvider: Send + Sync {
    fn id(&self) -> &str;
    async fn search(&self, query: &SubtitleQuery)
    -> Result<Vec<SubtitleCandidate>, ExtensionError>;
    async fn download(&self, candidate_id: &str) -> Result<Vec<u8>, ExtensionError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataQuery {
    pub text: String,
    pub kind: Option<MediaKind>,
    pub year: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataMatch {
    pub name: String,
    pub kind: MediaKind,
    pub year: Option<u16>,
    pub external_ids: ExternalIds,
    pub overview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub season_number: u32,
    pub episode_number: u32,
    pub absolute_number: Option<u32>,
    pub name: Option<String>,
    pub air_date: Option<NaiveDate>,
    pub canon_status: CanonStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleMetadata {
    pub name: String,
    pub kind: MediaKind,
    pub year: Option<u16>,
    pub aliases: Vec<String>,
    pub external_ids: ExternalIds,
    pub aired_episode_count: Option<u32>,
    pub episodes: Vec<EpisodeMetadata>,
}

#[async_trait]
pub trait MetadataSource: Send + Sync {
    fn id(&self) -> &str;
    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError>;
    async fn fetch_title(
        &self,
        ids: &ExternalIds,
        kind: MediaKind,
    ) -> Result<TitleMetadata, ExtensionError>;
}

#[async_trait]
pub trait MediaServer: Send + Sync {
    fn id(&self) -> &str;
    async fn rescan_path(&self, path: &str) -> Result<(), ExtensionError>;
    async fn lookup_by_path(&self, path: &str) -> Result<Option<String>, ExtensionError>;
    async fn delete_item(&self, item_id: &str) -> Result<(), ExtensionError>;
}
