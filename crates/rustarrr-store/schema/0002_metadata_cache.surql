DEFINE TABLE IF NOT EXISTS metadata_cache SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS namespace ON TABLE metadata_cache TYPE string;
DEFINE FIELD IF NOT EXISTS cache_key ON TABLE metadata_cache TYPE string;
DEFINE FIELD IF NOT EXISTS payload ON TABLE metadata_cache TYPE string;
DEFINE FIELD IF NOT EXISTS cached_at ON TABLE metadata_cache TYPE datetime;
DEFINE FIELD IF NOT EXISTS expires_at ON TABLE metadata_cache TYPE datetime;
DEFINE INDEX IF NOT EXISTS idx_metadata_cache_ns_key ON TABLE metadata_cache FIELDS namespace, cache_key UNIQUE;
DEFINE INDEX IF NOT EXISTS idx_metadata_cache_expires ON TABLE metadata_cache FIELDS expires_at;
