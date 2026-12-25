`rustarrr` replaces Radarr, Sonarr, Prowlarr, Bazarr, rdt-client, and Seerr with one headless Rust daemon. It stores library state and lineage in embedded SurrealDB 4.1 (`surrealkv://`), evaluates release scoring in Rego (`regorus`), and serves one AcidCat catalog over CLI, MCP, HTTP, and Cap'n Proto. Jellyfin stays the player.

## Measured on Raspberry Pi 5

- **64.3 MiB** live daemon RSS (`65.3 MiB` peak `VmHWM` during a 6-indexer shadow sync in `5.27 s`) compared to ~940 MiB across 5 legacy `*arr` apps excluding PostgreSQL.
- **<= 0.53 s** warm start to listening.
- **0.60 MB/day** kernel block-I/O writes in a 5-day `store_bench` run on a 30-day seeded database (`36.62 MiB` idle RSS).
- **30 capabilities** (28 remote over CLI, MCP, HTTP, and Cap'n Proto plus `daemon.serve` and `daemon.mcp` on the CLI) and **8 `LIVE SELECT` events**.

## Start with Docker

```sh
docker run --rm -p 8080:8080 \
  -v rustarrr-data:/data \
  -e RUSTARRR_API_TOKEN=change-me \
  ghcr.io/hebilicious/rustarrr:latest
```
