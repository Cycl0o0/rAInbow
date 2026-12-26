# Changelog

## 0.3.0 (2026-12-26)

### Added

- **Rooms.** A room keeps a group of agents around one transcript. Each member has a seat, its own model, an optional role and brief, and its own conversation with its CLI. `rainbow room create | list | show | say | invite | dismiss | model | role | brief | topic | close | reopen | delete | export`. A message goes to everyone, to the members named with `--to` or mentioned with `@name`, and `--relay` lets them go on in turns until they agree.
- **Councils.** `rainbow council run` seats agents in roles (chair, architect, engineer, critic, security auditor and twelve more), has them state positions without reading each other, lets the chair draft a proposal and puts it to a vote. A proposal that fails is revised and voted on again; after the last round the chair decides. `--execute` has the decision carried out and reviewed. Six line-ups from 3 to 14 members, `adaptive` among them, where the chair picks the roles; `--agents`, `--threshold`, `--rounds`, council files, `council check` and `council roles`.
- **Model selection.** `--model` on `ask`, `KIND=MODEL` wherever an agent is named, `model` per task and `[models]` per kind in team and council files, a model per room member, and a default per CLI with `rainbow models default`. `rainbow models` lists what is known for each CLI, `models discover` asks the installed CLIs, `models add` and `models remove` edit the list.
- **The model in every title.** Agents are shown with what they run: `Claude (Opus 5.5)`, `Codex (ChatGPT, GPT-6.2 Sol)`, `Antigravity (Gemini, ...)`, `OpenCode (provider/model)`, in `list-ais`, in run output, in the MCP tool titles and in the dashboard.
- **Runs.** `run list` with filters, `run wait`, `run logs --follow`, and run IDs that can be shortened to their first characters. Ctrl-C stops the agents of the run and records it as cancelled.
- **Teams.** `team check` prints the plan without running it. `handoff = true` gives a task the replies of the tasks it depends on. `team run` takes `--parallelism` and `--dir`. A team may hold several Antigravity tasks.
- **MCP.** The server now has 32 tools instead of 12: rooms, councils, models, `run_list`, `run_wait` and `team_check` joined the existing ones. Calls that run agents take `wait`, report progress, and can be cancelled by the client. Besides the revisions up to `2025-11-25`, the server speaks `2026-07-28`, which has no handshake.
- **MCP setup for all five clients.** `rainbow print-mcp --client claude|codex|agy|grok|opencode|all` prints the command that registers the server with each client and the configuration to paste instead.
- **Dashboard.** Rebuilt. Rooms are drawn as floor plans with a seat per member, live while agents work, with the transcript and the votes of a council beside them; runs, logs, CLIs and models have their own pages; light and dark. `rainbow web --control` lets the page speak in rooms, call councils, manage members and models and stop runs; `--allow-full` extends that to rooms in full mode; `--new-token` replaces the access token.
- `ask --file` and `--goal-file -` read the prompt from a file or from standard input.
- `--pass` accepts `--effort` for Claude Code and Codex.
- Text output in tables, with colour on a terminal (`NO_COLOR` and `TERM=dumb` turn it off).

### Changed

- Agents run on the model you chose as default for their CLI when a request names none.
- `--json` output of `ask` no longer repeats `ok` inside `data`, and gains `agent`, `model` and `model_used`. `relay` output drops `interrupted` (an interrupted relay is the error `cancelled`) and gains `turns`. Events from `run logs` carry `payload` as an object instead of `payload_json` as a string.
- Exit status 2 for a command that was not understood and 130 after an interrupt; other failures stay 1.
- `rainbow web` prints its address with the access token every time it starts, instead of leaving the token to be copied from `web.token`. The page removes it from the address bar.
- Commands that only look, and requests that are refused, no longer create the state directory.
- State written by 0.2 is upgraded the first time 0.3 opens it. 0.2 cannot open it afterwards.

### Fixed

- A `rainbow` process that stays up (the dashboard, the MCP server) could die with a bus error when another `rainbow` command opened the state, and leave its runs marked as running. The store closed SQLite's companion files after adjusting their permissions, which dropped the locks SQLite relies on to tell processes apart.
- Runs left open by a process that was killed are closed as failed by the next command that looks at them.

## 0.2.0 (2026-12-26)

Not published as a release.

- Rewritten in Rust, with every dependency vendored.
- OpenCode joins Claude Code, Codex, Antigravity and Grok.
- Team files: tasks with dependencies, run side by side.
- Runs are stored: `run status`, `run logs`, `run cancel`, and a read-only dashboard on `127.0.0.1`.
- Agents start in safe mode unless `--auto full` is given.
- `/` and the home directory are refused in every mode; the `--force` override is gone.
- rAInbow no longer writes the configuration of any client. `print-mcp` prints what to add.

## 0.1.1 (2026-07-11)

- A relay counts `<<RAINBOW_DONE>>` as a sign-off only when it ends the message, not when an agent mentions it.
- Full-autonomy runs in the home directory or `/` are refused unless forced.

## 0.1.0 (2026-07-11)

- First release: a relay between Claude Code, Codex, Antigravity and Grok in one directory, and an MCP server that offers each of them as a tool.
