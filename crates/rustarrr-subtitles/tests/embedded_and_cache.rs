mod support;

use rustarrr_subtitles::{
    Cue, EmbeddedSubtitleCache, GuardConfig, SubtitleError, extract_embedded_subtitle,
    verify_english_against_reference,
};
use support::{
    SyntheticMkvSubTrack, build_synthetic_subtitle_mkv, build_synthetic_tx3g_mp4_with_flags,
};
use tempfile::tempdir;

#[test]
fn mkv_extraction_skips_pgs_forced_signs_commentary_and_caches_on_disk() {
    let dir = tempdir().expect("tempdir");
    let mkv_path = dir.path().join("episode.mkv");
    let cache_dir = dir.path().join("cache");

    let mkv_bytes = build_synthetic_subtitle_mkv(&[
        SyntheticMkvSubTrack {
            track_number: 1,
            codec_id: "S_HDMV/PGS",
            language: "eng",
            name: Some("English PGS"),
            forced: false,
            default: true,
            commentary: false,
            zlib_compress: false,
            blocks: vec![(1_000, 2_000, vec![0x50, 0x47, 0x00, 0x01])],
        },
        SyntheticMkvSubTrack {
            track_number: 2,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("English Forced"),
            forced: true,
            default: true,
            commentary: false,
            zlib_compress: false,
            blocks: vec![(1_000, 2_000, b"FORCED ONLY SIGN".to_vec())],
        },
        SyntheticMkvSubTrack {
            track_number: 3,
            codec_id: "S_TEXT/ASS",
            language: "eng",
            name: Some("Signs & Songs"),
            forced: false,
            default: false,
            commentary: false,
            zlib_compress: false,
            blocks: vec![(
                2_000,
                2_500,
                b"0,0,Default,,0,0,0,,{\\pos(100,200)}TOKYO STATION".to_vec(),
            )],
        },
        SyntheticMkvSubTrack {
            track_number: 4,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("Director's Commentary"),
            forced: false,
            default: false,
            commentary: true,
            zlib_compress: false,
            blocks: vec![(
                3_000,
                2_500,
                b"Here we shot on location in Iceland.".to_vec(),
            )],
        },
        SyntheticMkvSubTrack {
            track_number: 5,
            codec_id: "S_TEXT/UTF8",
            language: "eng",
            name: Some("Full Dialogue"),
            forced: false,
            default: false,
            commentary: false,
            zlib_compress: true,
            blocks: vec![
                (
                    1_500,
                    2_500,
                    b"Captain, the orbital sensors detected an incoming vessel.".to_vec(),
                ),
                (
                    5_000,
                    3_000,
                    b"Raise the navigation shields and open a hailing frequency.".to_vec(),
                ),
            ],
        },
    ]);
    std::fs::write(&mkv_path, &mkv_bytes).expect("write mkv");

    let cache = EmbeddedSubtitleCache::new(cache_dir).expect("init cache");
    let (first, hit1) = cache
        .load_or_extract(&mkv_path, "en")
        .expect("extract embedded en")
        .expect("found eligible full dialogue track");
    assert!(!hit1);
    assert_eq!(first.track.track_number, 5);
    assert_eq!(first.cues.len(), 2);
    assert_eq!(
        first.cues[0].text,
        "Captain, the orbital sensors detected an incoming vessel."
    );

    let (second, hit2) = cache
        .load_or_extract(&mkv_path, "en")
        .expect("load cached en")
        .expect("cached entry returned");
    assert!(hit2);
    assert_eq!(second.cues, first.cues);

    let cfg = GuardConfig::default();
    let matching_en = vec![
        Cue {
            index: 1,
            start_ms: 1_500,
            end_ms: 4_000,
            text: "Captain, the orbital sensors detected an incoming vessel.".to_owned(),
        },
        Cue {
            index: 2,
            start_ms: 5_000,
            end_ms: 8_000,
            text: "Raise the navigation shields and open a hailing frequency.".to_owned(),
        },
    ];
    let overlap = verify_english_against_reference(&matching_en, &second.cues, &cfg)
        .expect("matching english passes reference check");
    assert!(overlap > 0.80);

    let wrong_episode = vec![Cue {
        index: 1,
        start_ms: 1_500,
        end_ms: 4_000,
        text: "Grandmother baked three chocolate pies for the county fair.".to_owned(),
    }];
    let err = verify_english_against_reference(&wrong_episode, &second.cues, &cfg)
        .expect_err("wrong episode subtitle must be rejected");
    assert!(matches!(err, SubtitleError::GuardRejected(_)));
}

#[test]
fn mp4_tx3g_extraction_reads_full_dialogue_cues() {
    let dir = tempdir().expect("tempdir");
    let mp4_path = dir.path().join("movie.mp4");
    let bytes = build_synthetic_tx3g_mp4_with_flags(
        b"eng",
        0,
        &[
            (2_500, "We arrived at the northern harbor before dawn."),
            (3_000, "The lighthouse keeper handed over the sealed map."),
        ],
        None,
    );
    std::fs::write(&mp4_path, &bytes).expect("write mp4");

    let extracted = extract_embedded_subtitle(&mp4_path, "en")
        .expect("extract mp4 tx3g")
        .expect("found tx3g track");
    assert_eq!(extracted.track.codec, "tx3g");
    assert_eq!(extracted.cues.len(), 2);
    assert_eq!(extracted.cues[0].start_ms, 0);
    assert_eq!(extracted.cues[0].end_ms, 2_500);
    assert_eq!(
        extracted.cues[1].text,
        "The lighthouse keeper handed over the sealed map."
    );

    let forced_mp4_path = dir.path().join("movie_forced.mp4");
    let forced_bytes =
        build_synthetic_tx3g_mp4_with_flags(b"eng", 0x8000_0000, &[(2_000, "TOKYO 2049")], None);
    std::fs::write(&forced_mp4_path, &forced_bytes).expect("write forced mp4");
    let forced_res = extract_embedded_subtitle(&forced_mp4_path, "en").expect("probe forced mp4");
    assert!(
        forced_res.is_none(),
        "forced tx3g track must be excluded regardless of handler name"
    );

    let oversized_mp4_path = dir.path().join("movie_oversized.mp4");
    let oversized_bytes = build_synthetic_tx3g_mp4_with_flags(b"eng", 0, &[], Some(50_001));
    std::fs::write(&oversized_mp4_path, &oversized_bytes).expect("write oversized mp4");
    let oversized_err = extract_embedded_subtitle(&oversized_mp4_path, "en")
        .expect_err("oversized MP4 track must fail instead of truncating dialogue");
    assert!(matches!(
        oversized_err,
        SubtitleError::EmbeddedExtraction(_)
    ));

    let udta_kind_forced_path = dir.path().join("movie_udta_kind_forced.mp4");
    let udta_kind_forced = support::build_synthetic_tx3g_mp4_with_udta(
        b"fra",
        0,
        &[(2_000, "SIGN ONLY")],
        None,
        Some("SubtitleHandler"),
        Some("Track 2"),
        Some("forced-subtitle"),
    );
    std::fs::write(&udta_kind_forced_path, &udta_kind_forced).expect("write udta kind forced mp4");
    assert!(
        extract_embedded_subtitle(&udta_kind_forced_path, "fr")
            .expect("probe udta kind forced mp4")
            .is_none(),
        "MP4 track marked forced via udta/kind alone must be excluded"
    );

    let udta_name_forced_path = dir.path().join("movie_udta_name_forced.mp4");
    let udta_name_forced = support::build_synthetic_tx3g_mp4_with_udta(
        b"fra",
        0,
        &[(2_000, "SIGN ONLY")],
        None,
        Some("SubtitleHandler"),
        Some("French Forced"),
        None,
    );
    std::fs::write(&udta_name_forced_path, &udta_name_forced).expect("write udta name forced mp4");
    assert!(
        extract_embedded_subtitle(&udta_name_forced_path, "fr")
            .expect("probe udta name forced mp4")
            .is_none(),
        "MP4 track marked forced via udta/name alone must be excluded"
    );

    let udta_commentary_path = dir.path().join("movie_udta_commentary.mp4");
    let udta_commentary = support::build_synthetic_tx3g_mp4_with_udta(
        b"deu",
        0,
        &[(2_000, "Director talks about lens choice.")],
        None,
        Some("SubtitleHandler"),
        Some("Track 4"),
        Some("commentary"),
    );
    std::fs::write(&udta_commentary_path, &udta_commentary).expect("write udta commentary mp4");
    assert!(
        extract_embedded_subtitle(&udta_commentary_path, "de")
            .expect("probe udta commentary mp4")
            .is_none(),
        "MP4 track marked commentary via udta/kind must be excluded"
    );

    let hdlr_disallowed_path = dir.path().join("movie_hdlr_disallowed.mp4");
    let hdlr_disallowed = support::build_synthetic_tx3g_mp4_with_udta(
        b"eng",
        0,
        &[(2_000, "Director talks about lighting.")],
        None,
        Some("Director Commentary"),
        Some("Track 2"),
        None,
    );
    std::fs::write(&hdlr_disallowed_path, &hdlr_disallowed).expect("write hdlr disallowed mp4");
    assert!(
        extract_embedded_subtitle(&hdlr_disallowed_path, "en")
            .expect("probe hdlr disallowed mp4")
            .is_none(),
        "disallowed hdlr name must remain excluded even when udta/name is neutral"
    );
}
