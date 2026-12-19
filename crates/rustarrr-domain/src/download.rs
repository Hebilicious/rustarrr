use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadProtocol {
    RealDebrid,
    BitTorrent,
    QBittorrent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Queued,
    Resolving,
    Downloading,
    Completed,
    Seeding,
    Paused,
    Failed,
    ReroutedToBitTorrent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub release_guid: String,
    pub title: String,
    pub magnet_uri: Option<String>,
    pub torrent_url: Option<String>,
    pub info_hash: Option<String>,
    pub save_dir: Option<String>,
    pub sequential: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: String,
    pub protocol: DownloadProtocol,
    pub name: String,
    pub state: DownloadState,
    pub progress_bps: u16,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub output_path: Option<String>,
    pub error: Option<String>,
}
