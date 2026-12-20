mod support;

use rustarrr_import::{ProbeConfig, probe_file};
use support::{SyntheticHdr, build_synthetic_mkv, build_synthetic_mp4};
use tempfile::tempdir;

#[test]
fn probes_mkv_hevc_dolby_vision_audio_and_subtitles_in_process() {
    let dir = tempdir().expect("create tempdir");
    let mkv_path = dir.path().join("dune_dv.mkv");
    let bytes = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        3840,
        2160,
        5_400_000.0,
        SyntheticHdr::DolbyVisionProfile8,
        0,
    );
    std::fs::write(&mkv_path, &bytes).expect("write synthetic mkv");

    let probed = probe_file(&mkv_path, &ProbeConfig::default()).expect("probe mkv");
    assert_eq!(probed.summary.container.as_deref(), Some("matroska"));
    assert_eq!(probed.summary.video_codec.as_deref(), Some("hevc"));
    assert_eq!(probed.summary.width, Some(3840));
    assert_eq!(probed.summary.height, Some(2160));
    assert_eq!(probed.summary.hdr_format.as_deref(), Some("Dolby Vision"));
    assert_eq!(probed.dolby_vision_profile, Some(8));
    assert_eq!(probed.summary.duration_secs, Some(5400));
    assert!(!probed.budget_exhausted);
    assert!(probed.bytes_read > 0);
    assert!(probed.bytes_read <= ProbeConfig::default().read_budget_bytes);

    assert_eq!(probed.summary.audio_streams.len(), 2);
    assert_eq!(probed.summary.audio_streams[0].codec, "eac3");
    assert_eq!(probed.summary.audio_streams[0].channels, Some(6));
    assert_eq!(
        probed.summary.audio_streams[0].language.as_deref(),
        Some("eng")
    );
    assert_eq!(probed.summary.audio_streams[1].codec, "flac");
    assert_eq!(probed.summary.audio_streams[1].channels, Some(2));
    assert_eq!(
        probed.summary.audio_streams[1].language.as_deref(),
        Some("jpn")
    );

    assert_eq!(probed.summary.subtitle_streams.len(), 3);
    assert_eq!(probed.summary.subtitle_streams[0].codec, "subrip");
    assert_eq!(
        probed.summary.subtitle_streams[0].language.as_deref(),
        Some("eng")
    );
    assert!(probed.summary.subtitle_streams[0].default);
    assert!(!probed.summary.subtitle_streams[0].forced);
    assert_eq!(probed.summary.subtitle_streams[1].codec, "ass");
    assert_eq!(
        probed.summary.subtitle_streams[1].language.as_deref(),
        Some("tha")
    );
    assert!(probed.summary.subtitle_streams[1].forced);
    assert!(!probed.summary.subtitle_streams[1].default);
    assert_eq!(
        probed.summary.subtitle_streams[2].title.as_deref(),
        Some("Director's Commentary")
    );
}

#[test]
fn probes_mkv_hdr10_and_hlg() {
    let dir = tempdir().expect("create tempdir");
    let hdr10_path = dir.path().join("hdr10.mkv");
    std::fs::write(
        &hdr10_path,
        build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            3840,
            2160,
            120_000.0,
            SyntheticHdr::Hdr10,
            0,
        ),
    )
    .expect("write hdr10");
    let hdr10 = probe_file(&hdr10_path, &ProbeConfig::default()).expect("probe hdr10 mkv");
    assert_eq!(hdr10.summary.hdr_format.as_deref(), Some("HDR10"));
    assert_eq!(hdr10.dolby_vision_profile, None);

    let hlg_path = dir.path().join("hlg.mkv");
    std::fs::write(
        &hlg_path,
        build_synthetic_mkv(
            "V_MPEGH/ISO/HEVC",
            1920,
            1080,
            60_000.0,
            SyntheticHdr::Hlg,
            0,
        ),
    )
    .expect("write hlg");
    let hlg = probe_file(&hlg_path, &ProbeConfig::default()).expect("probe hlg mkv");
    assert_eq!(hlg.summary.hdr_format.as_deref(), Some("HLG"));
}

#[test]
fn probes_mp4_h264_and_hevc_dolby_vision_tracks() {
    let dir = tempdir().expect("create tempdir");
    let h264_path = dir.path().join("h264.mp4");
    std::fs::write(
        &h264_path,
        build_synthetic_mp4(b"avc1", 1920, 1080, 120, false),
    )
    .expect("write h264");
    let h264 = probe_file(&h264_path, &ProbeConfig::default()).expect("probe h264 mp4");
    assert_eq!(h264.summary.container.as_deref(), Some("mp4"));
    assert_eq!(h264.summary.video_codec.as_deref(), Some("h264"));
    assert_eq!(h264.summary.width, Some(1920));
    assert_eq!(h264.summary.height, Some(1080));
    assert_eq!(h264.summary.hdr_format, None);
    assert_eq!(h264.summary.duration_secs, Some(120));
    assert_eq!(h264.summary.audio_streams.len(), 1);
    assert_eq!(h264.summary.audio_streams[0].codec, "aac");
    assert_eq!(h264.summary.audio_streams[0].channels, Some(2));
    assert_eq!(
        h264.summary.audio_streams[0].language.as_deref(),
        Some("eng")
    );
    assert_eq!(h264.summary.subtitle_streams.len(), 1);
    assert_eq!(
        h264.summary.subtitle_streams[0].language.as_deref(),
        Some("tha")
    );

    let dv_path = dir.path().join("dv.mp4");
    std::fs::write(
        &dv_path,
        build_synthetic_mp4(b"hvc1", 3840, 2160, 240, true),
    )
    .expect("write dv mp4");
    let dv = probe_file(&dv_path, &ProbeConfig::default()).expect("probe dv mp4");
    assert_eq!(dv.summary.container.as_deref(), Some("mp4"));
    assert_eq!(dv.summary.video_codec.as_deref(), Some("hevc"));
    assert_eq!(dv.summary.width, Some(3840));
    assert_eq!(dv.summary.height, Some(2160));
    assert_eq!(dv.summary.hdr_format.as_deref(), Some("Dolby Vision"));
    assert_eq!(dv.dolby_vision_profile, Some(8));
}

#[test]
fn enforces_bounded_byte_and_io_budget_without_reading_full_file() {
    let dir = tempdir().expect("create tempdir");
    let padded_path = dir.path().join("padded.mkv");
    let padded_mkv = build_synthetic_mkv(
        "V_MPEGH/ISO/HEVC",
        1920,
        1080,
        60_000.0,
        SyntheticHdr::Sdr,
        256 * 1024,
    );
    assert!(padded_mkv.len() > 256 * 1024);
    std::fs::write(&padded_path, &padded_mkv).expect("write padded");

    let tight_budget = ProbeConfig {
        read_budget_bytes: 2048,
        io_limit: 16,
        ..ProbeConfig::default()
    };
    let probed = probe_file(&padded_path, &tight_budget).expect("bounded probe succeeds cleanly");
    assert!(probed.bytes_read <= 2048);
    assert!(probed.seeks <= 16);
    assert!(probed.budget_exhausted);
}
