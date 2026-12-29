use proptest::prelude::*;
use rustarrr_domain::{MediaKind, QualitySource, ReleaseType, Resolution};
use rustarrr_parse::parse_release;

#[test]
fn parses_r1_video_codecs() {
    let cases = [
        ("Film.2024.1080p.BluRay.x264-GRP", Some("H.264")),
        ("Film.2024.1080p.WEB-DL.H.264-GRP", Some("H.264")),
        ("Film.2024.1080p.WEB.H264-GRP", Some("H.264")),
        ("Film 2024 1080p WEB-DL H 264-GRP", Some("H.264")),
        ("Film.2024.1080p.BluRay.REMUX.AVC-GRP", Some("H.264")),
        ("Film.2024.2160p.BluRay.x265-GRP", Some("H.265")),
        ("Film.2024.2160p.WEB-DL.H.265-GRP", Some("H.265")),
        ("Film.2024.2160p.WEB-DL.H265-GRP", Some("H.265")),
        ("Film.2024.1080p.WEBRip.HEVC-GRP", Some("H.265")),
        ("Film.2024.1080p.WEB-DL.AV1-GRP", Some("AV1")),
        ("Film.2024.1080p.WEB-DL.VP9-GRP", Some("VP9")),
        ("Film.2024.DVDRip.XviD-GRP", Some("XviD")),
        ("Film.2024.DVDRip.DivX-GRP", Some("DivX")),
        ("Show.S01E01.1080i.HDTV.MPEG2-GRP", Some("MPEG-2")),
        ("Show.S01E01.1080i.HDTV.MPEG-2-GRP", Some("MPEG-2")),
    ];

    for (raw, expected) in cases {
        let kind = if raw.starts_with("Show") {
            MediaKind::Series
        } else {
            MediaKind::Movie
        };
        let parsed = parse_release(raw, kind);
        assert_eq!(parsed.video_codec.as_deref(), expected, "raw={raw}");
    }
}

#[test]
fn parses_r1_hdr_formats_without_false_positives() {
    let dv_hdr = parse_release(
        "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX",
        MediaKind::Movie,
    );
    assert_eq!(dv_hdr.hdr, vec!["Dolby Vision", "HDR"]);

    let dovi_hdr10p = parse_release(
        "Film.2024.2160p.DSNP.WEB-DL.DoVi.HDR10+.H.265-FLUX",
        MediaKind::Movie,
    );
    assert_eq!(dovi_hdr10p.hdr, vec!["Dolby Vision", "HDR10+"]);

    let hdr10 = parse_release("Film.2024.2160p.BluRay.HDR10.x265-GRP", MediaKind::Movie);
    assert_eq!(hdr10.hdr, vec!["HDR10"]);

    let hlg = parse_release("Show.S01E01.2160p.WEB-DL.HLG.H.265-GRP", MediaKind::Series);
    assert_eq!(hlg.hdr, vec!["HLG"]);

    let dvdrip = parse_release("Film.2024.DVDRip.XviD-GRP", MediaKind::Movie);
    assert!(
        dvdrip.hdr.is_empty(),
        "DVDRip must not trigger Dolby Vision"
    );
}

#[test]
fn parses_r1_audio_codecs_and_channels() {
    let cases = [
        (
            "Film.2024.2160p.BluRay.REMUX.TrueHD.7.1.Atmos-GRP",
            Some("TrueHD"),
            Some("7.1 Atmos"),
        ),
        (
            "Film.2024.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-GRP",
            Some("DTS-HD MA"),
            Some("5.1"),
        ),
        (
            "Film.2024.1080p.BluRay.DTS-HD.5.1-GRP",
            Some("DTS-HD"),
            Some("5.1"),
        ),
        (
            "Film.2024.1080p.BluRay.DTS.5.1-GRP",
            Some("DTS"),
            Some("5.1"),
        ),
        (
            "Film.2024.2160p.AMZN.WEB-DL.DDP5.1.Atmos.H.265-GRP",
            Some("EAC3"),
            Some("5.1 Atmos"),
        ),
        (
            "Film 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-GRP",
            Some("EAC3"),
            Some("5.1 Atmos"),
        ),
        (
            "Film.2024.1080p.WEB-DL.E-AC3.5.1-GRP",
            Some("EAC3"),
            Some("5.1"),
        ),
        (
            "Film.2024.1080p.WEB-DL.DD5.1.H.264-GRP",
            Some("AC3"),
            Some("5.1"),
        ),
        (
            "Film.2024.1080p.WEB-DL.AAC2.0.H.264-GRP",
            Some("AAC"),
            Some("2.0"),
        ),
        (
            "Film.2024.1080p.BluRay.FLAC.2.0.x264-GRP",
            Some("FLAC"),
            Some("2.0"),
        ),
        (
            "Film.2024.1080p.BluRay.Opus.5.1.AV1-GRP",
            Some("Opus"),
            Some("5.1"),
        ),
        (
            "Film.2024.1080p.BluRay.LPCM.1.0.x264-GRP",
            Some("PCM"),
            Some("1.0"),
        ),
        ("Film.2024.DVDRip.MP3.XviD-GRP", Some("MP3"), None),
        (
            "Film.2024.2160p.WEB-DL.Atmos.H.265-GRP",
            None,
            Some("Atmos"),
        ),
    ];

    for (raw, exp_codec, exp_channels) in cases {
        let parsed = parse_release(raw, MediaKind::Movie);
        assert_eq!(parsed.audio_codec.as_deref(), exp_codec, "codec raw={raw}");
        assert_eq!(
            parsed.audio_channels.as_deref(),
            exp_channels,
            "channels raw={raw}"
        );
    }

    let fps = parse_release(
        "[Raze] Black Clover - 182 x265 10bit 1080p 143.8561fps.mkv",
        MediaKind::Anime,
    );
    assert_eq!(fps.audio_channels, None);
}

#[test]
fn parses_honest_quality_and_disambiguation_traps() {
    let anime = parse_release(
        "[HorribleSubs] Hunter x Hunter - 148 [1080p].mkv",
        MediaKind::Anime,
    );
    assert_eq!(anime.title, "Hunter x Hunter");
    assert_eq!(anime.absolute_episodes, vec![148]);
    assert_eq!(anime.release_type, ReleaseType::SingleEpisode);
    assert_eq!(anime.quality.source, QualitySource::Unknown);
    assert_eq!(anime.quality.resolution, Resolution::Fhd1080);
    assert_eq!(anime.release_group.as_deref(), Some("HorribleSubs"));

    let subsplease = parse_release("[SubsPlease] Show - 12 (1080p).mkv", MediaKind::Anime);
    assert_eq!(subsplease.title, "Show");
    assert_eq!(subsplease.absolute_episodes, vec![12]);
    assert_eq!(subsplease.quality.source, QualitySource::Unknown);
    assert_eq!(subsplease.quality.resolution, Resolution::Fhd1080);
    assert_eq!(subsplease.release_group.as_deref(), Some("SubsPlease"));

    for (raw, expected_source) in [
        ("Some.Show.S01E04.HDTV.x264-LOL", QualitySource::Tv),
        ("Some.Show.S01E04.WEB-DL.x264-GRP", QualitySource::WebDl),
        ("Some.Show.S01E04.WEBRip.x264-GRP", QualitySource::WebRip),
        ("Some.Show.S01E04.BluRay.x264-GRP", QualitySource::Bluray),
        ("Some.Show.S01E04.DVDRip.XviD-GRP", QualitySource::Dvd),
    ] {
        let parsed = parse_release(raw, MediaKind::Series);
        assert_eq!(parsed.quality.source, expected_source, "raw={raw}");
        assert_eq!(
            parsed.quality.resolution,
            Resolution::Unknown,
            "bare source-only release must not fabricate a resolution: raw={raw}"
        );
    }

    let br_disk = parse_release(
        "Mad.Max.Fury.Road.2015.1080p.BluRay.AVC.TrueHD.7.1.BDMV-GRP",
        MediaKind::Movie,
    );
    assert_eq!(br_disk.quality.source, QualitySource::BrDisk);
    assert_eq!(br_disk.quality.resolution, Resolution::Fhd1080);

    let movie_uhd_br_disk = parse_release(
        "Oppenheimer.2023.2160p.UHD.BluRay.BR-DISK-BDP",
        MediaKind::Movie,
    );
    assert_eq!(movie_uhd_br_disk.quality.source, QualitySource::BrDisk);
    assert_eq!(movie_uhd_br_disk.quality.resolution, Resolution::Uhd2160);

    let movie_bare_br_disk = parse_release("Film.2024.BR-DISK-GRP", MediaKind::Movie);
    assert_eq!(movie_bare_br_disk.quality.source, QualitySource::BrDisk);
    assert_eq!(movie_bare_br_disk.quality.resolution, Resolution::Unknown);

    let series_uhd_bdmv = parse_release("Show.S01.2160p.BluRay.BDMV-GRP", MediaKind::Series);
    assert_eq!(series_uhd_bdmv.quality.source, QualitySource::BrDisk);
    assert_eq!(series_uhd_bdmv.quality.resolution, Resolution::Uhd2160);

    let series_bare_bdmv = parse_release("Show.S01.BDMV-GRP", MediaKind::Series);
    assert_eq!(series_bare_bdmv.quality.source, QualitySource::BrDisk);
    assert_eq!(series_bare_bdmv.quality.resolution, Resolution::Unknown);

    let disambig = parse_release(
        "Doctor.Who.2005.S01E01.1080p.BluRay.x264-SHORTBREHD",
        MediaKind::Series,
    );
    assert_eq!(disambig.title, "Doctor Who");
    assert_eq!(disambig.year, Some(2005));
    assert_eq!(disambig.season, Some(1));
    assert_eq!(disambig.seasons, vec![1]);
    assert_eq!(disambig.episodes, vec![1]);

    let chained = parse_release("Show.S01E01-E02-E03.1080p.WEB-DL-GRP", MediaKind::Series);
    assert_eq!(chained.episodes, vec![1, 2, 3]);
    assert_eq!(chained.release_type, ReleaseType::MultiEpisode);

    let multi_season = parse_release(
        "Silver Spoon (Season 1-2) [1080p][BluRay]",
        MediaKind::Anime,
    );
    assert_eq!(multi_season.season, Some(1));
    assert_eq!(multi_season.seasons, vec![1, 2]);
    assert_eq!(multi_season.release_type, ReleaseType::SeasonPack);

    let after_webdl = parse_release("Film.2024.1080p.WEB-DL-FLUX", MediaKind::Movie);
    assert_eq!(after_webdl.release_group.as_deref(), Some("FLUX"));
}

#[test]
fn parses_4k_uhd_resolution_and_downscale_precedence() {
    let cases = [
        (
            "Film.2024.4K.WEB-DL.AV1-GRP",
            MediaKind::Movie,
            QualitySource::WebDl,
            Resolution::Uhd2160,
        ),
        (
            "Film.2024.UHD.BluRay.x265-GRP",
            MediaKind::Movie,
            QualitySource::Bluray,
            Resolution::Uhd2160,
        ),
        (
            "Film.4K.WEB-DL-GRP",
            MediaKind::Movie,
            QualitySource::WebDl,
            Resolution::Uhd2160,
        ),
        (
            "Oppenheimer.2023.UHD.BluRay.BR-DISK-BDP",
            MediaKind::Movie,
            QualitySource::BrDisk,
            Resolution::Uhd2160,
        ),
        (
            "Show.S01E01.4K.WEB-DL.H.265-GRP",
            MediaKind::Series,
            QualitySource::WebDl,
            Resolution::Uhd2160,
        ),
        (
            "Film.2024.1080p.UHD.BluRay.x265-GRP",
            MediaKind::Movie,
            QualitySource::Bluray,
            Resolution::Fhd1080,
        ),
        (
            "Film.2024.720p.4K.Remaster.BluRay.x264-GRP",
            MediaKind::Movie,
            QualitySource::Bluray,
            Resolution::Hd720,
        ),
        (
            "Show.S01E01.4Kids.WEB-DL.x264-GRP",
            MediaKind::Series,
            QualitySource::WebDl,
            Resolution::Unknown,
        ),
    ];

    for (raw, kind, expected_source, expected_res) in cases {
        let parsed = parse_release(raw, kind);
        assert_eq!(parsed.quality.source, expected_source, "source raw={raw}");
        assert_eq!(
            parsed.quality.resolution, expected_res,
            "resolution raw={raw}"
        );
    }
}

#[test]
fn separates_audio_from_subtitle_language_tags_and_parses_japanese_codes() {
    let cases: &[(&str, MediaKind, &[&str])] = &[
        (
            "Show.S01E01.1080p.Japanese.Eng.Subs",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.JPN.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.JAP.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.JA.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.JPN.Subs.WEB-DL-GRP",
            MediaKind::Series,
            &[],
        ),
        (
            "[SubsPlease] Show - 01 (1080p) Japanese Sub [ABCDEF01].mkv",
            MediaKind::Anime,
            &[],
        ),
        (
            "[Buzz-Subs] Show (2017) S02E12 (1080p WEB-DL) [Eng-Subs].mkv",
            MediaKind::Anime,
            &[],
        ),
        (
            "[Pokefans] Show (2023) 162 [RUS SUB, 1080p].mkv",
            MediaKind::Anime,
            &[],
        ),
        ("Film.2024.1080p.Thai.Sub.WEB-DL-GRP", MediaKind::Movie, &[]),
        (
            "Show.S01E01.1080p.Eng-Subs.Japanese.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.Eng Subs.Japanese.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.Eng_Subs.Japanese.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.中文.Subs.WEB-DL-GRP",
            MediaKind::Series,
            &[],
        ),
        (
            "Show.S01E01.1080p.Sub.中文.WEB-DL-GRP",
            MediaKind::Series,
            &[],
        ),
        (
            "Show.S01E01.1080p.中文.Eng.Subs.WEB-DL-GRP",
            MediaKind::Series,
            &["Chinese"],
        ),
        (
            "Show.S01E01.1080p.Eng-Subs.中文.WEB-DL-GRP",
            MediaKind::Series,
            &["Chinese"],
        ),
        (
            "Show.S01E01.1080p.Multi-Subs.Japanese.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.Eng.Subs.Fre.Subs.WEB-DL-GRP",
            MediaKind::Series,
            &[],
        ),
        (
            "Show.S01E01.1080p.Japanese.Eng.Soft.Subs.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Show.S01E01.1080p.Sub-Eng.Japanese.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
        (
            "Ore dake Level Up na Ken S2 [Bluray.1080p.AV1.AAC.ITA.Opus.JPN.Sub.Ita]",
            MediaKind::Anime,
            &["Italian", "Japanese"],
        ),
        (
            "Film (2026) 1080p AV1 EAC3 ITA SUB ITA ENG GER SPA FRE -GRP",
            MediaKind::Movie,
            &["Italian"],
        ),
        (
            "Film (2003) 1080p AV1 EAC3 ITA ENG SUB ITA ENG -GRP",
            MediaKind::Movie,
            &["English", "Italian"],
        ),
        (
            "Show.S01E01.1080p.Japanese.Multi-Subs.WEB-DL-GRP",
            MediaKind::Series,
            &["Japanese"],
        ),
    ];

    for &(raw, kind, expected) in cases {
        let parsed = parse_release(raw, kind);
        let expected_vec: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(parsed.languages, expected_vec, "raw={raw}");
    }
}

#[test]
fn malformed_and_adversarial_inputs_never_panic() {
    let adversarial = [
        "",
        "   ",
        "...",
        "---",
        "[[[[[[[[[[[[[[[[[[[[",
        "]]]]]]]]]]]]]]]]]]]]",
        "(((((((((())))))))))",
        "S99999999999999999999E99999999999999999999",
        "Show.S01E01-9999999999999.1080p.WEB-DL-GRP",
        "Show.1x01-999999999999.720p-GRP",
        "[Grp] Anime - 00000000000000000001-9999999999999 [1080p]",
        "Title vol 01-99999999999",
        "\0\x01\x02\x7f\u{feff}\u{200b}",
        "🎬📺 [グループ] タイトル (2026) S01E01-E99 [2160p]",
        &"A.".repeat(2048),
        &"[a]".repeat(1024),
        &"-".repeat(4096),
    ];

    for input in adversarial {
        for kind in [MediaKind::Movie, MediaKind::Series, MediaKind::Anime] {
            let first = parse_release(input, kind);
            let second = parse_release(input, kind);
            assert_eq!(first, second);
            assert_eq!(first.raw_title, input);
        }
    }
}

fn arb_media_kind() -> impl Strategy<Value = MediaKind> {
    prop_oneof![
        Just(MediaKind::Movie),
        Just(MediaKind::Series),
        Just(MediaKind::Anime),
    ]
}

fn arb_word() -> impl Strategy<Value = String> {
    "[A-Z][a-z]{2,6}z"
}

fn arb_group() -> impl Strategy<Value = String> {
    "[A-Z][A-Za-z0-9]{2,6}z"
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_utf8_never_panics_and_is_deterministic(
        raw in "\\PC{0,256}",
        kind in arb_media_kind(),
    ) {
        let a = parse_release(&raw, kind);
        let b = parse_release(&raw, kind);
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(a.raw_title, raw);
    }

    #[test]
    fn punctuation_heavy_noise_never_panics(
        raw in "[\\[\\]\\(\\)\\-_\\.\\s0-9A-Za-z:/|!@#$%^&*+~]{0,300}",
        kind in arb_media_kind(),
    ) {
        let parsed = parse_release(&raw, kind);
        prop_assert_eq!(parsed.raw_title, raw);
    }

    #[test]
    fn movie_separator_invariance(
        words in prop::collection::vec(arb_word(), 1..=4),
        year in 1950u16..=2030u16,
        res in prop_oneof![Just("720p"), Just("1080p"), Just("2160p")],
        source in prop_oneof![Just("BluRay"), Just("WEB-DL"), Just("WEBRip")],
        codec in prop_oneof![Just("x264"), Just("x265"), Just("AV1")],
        group in arb_group(),
    ) {
        let build = |sep: &str| {
            format!("{}{sep}{year}{sep}{res}{sep}{source}{sep}DDP5.1{sep}{codec}-{group}", words.join(sep))
        };
        let mut dot = parse_release(&build("."), MediaKind::Movie);
        let mut under = parse_release(&build("_"), MediaKind::Movie);
        let mut space = parse_release(&build(" "), MediaKind::Movie);

        dot.raw_title.clear();
        under.raw_title.clear();
        space.raw_title.clear();

        prop_assert_eq!(&dot, &under);
        prop_assert_eq!(&dot, &space);
        prop_assert_eq!(dot.title, words.join(" "));
        prop_assert_eq!(dot.year, Some(year));
        prop_assert_eq!(dot.release_type, ReleaseType::Movie);
    }

    #[test]
    fn series_separator_invariance(
        words in prop::collection::vec(arb_word(), 1..=3),
        season in 1u32..=15u32,
        episode in 1u32..=24u32,
        res in prop_oneof![Just("720p"), Just("1080p"), Just("2160p")],
        source in prop_oneof![Just("BluRay"), Just("WEB-DL"), Just("WEBRip"), Just("HDTV")],
        codec in prop_oneof![Just("x264"), Just("x265"), Just("H264")],
        group in arb_group(),
    ) {
        let build = |sep: &str| {
            format!(
                "{}{sep}S{season:02}E{episode:02}{sep}{res}{sep}{source}{sep}AAC2.0{sep}{codec}-{group}",
                words.join(sep)
            )
        };
        let mut dot = parse_release(&build("."), MediaKind::Series);
        let mut under = parse_release(&build("_"), MediaKind::Series);
        let mut space = parse_release(&build(" "), MediaKind::Series);

        dot.raw_title.clear();
        under.raw_title.clear();
        space.raw_title.clear();

        prop_assert_eq!(&dot, &under);
        prop_assert_eq!(&dot, &space);
        prop_assert_eq!(dot.title, words.join(" "));
        prop_assert_eq!(dot.season, Some(season));
        prop_assert_eq!(dot.episodes, vec![episode]);
        prop_assert_eq!(dot.release_type, ReleaseType::SingleEpisode);
    }

    #[test]
    fn explicit_numeric_resolution_always_beats_uhd_or_4k(
        words in prop::collection::vec(arb_word(), 1..=3),
        year in 1990u16..=2030u16,
        (num_tok, expected_res) in prop_oneof![
            Just(("480p", Resolution::Sd480)),
            Just(("576p", Resolution::Sd576)),
            Just(("720p", Resolution::Hd720)),
            Just(("1080p", Resolution::Fhd1080)),
            Just(("2160p", Resolution::Uhd2160)),
        ],
        uhd_tok in prop_oneof![Just("4K"), Just("UHD"), Just("4k"), Just("uhd")],
        uhd_first in any::<bool>(),
        source in prop_oneof![Just("BluRay"), Just("WEB-DL"), Just("BR-DISK")],
    ) {
        let title = words.join(".");
        let raw_with_num = if uhd_first {
            format!("{title}.{year}.{uhd_tok}.{num_tok}.{source}-GRP")
        } else {
            format!("{title}.{year}.{num_tok}.{uhd_tok}.{source}-GRP")
        };
        let parsed_with_num = parse_release(&raw_with_num, MediaKind::Movie);
        prop_assert_eq!(parsed_with_num.quality.resolution, expected_res);

        let raw_uhd_only = format!("{title}.{year}.{uhd_tok}.{source}-GRP");
        let parsed_uhd_only = parse_release(&raw_uhd_only, MediaKind::Movie);
        prop_assert_eq!(parsed_uhd_only.quality.resolution, Resolution::Uhd2160);
    }

    #[test]
    fn subtitle_tags_never_leak_into_audio_languages(
        words in prop::collection::vec(arb_word(), 1..=2),
        (audio_tok, audio_lang) in prop_oneof![
            Just(("Japanese", "Japanese")),
            Just(("JPN", "Japanese")),
            Just(("JAP", "Japanese")),
            Just(("JA", "Japanese")),
            Just(("French", "French")),
            Just(("Korean", "Korean")),
            Just(("Thai", "Thai")),
            Just(("Italian", "Italian")),
        ],
        (sub_tok, sub_lang) in prop_oneof![
            Just(("Eng", "English")),
            Just(("English", "English")),
            Just(("Spanish", "Spanish")),
            Just(("German", "German")),
            Just(("Russian", "Russian")),
            Just(("Dutch", "Dutch")),
            Just(("Swedish", "Swedish")),
            Just(("Turkish", "Turkish")),
        ],
        sub_form in 0u8..=4u8,
    ) {
        prop_assume!(audio_lang != sub_lang);
        let title = words.join(".");
        let raw = match sub_form {
            0 => format!("{title}.S01E01.1080p.{audio_tok}.{sub_tok}.Subs.WEB-DL-GRP"),
            1 => format!("{title}.S01E01.1080p.{audio_tok}.[{sub_tok}-Sub].WEB-DL-GRP"),
            2 => format!("{title}.S01E01.1080p.{audio_tok}.Sub.{sub_tok}.WEB-DL-GRP"),
            3 => format!("{title}.S01E01.1080p.{sub_tok}-Subs.{audio_tok}.WEB-DL-GRP"),
            _ => format!("{title}.S01E01.1080p.{audio_tok}.{sub_tok}.Subtitles.WEB-DL-GRP"),
        };
        let parsed = parse_release(&raw, MediaKind::Series);
        prop_assert_eq!(parsed.languages, vec![audio_lang.to_owned()]);
    }
}

#[test]
fn parses_ordinal_and_named_anime_season_dash_episodes() {
    let bc = parse_release(
        "[Erai-raws] Black Clover 2nd Season - 13 [1080p CR WEBRip HEVC AAC][MultiSub][04E0A5C9]",
        MediaKind::Anime,
    );
    assert_eq!(bc.title, "Black Clover");
    assert_eq!(bc.season, Some(2));
    assert_eq!(bc.seasons, vec![2]);
    assert_eq!(bc.episodes, vec![13]);
    assert!(bc.absolute_episodes.is_empty());
    assert_eq!(bc.release_type, ReleaseType::SingleEpisode);
    assert_eq!(bc.release_group.as_deref(), Some("Erai-raws"));

    let ranma = parse_release(
        "[Erai-raws] Ranma 1/2 (2024) 3rd Season - 12 [1080p NF WEBRip HEVC AAC][MultiSub][A435687A]",
        MediaKind::Anime,
    );
    assert_eq!(ranma.title, "Ranma 1/2");
    assert_eq!(ranma.year, Some(2024));
    assert_eq!(ranma.season, Some(3));
    assert_eq!(ranma.episodes, vec![12]);
    assert!(ranma.absolute_episodes.is_empty());

    let s2_v2 = parse_release(
        "[SubsPlease] Frieren S2 - 04v2 (1080p) [ABCD1234].mkv",
        MediaKind::Anime,
    );
    assert_eq!(s2_v2.title, "Frieren");
    assert_eq!(s2_v2.season, Some(2));
    assert_eq!(s2_v2.episodes, vec![4]);
    assert!(s2_v2.absolute_episodes.is_empty());
    assert!(s2_v2.quality.proper, "v2 anime release must mark proper");

    let multi = parse_release(
        "[Group] Show Name Season 2 - 01-02 (1080p)",
        MediaKind::Anime,
    );
    assert_eq!(multi.title, "Show Name");
    assert_eq!(multi.season, Some(2));
    assert_eq!(multi.episodes, vec![1, 2]);
    assert_eq!(multi.release_type, ReleaseType::MultiEpisode);

    let long_range = parse_release("Show 2nd Season - 01-120 [1080p]", MediaKind::Anime);
    assert_eq!(long_range.title, "Show");
    assert_eq!(long_range.season, Some(2));
    assert_eq!(long_range.episodes.len(), 120);
    assert_eq!(long_range.episodes.first(), Some(&1));
    assert_eq!(long_range.episodes.last(), Some(&120));
    assert_eq!(long_range.release_type, ReleaseType::MultiEpisode);

    let pack = parse_release("Show.Name.S02.1080p.WEB-DL-GRP", MediaKind::Series);
    assert_eq!(pack.release_type, ReleaseType::SeasonPack);
    assert_eq!(pack.seasons, vec![2]);

    let multi_pack = parse_release("Show.Name.S01-S02.1080p.BluRay-GRP", MediaKind::Series);
    assert_eq!(multi_pack.release_type, ReleaseType::SeasonPack);
    assert_eq!(multi_pack.seasons, vec![1, 2]);
}
