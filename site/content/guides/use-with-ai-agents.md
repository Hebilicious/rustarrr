---
title: Use rustarrr with AI agents
description: Connect Claude Desktop, Claude Code, Codex or Cursor over MCP to search, inspect and manage your library in plain language.
---

## 1. Connect your MCP client

### Claude Desktop, Claude Code or Cursor (stdio)

Install the [CLI](/guides/#1-start-the-server) where your assistant runs, then add this entry to your MCP client configuration. Keep the file private and leave `RUSTARRR_DB_PATH` unset so the client forwards calls to the running server:

```json title="MCP configuration"
{
  "mcpServers": {
    "rustarrr": {
      "command": "rustarrr",
      "args": ["mcp"],
      "env": {
        "RUSTARRR_URL": "http://127.0.0.1:8080/api",
        "RUSTARRR_TOKEN": "YOUR_SERVER_TOKEN"
      }
    }
  }
}
```

### Codex and Streamable HTTP clients

For Codex, export `RUSTARRR_TOKEN` in the shell that starts Codex and add this to your user configuration:

```toml title="Codex config.toml"
[mcp_servers.rustarrr]
url = "http://127.0.0.1:8080/mcp"
bearer_token_env_var = "RUSTARRR_TOKEN"
```

In Claude Code, the equivalent HTTP configuration is:

```json title=".mcp.json"
{
  "mcpServers": {
    "rustarrr": {
      "type": "http",
      "url": "http://127.0.0.1:8080/mcp",
      "headers": { "Authorization": "Bearer ${RUSTARRR_TOKEN}" }
    }
  }
}
```

## 2. Verify connectivity

Restart your client and ask it to run `health.get` and `indexer.list` to confirm the server is healthy and your indexers are configured.

## 3. Try real prompts

> Find Dune from 2021, add it unmonitored and show me the top three 1080p releases with file sizes. Ask before downloading.

> Check my library for episodes missing English subtitles. Show me which files have an embedded track.

> Follow One Piece with the native anime profile. Tell me when the next episode airs.

The [Commands & API reference](/reference/) lists all 29 tools, including `title.find`, `library.add`, `download.releases` and `stream.find`. Because the server token can also authorize deletions, review any proposed destructive tool call before approving it.
