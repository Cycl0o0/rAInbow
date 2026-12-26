# How each CLI is run

rAInbow starts the five CLIs with arguments taken from their own documentation and reads their output in the format that documentation describes. This file lists every argument it sends and every field it reads, with the page each one comes from. The pages were last read on 2026-12-26.

A flag that is not listed here is not sent. Where a CLI documents nothing suitable, rAInbow sends nothing rather than guess; those cases are named below.

## Rules for all five

- A CLI is found by its name on `PATH` (`claude`, `codex`, `agy`, `grok`, `opencode`) and started directly with a list of arguments. There is no shell in between, and the prompt is one argument.
- Standard input is closed. Standard output and standard error are captured. Standard error is used only for the error message, cut to its last 800 characters.
- The working directory is checked first (see below) and is the same for the process and for the CLI's own directory flag.
- The CLI runs in a process group of its own. On timeout or cancellation the whole group is killed (`SIGKILL`), so that servers and test runners the agent started go with it, and rAInbow waits up to 5 seconds for it.
- The time limit is per turn: 600 seconds for `ask`, 900 for everything else, unless `--timeout` says otherwise.
- A turn fails when the CLI exits with a status other than 0, even if it printed a reply; the reply is kept as a diagnostic. A turn that exits 0 with no reply text fails as `empty_reply`.
- Output from an agent is data. It is stored and shown, never run.

The two permission modes translate as follows:

| | `--auto safe` (default) | `--auto full` |
|---|---|---|
| Claude Code | `--permission-mode acceptEdits` | `--dangerously-skip-permissions` |
| Codex | `--sandbox workspace-write` | `--dangerously-bypass-approvals-and-sandbox` |
| Antigravity | `--mode=accept-edits` | `--dangerously-skip-permissions` |
| Grok | nothing: its documented default is to ask | `--always-approve` |
| OpenCode | nothing | `--auto` |

A CLI that asks for permission in a run without a terminal cannot be answered, so in `safe` mode a Grok or OpenCode agent may stop at its first command. That is accepted over sending a flag nobody documented.

## Claude Code

Sources: [CLI reference](https://code.claude.com/docs/en/cli-reference), [headless mode](https://code.claude.com/docs/en/headless), [model configuration](https://code.claude.com/docs/en/model-config), [MCP](https://code.claude.com/docs/en/mcp), [cost tracking](https://code.claude.com/docs/en/agent-sdk/cost-tracking).

```
claude -p PROMPT --output-format json [--resume SESSION] [--model MODEL]
       (--permission-mode acceptEdits | --dangerously-skip-permissions) [extra flags]
```

Read from the JSON result: `result` (the reply), `session_id`, `is_error` with `errors` or `subtype` for the message, `total_cost_usd`, `usage.input_tokens` and `usage.output_tokens`, and from `modelUsage` the model that produced the most output, which is how rAInbow learns what Claude Code runs by default. If the output is not one object, the last line that is an object with `result` or `session_id` is used.

Models: any name `--model` accepts. Claude Code has no command that lists models, so `rainbow models` offers the documented aliases: `opus`, `sonnet`, `haiku`, `fable`, `best`, `opusplan`, `opus[1m]`, `sonnet[1m]`.

MCP: `claude mcp add rainbow -- rainbow mcp`.

## Codex

Sources: [command reference](https://learn.chatgpt.com/docs/developer-commands?surface=cli), [non-interactive mode](https://learn.chatgpt.com/docs/non-interactive-mode), and the [source](https://github.com/openai/codex) at `2c3aa99b` (`codex-rs/exec/src/cli.rs`, `codex-rs/exec/src/conversation_options.rs`, `codex-rs/cli/src/main.rs`, `codex-rs/cli/src/mcp_cmd.rs`).

```
codex -C DIR (--sandbox workspace-write | --dangerously-bypass-approvals-and-sandbox)
      exec --json -o FILE --skip-git-repo-check [-m MODEL] [extra flags]
      [resume SESSION] PROMPT
```

In Codex, `-p` selects a profile; it is never sent. The directory and sandbox flags go before `exec`, because that is where a resume takes them from. The prompt is positional and no separator is documented, so a prompt that begins with `-` is refused (`bad_pass`) instead of being sent.

`FILE` is a path with a random name in the temporary directory. Codex writes its last message there; rAInbow reads it if it is a regular file, and deletes it. The reply is that file's content, or else the last `agent_message` of the event stream. Also read from the stream: `thread.started` (`thread_id`, the session), `turn.completed` (`usage.input_tokens`, `usage.output_tokens`), and `turn.failed` or `error` (the message).

Models: `-m`. `codex debug models --bundled` prints the catalog shipped with the binary as JSON; entries with `visibility` `list` are offered, by `slug` and `display_name`.

MCP: `codex mcp add rainbow -- rainbow mcp`.

## Antigravity

Sources: [headless mode](https://antigravity.google/docs/cli/headless), [modes](https://antigravity.google/docs/cli/modes), [effort](https://antigravity.google/docs/cli/commands/effort), [models](https://antigravity.google/docs/models), [MCP](https://antigravity.google/docs/mcp).

```
agy -p PROMPT --output-format json --print-timeout SECONDSs [--model MODEL]
    (--mode=accept-edits | --dangerously-skip-permissions)
    [--conversation SESSION | --continue] [extra flags]
```

`--print-timeout` carries the same limit rAInbow enforces itself. `--continue` is sent only on a later turn of an agent whose earlier turn returned no conversation ID.

Read from the JSON result: `response`, `conversation_id`, `status` (anything but `SUCCESS` is a failure), `error`, `usage.input_tokens`, `usage.output_tokens`, `duration_seconds`.

Models: `--model`. `agy models` prints one model per line, the identifier first.

MCP: `agy mcp add rainbow -- rainbow mcp`.

## Grok

Sources: [headless scripting](https://docs.grok.com/build/cli/headless-scripting), [CLI reference](https://docs.grok.com/build/cli/reference), [MCP servers](https://docs.grok.com/build/features/mcp-servers).

```
grok --no-auto-update -p PROMPT --cwd DIR [--session-id UUID | --resume UUID]
     --output-format plain [-m MODEL] [--always-approve] [extra flags]
```

The reply is standard output as it is. The JSON output format exists, but its fields are not documented, so it is not used. Plain output carries no session ID either: rAInbow chooses a UUID before the first turn, passes it with `--session-id`, and resumes it with `--resume`.

Models: `-m`. `grok models` lists them.

MCP: `grok mcp add rainbow -- rainbow mcp`.

## OpenCode

Sources: [commands](https://opencode.ai/docs/cli/commands), [MCP servers](https://opencode.ai/docs/mcp-servers).

```
opencode run --format json [--auto] (--session SESSION | --archived) [--model PROVIDER/MODEL]
         [extra flags] PROMPT
```

`--archived` keeps a new session out of OpenCode's own session list. OpenCode has no directory flag on this page; the process directory is what it works in. As with Codex, a prompt that begins with `-` is refused.

The output is one JSON event per line. The page does not give the event schema. rAInbow reads `sessionID` from any event, the text of `text` events (`part.text`), and the message of `error` events, as observed in the output of current versions. If events arrive and none is a text event, the turn fails as `parse` instead of guessing at other fields.

Models: `--model`, as `provider/model`. `opencode models` prints one per line.

MCP: `opencode mcp add rainbow -- rainbow mcp`.

## Extra flags

`--pass KIND=FLAG` on the command line, `pass` in a team file and in the MCP tools hand one more argument to a CLI. Only these are accepted:

| CLI | flag | source |
|---|---|---|
| Claude Code | `--debug`, `--verbose` | CLI reference |
| Claude Code | `--max-budget-usd` and a positive number | CLI reference |
| Claude Code | `--append-system-prompt` and a text | CLI reference |
| Claude Code | `--effort` and `low`, `medium`, `high`, `xhigh`, `max` or `ultracode` | CLI reference |
| Codex | `--effort` and `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra` or `persistent` | `conversation_options.rs`, `protocol/src/openai_models.rs` |
| Antigravity | `--effort` and `low`, `medium`, `high`, `xhigh` or `max` | effort |
| Grok | `--disable-web-search`, `--no-plan`, `--no-subagents`, `--no-memory` | CLI reference |

A flag with a value is given as two `--pass` options, in order: `--pass claude=--effort --pass claude=high`. Everything after the first `=` is one argument, spaces included.

Everything else is refused with `bad_pass` before anything is started. That covers the flags rAInbow sets itself and every flag that would change the directory, the session, the output format, the sandbox, the permissions or the configuration (`--add-dir`, `--settings`, `-c`, `--mcp-config`, `--cwd`, `--worktree`, `--file` and the like). OpenCode has no accepted extra flag.

## Sessions

`ask --continue` goes on with the last conversation that `ask` had with that CLI in that directory. `ask --session ID` goes on with a named one, and only if rAInbow started that conversation in that directory itself; any other ID is refused as `unverified_session`. The reason is Codex, which reuses the directories a session was allowed to write to when it is resumed: a session from elsewhere could bring access with it that this run was not meant to have.

In a relay, each agent resumes the conversation its own previous turn started. A room member resumes the conversation recorded for its seat. Team tasks are single turns and resume nothing.

A relay takes at most one Antigravity agent (`too_many_agy`): if a turn returns no conversation ID, the next one falls back to `--continue`, the latest conversation in the directory, which two Antigravity agents would share. Rooms, councils and teams have no such limit, because they never use that fallback.

## The working directory

Before anything is started, the directory is made absolute, resolved through symbolic links, and refused if it is `/` (`risky_dir`, reason `root`) or the home directory (`home`), in either form and in both permission modes. A directory inside the home directory is fine. There is no option that turns this check off. If `HOME` is not set, only `/` is refused.

## The sign-off line

In a relay, an agent that considers the goal met ends its message with `<<RAINBOW_DONE>>`. The message counts as a sign-off when nothing but punctuation, spaces or symbols follows the last occurrence of that token. A token followed by words, as in "`<<RAINBOW_DONE>>` is not justified yet", does not count. The relay ends when `--agree` turns in a row are sign-offs; any other turn resets the count.

## What the agents are told

rAInbow puts a short frame around what you write. The exact texts are in `crates/types/src/prompts.rs`.

- `ask`, first turn of a conversation: one sentence saying that the agent shares the working directory and should answer directly, then your prompt. Later turns: your prompt as it is.
- Relay: the agent's name, the order of the team, its part in the mode (`pair`: peer, `force`: adversary, `review`: builder or reviewer), the goal, what to report, when to write the sign-off line, and what the previous agent said.
- Team task: the task's prompt, framed like an `ask`; with `handoff = true`, preceded by the replies of the tasks it depends on.
- Room: on a member's first turn, the room, its directory and topic, the other members, and the member's role and brief; on every turn, the messages it has not read yet, each with its author.
- Council: the instruction of the member's role, then the step: state your position, draft the proposal, vote and end with `VOTE: APPROVE` or `VOTE: REJECT`, revise, decide, carry out, or review and end with `VERDICT: PASS` or `VERDICT: FAIL`.

Text taken from another agent is cut to 120,000 bytes and marked as cut.
