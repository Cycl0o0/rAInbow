# Security — rAInbow

This file is normative. If it conflicts with ease of use, it wins. The argv are in `docs/CONTRACTS.md`. The API is in `docs/ARCHITECTURE.md`.

Threat considered: a coding agent (or a page, an email, a media title) pushes rAInbow to run a CLI on `/` or on the home directory, to open the dashboard on a non-local interface, to log a secret, or to run an agent's output again as a command. rAInbow runs locally, for Deku, with no tunnel and no push.

## 1. Refused directories

`check_work_dir` refuses exactly two paths, before any spawn, in `full` as in `safe`, for the CLI, MCP, teams and worktrees:

- `/` (`Root`), absolute or canonical form.
- `$HOME` (`Home`), absolute form and canonical form, if `HOME` is set, absolute and not empty.

A symlink to either of these paths is refused. A subdirectory of the home (`~/proj`) is allowed. `HOME` missing: only `/` is refused. The Go version refused only in full autonomy and had a bypass: this contract carries over neither.

There is no flag, TOML key or MCP parameter to override this. The web dashboard runs nothing.

`safe` narrows the child's flags. It does not move this barrier.

Codex: a resume reuses the recorded write roots, and no verified flag removes them (`https://learn.chatgpt.com/docs/non-interactive-mode`). `-C` equals the canonical directory. An external id is `unverified_session`, without a spawn, unless rAInbow wrote a `session_origins` row for that triplet. A relay resumes the id of its own slot, even without a store. `sessions` is only used by `ask --continue` and does not prove origin. The client's config is not read.

## 2. No shell

Every spawn is `Command::new(binary).args(vec)`. Forbidden:

- `sh -c`, `bash -c`, `zsh -c`, `cmd /c`.
- a single string that joins the arguments.
- `std::process::Command` whose argument 0 is a shell.
- expanding globs, quotes, or `$VAR` in `--pass`.

`--pass` and the TOML field `pass` add argv elements that are already split. The first `=` in `--pass KIND=TOKEN` separates the kind from the token. The token is not parsed again.

Child stdin = `/dev/null`. An inherited stdin can block the child, or make it read a prompt that was never put in the argv. Codex treats `-` as "read the prompt from stdin" (developer-commands docs): it is not sent.

## 3. Process group

Before `exec`: `process_group(0)` (`setpgid`). On timeout or cancellation: `kill(-pid, SIGKILL)`, then wait at most 5 s. No `SIGTERM` instead. A `SIGTERM` leaves orphaned servers and runners; the criterion requires SIGKILL of the group.

Cancellation comes from three places, with the same effect:

- in-process `CancelFlag`.
- the `runs.cancel_requested` column, polled every 200 ms (another process: `rainbow run cancel`, `run_cancel` tool).
- the turn's timeout.

Tasks still `pending` or `ready` become `skipped`. `running` tasks become `cancelled`. No git merge, no `git clean`, no `rm -rf` of the worktree.

## 4. Bind

`check_bind` accepts only the string `127.0.0.1`. No exception.

Refused, with no hidden allowlist: `0.0.0.0`, `::`, `::1`, `localhost`, a host name, a LAN IP, a Tailscale IP. `rainbow web` has no `--bind` or `--host` flag. Only the port can be set (`--port`, default 7391, `0` for an ephemeral test port).

No tunnel (ngrok, cloudflared, bore, `opencode pair --remote`, or equivalent). No `opencode serve --hostname 0.0.0.0`. rAInbow does not run these commands. If an agent CLI does it on its own, that is outside our process; we pass it no flag that pushes it to do so.

The web server is killed at the end of the proof. The harness leaves no process in the background.

## 5. Token and files

State directory: `0700`.

| file | mode |
|---|---|
| `state.sqlite` | `0600` |
| `state.sqlite-wal` | `0600` |
| `state.sqlite-shm` | `0600` |
| `web.token` | `0600` |

After each open, `chmod` again: SQLite may recreate the WAL as `0644`.

Web token: 32 bytes read from `/dev/urandom` (no crate), encoded as hex (64 characters `[0-9a-f]`), written as `0600` to `web.token`. If it already exists and is 64 hex characters, it is kept. Otherwise it is replaced.

How it is presented: query `token` or header `Authorization: Bearer`. Compared with `tokens_equal` (full XOR, no return at the first different byte). Wrong or missing: HTTP 401, empty body, no message that tells "missing" from "wrong".

The token is not in SQLite, not in the events, not in doctor, not in the logs. `rainbow web` prints `127.0.0.1:<port>` to stdout and prints the token only if the file was just created, to stderr, on one line, so that Deku can open the page. Not in a world-readable file. Not in a URL copied to a logging tool.

Doctor does not read `web.token`.

## 6. Environment

No environment variable is logged. No name=value, no dump of `std::env::vars()`, no copy in an event's `payload_json`, in the transcript, in the dashboard or in doctor.

Allowed reads, listed in `docs/ARCHITECTURE.md` section 11: `HOME`, `XDG_STATE_HOME`, `PATH`, presence of `NO_COLOR`. Nothing else.

`XAI_API_KEY`, `GROK_HOME`, `CODEX_HOME`, `ANTHROPIC_API_KEY` are documented by their vendors. rAInbow does not read them, set them or display them. The child inherits them if they are already in the parent process. This is why logging the environment is forbidden: what is inherited contains secrets.

`ps` for ppid detection asks only for `ppid` and `comm`. Not `args`: a parent's command line may contain a key.

## 7. Agent output = data

A CLI's stdout is parsed as text, stored, displayed. It is never:

- passed to a shell;
- written to a `+x` file and then run;
- evaluated by JS `eval` in the dashboard (`textContent` only);
- read as an instruction for rAInbow (no tool is called because the text says "run this");
- pasted into an automatic `git` commit message. rAInbow does not commit.

File changes are made by the agent CLI, in the cwd it was given, under its own permissions. rAInbow does not replay the commands quoted in the reply.

stderr is an error message, truncated to 800 characters, ANSI removed. It is not executed.

## 8. Client configs

None of the following paths is opened for writing, or for reading in order to "install":

- `~/.claude.json`, `~/.claude/**`
- `~/.codex/**`
- `~/.grok/**`, `~/.gemini/**`
- `~/.config/opencode/**`
- the project's `.mcp.json`, `AGENTS.md`, `.agents/**`

Upstream's `install.go` did those writes. The command no longer exists. `rainbow print-mcp` writes to stdout and stops. A test can point to a temporary `HOME` and check that none of these files appears.

## 9. Network and git

- No HTTP client in the binary (no `reqwest`, no asset download).
- The dashboard loads nothing from outside itself.
- No `git push`, no remote added by rAInbow. The worktree is local, `--detach`, with no merge.
- The mission repository keeps `git remote -v` empty. The bare upstream has a disabled push URL (`disabled://no-push`) so that an accidental push fails.
- Commits, when they happen: author and committer `Cycl0o0 <contact@cyclooo.fr>`, message without `Co-authored-by` and without a tool trailer. Outside the scope of this document, noted so that nobody "fixes" it.

## 10. Dashboard

Read-only. No POST. No cancellation from the browser. No public route: the CSS and JS are in the already authenticated HTML, not files that can be loaded without a token. The `/api/*` calls send `Authorization: Bearer`. SSE puts the same token in the query, because `EventSource` does not set a header. 401, empty body, if the token is missing or different.

An event whose `payload_json` is not a JSON object is displayed as plain text, not interpolated into HTML.

## 11. What is not a barrier

- `safe` mode is not a sandbox. It sends the narrowest verified flags (`acceptEdits`, `--sandbox workspace-write`, no `--always-approve` / `--auto`). An agent can still write in the validated cwd. It cannot choose the home directory or `/`.
- `--pass` cannot bring back a directory, session, format or permission flag. Closed list: `docs/CONTRACTS.md` section 8.
- The content of the prompt is not filtered. A hostile prompt is the operator's data. What is prevented is that prompt becoming a shell or a public bind.
- We do not promise to contain a CLI that opens a port itself once launched with `--dangerously-skip-permissions`. We add no flag that encourages it, and we kill its group on timeout and cancellation.
