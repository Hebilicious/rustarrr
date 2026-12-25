---
title: Configuration
description: Set your media folders, choose a download client and connect other services.
---

## Minimal setup

Save this as `rustarrr.toml`. Use paths the server can write to. Inside Docker, use the paths inside the container.

```toml title="rustarrr.toml"
[database]
path = "./rustarrr.db" # Keep the library between restarts

[import]
download_roots = ["/downloads"] # Files arrive here
library_roots = ["/media"]      # Your player reads here

[metadata]
use_proxy = true # Search for titles without your own metadata keys

[downloads]
bittorrent_enabled = true
```

Set `RUSTARRR_API_TOKEN` in the environment and start the server with this file.

```sh
rustarrr --config rustarrr.toml serve --host 127.0.0.1 --port 8080
```

## Settings

You can also point `RUSTARRR_CONFIG` at a TOML, YAML or JSON file. Environment variables override file settings. To see the schema for your installation, run `rustarrr --print-config-schema`.

<!-- GENERATED:CONFIGURATION -->
