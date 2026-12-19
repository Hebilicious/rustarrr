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
fn parses_prd_r1_quality_and_disambiguation_traps() {
    let anime = parse_release(
        "[HorribleSubs] Hunter x Hunter - 148 [1080p].mkv",
        MediaKind::Anime,
    );
    assert_eq!(anime.title, "Hunter x Hunter");
    assert_eq!(anime.absolute_episodes, vec![148]);
    assert_eq!(anime.release_type, ReleaseType::SingleEpisode);
    assert_eq!(anime.quality.source, QualitySource::Tv);
    assert_eq!(anime.quality.resolution, Resolution::Fhd1080);
    assert_eq!(anime.release_group.as_deref(), Some("HorribleSubs"));

    let sdtv = parse_release("Some.Show.S01E04.HDTV.x264-LOL", MediaKind::Series);
    assert_eq!(sdtv.quality.source, QualitySource::Tv);
    assert_eq!(sdtv.quality.resolution, Resolution::Sd480);

    let br_disk = parse_release(
        "Mad.Max.Fury.Road.2015.1080p.BluRay.AVC.TrueHD.7.1.BDMV-GRP",
        MediaKind::Movie,
    );
    assert_eq!(br_disk.quality.source, QualitySource::BrDisk);
    assert_eq!(br_disk.quality.resolution, Resolution::Fhd1080);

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
    assert_eq!(chained.release_group.as_deref(), Some("GRP"));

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
    "[A-Z][a-z]{2,8}".prop_filter("avoid release keywords", |w| {
        !matches!(
            w.to_ascii_lowercase().as_str(),
            "bluray"
                | "webrip"
                | "webdl"
                | "web"
                | "hdtv"
                | "dvdrip"
                | "dvdscr"
                | "dvd"
                | "remux"
                | "cam"
                | "hdcam"
                | "telesync"
                | "telecine"
                | "workprint"
                | "proper"
                | "repack"
                | "real"
                | "extended"
                | "unrated"
                | "uncut"
                | "remastered"
                | "imax"
                | "english"
                | "french"
                | "german"
                | "spanish"
                | "italian"
                | "japanese"
                | "korean"
                | "chinese"
                | "danish"
                | "norwegian"
                | "russian"
                | "hindi"
                | "thai"
                | "polish"
                | "dutch"
                | "swedish"
                | "finnish"
                | "turkish"
                | "arabic"
                | "portuguese"
                | "season"
                | "part"
                | "vol"
                | "hdr"
                | "hlg"
                | "dovi"
                | "atmos"
                | "truehd"
                | "flac"
                | "opus"
                | "hevc"
                | "xvid"
                | "divx"
                | "ger"
                | "eng"
                | "fre"
                | "ita"
                | "esp"
                | "kor"
                | "rus"
                | "dan"
                | "nor"
                | "hin"
                | "tha"
                | "por"
                | "pol"
                | "nld"
                | "swe"
                | "fin"
                | "tur"
                | "ara"
                | "cht"
                | "chs"
                | "aac"
                | "dts"
                | "pcm"
                | "avc"
        )
    })
}

fn arb_group() -> impl Strategy<Value = String> {
    "[A-Z][A-Za-z0-9]{3,8}".prop_filter("avoid metadata tokens as group", |g| {
        !matches!(
            g.to_ascii_lowercase().as_str(),
            "x264"
                | "x265"
                | "h264"
                | "h265"
                | "hevc"
                | "flac"
                | "opus"
                | "10bit"
                | "8bit"
                | "hdr10"
                | "dovi"
                | "atmos"
                | "multi"
                | "dual"
                | "subs"
                | "vostfr"
                | "batch"
                | "weekly"
                | "complete"
                | "proper"
                | "repack"
                | "real"
                | "1080p"
                | "720p"
                | "2160p"
                | "480p"
                | "576p"
                | "encode"
                | "audio"
                | "eac3"
                | "truehd"
                | "xvid"
                | "divx"
                | "mpeg2"
                | "bluray"
                | "webrip"
                | "webdl"
                | "hdtv"
                | "dvdrip"
                | "dvdscr"
                | "remux"
                | "hdcam"
                | "telesync"
                | "telecine"
                | "workprint"
                | "unrated"
                | "uncut"
                | "extended"
                | "remastered"
                | "imax"
                | "english"
                | "french"
                | "german"
                | "spanish"
                | "italian"
                | "japanese"
                | "korean"
                | "chinese"
                | "danish"
                | "norwegian"
                | "russian"
                | "hindi"
                | "thai"
                | "polish"
                | "dutch"
                | "swedish"
                | "finnish"
                | "turkish"
                | "arabic"
                | "portuguese"
        )
    })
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
}
