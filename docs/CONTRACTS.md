# Invocation contracts — rAInbow

Project name: **rAInbow** (instruction from Deku, 2026-12-26). The "Code" suffix is gone. The binary stays `rainbow` (criterion c1). This file fixes the argv, the parsers and the process rules. No flag missing from the lines below may be sent.

Go source read in `upstream/` at commit `6166d65bd31623dfd02aa241f84c8ac489ce4a43` (`main`, author `Cycl0o0 <contact@cyclooo.fr>`, message "Fix false convergence + guard against running in $HOME"). Files: `runner/runner.go`, `runner/runner_test.go`, `main.go`, `mcp.go`, `install.go`, `assets/`. The mission sandbox forbids a directory named `.git`: the tree is extracted with `git archive`, the bare history sits next to it, push URL disabled. Docs checked on 2026-12-26.

Legend:

- **verified**: read at the cited URL that day. It may be sent.
- **from Go, not reconfirmed**: present in `runner.go`, missing from the pages opened. **Do not send it.**
- **observed, not reconfirmed**: seen in an issue or an example, not in the December 2026 reference page. The parser may read it, and must not fail if the key is missing.

No flag is made up. An unlisted flag is a contract error.

## 1. Common rules

The adapter builds a `Vec<String>` and runs `Command::new(bin).args(args)`. Never `sh`, `bash`, `cmd`, `std::process::Command` with a single string, or `shell: true`.

- `bin` is the bare name: `claude`, `codex`, `agy`, `grok`, `opencode`. It is resolved through `PATH` (`std::env::split_paths`), without running the binary to detect it.
- The prompt is an argv element, never interpolated into a shell.
- Child stdin = `/dev/null` (`Stdio::null()`). Do not inherit stdin (the child would block). Do not pass `-` to Codex: the docs say `-` reads the prompt from stdin (`https://learn.chatgpt.com/docs/developer-commands?surface=cli`, `PROMPT` flag).
- stdout and stderr are captured in memory. stderr is not executed. It is used for the error message, truncated to 800 characters, ANSI removed.
- Before any spawn, `check_work_dir` (section 9). The home directory and `/` are refused, whatever `auto` is. No bypass. The child's cwd is the canonical path returned.
- Process group: before `exec`, `setpgid(0, 0)` (`CommandExt::process_group(0)`). On timeout or cancellation: `kill(-pid, SIGKILL)`, then wait at most 5 s. No lone `SIGTERM`: the criterion requires SIGKILL of the group, to kill the servers and runners started by the agent.
- Timeout: wall clock, per turn. Default 900 s if the value is < 1. CLI ask: default 600 s (Go). CLI relay and MCP relay: 900 s. MCP ask: 600 s.
- `--pass`: section 8. A token is only added after `validate_pass`. A token outside the list is `bad_pass`, not an argv.
- A single `agy` per relay and per team file. `too_many_agy` refusal before any spawn.
- Agent output = data. Never evaluated, never written to a script and then run.
- Exit code: if the process exits with `Some(n)` and `n != 0`, the turn is a failure **even if text was parsed**. The text stays in `ParseOutcome.text` as a diagnostic. `is_error = true`. The message starts with `exit N`. The DAG task becomes `failed`. Every task that depends on it becomes `skipped`, never `succeeded`. Exit 0 and empty text → `empty_reply`, also a failure.
- The adapter tests use fake binaries. No network call, no real paid binary.

`build_args` is a pure function of `rainbow-types` (signature in `docs/ARCHITECTURE.md`). The order below is the exact order of the `Vec`. Brackets `[...]` are left out if the condition is false.

Display: `rainbow --version` writes exactly `rAInbow 0.2.0` and a newline. Every relay transcript starts with the line `rAInbow`.

## 2. Claude

Binary: `claude`.

| Flag | Status |
|---|---|
| `-p` (`--print`) | verified, `https://code.claude.com/docs/en/cli-reference` |
| `--output-format` `json` | verified, same page. Documented values: `text`, `json`, `stream-json` |
| `--resume` | verified, same page. Resumes by id |
| `--permission-mode` `acceptEdits` | verified, same page. Values: `default`, `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`, alias `manual` |
| `--dangerously-skip-permissions` | verified, same page. Documented equivalent of `--permission-mode bypassPermissions` |
| `--model` | verified, same page |

**Verified** JSON fields (`https://code.claude.com/docs/en/headless`): `result` (text), `session_id`, `is_error`, `subtype`, `total_cost_usd`. The page says `usage` is included; the keys `usage.input_tokens` and `usage.output_tokens` are **from Go, not reconfirmed** as names. Read them if present, do not fail if missing. `earlier_results` is documented (v2.1.353+): do not use it as the main text.

### Argv

First turn, `auto = full`:

```
-p
<prompt>
--output-format
json
[--model, <model>]
--dangerously-skip-permissions
[--pass…]
```

First turn, `auto = safe`: replace `--dangerously-skip-permissions` with `--permission-mode` then `acceptEdits`.

Resume (`session` = Some): insert `--resume` then `<session>` right after `json`.

`has_run` without a session: no `--resume` (new turn, like the Go version).

### Parser `parse_claude`

1. Remove ANSI.
2. If the whole stdout is a JSON object, use it.
3. Otherwise, the last line that parses as an object and contains `result` or `session_id` (from Go, the stream may come before the object).
4. `is_error == true` → failure, text = `result` if it is a string, otherwise stderr.
5. Text = `result` if it is a non-empty string. Otherwise `empty_reply` failure.
6. Session = `session_id` if it is a non-empty string.
7. Stats = `total_cost_usd` if it is a number (`$X.XXXX`), plus `usage.input_tokens` / `usage.output_tokens` if they are numbers (`in N / out N tok`).

## 3. Codex

Binary: `codex`. In Codex, `-p` is `--profile`, **not** a print mode. Never send `-p`.

| Flag | Status |
|---|---|
| `exec` | verified, `https://learn.chatgpt.com/docs/developer-commands?surface=cli` |
| `exec resume [SESSION_ID]` | verified, same page. The follow-up prompt is positional |
| `--json` | verified, same page (`--json`, alias `--experimental-json`) |
| `-o` / `--output-last-message` | verified, same page |
| `--skip-git-repo-check` | verified, same page |
| `-m` / `--model` | verified, same page |
| `-C` / `--cd` | verified, `https://learn.chatgpt.com/docs/developer-commands?surface=cli`. The non-interactive page says a resume reuses the recorded directory and roots, and that `-C` before `resume` overrides the directory: `https://learn.chatgpt.com/docs/non-interactive-mode` |
| `--sandbox` `workspace-write` | verified, `https://learn.chatgpt.com/docs/non-interactive-mode`. The page says the default for `exec` is a read-only sandbox, and that `--sandbox` must come before `resume` to override it |
| `--dangerously-bypass-approvals-and-sandbox` | verified, developer-commands page (alias `--yolo`) |
| `-c sandbox_mode="workspace-write"` | from Go, not reconfirmed. **Not sent.** Replaced by `--sandbox workspace-write` |
| `-c approval_policy="never"` | from Go, not reconfirmed. **Not sent** |
| `--full-auto` | the non-interactive page says it is no longer supported. **Not sent** |

**Verified** JSONL events (sample from `https://learn.chatgpt.com/docs/non-interactive-mode` and `https://developers.openai.com/codex/noninteractive/`):

```
{"type":"thread.started","thread_id":"..."}
{"type":"item.completed","item":{"type":"agent_message","text":"..."}}
{"type":"turn.completed","usage":{"input_tokens":N,"output_tokens":N}}
```

Also documented: `turn.started`, `turn.failed`, `item.*`, `error`. `cached_input_tokens` is in the sample; it is not displayed.

The `-o` file is the preferred text source (docs: the final message is written there). The Go version refuses an empty `-o`: always pass a non-empty path.

Temporary file: `{std::env::temp_dir()}/rainbow-last-{uuid}.txt`. Delete it before the spawn (Codex recreates it). Delete it after reading. Do not leave it behind. Mode `0600` if we create it ourselves.

### Argv

`full`, first turn. `<dir>` is the canonical path returned by `check_work_dir`. Options and `--pass` go before the positional prompt:

```
-C
<dir>
--dangerously-bypass-approvals-and-sandbox
exec
--json
-o
<o-path>
--skip-git-repo-check
[-m, <model>]
[--pass…]
<prompt>
```

`safe`, first turn: replace `--dangerously-bypass-approvals-and-sandbox` with `--sandbox` then `workspace-write`. `-C` stays the first flag.

Resume: `-C` `<dir>`, sandbox flag, `exec`, `--json`, `-o`, path, `--skip-git-repo-check`, optional `-m`, `--pass`, then `resume`, `<session>`, `<prompt>`. The prompt is the last element. `resume` is positional in `codex-rs/exec/src/cli.rs` (`ResumeArgsRaw`, `value_name = "PROMPT"`, no delimiter).

### Resume scope

The non-interactive page says a resume reuses the directory **and the write roots** recorded for the session, and that `-C` before `resume` overrides the directory. No verified flag removes the inherited roots.

Two proofs, not one.

`sessions(kind, dir)` is only used by `ask --continue`. A single row, the last ask for that pair. A relay neither reads nor writes it.

A relay or team turn resumes the id set on **its own** `AgentSlot` by the previous turn of the same slot, tied to the canonical cwd of this run. This holds if `store` is `None`: the proof is the slot's memory, not an SQL row. Two Codex slots in the same directory have two ids. Neither overwrites the other.

An id that comes from outside (`--session`, MCP argument `session`, slot prefilled by the caller) is `unverified_session`, without a spawn. Exception: `store.has_origin(kind, canonical dir, id)` is true. That row is written by `put_origin` after a turn that rAInbow itself launched, and it is not unique per directory: the key is `(kind, dir, session_id)`.

The Codex config is not read to guess roots. `--add-dir` is never sent. The process cwd and `-C` are the same canonical path.

Cases:

- relay, `store` None, slot without a session: first turn without `resume`. The parser returns an id, the slot keeps it, the next turn resumes that id.
- relay, `store` None, slot already carrying an id supplied by the caller: `unverified_session`, no spawn.
- two Codex agents, same cwd: two `put_origin`, two slots, no `put_session` from the relay.

Accepted residual risk, not a guarantee: if this id was resumed outside rAInbow and a root was added there, no verified flag removes it. So any resume whose id is not ours is refused. We do not claim to inspect the roots of an external id.

### Parser `parse_codex`

Inputs: stdout, contents of the `-o` file (empty string if missing).

1. For each JSON line of stdout: if `type == "thread.started"` and `thread_id` is a string, store the session. If `type == "item.completed"` and `item.type == "agent_message"` and `item.text` is a string, replace the candidate text. If `type == "turn.completed"` and `usage` has numeric `input_tokens` / `output_tokens`, store the stats. If `type == "turn.failed"` or `type == "error"`, mark a failure (message: `error.message` or `message` or the line).
2. Final text = the trimmed `-o` file if not empty, otherwise the last `agent_message`.
3. Empty text → `empty_reply` failure, even if the process exited 0 (from Go).
4. The parser fills in the text even if the process failed. The common rule from section 1 applies afterwards: non-zero exit = failure, text kept. Exit 0 and empty text = `empty_reply`.

## 4. Agy (Antigravity)

Binary: `agy`. Only one per relay and per team.

| Flag | Status |
|---|---|
| `-p` (`--print`, `--prompt`) | verified, `https://antigravity.google/docs/cli/headless/` |
| `--output-format` `json` | verified, same page. Values: `text`, `json`, `stream-json` |
| `--print-timeout` | verified, same page. Examples `15m`, `10m`, `0s` (0 = no limit). We send `{timeout_sec}s` |
| `--continue` / `-c` | verified, same page. Last conversation of the cwd |
| `--conversation` | verified, same page. Resume by id |
| `--dangerously-skip-permissions` | verified, same page |
| `--model` | verified, same page |
| `--mode=accept-edits` | verified on `https://antigravity.google/docs/cli/modes/` (example `--mode=accept-edits`). The permissions section of the headless page says to pass `--mode`. The headless "Flag reference" table **does not list** `--mode`. We send the form documented on the modes page, as a single argv element |

**Verified** JSON fields (headless page): `conversation_id`, `status`, `response`, `error` (present on failure), `usage.input_tokens`, `usage.output_tokens`, `usage.thinking_tokens`, `usage.cache_read_tokens`, `usage.total_tokens`, `duration_seconds`, `num_turns`. Statuses seen: `SUCCESS`, `ERROR`, `WAITING`, `RUNNING`. No other status is fixed here.

The Go version did not read `conversation_id` and resumed with `--continue` (last session of the directory, hence the limit of a single agy). We capture `conversation_id` and resume with `--conversation` (verified). The limit of a single agy stays, because the `--continue` fallback exists and because the contract requires it.

### Argv

`full`, first turn, no session:

```
-p
<prompt>
--output-format
json
--print-timeout
<timeout_sec>s
[--model, <model>]
--dangerously-skip-permissions
[--pass…]
```

`safe`: replace `--dangerously-skip-permissions` with the single element `--mode=accept-edits`.

If `session` is Some: add `--conversation` then `<session>` before the `--pass` tokens. Do not add `--continue` as well.

If `session` is None and `has_run`: add `--continue` (fallback, verified, prone to cross-talk, hence a single agy).

### Parser `parse_agy`

1. JSON object on stdout, otherwise the last line that parses as an object with `response` or `conversation_id` or `status`.
2. `status` missing or different from `SUCCESS`, or `error` a non-empty string → failure. Message = `error` if it is a string, otherwise `status`.
3. Text = trimmed `response`. Empty → `empty_reply`.
4. Session = `conversation_id` if it is a non-empty string.
5. Stats = `usage.input_tokens` / `usage.output_tokens` if they are numbers, and `duration_seconds` if it is a number (`Ns`).

## 5. Grok

Binary: `grok`.

| Flag | Status |
|---|---|
| `-p` / `--single` | verified, `https://docs.grok.com/build/cli/headless-scripting` |
| `--cwd` | verified, same page and `https://docs.grok.com/build/cli/reference` |
| `-s` / `--session-id` | verified. The reference says: UUID for a **new** session. The Go version pre-allocates a UUID and reuses it with `--resume`. We do the same |
| `-r` / `--resume` | verified, same pages |
| `--always-approve` | verified (alias `--yolo` on the reference page) |
| `-m` / `--model` | verified |
| `--output-format` `plain` | verified. Values: `plain`, `json`, `streaming-json`. The schema of the `json` object **is not documented** on these pages. We send `plain`. Do not parse an invented schema |
| `--no-auto-update` | verified, headless page (avoids an update check in scripts) |
| `--permission-mode acceptEdits` | from Go, not reconfirmed. The documented modes are ask / auto / always-approve (`https://docs.x.ai/build/settings/reference`, key `[ui] permission_mode`). **Not sent** |
| `--dangerously-skip-permissions` | verified alias of `--always-approve` (`https://docs.grok.com/build/cli/reference`). We send `--always-approve`, not the alias |

### Argv

The orchestrator **must** set `preset = true` and `session = Some(uuid v4)` before the first Grok turn. Lowercase UUID, `8-4-4-4-12` form.

First turn (`preset && !has_run`):

```
--no-auto-update
-p
<prompt>
--cwd
<absolute dir>
--session-id
<uuid>
--output-format
plain
[-m, <model>]
[--always-approve if full]
[--pass…]
```

`safe`: do not add a permission flag. The documented default is ask. A headless run in ask mode may block: this is accepted, rather than sending a flag that was not reconfirmed. The operator can add a verified flag with `--pass`.

Later turns (`has_run`): `--resume` `<uuid>` instead of `--session-id` `<uuid>`. Never send both.

### Parser `parse_grok`

Text = trimmed stdout, ANSI removed. Session = the UUID we allocated ourselves (not read from the output: the JSON schema is not documented, and in `plain` the id is not a verified field). Empty → `empty_reply`. Exit ≠ 0 → failure, text kept if there is any, message = stderr tail.

## 6. OpenCode

Binary: `opencode`. Not in the Go version. Everything sent comes from the docs.

| Flag | Status |
|---|---|
| `run` | verified, `https://opencode.ai/docs/cli/commands.md` |
| `--format` `json` | verified, same page. "newline-delimited JSON". The event schema **is not** on that page |
| `--session` | verified, same page. Example `ses_4f2a1c` |
| `--auto` | verified, same page. Approves permissions that are not explicitly denied |
| `--continue` | verified, same page. Not sent if there is an id |
| `--model` | verified, same page. `provider/model` form |
| `--archived` | verified, same page. New session kept out of the list. Sent only without `--session` |
| `--dir` | missing from that page. **Not sent.** The process cwd is enough |
| `--output-format` | old name (historical PR). **Not sent.** The current flag is `--format` |

Event form **observed, not reconfirmed** (`https://github.com/anomalyco/opencode/issues/26855`, May 2026, not the December 2026 docs):

```
{"type":"text","sessionID":"ses_…","part":{"type":"text","text":"…"}}
```

Types mentioned in that issue: `step_start`, `text`, `tool_use`, `step_finish`. They are not treated as a guaranteed schema.

### Argv

`full`, without a session. Options and `--pass` go before the positional message. The commands.md page does not document a delimiter:

```
run
--format
json
--auto
--archived
[--model, <provider/model>]
[--pass…]
<prompt>
```

`safe`: leave out `--auto`. No other verified "safe" flag.

With a session:

```
run
--format
json
--auto
--session
<id>
[--model, <provider/model>]
[--pass…]
<prompt>
```

No `--archived` on resume. No `--continue` on top of `--session`.

### Parser `parse_opencode`

1. JSON lines only. A non-JSON line is ignored.
2. If the object has `type == "text"` and a string `part.text`: concatenate in order, separated by a newline if both sides are non-empty. Keys **observed, not reconfirmed**.
3. If the object has a string `sessionID`: the last value is kept. Key **observed, not reconfirmed**.
4. If at least one `{` line was seen and no `part.text` was read: `parse` failure ("Unrecognized opencode schema"). Do not make up text from other keys.
5. If there is no JSON line: text = stdout, trimmed, ANSI removed (fallback). Empty → `empty_reply`.
6. `type == "error"` with a string `message`: failure, even if text was read.

The fake test binaries **must** emit the fixture from section 10, to prove this parser. A second test sends a line `{"type":"text","part":{"text":""}}` and expects `empty_reply`.

## 6a. Prompt and options

Claude, Agy and Grok: the prompt is the element after `-p`. A leading dash is still data. It is not rejected.

Codex and OpenCode: the prompt is positional, with no delimiter on the cited page or in `ResumeArgsRaw`. Before the spawn, if the prompt is `-` or starts with `-`, `build_args` returns `BadPass`. No `--` is added. No spawn. Fixture: a resume whose prompt is `-not-a-flag` → `bad_pass`, argv not run.

## 7. Stop token

Constant: `<<RAINBOW_DONE>>`. Exactly these characters. No emoji, no variant.

`signals_done(text) -> bool`, the Go algorithm (`runner.go`, tested by `runner/runner_test.go`):

1. Last occurrence of `<<RAINBOW_DONE>>`. None → false.
2. Look **only after** that occurrence.
3. If this suffix contains a Unicode letter or digit (`char::is_alphanumeric`) → false (mention, refusal, quote in the middle of a sentence).
4. Otherwise → true. Punctuation, spaces, backticks, asterisks and emoji after the token do not count.

Mandatory vectors (the `types` crate tests them):

| text | result |
|---|---|
| `Done.\n\n<<RAINBOW_DONE>>` | true |
| `all good\n<<RAINBOW_DONE>>\n` | true |
| `Complete. <<RAINBOW_DONE>>.` | true |
| `` ok\n\n`<<RAINBOW_DONE>>` `` | true |
| `**<<RAINBOW_DONE>>**` | true |
| `shipping it <<RAINBOW_DONE>> ✅` | true |
| `…holding the token.\n\n<<RAINBOW_DONE>> is **not** emitted yet.` | false |
| `I do not accept the prior `<<RAINBOW_DONE>>` — a shipped ARG…` | false |
| `<<RAINBOW_DONE>> — withholding this token; goal not met.` | false |
| `nothing to see here` | false |
| `Reminder: end with <<RAINBOW_DONE>> only when finished. I'm not finished.` | false |

The relay (`pair`, `force`, `review`) increments a counter when `signals_done` is true and resets it to 0 otherwise. It stops when the counter ≥ `agree` (default 2, minimum 1). A token in the middle of a message does not count. The team DAG **does not use** this token to skip tasks.

## 8. `--pass`

CLI: `--pass KIND=TOKEN`, repeatable. `KIND` is compared in lowercase with the `Kind`. The separator is the **first** `=`. Everything after it is **one** argv element, spaces included, with no split, no shell quoting, no glob.

Forbidden: reading `--pass 'claude=--debug extra'` as two flags. Forbidden: passing the value to `sh -c`. An empty token is `bad_pass`. An unknown kind is `unknown_kind`.

MCP and TOML: `pass` field, an array of strings already split. Same validation. An array containing a refused token refuses the **whole** turn, before the spawn.

`validate_pass(kind, tokens) -> Result<(), ContractError>` is pure: no I/O, no directory. It accepts only the forms below. Any other token, including a verified flag that rAInbow manages, is `bad_pass`. No free prefix. No `-c`. No value starting with `-`. `build_args` calls it before building the argv and propagates `BadPass`. `validate_team` calls it on each `task.pass`.

Refused everywhere, because they redefine the directory, the session, the format, the sandbox or the permissions:

- Claude: `-p`, `--print`, `--output-format`, `--input-format`, `--resume`, `-r`, `--continue`, `-c`, `--permission-mode`, `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`, `--model`, `--add-dir`, `--settings`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`, `--agents`, `--bare`.
- Codex: `-C`, `--cd`, `--add-dir`, `--sandbox`, `-s`, `--dangerously-bypass-approvals-and-sandbox`, `--yolo`, `-c`, `--config`, `-m`, `--model`, `--json`, `-o`, `--output-last-message`, `--skip-git-repo-check`, `exec`, `resume`, `-p`, `--profile`, `--full-auto`, `-a`, `--ask-for-approval`.
- Agy: `-p`, `--print`, `--prompt`, `--output-format`, `--print-timeout`, `--continue`, `-c`, `--conversation`, `--dangerously-skip-permissions`, `--model`, `--mode`, `--sandbox`, `--prompt-file`.
- Grok: `-p`, `--single`, `--cwd`, `-s`, `--session-id`, `-r`, `--resume`, `-c`, `--continue`, `--output-format`, `--always-approve`, `--yolo`, `-m`, `--model`, `--no-auto-update`, `--permission-mode`, `--dangerously-skip-permissions`, `--worktree`, `-w`.
- OpenCode: `run`, `--format`, `--session`, `--auto`, `--continue`, `--model`, `--archived`, `--dir`, `--output-format`, `--attach`, `--fork`, `--share`, `--port`, `--hostname`, `--file`.

Accepted list, verified flags that do not touch those parameters:

| kind | form | source |
|---|---|---|
| claude | `--debug` | `https://code.claude.com/docs/en/cli-reference` |
| claude | `--verbose` | same page |
| claude | `--max-budget-usd` then a decimal number `> 0` with no other character | same page |
| claude | `--append-system-prompt` then a non-empty text that does not start with `-` | same page |
| agy | `--effort` then `low`, `medium`, `high`, `xhigh` or `max` | `https://antigravity.google/docs/cli/headless/` |
| grok | `--disable-web-search` | `https://docs.grok.com/build/cli/reference` |
| grok | `--no-plan` | same page |
| grok | `--no-subagents` | same page |
| grok | `--no-memory` | same page |

No Codex token is accepted. `--search` is verified only as a global flag of the interactive CLI (`https://learn.chatgpt.com/docs/developer-commands?surface=cli`, `codex` section without a subcommand). It is not in `codex-rs/exec/src/cli.rs`. The `Subcommand::Exec` dispatch does not push `web_search="live"` (that push is on `features list` and `debug prompt-input`). It is not replaced with `-c`: `-c` stays refused.

Read again on 2026-12-26, not accepted, because they are missing from the cited page or incompatible with a pure validation:

- `--disable-indirect-prompt-files`: missing from `https://docs.grok.com/build/cli/headless-scripting` and from `https://docs.grok.com/build/cli/reference`.
- `--plan`: missing from the headless page. The modes page documents `--mode=plan`, not `--plan`. `--mode` stays refused, since rAInbow already sets it.
- `--title` and `--variant`: missing from `https://opencode.ai/docs/cli/commands.md`.
- `--file`: present on that page (`opencode run --file`). Refused anyway. Limiting it to the validated directory needs a path, and `validate_pass` has none. Accepting it without that check would reach outside the directory.

Valid example: `--pass claude=--debug` adds the element `--debug`. `--pass claude=--cwd` is `bad_pass` and is not sent. `--pass codex=-C` is `bad_pass`.

## 9. Risky directory

A single rule, for `ask`, `relay`, `team`, MCP and the worktree, in `full` as in `safe`. No bypass flag. An unknown argument does not become an exception.

`check_work_dir(path) -> Result<PathBuf, ContractError>` is the only entry point before a spawn:

1. `std::path::absolute` + `.` / `..` normalization.
2. The path must exist and be a directory. Otherwise `Io`.
3. `canonicalize`.
4. Compare this canonical form, and the normalized absolute form, with `/` and with the canonical home.
5. Home: if `HOME` is absolute and not empty, `canonicalize` if the home exists, otherwise the normalized absolute form. Equal to either form of the directory → `Home`.
6. Equal to `/` → `Root`.
7. A subdirectory of the home (`~/proj`) is not the home: allowed.
8. `HOME` missing: only `/` is refused. Do not guess the home.
9. Ok = the canonical path. It is the child's cwd, and the `<dir>` of `-C` / `--cwd`.

`risky_dir` classifies an already normalized path: `Some(Root)`, `Some(Home)`, or `None`. It runs nothing.

Vectors, both modes:

| path | result |
|---|---|
| `/` | `Root`, no spawn |
| canonical home | `Home`, no spawn |
| symlink whose canonical target is `/` | `Root` |
| symlink whose canonical target is the home | `Home` |
| subdirectory of the home | allowed |
| ordinary project directory | allowed |

## 10. Fake binary fixtures

Each fake binary writes the argv it received as JSON (array of strings) to the path given by `RAINBOW_FAKE_ARGV` (a **test** variable, set by the harness, not by the `rainbow` binary in production). It writes the fixture to stdout and exits 0, except in the named error case.

The harness compares the recorded argv with `build_args`. It does not run the real CLIs.

Claude, success:

```
{"type":"result","subtype":"success","is_error":false,"result":"claude-ok","session_id":"ses_claude","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}
```

Codex, success (JSONL stdout, and the `-o` file contains `codex-ok`):

```
{"type":"thread.started","thread_id":"thr_codex"}
{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"codex-ok"}}
{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":6}}
```

Agy, success:

```
{"conversation_id":"conv_agy","status":"SUCCESS","response":"agy-ok\n","usage":{"input_tokens":1,"output_tokens":2}}
```

Grok, success: stdout `grok-ok\n`. Expected session = the UUID passed with `--session-id` or `--resume`.

OpenCode, success:

```
{"type":"step_start","sessionID":"ses_oc","part":{"type":"step-start"}}
{"type":"text","sessionID":"ses_oc","part":{"type":"text","text":"opencode-ok"}}
```

Failure cases to prove as well:

- exit 2 and stderr `boom` without JSON → `ok = false`, message containing `boom`.
- Codex: success fixture above **and** exit 2 → failure, text `codex-ok` kept, task `failed`, dependent task `skipped`.
- `--pass codex=-C` and `--pass claude=--dangerously-skip-permissions` → `bad_pass`, argv not run.
- Timeout: the fake binary sleeps, the group gets SIGKILL, the result is `timeout`, not partial text treated as a success.

## 11. Prompts

Short. No emoji. No marketing language. The token appears in the prompt only in the sentence that says when to emit it.

First contact (`!has_run`), relay:

```
You are {name}. Shared working directory. Team order: {team}. Role: {role}.

Goal:
{goal}

Do one concrete step toward the goal. Inspect files on disk. Reply with: files changed, commands and results, next step, disagreements.
{directive}
The last line may be exactly <<RAINBOW_DONE>> only when the goal is met. Never write that token anywhere else.
```

If `seed`: add a line `Start. Take the first step, then hand off.`

If not `seed`: add

```
Previous engineer {prev} said:
"""
{truncated text}
"""
```

Later turns (`has_run`):

```
Your turn, {name}. Inspect {prev}'s files. Advance the goal. Challenge weak work. End with <<RAINBOW_DONE>> only if the goal is met.

{prev} said:
"""
{truncated text}
"""
```

Truncation: 120_000 bytes, suffix `\n…[truncated]` (from Go).

Roles:

| mode | index | role | directive |
|---|---|---|---|
| pair | * | peer | Build on the previous work. Reject it if it is wrong or untested. |
| force | * | adversary | Find defects and fix them. Sign off only when the work is correct and tested. |
| review | 0 | builder | Implement the goal. Address every review point. |
| review | &gt;0 | reviewer | Run the work. Demand concrete fixes. Do not sign off early. |

Ask, first contact only:

```
You share this working directory. Read or edit files as needed, then answer directly.

{prompt}
```

Ask, later turns: the caller's prompt, with no frame (the session carries the context).

Team DAG: the task's `prompt` field is sent as is, plus the ask frame if `!has_run`. No stop token is required.
