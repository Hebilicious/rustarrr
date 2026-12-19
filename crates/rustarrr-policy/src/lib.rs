use rustarrr_domain::{ParsedRelease, PolicyDecision};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationInput {
    pub profile_id: String,
    pub release: ParsedRelease,
    pub size_bytes: Option<u64>,
    pub seeders: Option<u32>,
}

pub fn evaluate_release(_input: &EvaluationInput) -> PolicyDecision {
    PolicyDecision {
        accepted: false,
        total_score: 0,
        matched_rules: Vec::new(),
        rejections: vec!["policy engine not configured".to_owned()],
    }
}
