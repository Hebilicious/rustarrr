---
title: Commands & API
description: Look up a terminal command, the matching MCP tool and its arguments.
---

Use `rustarrr find "Dune"` in your terminal or call `title.find` from an [MCP client](/guides/use-with-ai-agents/). For HTTP, send the same arguments as JSON to `POST /api/capabilities/{name}`.

```sh
curl -sS http://127.0.0.1:8080/api/capabilities/title.find \
  -H "Authorization: Bearer $RUSTARRR_TOKEN" \
  -H "Content-Type: application/json" -d '{"query":"Dune"}'
```

<!-- GENERATED:CAPABILITIES -->
