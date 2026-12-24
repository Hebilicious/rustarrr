# rustarrr

One headless Rust daemon replacing Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr.

Built natively on **SurrealDB 4.1** (`kv-surrealkv` embedded or server), **Rego** (`regorus`) for release scoring and lifecycle policies, **AcidCat** (`acid-cat-core`) for one typed catalog served over CLI, MCP, HTTP, and Cap'n Proto, **Cardigann v12** definitions fetched as data, **`mediaprobe`** (pure-Rust media probing), built-in **`librqbit`** + native **Real-Debrid** downloads, and Stremio addon stream discovery (`stream.find` and `title.find` `streamable`).

Configure Stremio addons in `[streams]` (`addon_urls`, `cache_ttl_secs`, `request_timeout_secs`, `max_concurrency`) or via `RUSTARRR_STREAM_ADDON_URLS` (whitespace-, JSON-array-, or scheme-delimited comma lists that preserve Torrentio path commas). See `catalog/rustarrr.config.schema.json` for the full config schema and [PRD.md](PRD.md) for product requirements, architectural decisions, quality bar, and milestones.
