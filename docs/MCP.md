# The MCP server

`rainbow mcp` serves the Model Context Protocol on standard input and output. A client that starts it gets tools for everything rAInbow does, so an agent can ask another agent, call a council or look at a run without leaving its session.

## Registering it

`rainbow print-mcp --client all` prints the command for each client and the configuration to add by hand instead. rAInbow never writes a client's configuration itself.

| client | command | where it is stored |
|---|---|---|
| Claude Code | `claude mcp add rainbow -- rainbow mcp` | the current project; `--scope user` for all, `--scope project` for `.mcp.json` |
| Codex | `codex mcp add rainbow -- rainbow mcp` | `~/.codex/config.toml` |
| Antigravity | `agy mcp add rainbow -- rainbow mcp` | `~/.gemini/config/mcp_config.json` |
| Grok | `grok mcp add rainbow -- rainbow mcp` | `~/.grok/config.toml`; `--scope project` for `.grok/config.toml` |
| OpenCode | `opencode mcp add rainbow -- rainbow mcp` | the project; `--global` for all |

`rainbow print-mcp` alone prints the plain `{"mcpServers": ...}` JSON that most other clients accept. If a client cannot find the binary, give it the absolute path.

The server works in the directory the client starts it in. Tools that run agents take `cwd` to work somewhere else.

## Tools

One agent:

| tool | what it does |
|---|---|
| `ask_claude`, `ask_codex`, `ask_agy`, `ask_grok`, `ask_opencode` | One question to one agent. `model` picks the model, `continue` goes on with the last conversation in the directory, `session` with a named one. |

Each of these tools carries the model it runs in its title, as in `Ask Codex (ChatGPT, GPT-6.2 Sol)`, so a client that shows titles shows what an ask will run on.

Several agents:

| tool | what it does |
|---|---|
| `rainbow_relay` | Agents take turns on a goal until they sign off. `agents` is a list of `"claude"`, `"reviewer:codex=gpt-6.2-sol"` or `{"kind", "name", "model"}`. |
| `team_run`, `team_check` | Run a team file, given by `path` or as `toml`; or only work out its plan. |
| `council_run`, `council_check`, `council_roles` | Put a motion to a council; work out who would sit; list the roles and line-ups. |
| `room_create`, `room_list`, `room_show`, `room_say` | Rooms: create, list, read, speak. `room_say` takes `mode` `round`, `relay` or `council`. |
| `room_invite`, `room_dismiss`, `room_set_member`, `room_update`, `room_delete` | Seat and unseat members, change a member's model, role or brief, change the topic, close, reopen, delete. |

Runs and setup:

| tool | what it does |
|---|---|
| `run_list`, `run_status`, `run_logs`, `run_wait`, `run_cancel` | List runs, read one with its tasks, read its events from a cursor, wait for it, stop it. |
| `list_ais`, `doctor` | The installed CLIs and their models; a check of the installation. |
| `list_models`, `discover_models`, `set_default_model`, `add_model`, `remove_model` | The models known for each CLI and the default for each. |

The schemas, with every parameter described, come with `tools/list`.

## Waiting or not

A tool that runs agents takes `wait`. With `wait: true` the call returns when the work is done, with the result. With `wait: false` it returns `{"run_id", "status": "running"}` at once, and the work goes on in the server; `run_wait`, `run_status` and `run_logs` follow it and `run_cancel` stops it. Asks, relays, rooms and councils wait unless told otherwise. `team_run` returns at once unless told to wait.

While a call waits, the server sends `notifications/progress` to a client that passed a `progressToken`: who is working, who replied, how a vote went.

A client that gives up on a call sends `notifications/cancelled`; the agents of that call are stopped, and no answer is sent for it. When the client closes the connection, the server stops every run it started, waits for the agents to exit and leaves. A run that should outlive the session is one to start from a terminal.

## Results and errors

A tool result is JSON: as text, and as `structuredContent` when it is an object (from `2026-07-28` on, always). A tool that fails returns `isError: true` and `{"ok": false, "error": {"code", "message"}}`; the codes are the ones the command line uses, such as `not_found`, `agent_missing`, `risky_dir`, `busy` and `cancelled`. Asking for a tool that does not exist is a protocol error (`-32602`).

## Protocol revisions

The server speaks two generations of the protocol and tells them apart by the first message of the client:

- `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05`: the client sends `initialize`, and gets the revision it asked for, or `2025-11-25` if it asked for one the server does not know. Batches of messages in one array are answered in one array.
- `2026-07-28`: there is no handshake. Every request names its revision and the client's capabilities in `_meta`, `server/discover` describes the server, and results carry `resultType`. A request for a revision the server does not speak is answered with error `-32022` and the list of the ones it does.

The transport is one JSON message per line. A line that is not valid JSON, or longer than 16 MiB, is answered with a parse error.

The server offers tools only: no prompts, no resources, and it asks the client for nothing (no sampling, no elicitation).
