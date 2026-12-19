pub use rustarrr_domain::{MediaKind, ParsedRelease};

pub fn parse_release(raw_title: &str, _kind: MediaKind) -> ParsedRelease {
    ParsedRelease {
        raw_title: raw_title.to_owned(),
        ..ParsedRelease::default()
    }
}
