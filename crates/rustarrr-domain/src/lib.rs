pub mod download;
pub mod error;
pub mod media;
pub mod ports;
pub mod release;

pub use download::{DownloadItem, DownloadProtocol, DownloadRequest, DownloadState};
pub use error::ExtensionError;
pub use media::{
    AudioStreamInfo, CanonStatus, Episode, ExternalIds, HealthIssue, HealthSeverity, MediaFile,
    MediaKind, MediaProbeSummary, Season, SubtitleFile, SubtitleStreamInfo, Title,
};
pub use ports::{
    DownloadClient, EpisodeMetadata, Indexer, IndexerQuery, MediaServer, MetadataMatch,
    MetadataQuery, MetadataSource, SubtitleCandidate, SubtitleProvider, SubtitleQuery,
    TitleMetadata,
};
pub use release::{
    IndexerRelease, ParsedRelease, PolicyDecision, Quality, QualitySource, ReleaseType, Resolution,
    RuleScore,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_error_serializes_with_tag() {
        let err = ExtensionError::RateLimited {
            message: "backoff".to_owned(),
            retry_after_secs: Some(60),
        };
        let value = serde_json::to_value(&err).expect("serialize ExtensionError");
        assert_eq!(value["_tag"], "rate_limited");
        assert_eq!(value["retry_after_secs"], 60);
        let roundtrip: ExtensionError =
            serde_json::from_value(value).expect("deserialize ExtensionError");
        assert_eq!(roundtrip, err);
    }

    #[test]
    fn extension_traits_are_object_safe() {
        fn assert_indexer(_: &dyn Indexer) {}
        fn assert_download_client(_: &dyn DownloadClient) {}
        fn assert_subtitle_provider(_: &dyn SubtitleProvider) {}
        fn assert_metadata_source(_: &dyn MetadataSource) {}
        fn assert_media_server(_: &dyn MediaServer) {}

        let _ = (
            assert_indexer,
            assert_download_client,
            assert_subtitle_provider,
            assert_metadata_source,
            assert_media_server,
        );
    }
}
