DEFINE TABLE IF NOT EXISTS history_entry SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS source_app ON TABLE history_entry TYPE string;
DEFINE FIELD IF NOT EXISTS source_id ON TABLE history_entry TYPE string;
DEFINE FIELD IF NOT EXISTS event_type ON TABLE history_entry TYPE string;
DEFINE FIELD IF NOT EXISTS title_id ON TABLE history_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS episode_id ON TABLE history_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS source_title ON TABLE history_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS quality ON TABLE history_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS languages ON TABLE history_entry TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS languages.* ON TABLE history_entry TYPE string;
DEFINE FIELD IF NOT EXISTS custom_format_score ON TABLE history_entry TYPE option<int>;
DEFINE FIELD IF NOT EXISTS download_id ON TABLE history_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS occurred_at ON TABLE history_entry TYPE datetime;
DEFINE FIELD IF NOT EXISTS payload ON TABLE history_entry TYPE object FLEXIBLE DEFAULT {};
DEFINE INDEX IF NOT EXISTS idx_history_entry_source ON TABLE history_entry FIELDS source_app, source_id UNIQUE;
DEFINE INDEX IF NOT EXISTS idx_history_entry_app_time ON TABLE history_entry FIELDS source_app, occurred_at;

DEFINE TABLE IF NOT EXISTS blocklist_entry SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS source_app ON TABLE blocklist_entry TYPE string;
DEFINE FIELD IF NOT EXISTS source_id ON TABLE blocklist_entry TYPE string;
DEFINE FIELD IF NOT EXISTS title_id ON TABLE blocklist_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS episode_ids ON TABLE blocklist_entry TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS episode_ids.* ON TABLE blocklist_entry TYPE string;
DEFINE FIELD IF NOT EXISTS source_title ON TABLE blocklist_entry TYPE string;
DEFINE FIELD IF NOT EXISTS indexer ON TABLE blocklist_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS protocol ON TABLE blocklist_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS quality ON TABLE blocklist_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS message ON TABLE blocklist_entry TYPE option<string>;
DEFINE FIELD IF NOT EXISTS recorded_at ON TABLE blocklist_entry TYPE datetime;
DEFINE FIELD IF NOT EXISTS payload ON TABLE blocklist_entry TYPE object FLEXIBLE DEFAULT {};
DEFINE INDEX IF NOT EXISTS idx_blocklist_entry_source ON TABLE blocklist_entry FIELDS source_app, source_id UNIQUE;

DEFINE TABLE IF NOT EXISTS shadow_run SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS app ON TABLE shadow_run TYPE string;
DEFINE FIELD IF NOT EXISTS started_at ON TABLE shadow_run TYPE datetime;
DEFINE FIELD IF NOT EXISTS completed_at ON TABLE shadow_run TYPE datetime;
DEFINE FIELD IF NOT EXISTS candidates_evaluated ON TABLE shadow_run TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS matches ON TABLE shadow_run TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS divergences ON TABLE shadow_run TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS summary ON TABLE shadow_run TYPE object FLEXIBLE DEFAULT {};
DEFINE INDEX IF NOT EXISTS idx_shadow_run_app_started ON TABLE shadow_run FIELDS app, started_at;

DEFINE TABLE IF NOT EXISTS shadow_divergence SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS run_id ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS app ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS target_kind ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS target_id ON TABLE shadow_divergence TYPE option<string>;
DEFINE FIELD IF NOT EXISTS release_id ON TABLE shadow_divergence TYPE option<string>;
DEFINE FIELD IF NOT EXISTS release_title ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS rustarrr_decision ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS legacy_action ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS divergence_kind ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS score ON TABLE shadow_divergence TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS matched_rules ON TABLE shadow_divergence TYPE array<object> DEFAULT [];
DEFINE FIELD IF NOT EXISTS matched_rules.* ON TABLE shadow_divergence TYPE object;
DEFINE FIELD IF NOT EXISTS matched_rules.*.rule_name ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS matched_rules.*.score ON TABLE shadow_divergence TYPE int;
DEFINE FIELD IF NOT EXISTS rejections ON TABLE shadow_divergence TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS rejections.* ON TABLE shadow_divergence TYPE string;
DEFINE FIELD IF NOT EXISTS recorded_at ON TABLE shadow_divergence TYPE datetime;
DEFINE INDEX IF NOT EXISTS idx_shadow_divergence_run ON TABLE shadow_divergence FIELDS run_id, recorded_at;
DEFINE INDEX IF NOT EXISTS idx_shadow_divergence_app ON TABLE shadow_divergence FIELDS app, recorded_at;

DEFINE TABLE IF NOT EXISTS shadow_has_divergence TYPE RELATION IN shadow_run OUT shadow_divergence SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_shadow_has_divergence_edge ON TABLE shadow_has_divergence FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS shadow_targets TYPE RELATION IN shadow_divergence OUT title | episode SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_shadow_targets_edge ON TABLE shadow_targets FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS shadow_evaluated_release TYPE RELATION IN shadow_divergence OUT release SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_shadow_evaluated_release_edge ON TABLE shadow_evaluated_release FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS title_original_language SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS title_id ON TABLE title_original_language TYPE string;
DEFINE FIELD IF NOT EXISTS language ON TABLE title_original_language TYPE string;
DEFINE INDEX IF NOT EXISTS idx_title_original_language_title ON TABLE title_original_language FIELDS title_id UNIQUE;
