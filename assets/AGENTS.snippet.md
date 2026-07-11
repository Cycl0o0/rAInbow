<!-- BEGIN rainbow-code -->
## Collaborating with other AI agents (rAInbow-Code)

You can consult or delegate to other AI coding agents (Claude Code, Grok, Antigravity,
and — for non-Codex hosts — Codex) that operate on THIS same working directory.

**If the `rainbow` MCP server is configured** (Codex/Grok), you have these tools:
- `ask_claude`, `ask_grok`, `ask_agy`, `ask_codex` — delegate one turn to that model and
  get its answer + a `session` id to continue. Args: `prompt` (required), `cwd`,
  `session`, `auto` (`full`|`safe`), `model`, `timeout`.
- `rainbow_relay` — run a full multi-agent collaboration (`goal`, `agents`, `mode`,
  `rounds`, `cwd`).
- `list_ais` — see which models are installed.

**If MCP is not available** (e.g. Antigravity), shell out instead — you may run:
- `rainbow ask claude "<prompt>" -C <dir>` — get Claude's answer (add `--safe` for a
  read-only review).
- `rainbow ask grok "<prompt>" -C <dir>`, `rainbow ask codex "…"`, etc.
- `rainbow relay -a claude,codex "<goal>" -C <dir>` — launch a full collaboration.

### When to reach for another model
- You're stuck or uncertain → get a second model's opinion before committing.
- Before finalizing a non-trivial change → ask another model to review the diff and list
  concrete bugs; address anything that survives a sanity check.
- A subtask fits another model better → delegate it, then verify its output yourself.

Delegated turns run with `--auto full` by default (they can edit files and run commands
in this directory). Use `--safe` / `auto:"safe"` for read-only reviews. Don't call
yourself in a loop.
<!-- END rainbow-code -->
