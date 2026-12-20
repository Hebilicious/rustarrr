DEFINE TABLE IF NOT EXISTS event_counter SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS seq ON TABLE event_counter TYPE int DEFAULT 0;

DEFINE TABLE IF NOT EXISTS title SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS kind ON TABLE title TYPE string;
DEFINE FIELD IF NOT EXISTS name ON TABLE title TYPE string;
DEFINE FIELD IF NOT EXISTS sort_name ON TABLE title TYPE string;
DEFINE FIELD IF NOT EXISTS year ON TABLE title TYPE option<int>;
DEFINE FIELD IF NOT EXISTS aliases ON TABLE title TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS aliases.* ON TABLE title TYPE string;
DEFINE FIELD IF NOT EXISTS aliases_text ON TABLE title TYPE string VALUE array::join(aliases ?? [], ' ');
DEFINE FIELD IF NOT EXISTS external_ids ON TABLE title TYPE object FLEXIBLE DEFAULT {};
DEFINE FIELD IF NOT EXISTS monitored ON TABLE title TYPE bool DEFAULT true;
DEFINE FIELD IF NOT EXISTS profile_id ON TABLE title TYPE option<string>;
DEFINE FIELD IF NOT EXISTS root_path ON TABLE title TYPE option<string>;
DEFINE FIELD IF NOT EXISTS aired_episode_count ON TABLE title TYPE option<int>;
DEFINE FIELD IF NOT EXISTS added_at ON TABLE title TYPE datetime;

DEFINE TABLE IF NOT EXISTS season SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS title_id ON TABLE season TYPE string;
DEFINE FIELD IF NOT EXISTS season_number ON TABLE season TYPE int;
DEFINE FIELD IF NOT EXISTS monitored ON TABLE season TYPE bool DEFAULT true;
DEFINE INDEX IF NOT EXISTS idx_season_title_num ON TABLE season FIELDS title_id, season_number UNIQUE;

DEFINE TABLE IF NOT EXISTS episode SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS title_id ON TABLE episode TYPE string;
DEFINE FIELD IF NOT EXISTS season_number ON TABLE episode TYPE int;
DEFINE FIELD IF NOT EXISTS episode_number ON TABLE episode TYPE int;
DEFINE FIELD IF NOT EXISTS absolute_number ON TABLE episode TYPE option<int>;
DEFINE FIELD IF NOT EXISTS name ON TABLE episode TYPE option<string>;
DEFINE FIELD IF NOT EXISTS air_date ON TABLE episode TYPE option<string>;
DEFINE FIELD IF NOT EXISTS monitored ON TABLE episode TYPE bool DEFAULT true;
DEFINE FIELD IF NOT EXISTS canon_status ON TABLE episode TYPE string DEFAULT 'unknown';
DEFINE INDEX IF NOT EXISTS idx_episode_title_se ON TABLE episode FIELDS title_id, season_number, episode_number UNIQUE;

DEFINE TABLE IF NOT EXISTS release SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS guid ON TABLE release TYPE string;
DEFINE FIELD IF NOT EXISTS indexer_id ON TABLE release TYPE string;
DEFINE FIELD IF NOT EXISTS title ON TABLE release TYPE string;
DEFINE FIELD IF NOT EXISTS download_url ON TABLE release TYPE option<string>;
DEFINE FIELD IF NOT EXISTS magnet_uri ON TABLE release TYPE option<string>;
DEFINE FIELD IF NOT EXISTS info_hash ON TABLE release TYPE option<string>;
DEFINE FIELD IF NOT EXISTS size_bytes ON TABLE release TYPE option<int>;
DEFINE FIELD IF NOT EXISTS seeders ON TABLE release TYPE option<int>;
DEFINE FIELD IF NOT EXISTS leechers ON TABLE release TYPE option<int>;
DEFINE FIELD IF NOT EXISTS published_at ON TABLE release TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS categories ON TABLE release TYPE array<int> DEFAULT [];
DEFINE FIELD IF NOT EXISTS categories.* ON TABLE release TYPE int;
DEFINE FIELD IF NOT EXISTS parsed ON TABLE release TYPE option<object> FLEXIBLE;
DEFINE INDEX IF NOT EXISTS idx_release_indexer_guid ON TABLE release FIELDS indexer_id, guid UNIQUE;

DEFINE TABLE IF NOT EXISTS download SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS protocol ON TABLE download TYPE string;
DEFINE FIELD IF NOT EXISTS name ON TABLE download TYPE string;
DEFINE FIELD IF NOT EXISTS state ON TABLE download TYPE string;
DEFINE FIELD IF NOT EXISTS progress_bps ON TABLE download TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS total_bytes ON TABLE download TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS downloaded_bytes ON TABLE download TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS output_path ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS error ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS imported ON TABLE download TYPE bool DEFAULT false;
DEFINE FIELD IF NOT EXISTS external_id ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS orchestrator_state ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS failure_cause ON TABLE download TYPE option<object> FLEXIBLE;
DEFINE FIELD IF NOT EXISTS request ON TABLE download TYPE option<object> FLEXIBLE;
DEFINE FIELD IF NOT EXISTS rerouted_from ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS updated_at ON TABLE download TYPE datetime DEFAULT time::now();

DEFINE TABLE IF NOT EXISTS media_file SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS path ON TABLE media_file TYPE string;
DEFINE FIELD IF NOT EXISTS size_bytes ON TABLE media_file TYPE int;
DEFINE FIELD IF NOT EXISTS crc32 ON TABLE media_file TYPE option<int>;
DEFINE FIELD IF NOT EXISTS jellyfin_item_id ON TABLE media_file TYPE option<string>;
DEFINE FIELD IF NOT EXISTS probe ON TABLE media_file TYPE object FLEXIBLE DEFAULT {};
DEFINE FIELD IF NOT EXISTS required_subtitle_languages ON TABLE media_file TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS required_subtitle_languages.* ON TABLE media_file TYPE string;
DEFINE FIELD IF NOT EXISTS ready_emitted ON TABLE media_file TYPE bool DEFAULT false;
DEFINE FIELD IF NOT EXISTS imported_at ON TABLE media_file TYPE datetime;

DEFINE TABLE IF NOT EXISTS subtitle_file SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS media_file_id ON TABLE subtitle_file TYPE string;
DEFINE FIELD IF NOT EXISTS language ON TABLE subtitle_file TYPE string;
DEFINE FIELD IF NOT EXISTS path ON TABLE subtitle_file TYPE string;
DEFINE FIELD IF NOT EXISTS source ON TABLE subtitle_file TYPE string;
DEFINE FIELD IF NOT EXISTS verified ON TABLE subtitle_file TYPE bool DEFAULT false;
DEFINE FIELD IF NOT EXISTS synced ON TABLE subtitle_file TYPE bool DEFAULT false;
DEFINE INDEX IF NOT EXISTS idx_subtitle_media_lang ON TABLE subtitle_file FIELDS media_file_id, language UNIQUE;

DEFINE TABLE IF NOT EXISTS indexer SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS name ON TABLE indexer TYPE string;
DEFINE FIELD IF NOT EXISTS definition ON TABLE indexer TYPE string;
DEFINE FIELD IF NOT EXISTS enabled ON TABLE indexer TYPE bool DEFAULT true;
DEFINE FIELD IF NOT EXISTS priority ON TABLE indexer TYPE int DEFAULT 25;
DEFINE FIELD IF NOT EXISTS settings ON TABLE indexer TYPE object FLEXIBLE DEFAULT {};
DEFINE FIELD IF NOT EXISTS backoff_until ON TABLE indexer TYPE option<datetime>;
DEFINE FIELD IF NOT EXISTS last_error ON TABLE indexer TYPE option<string>;

DEFINE TABLE IF NOT EXISTS profile SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS name ON TABLE profile TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON TABLE profile TYPE string;
DEFINE FIELD IF NOT EXISTS cutoff_score ON TABLE profile TYPE int DEFAULT 0;
DEFINE FIELD IF NOT EXISTS upgrade_allowed ON TABLE profile TYPE bool DEFAULT true;
DEFINE FIELD IF NOT EXISTS required_subtitle_languages ON TABLE profile TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS required_subtitle_languages.* ON TABLE profile TYPE string;
DEFINE FIELD IF NOT EXISTS config ON TABLE profile TYPE object FLEXIBLE DEFAULT {};

DEFINE TABLE IF NOT EXISTS rule_pack SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS name ON TABLE rule_pack TYPE string;
DEFINE FIELD IF NOT EXISTS version ON TABLE rule_pack TYPE string;
DEFINE FIELD IF NOT EXISTS enabled ON TABLE rule_pack TYPE bool DEFAULT true;
DEFINE FIELD IF NOT EXISTS rego_source ON TABLE rule_pack TYPE string;
DEFINE FIELD IF NOT EXISTS updated_at ON TABLE rule_pack TYPE datetime DEFAULT time::now();

DEFINE TABLE IF NOT EXISTS event_log SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS seq ON TABLE event_log TYPE int;
DEFINE FIELD IF NOT EXISTS event_type ON TABLE event_log TYPE string;
DEFINE FIELD IF NOT EXISTS entity_id ON TABLE event_log TYPE option<string>;
DEFINE FIELD IF NOT EXISTS payload ON TABLE event_log TYPE object FLEXIBLE DEFAULT {};
DEFINE FIELD IF NOT EXISTS occurred_at ON TABLE event_log TYPE datetime DEFAULT time::now();
DEFINE INDEX IF NOT EXISTS idx_event_log_seq ON TABLE event_log FIELDS seq UNIQUE;
DEFINE INDEX IF NOT EXISTS idx_event_log_type_seq ON TABLE event_log FIELDS event_type, seq;

DEFINE TABLE IF NOT EXISTS has_season TYPE RELATION IN title OUT season SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_has_season_edge ON TABLE has_season FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS has_episode TYPE RELATION IN season OUT episode SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_has_episode_edge ON TABLE has_episode FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS backed_by TYPE RELATION IN title | episode OUT media_file SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_backed_by_edge ON TABLE backed_by FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS has_subtitle TYPE RELATION IN media_file OUT subtitle_file SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_has_subtitle_edge ON TABLE has_subtitle FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS evaluated_for TYPE RELATION IN release OUT title | episode SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS accepted ON TABLE evaluated_for TYPE bool;
DEFINE FIELD IF NOT EXISTS score ON TABLE evaluated_for TYPE int;
DEFINE FIELD IF NOT EXISTS matched_rules ON TABLE evaluated_for TYPE array<object> DEFAULT [];
DEFINE FIELD IF NOT EXISTS matched_rules.* ON TABLE evaluated_for TYPE object;
DEFINE FIELD IF NOT EXISTS matched_rules.*.rule_name ON TABLE evaluated_for TYPE string;
DEFINE FIELD IF NOT EXISTS matched_rules.*.score ON TABLE evaluated_for TYPE int;
DEFINE FIELD IF NOT EXISTS rejections ON TABLE evaluated_for TYPE array<string> DEFAULT [];
DEFINE FIELD IF NOT EXISTS rejections.* ON TABLE evaluated_for TYPE string;
DEFINE FIELD IF NOT EXISTS evaluated_at ON TABLE evaluated_for TYPE datetime DEFAULT time::now();
DEFINE INDEX IF NOT EXISTS idx_evaluated_for_edge ON TABLE evaluated_for FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS grabbed_as TYPE RELATION IN release OUT download SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS grabbed_at ON TABLE grabbed_as TYPE datetime DEFAULT time::now();
DEFINE INDEX IF NOT EXISTS idx_grabbed_as_edge ON TABLE grabbed_as FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS grabbed_for TYPE RELATION IN download OUT title | episode SCHEMAFULL;
DEFINE INDEX IF NOT EXISTS idx_grabbed_for_edge ON TABLE grabbed_for FIELDS in, out UNIQUE;

DEFINE TABLE IF NOT EXISTS imported_as TYPE RELATION IN download OUT media_file SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS imported_at ON TABLE imported_as TYPE datetime DEFAULT time::now();
DEFINE INDEX IF NOT EXISTS idx_imported_as_edge ON TABLE imported_as FIELDS in, out UNIQUE;

DEFINE ANALYZER IF NOT EXISTS title_search
    TOKENIZERS blank, class, punct
    FILTERS lowercase, ascii;

DEFINE INDEX IF NOT EXISTS idx_title_name_fts ON TABLE title FIELDS name FULLTEXT ANALYZER title_search BM25;
DEFINE INDEX IF NOT EXISTS idx_title_aliases_fts ON TABLE title FIELDS aliases_text FULLTEXT ANALYZER title_search BM25;

DEFINE EVENT OVERWRITE subtitle_readiness ON TABLE subtitle_file
    WHEN ($event = 'CREATE' OR $event = 'UPDATE') AND $after.verified = true
    THEN {
        LET $mf_id = type::record('media_file', $after.media_file_id);
        LET $mf = (SELECT * FROM ONLY $mf_id);
        IF $mf != NONE AND $mf.ready_emitted = false AND array::len($mf.required_subtitle_languages) > 0 {
            LET $verified_langs = (
                SELECT VALUE language FROM subtitle_file
                WHERE media_file_id = $after.media_file_id AND verified = true
            );
            LET $missing = array::complement($mf.required_subtitle_languages, $verified_langs);
            IF array::len($missing) = 0 {
                LET $claimed = (
                    UPDATE $mf_id SET ready_emitted = true
                    WHERE ready_emitted = false
                    RETURN AFTER
                );
                IF array::len($claimed) > 0 {
                    LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER);
                    CREATE event_log SET
                        seq = $counter.seq,
                        event_type = 'library.ready',
                        entity_id = $after.media_file_id,
                        payload = {
                            media_file_id: $after.media_file_id,
                            path: $mf.path,
                            languages: $mf.required_subtitle_languages
                        },
                        occurred_at = time::now();
                };
            };
        };
    };
