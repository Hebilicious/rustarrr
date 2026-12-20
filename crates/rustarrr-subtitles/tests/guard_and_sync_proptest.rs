mod support;

use encoding_rs::{WINDOWS_874, WINDOWS_1252};
use proptest::prelude::*;
use rustarrr_subtitles::{
    Cue, GuardConfig, SubtitleError, SubtitleJobEvent, SubtitleJobMachine, SubtitleJobState,
    SyncConfig, align_cues_to_audio, align_cues_to_reference, decode_and_repair_subtitle,
    decode_parse_and_guard, format_srt, parse_srt, shift_and_scale_cues, verify_script_share,
};
use support::build_synthetic_speech_wav;
use tempfile::tempdir;

#[test]
fn script_guard_rejects_wrong_scripts_and_repairs_windows874() {
    let cfg = GuardConfig::default();

    let sinhala_tagged_thai = "1\n00:00:01,000 --> 00:00:04,000\nආයුබෝවන් කොහොමද ඔයාට අද දවස\n\n2\n00:00:05,000 --> 00:00:08,000\nමෙය සිංහල උපසිරැසි පරීක්ෂණයකි\n";
    let err = decode_parse_and_guard(sinhala_tagged_thai.as_bytes(), "th", &cfg)
        .expect_err("Sinhala tagged as Thai must be rejected");
    assert!(matches!(err, SubtitleError::GuardRejected(_)));

    let english_tagged_thai =
        "1\n00:00:01,000 --> 00:00:04,000\nWelcome back to the station captain.\n";
    let err_en = decode_parse_and_guard(english_tagged_thai.as_bytes(), "th", &cfg)
        .expect_err("English tagged as Thai must be rejected");
    assert!(matches!(err_en, SubtitleError::GuardRejected(_)));

    let thai_srt = "1\n00:00:01,000 --> 00:00:04,000\nสวัสดีครับ ยินดีต้อนรับกลับมาที่สถานี\n\n2\n00:00:05,000 --> 00:00:08,000\nพวกเราพร้อมออกเดินทางแล้วตอนนี้\n";
    let (win874_bytes, _, had_err) = WINDOWS_874.encode(thai_srt);
    assert!(!had_err);

    let (cues_raw, decoded_raw, analysis_raw) =
        decode_parse_and_guard(&win874_bytes, "th", &cfg).expect("raw Windows-874 decoded");
    assert_eq!(
        decoded_raw.repaired_encoding.as_deref(),
        Some("windows-874")
    );
    assert_eq!(cues_raw.len(), 2);
    assert!(analysis_raw.target_share > 0.90);

    let (mojibake_str, _, _) = WINDOWS_1252.decode(&win874_bytes);
    let mojibake_utf8 = mojibake_str.as_bytes();
    let (cues_fixed, decoded_fixed, analysis_fixed) =
        decode_parse_and_guard(mojibake_utf8, "th", &cfg)
            .expect("Windows-874 mis-decoded as Windows-1252 must be repaired");
    assert_eq!(
        decoded_fixed.repaired_encoding.as_deref(),
        Some("windows-874-mojibake")
    );
    assert_eq!(cues_fixed[0].text, "สวัสดีครับ ยินดีต้อนรับกลับมาที่สถานี");
    assert!(analysis_fixed.target_share > 0.90);

    let jp_srt = "1\n00:00:01,000 --> 00:00:04,000\nおはようございます、今日もいい天気ですね。\n";
    let (_, _, jp_analysis) =
        decode_parse_and_guard(jp_srt.as_bytes(), "ja", &cfg).expect("valid Japanese passes");
    assert!(jp_analysis.kana_share > 0.30);

    let err_jp = decode_parse_and_guard(sinhala_tagged_thai.as_bytes(), "ja", &cfg)
        .expect_err("Sinhala tagged as Japanese must fail");
    assert!(matches!(err_jp, SubtitleError::GuardRejected(_)));
}

#[test]
fn audio_vad_fft_sync_recovers_offset_from_real_decoded_wav() {
    let dir = tempdir().expect("tempdir");
    let wav_path = dir.path().join("dialogue.wav");
    let speech_segments = [
        (2_000, 4_200),
        (6_500, 8_800),
        (12_000, 15_100),
        (18_500, 20_600),
        (24_000, 26_400),
    ];
    let wav = build_synthetic_speech_wav(16_000, 30_000, &speech_segments);
    std::fs::write(&wav_path, &wav).expect("write wav");

    let true_cues: Vec<Cue> = speech_segments
        .iter()
        .enumerate()
        .map(|(i, &(s, e))| Cue {
            index: (i + 1) as u32,
            start_ms: i64::from(s),
            end_ms: i64::from(e),
            text: format!("Line number {}", i + 1),
        })
        .collect();
    let shifted = shift_and_scale_cues(&true_cues, 1.0, 3_400);

    let outcome = align_cues_to_audio(&shifted, &wav_path, &SyncConfig::default())
        .expect("audio VAD FFT sync succeeds");
    assert!(outcome.applied);
    assert!(
        (outcome.offset_ms + 3_400).abs() <= 200,
        "expected offset near -3400ms, got {}ms (confidence={:.2})",
        outcome.offset_ms,
        outcome.confidence
    );
    for (aligned, expected) in outcome.cues.iter().zip(true_cues.iter()) {
        assert!((aligned.start_ms - expected.start_ms).abs() <= 200);
    }
}

fn arb_thai_sentence() -> impl Strategy<Value = String> {
    let thai_words = vec![
        "สวัสดี",
        "ขอบคุณ",
        "เดินทาง",
        "สถานี",
        "เวลา",
        "ท้องฟ้า",
        "เพื่อน",
        "บ้าน",
    ];
    prop::collection::vec(prop::sample::select(thai_words), 4..10).prop_map(|ws| ws.join(" "))
}

fn arb_job_event() -> impl Strategy<Value = SubtitleJobEvent> {
    prop_oneof![
        Just(SubtitleJobEvent::StartSearch),
        Just(SubtitleJobEvent::CandidateDownloaded {
            source: "provider:os:1".to_owned(),
        }),
        Just(SubtitleJobEvent::ProvidersExhausted),
        Just(SubtitleJobEvent::EmbeddedExtracted {
            source: "embedded:track-5".to_owned(),
        }),
        Just(SubtitleJobEvent::EmbeddedUnavailable),
        Just(SubtitleJobEvent::GuardPassed),
        Just(SubtitleJobEvent::GuardRejected {
            reason: "bad script".to_owned(),
        }),
        any::<bool>().prop_map(|synced| SubtitleJobEvent::SyncCompleted { synced }),
        Just(SubtitleJobEvent::TranslationCompleted),
        Just(SubtitleJobEvent::TranslationUnavailable {
            reason: "no llm".to_owned(),
        }),
        Just(SubtitleJobEvent::Persisted {
            path: "/lib/film.th.srt".to_owned(),
        }),
        Just(SubtitleJobEvent::StepFailed {
            reason: "io error".to_owned(),
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn windows874_mojibake_roundtrip_always_repairs_and_passes_guard(
        line1 in arb_thai_sentence(),
        line2 in arb_thai_sentence(),
    ) {
        let srt = format!(
            "1\n00:00:01,000 --> 00:00:03,500\n{line1}\n\n2\n00:00:05,000 --> 00:00:08,000\n{line2}\n"
        );
        let (win874, _, unmappable) = WINDOWS_874.encode(&srt);
        prop_assert!(!unmappable);
        let (mojibake, _, _) = WINDOWS_1252.decode(&win874);

        let decoded = decode_and_repair_subtitle(mojibake.as_bytes(), "th")
            .expect("mojibake repair succeeds");
        prop_assert_eq!(decoded.repaired_encoding.as_deref(), Some("windows-874-mojibake"));
        let cues = parse_srt(&decoded.text).expect("parse repaired srt");
        prop_assert_eq!(cues.len(), 2);
        prop_assert_eq!(&cues[0].text, &line1);
        prop_assert_eq!(&cues[1].text, &line2);
        verify_script_share(&cues, "th", &GuardConfig::default()).expect("thai guard passes");
    }

    #[test]
    fn srt_format_parse_roundtrip_preserves_cues(
        starts in prop::collection::vec(0i64..300_000, 1..8),
        durs in prop::collection::vec(300i64..4_000, 1..8),
    ) {
        let n = starts.len().min(durs.len());
        let cues: Vec<Cue> = (0..n)
            .map(|i| Cue {
                index: (i + 1) as u32,
                start_ms: starts[i],
                end_ms: starts[i] + durs[i],
                text: format!("Dialogue line {}", i + 1),
            })
            .collect();
        let formatted = format_srt(&cues);
        let parsed = parse_srt(&formatted).expect("roundtrip parse");
        prop_assert_eq!(parsed, cues);
    }

    #[test]
    fn cue_to_cue_fft_sync_recovers_shifted_offset(
        shift_ms in -12_000i64..=12_000i64,
    ) {
        let reference = vec![
            Cue { index: 1, start_ms: 15_000, end_ms: 17_200, text: "a".to_owned() },
            Cue { index: 2, start_ms: 21_000, end_ms: 23_800, text: "b".to_owned() },
            Cue { index: 3, start_ms: 29_500, end_ms: 32_000, text: "c".to_owned() },
            Cue { index: 4, start_ms: 38_000, end_ms: 41_400, text: "d".to_owned() },
            Cue { index: 5, start_ms: 46_000, end_ms: 48_500, text: "e".to_owned() },
        ];
        let target = shift_and_scale_cues(&reference, 1.0, shift_ms);
        let cfg = SyncConfig {
            candidate_scales: vec![1.0],
            ..SyncConfig::default()
        };
        let aligned = align_cues_to_reference(&target, &reference, &cfg).expect("align cues");
        prop_assert!(aligned.applied);
        prop_assert!((aligned.offset_ms + shift_ms).abs() <= 100);
    }

    #[test]
    fn subtitle_job_state_machine_preserves_terminal_immutability(
        events in prop::collection::vec(arb_job_event(), 1..25),
    ) {
        let mut machine = SubtitleJobMachine::new("mf-1", "th");
        for ev in events {
            let was_terminal = machine.state.is_terminal();
            let prev = machine.state.clone();
            let res = machine.transition(ev);
            if was_terminal {
                prop_assert!(res.is_err());
                prop_assert_eq!(&machine.state, &prev);
            }
            if matches!(machine.state, SubtitleJobState::Ready { .. }) {
                prop_assert!(!machine.attempted_sources.is_empty());
            }
        }
    }
}
