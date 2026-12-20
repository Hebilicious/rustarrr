pub mod embedded;
pub mod error;
pub mod guard;
pub mod machine;
pub mod pipeline;
pub mod providers;
pub mod srt;
pub mod sync;
pub mod translate;

pub use embedded::{
    CachedEmbeddedReference, EmbeddedSubtitleCache, EmbeddedTrackInfo, ExtractedEmbeddedSubtitle,
    extract_embedded_subtitle, is_eligible_full_dialogue_track,
};
pub use error::{SubtitleError, SubtitleResult};
pub use guard::{
    DecodedSubtitle, GuardConfig, LanguageFamily, ScriptAnalysis, analyze_script,
    decode_and_repair_subtitle, decode_parse_and_guard, normalize_language_code,
    repair_windows874_mojibake, verify_english_against_reference, verify_script_share,
};
pub use machine::{
    SubtitleJobEvent, SubtitleJobMachine, SubtitleJobState, SubtitleTransitionError,
};
pub use pipeline::{
    EnsureSubtitlesReport, EnsureSubtitlesRequest, LanguageOutcome, SubtitlePipeline,
    SubtitlePipelineConfig,
};
pub use providers::{
    OpenSubtitlesConfig, OpenSubtitlesProvider, SecretString, SubdlConfig, SubdlProvider,
    compute_opensubtitles_hash,
};
pub use rustarrr_domain::{SubtitleCandidate, SubtitleFile, SubtitleProvider, SubtitleQuery};
pub use srt::{
    Cue, clean_ass_text, extract_plain_dialogue, format_srt, normalize_dialogue_tokens, parse_ass,
    parse_srt, parse_subtitles, parse_vtt,
};
pub use sync::{
    SyncConfig, SyncOutcome, align_cues_to_audio, align_cues_to_reference,
    extract_audio_vad_envelope, shift_and_scale_cues,
};
pub use translate::{LlmTranslator, LlmTranslatorConfig};
