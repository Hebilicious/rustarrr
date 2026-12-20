use std::collections::BTreeSet;

use regorus::{CompiledPolicy, PolicyModule, Value as RegoValue};

use crate::error::{PolicyError, PolicyResult};
use crate::types::{EvictionPlan, PlaysCacheInput};

pub const PLAYS_CACHE_POLICY_REGO: &str = r#"package rustarrr.lifecycle.plays_cache

import rego.v1

total_bytes := sum([e.size_bytes | some e in input.entries])

excess := total_bytes - input.cap_bytes

eligible contains e if {
    some e in input.entries
    not e.is_last_watched
    not e.kept
    not e.actively_playing
    e.size_bytes > 0
}

ordered_eligible := sort([[e.last_watched_at, e.id, e.size_bytes] | some e in eligible])

evict_entries := [entry |
    excess > 0
    some i, entry in ordered_eligible
    prior := sum([ordered_eligible[j][2] | some j, _ in ordered_eligible; j < i])
    prior < excess
]

evict_ids := [entry[1] | some entry in evict_entries]

freed_bytes := sum([entry[2] | some entry in evict_entries])

projected_bytes_after := total_bytes - freed_bytes

over_cap_after_eviction := projected_bytes_after > input.cap_bytes

plan := {
    "total_bytes_before": total_bytes,
    "evict_ids": evict_ids,
    "freed_bytes": freed_bytes,
    "projected_bytes_after": projected_bytes_after,
    "cap_bytes": input.cap_bytes,
    "over_cap_after_eviction": over_cap_after_eviction,
}
"#;

const PLAYS_CACHE_ENTRYPOINT: &str = "data.rustarrr.lifecycle.plays_cache.plan";

#[derive(Debug, Clone)]
pub struct PlaysCachePolicy {
    compiled: CompiledPolicy,
    rego_source: String,
}

impl PlaysCachePolicy {
    pub fn new() -> PolicyResult<Self> {
        Self::from_rego(PLAYS_CACHE_POLICY_REGO)
    }

    pub fn from_rego(rego_source: impl Into<String>) -> PolicyResult<Self> {
        let rego_source = rego_source.into();
        let modules = vec![PolicyModule {
            id: "plays_cache_lifecycle.rego".into(),
            content: rego_source.clone().into(),
        }];
        let compiled = regorus::compile_policy_with_entrypoint(
            RegoValue::new_object(),
            &modules,
            PLAYS_CACHE_ENTRYPOINT.into(),
        )
        .map_err(|err| PolicyError::RegoCompile(err.to_string()))?;

        Ok(Self {
            compiled,
            rego_source,
        })
    }

    pub fn rego_source(&self) -> &str {
        &self.rego_source
    }

    pub fn plan_evictions(&self, input: &PlaysCacheInput) -> PolicyResult<EvictionPlan> {
        let mut seen_ids = BTreeSet::new();
        for entry in &input.entries {
            if !seen_ids.insert(entry.id.as_str()) {
                return Err(PolicyError::InvalidInput(format!(
                    "duplicate play cache entry id `{}`",
                    entry.id
                )));
            }
        }
        let input_json = serde_json::to_string(input)?;
        let rego_input = RegoValue::from_json_str(&input_json)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result = self
            .compiled
            .eval_with_input(rego_input)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result_json = result
            .to_json_str()
            .map_err(|err| PolicyError::InvalidResult(err.to_string()))?;
        let plan: EvictionPlan = serde_json::from_str(&result_json)?;
        Ok(plan)
    }
}
