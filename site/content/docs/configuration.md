---
title: Configuration
description: Layered TOML, YAML, JSON, and environment configuration generated directly from rustarrr's JSON Schema.
---

`rustarrr` loads configuration with `schematic` from `--config <path>` (or `RUSTARRR_CONFIG`) and overlays environment variables on top. Invalid URLs, sockets, booleans, or unknown keys fail fast at startup, and secrets print as `[REDACTED]` in debug output.

Print the exact JSON Schema from any binary:

```sh
rustarrr --print-config-schema
```

## Minimal `rustarrr.toml`

```toml title="rustarrr.toml"
shadow_mode = false
api_token = "replace-with-secret-token"

[database]
path = "/data/rustarrr.db"

[import]
library_roots = ["/media/movies", "/media/tv"]
download_roots = ["/downloads"]
jellyfin_provider_id_tags = true

[jellyfin]
url = "http://jellyfin:8096"
api_key = "replace-with-jellyfin-key"

[metadata]
use_proxy = true

[downloads]
real_debrid_token = "replace-with-rd-token"
bittorrent_enabled = true

[daemon]
enable_scheduler = true
rss_interval_secs = 900
aired_check_interval_secs = 1800
```

## Schema reference

<!-- GENERATED:CONFIGURATION -->
