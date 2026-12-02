# App integrations

[简体中文](app-integrations.zh-CN.md)

Open **Settings → App integrations**, then choose **Add integration** beside a detected application. A green dot and **Configured** mean the configuration has been written, not that the other application has established a live connection. Restart the target application or reload its MCP servers, and accept any tool approval it requires. Use the **Configured** menu to remove the integration.

Choose **Settings → App integrations → Terminal and agent tools → Set up**. Glim configures your shell PATH and installs its skill for detected compatible agents. Open a new terminal or agent session to use it.

Run `glim --help` for the installed build’s commands. The bundled [Glim skill](../skills/glim/SKILL.md) describes common commands and their outputs.

Skill setup supports Codex, Claude Code, Gemini CLI, GitHub Copilot (including VS Code), OpenCode and Cursor. Glim preserves conflicting files. Resolve the conflict and run setup again. Claude Desktop can use the MCP integration below.

| Client | User-level destination | Usage |
| --- | --- | --- |
| Codex | `~/.codex/config.toml`, detected `~/.codex-*` homes, `CODEX_HOME`, or a selected configuration folder | Adds Glim to **Open in** for local and SSH paths and makes it the default. |
| Claude Desktop | `~/Library/Application Support/Claude/claude_desktop_config.json` | Ask to open a local file or folder in Glim. |
| Claude Code | `~/.claude.json` or `$CLAUDE_CONFIG_DIR/.claude.json` | Same local tool. |
| Cursor | `~/.cursor/mcp.json` | Same local tool. |
| Gemini CLI | `~/.gemini/settings.json` | Same local tool. |
| GitHub Copilot | `$COPILOT_HOME/mcp-config.json` or `~/.copilot/mcp-config.json` | Copilot CLI and VS Code's Copilot harness. |
| GitHub Copilot · VS Code | `~/Library/Application Support/Code/User/mcp.json` | VS Code's Local harness / compatible older versions. |
| OpenCode | `$OPENCODE_CONFIG`, or `~/.config/opencode/opencode.jsonc` / `opencode.json` | Same local tool; uses OpenCode's `mcp` object and local command array. |

**Add configuration…** offers every supported client, then accepts a configuration file or folder. Selection adds an entry to the list; it does not modify that application's configuration until you choose **Add integration**.

For Codex, adding the integration sets `desktop.open-in-target-preferences.global` and any existing `perPath` choices to `custom:glim` in the same operation. This applies to the selected instance, including projects with a saved editor choice, without changing macOS file associations. There is no separate default-setting action or status. Discovery only reads configuration, so it preserves editor choices made later in Codex. Removing the integration clears only preferences still pointing to Glim; it leaves subsequent editor choices intact and lets Codex choose its fallback. Restart Codex to load externally edited settings. The configured status confirms the saved entry, not that the running client has loaded its menu.

Discovery runs when opening Settings, returning to its window, or using Refresh. It examines recognized tool directories in the home directory, `~/.config`, and `~/Library/Application Support`, including suffix-named homes, account-manager folders and VS Code profiles up to three directory levels below each recognized root. It skips sessions, caches, projects and extension/plugin data. Configurations are deduplicated by tool and canonical file path, so multiple windows or application copies sharing one file have one entry. Multiple configurations of the same tool show their directory beneath the name.

Application discovery checks bundle identifiers under `/Applications` and `~/Applications`, including one level of grouping folders, so renaming a supported app does not hide it. It also checks the current environment, launchd environment and application `LSEnvironment` for documented configuration overrides such as `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `COPILOT_HOME`, `OPENCODE_CONFIG`, `OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME`. It does not execute launcher scripts, inspect process secrets or scan the entire disk. A configuration hidden in an arbitrary script or unrelated location can still be added manually.

Codex uses `glim --open-from-codex` with `input = "json_stdin"` and `supports_ssh = true`. SSH requests carry the connection and remote workspace/file paths; Glim reuses matching SSH connections and workspaces, then opens the requested file through its existing SFTP reader. Host aliases use the local OpenSSH configuration. Connection failures appear in the workspace's existing error state. Glim does not execute Codex's terminal command or copy private keys. On startup, Glim upgrades recognized older local-only Codex handlers with the usual backup and conflict checks, preserving all default-editor preferences. Restart each affected Codex instance to reload the handler.

Project-specific settings, application policies and client version differences can override a user-level entry. Browser-only services and non-SSH cloud environments are unsupported. Other clients' MCP integrations accept local paths only.

The MCP command is the installed `Glim.app/Contents/MacOS/glim --mcp`; no Node.js, Python, network listener or always-running service is installed. The `open_in_glim` tool accepts one absolute local path. A successful tool result confirms handoff to macOS, not completion of document rendering. It does not upload or return document contents.

Glim backs up existing configurations privately under `~/Library/Application Support/Glim/Integrations/Backups`, retaining the latest two copies per file. Removal deletes the recognized Glim entry and its Codex default references, leaving other integrations and settings intact. Existing malformed configurations or conflicting `glim` entries are left untouched; use the row's Finder action to inspect them, then refresh.

<a id="cursor-mcp"></a>

## Cursor MCP

For manual setup, merge the following `glim` entry into `mcpServers` in `~/.cursor/mcp.json`, then reload MCP servers in Cursor.

```json
{
  "mcpServers": {
    "glim": {
      "command": "/Applications/Glim.app/Contents/Resources/glim",
      "args": [
        "mcp"
      ]
    }
  }
}
```

Pass an absolute local file or folder path to `open_in_glim`. To export Markdown, ask Cursor to run `glim pdf README.md report.pdf` in its terminal.

## Client references

- [Codex custom file handlers](https://learn.chatgpt.com/docs/config-file/config-advanced#add-custom-file-handlers)
- [Claude Desktop local servers](https://modelcontextprotocol.io/docs/develop/connect-local-servers)
- [Claude Code MCP](https://code.claude.com/docs/en/mcp)
- [Cursor MCP](https://cursor.com/docs/mcp)
- [Gemini CLI MCP](https://geminicli.com/docs/tools/mcp-server/)
- [GitHub Copilot CLI MCP](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers)
- [VS Code MCP destinations](https://code.visualstudio.com/docs/copilot/customization/mcp-servers)
- [OpenCode MCP](https://opencode.ai/docs/mcp-servers/) and [configuration scopes](https://opencode.ai/docs/config/)
