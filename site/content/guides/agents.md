---
title: AI agents (MCP)
description: Connect your assistant to the running server and ask for a movie in plain language.
---

## Claude Desktop, Claude Code or Cursor

Install the [CLI](/guides/#or-run-from-source) where your assistant runs. Add this entry to your client's MCP JSON configuration. Use an absolute path for `command` if the app can't find `rustarrr`. Keep the configuration private and replace the placeholder with the server's API token.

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

The client starts `rustarrr mcp` over standard input and output. The URL forwards calls to the server that owns your library. Keep `RUSTARRR_DB_PATH` unset in the client.

## Codex and HTTP clients

For Codex, export `RUSTARRR_TOKEN` in the shell that starts Codex and add this to your user configuration.

```toml title="Codex config.toml"
[mcp_servers.rustarrr]
url = "http://127.0.0.1:8080/mcp"
bearer_token_env_var = "RUSTARRR_TOKEN"
```

Any client with Streamable HTTP support can send `POST /mcp` with a bearer token. In Claude Code, the equivalent HTTP configuration is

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

## Try a request

Restart your client. Ask it to call `health.get`, then try one of these prompts.

> Find Dune from 2021, add it unmonitored and show me the top three 1080p releases with file sizes. Ask before downloading.

> Check my library for episodes missing English subtitles. Show me which files have an embedded track.

> Follow One Piece with the native anime profile. Tell me when the next episode airs.

The [reference](/reference/) lists the exact tool names, including `title.find`, `library.add` and `stream.find`. The server token can authorize deletions. Review the proposed tool call before approving one.
