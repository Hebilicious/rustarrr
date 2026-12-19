# rustarrr

One headless Rust daemon replacing Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr.

Built natively on **SurrealDB 4.1** (`kv-surrealkv` embedded or server), **Rego** (`regorus`) for release scoring and lifecycle policies, **AcidCat** (`acid-cat-core`) for one typed catalog served over CLI, MCP, HTTP, and Cap'n Proto, **Cardigann v12** definitions fetched as data, **`mediaprobe`** (pure-Rust media probing), and built-in **`librqbit`** + native **Real-Debrid** downloads.

See [PRD.md](PRD.md) for product requirements, architectural decisions, quality bar, and milestones.
