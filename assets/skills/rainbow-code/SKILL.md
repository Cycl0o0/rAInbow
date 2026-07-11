---
name: rainbow-code
description: >-
  Consult, delegate to, or collaborate with OTHER AI coding agents (OpenAI Codex,
  Grok, Antigravity/Gemini) from inside Claude Code, via the rainbow-code MCP server.
  Use when the user wants a second model's implementation, review, or opinion; a
  cross-model sanity check or tie-break; or a full multi-agent collaboration where
  several AIs take turns and challenge each other on one shared codebase. Triggers:
  "ask codex", "what does grok think", "get a second opinion", "have another model
  review this", "cross-check with", "make them collaborate/debate", "rainbow relay".
---

# rAInbow-Code: driving other AI agents from Claude Code

The `rainbow-code` MCP server exposes the other installed AI coding CLIs as tools, so
Claude Code can hand work to a different model, get an independent review, or launch a
whole multi-agent session — all operating on the **same working directory** you're in.

## Tools (available when the `rainbow` MCP server is registered)

- `ask_codex`, `ask_grok`, `ask_agy` (and `ask_claude`) — delegate ONE turn to that
  model. It reads/edits files in `cwd` and returns its answer plus a `session` id.
  Pass that `session` back to continue the same conversation (multi-turn).
    - args: `prompt` (required), `cwd`, `session`, `continue` (agy only), `auto`
      (`full`|`safe`), `model`, `timeout`.
- `rainbow_relay` — run a full collaboration: N agents take turns in one dir, keep
  their own memory, see each other's edits, and challenge each other until done.
    - args: `goal` (required), `agents` (e.g. `["claude","codex","grok"]`), `mode`
      (`pair`|`force`|`review`), `rounds`, `agree`, `cwd`, `auto`, `timeout`.
- `list_ais` — see which models are installed.

If the MCP tools aren't present, the same thing works by shelling out:
`rainbow ask codex "…" -C <dir>` or `rainbow relay -a claude,codex "…" -C <dir>`.

## When to use what

| You want… | Do this |
|---|---|
| A second model's take / tie-break | `ask_codex` or `ask_grok` with a focused `prompt` |
| An independent review of your diff | `ask_codex` "Review the changes in <dir>, list concrete bugs" |
| Another model to implement a piece | `ask_grok` "Implement X in <dir>", then you integrate/verify |
| A back-and-forth with one model | `ask_*`, then re-call with the returned `session` |
| Multiple models to grind on a hard task | `rainbow_relay` with `mode:"force"` |
| Build + adversarial review loop | `rainbow_relay` `mode:"review"`, agents `["claude","codex"]` |

## Combining with Claude Code Workflows / subagents (fan-out)

The real power is **parallel consultation**: get several models' answers at once, then
synthesize. Two ways:

1. **Parallel tool calls** — in a single message, call `ask_codex` and `ask_grok`
   together (independent calls run concurrently), then compare and merge the results
   yourself. Good for "get 2-3 independent implementations/opinions and pick the best."

2. **A Workflow** (when the user opted into orchestration) — pipeline over the external
   models, e.g. fan out a review across `ask_codex` + `ask_grok`, dedupe, then have
   `ask_codex` adversarially verify Grok's findings and vice-versa. Sketch:

   ```js
   const models = ["codex", "grok"]
   const reviews = await parallel(models.map(m => () =>
     callMCP(`ask_${m}`, { prompt: `Review the diff in ${dir}; list concrete bugs.`, cwd: dir })))
   // cross-verify: each model checks the other's findings, then you synthesize.
   ```

3. **Bridge subagents** — `@codex`, `@grok`, `@antigravity` subagents (installed by
   `rainbow install`) are thin proxies: delegate to one with the Task tool and it
   forwards to the real model and returns its answer. Handy for "have the Codex agent
   take this sub-task while I keep working."

## Cross-model review pattern (recommended default)

1. You implement the change.
2. `ask_codex` and `ask_grok` **in parallel** to review it (give each the file paths).
3. Collect their findings; for anything non-obvious, ask the *other* model to confirm
   or refute it (adversarial cross-check) before you act.
4. Apply only the findings that survive. Report which model caught what.

## Autonomy & safety

`auto:"full"` (default) lets the delegated model run shell commands without asking — it
can edit files and run tests in `cwd`. Use a directory the user can `git reset`. Prefer
`auto:"safe"` for read-only reviews or when you don't want side effects. Don't have a
model call itself (e.g. Claude calling `ask_claude`) in a loop.

## Notes

- Every `ask_*` / relay operates in a real directory — pass `cwd` explicitly when the
  work isn't in the server's launch directory.
- `agy` (Antigravity) continuity uses `continue:true` (most-recent session), not a
  `session` id.
- Delegated turns cost tokens on the *other* provider's account. Batch focused prompts;
  don't fan out to every model for trivial questions.
