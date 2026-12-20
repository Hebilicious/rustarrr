mod support;

use encoding_rs::{WINDOWS_874, WINDOWS_1252};
use proptest::prelude::*;
use rustarrr_subtitles::{
    Cue, GuardConfig, SubtitleError, SubtitleJobEvent, SubtitleJobMachine, SubtitleJobState,
    SyncConfig, align_cues_to_audio, align_cues_to_reference, compute_opensubtitles_hash,
    decode_and_repair_subtitle, decode_parse_and_guard, format_srt, parse_srt,
    shift_and_scale_cues, verify_script_share,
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

    let err_ko = decode_parse_and_guard(english_tagged_thai.as_bytes(), "ko", &cfg)
        .expect_err("English tagged as Korean must be rejected");
    assert!(matches!(err_ko, SubtitleError::GuardRejected(_)));

    let ko_srt =
        "1\n00:00:01,000 --> 00:00:04,000\n안녕하세요 반갑습니다 오늘 날씨가 정말 좋네요\n";
    let (_, _, ko_analysis) =
        decode_parse_and_guard(ko_srt.as_bytes(), "ko", &cfg).expect("valid Korean passes");
    assert!(ko_analysis.target_share > 0.90);

    let err_unknown = decode_parse_and_guard(english_tagged_thai.as_bytes(), "xx", &cfg)
        .expect_err("unsupported language must not bypass script guard");
    assert!(matches!(err_unknown, SubtitleError::GuardRejected(_)));
}

#[test]
fn opensubtitles_hash_matches_known_answer_vectors() {
    let dir = tempdir().expect("tempdir");

    let zeros_path = dir.path().join("zeros.bin");
    std::fs::write(&zeros_path, vec![0u8; 131_072]).expect("write zeros");
    assert_eq!(
        compute_opensubtitles_hash(&zeros_path).expect("hash zeros"),
        "0000000000020000"
    );

    let mut non_periodic = Vec::with_capacity(65_536 + 1_024 + 65_536);
    for i in 0..65_536usize {
        non_periodic.push(((i * 17 + 3) % 251) as u8);
    }
    non_periodic.extend(std::iter::repeat_n(0xffu8, 1_024));
    for i in 0..65_536usize {
        non_periodic.push(((i * 31 + 7) % 251) as u8);
    }
    let asym_path = dir.path().join("asym.bin");
    std::fs::write(&asym_path, &non_periodic).expect("write asym");
    assert_eq!(
        compute_opensubtitles_hash(&asym_path).expect("hash asym"),
        "b51d72dd43a4f408"
    );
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
        Just(SubtitleJobEvent::SidecarWritten {
            path: "/lib/film.th.srt".to_owned(),
        }),
        Just(SubtitleJobEvent::RecordCommitted),
        Just(SubtitleJobEvent::RecordCommitFailed {
            reason: "db error".to_owned(),
        }),
        Just(SubtitleJobEvent::RollbackCompleted),
        Just(SubtitleJobEvent::RollbackFailed {
            reason: "rollback io error".to_owned(),
        }),
        Just(SubtitleJobEvent::StepFailed {
            reason: "io error".to_owned(),
        }),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelPhase {
    Pending,
    Searching,
    CheckingEmbedded,
    Validating { from_embedded: bool },
    Syncing,
    Translating,
    WritingSidecar,
    CommittingRecord,
    RollingBack,
    RollbackFailed,
    Ready,
    Failed,
}

fn step_independent_model(
    phase: ModelPhase,
    attempted: &mut usize,
    event: &SubtitleJobEvent,
) -> Option<ModelPhase> {
    match (phase, event) {
        (ModelPhase::Pending, SubtitleJobEvent::StartSearch) => Some(ModelPhase::Searching),
        (ModelPhase::Searching, SubtitleJobEvent::CandidateDownloaded { source }) => {
            *attempted += 1;
            Some(ModelPhase::Validating {
                from_embedded: source.starts_with("embedded:"),
            })
        }
        (ModelPhase::Searching, SubtitleJobEvent::ProvidersExhausted) => {
            Some(ModelPhase::CheckingEmbedded)
        }
        (ModelPhase::CheckingEmbedded, SubtitleJobEvent::EmbeddedExtracted { source }) => {
            *attempted += 1;
            Some(ModelPhase::Validating {
                from_embedded: source.starts_with("embedded:"),
            })
        }
        (ModelPhase::CheckingEmbedded, SubtitleJobEvent::EmbeddedUnavailable) => {
            Some(ModelPhase::Translating)
        }
        (ModelPhase::Validating { .. }, SubtitleJobEvent::GuardPassed) => Some(ModelPhase::Syncing),
        (ModelPhase::Validating { from_embedded }, SubtitleJobEvent::GuardRejected { .. }) => {
            if from_embedded {
                Some(ModelPhase::Translating)
            } else {
                Some(ModelPhase::Searching)
            }
        }
        (ModelPhase::Syncing, SubtitleJobEvent::SyncCompleted { .. }) => {
            Some(ModelPhase::WritingSidecar)
        }
        (ModelPhase::Translating, SubtitleJobEvent::TranslationCompleted) => {
            *attempted += 1;
            Some(ModelPhase::WritingSidecar)
        }
        (ModelPhase::Translating, SubtitleJobEvent::TranslationUnavailable { .. }) => {
            Some(ModelPhase::Failed)
        }
        (ModelPhase::WritingSidecar, SubtitleJobEvent::SidecarWritten { .. }) => {
            Some(ModelPhase::CommittingRecord)
        }
        (ModelPhase::CommittingRecord, SubtitleJobEvent::RecordCommitted) => {
            Some(ModelPhase::Ready)
        }
        (ModelPhase::CommittingRecord, SubtitleJobEvent::RecordCommitFailed { .. }) => {
            Some(ModelPhase::RollingBack)
        }
        (ModelPhase::RollingBack, SubtitleJobEvent::RollbackCompleted) => Some(ModelPhase::Failed),
        (ModelPhase::RollingBack, SubtitleJobEvent::RollbackFailed { .. }) => {
            Some(ModelPhase::RollbackFailed)
        }
        (
            ModelPhase::Pending
            | ModelPhase::Searching
            | ModelPhase::CheckingEmbedded
            | ModelPhase::Validating { .. }
            | ModelPhase::Syncing
            | ModelPhase::Translating
            | ModelPhase::WritingSidecar,
            SubtitleJobEvent::StepFailed { .. },
        ) => Some(ModelPhase::Failed),
        _ => None,
    }
}

fn phase_of(state: &SubtitleJobState) -> ModelPhase {
    match state {
        SubtitleJobState::Pending => ModelPhase::Pending,
        SubtitleJobState::SearchingProviders => ModelPhase::Searching,
        SubtitleJobState::CheckingEmbedded => ModelPhase::CheckingEmbedded,
        SubtitleJobState::ValidatingCandidate { source } => ModelPhase::Validating {
            from_embedded: source.starts_with("embedded:"),
        },
        SubtitleJobState::Syncing { .. } => ModelPhase::Syncing,
        SubtitleJobState::TranslatingFallback => ModelPhase::Translating,
        SubtitleJobState::WritingSidecar { .. } => ModelPhase::WritingSidecar,
        SubtitleJobState::CommittingRecord { .. } => ModelPhase::CommittingRecord,
        SubtitleJobState::RollingBackSidecar { .. } => ModelPhase::RollingBack,
        SubtitleJobState::RollbackFailed { .. } => ModelPhase::RollbackFailed,
        SubtitleJobState::Ready { .. } => ModelPhase::Ready,
        SubtitleJobState::Failed { .. } => ModelPhase::Failed,
    }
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
    fn subtitle_job_state_machine_matches_independent_model(
        use_guided_prefix in any::<bool>(),
        commit_fails in any::<bool>(),
        rollback_fails in any::<bool>(),
        tail_events in prop::collection::vec(arb_job_event(), 1..25),
    ) {
        let mut events = Vec::new();
        if use_guided_prefix {
            events.extend([
                SubtitleJobEvent::StartSearch,
                SubtitleJobEvent::CandidateDownloaded {
                    source: "provider:os:1".to_owned(),
                },
                SubtitleJobEvent::GuardPassed,
                SubtitleJobEvent::SyncCompleted { synced: true },
                SubtitleJobEvent::SidecarWritten {
                    path: "/lib/film.th.srt".to_owned(),
                },
            ]);
            if commit_fails {
                events.push(SubtitleJobEvent::RecordCommitFailed {
                    reason: "db commit failed".to_owned(),
                });
                if rollback_fails {
                    events.push(SubtitleJobEvent::RollbackFailed {
                        reason: "disk rollback failed".to_owned(),
                    });
                } else {
                    events.push(SubtitleJobEvent::RollbackCompleted);
                }
            } else {
                events.push(SubtitleJobEvent::RecordCommitted);
            }
        }
        events.extend(tail_events);

        let mut machine = SubtitleJobMachine::new("mf-1", "th");
        let mut model_phase = ModelPhase::Pending;
        let mut model_attempted = 0usize;

        for ev in events {
            let expected = step_independent_model(model_phase, &mut model_attempted, &ev);
            let actual = machine.transition(ev);
            match expected {
                Some(next_phase) => {
                    prop_assert!(actual.is_ok());
                    model_phase = next_phase;
                }
                None => {
                    prop_assert!(actual.is_err());
                }
            }
            prop_assert_eq!(phase_of(&machine.state), model_phase);
            prop_assert_eq!(machine.attempted_sources.len(), model_attempted);
            if model_phase == ModelPhase::Ready {
                prop_assert!(model_attempted > 0);
            }
            if let SubtitleJobState::RollbackFailed {
                ref path,
                ref commit_error,
                ref rollback_error,
            } = machine.state
            {
                prop_assert_eq!(path, "/lib/film.th.srt");
                prop_assert!(!commit_error.is_empty());
                prop_assert!(!rollback_error.is_empty());
            }
        }
    }
}
