use rustarrr_domain::{MediaKind, ParsedRelease, ReleaseType};

pub fn parse_release(raw_title: &str, kind: MediaKind) -> ParsedRelease {
    ParsedRelease {
        raw_title: raw_title.to_owned(),
        title: raw_title.trim().to_owned(),
        release_type: match kind {
            MediaKind::Movie => ReleaseType::Movie,
            MediaKind::Series | MediaKind::Anime => ReleaseType::Unknown,
        },
        ..ParsedRelease::default()
    }
}
