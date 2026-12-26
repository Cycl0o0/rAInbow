# rAInbow

rAInbow runs the coding agents you already have installed (Claude Code, Codex, Antigravity, Grok and OpenCode) from one place: one at a time, in turns, as a team with dependencies, in a room they share, or as a council that votes. The binary is called `rainbow`. It works from the terminal, as an MCP server inside any of the five, and through a local dashboard.

It runs the CLIs it finds on `PATH` with your logins. It does not install them, talk to any API itself or change their configuration.

## Install

Linux and macOS, on x86-64 and ARM64.

Download the binary for your system from the [latest release](https://github.com/Cycl0o0/rAInbow/releases/latest), make it executable and put it on your `PATH`:

```sh
chmod +x rainbow-v0.3.0-linux-amd64
mv rainbow-v0.3.0-linux-amd64 ~/.local/bin/rainbow
rainbow doctor
```

The Linux binaries are linked statically and run on any distribution. `SHA256SUMS.txt` in the release holds the checksums.

Or build it, with Rust 1.93 or newer. Every dependency is in `vendor/`, so the build needs no network:

```sh
cargo build --release --locked --offline --bin rainbow
install -m 755 target/release/rainbow ~/.local/bin/
```

`rainbow list-ais` shows which CLIs were found and the model each one runs:

```
KIND      RUNS                                  PATH
claude    Claude (Opus 5.5)                     /usr/local/bin/claude
codex     Codex (ChatGPT, GPT-6.2 Sol)          /usr/local/bin/codex
agy       Antigravity (Gemini, default model)   /usr/local/bin/agy
grok      Grok (default model)                  not installed
opencode  OpenCode (anthropic/claude-opus-5-5)  /usr/local/bin/opencode
```

The model in parentheses is the one a request gets when it names none: the default you set for that CLI or, for Claude Code, the one it reported the last time it ran without one. Until then it reads `default model`.

## One agent, a relay, a team

```sh
rainbow ask claude "Explain how this repository is organized."
rainbow ask codex --model gpt-6.2-sol "Why does the build fail?"
rainbow ask claude --continue "And the tests?"

rainbow relay --agents claude,codex --mode review "Fix the failing tests."
rainbow relay --agents claude=opus,reviewer:codex=gpt-6.2-sol --rounds 6 "Tidy the parser."

rainbow team check team.toml
rainbow team run team.toml
```

An agent is written `[NAME:]KIND[=MODEL]`, where `KIND` is `claude`, `codex`, `agy`, `grok` or `opencode`.

In a relay the agents take turns on one goal until enough of them in a row sign off (`--agree`, 2 by default) or the turns run out. `pair` builds on the previous turn, `force` hunts for defects, `review` has the first agent build and the others review.

A team file names tasks, which agent does each, and what each waits for:

```toml
schema = 1
goal = "Check a fix"
handoff = true            # give each task the replies of the tasks it depends on

[models]
codex = "gpt-6.2-sol"     # for every codex task that names no model

[[task]]
id = "fix"
kind = "codex"
prompt = "Fix the build failure in the library."

[[task]]
id = "check"
kind = "claude"
model = "opus"
prompt = "Review the fix and run the tests."
depends = ["fix"]
```

Tasks whose dependencies are done run side by side, `parallelism` at a time. A task with `worktree = true` works in a git worktree of its own.

Agents run in the current directory unless `--dir` says otherwise. `/` and your home directory are refused. By default they are started in `safe` mode: each CLI runs with its own setting that allows edits and nothing more, where it has one. `--auto full` starts them without permission checks. Neither is a sandbox; see [docs/SECURITY.md](docs/SECURITY.md).

## Models

```sh
rainbow models                          # what is known for each CLI
rainbow models default codex gpt-6.2-sol
rainbow models default codex default    # back to the CLI's own default
rainbow models discover                 # ask the installed CLIs for their lists
rainbow models add opencode anthropic/claude-opus-5-5 --label "Opus via OpenCode"
```

A model can be named per request (`--model`), per agent (`claude=opus`), per kind in a team or council file (`[models]`), per member of a room, or as your default for a CLI. The most specific one wins. Names are passed to the CLI as they are; rAInbow keeps a list of the ones you used so that they can be picked again.

## Rooms

A room is a place where several agents stay: each member keeps its own conversation, its own model and an optional brief, and everything said is kept in one transcript.

```sh
rainbow room create design claude=opus reviewer:codex --topic "The cache layer"
rainbow room say design "What should we cache, and where?"
rainbow room invite design grok --role critic --brief "Look for what breaks under load"
rainbow room say design --to reviewer,critic "Objections?"
rainbow room say design --relay --rounds 6 "Settle on one design."
rainbow room model design reviewer gpt-6.2-sol
rainbow room show design --last 20
rainbow room export design > design.md
```

`say` puts your message to every member, or to the ones named with `--to` or mentioned as `@name`; each one reads what was said since it last spoke. With `--relay` the members go on in turns until they agree. A room has up to 16 members.

## Councils

A council is a room whose members each hold a role, and which decides a motion by vote:

```sh
rainbow council run "Adopt a write-through cache for the session store?"
rainbow council run --mode expert --agents claude=opus,codex,agy --threshold 0.75 "Rewrite the storage layer in one release or in three?"
rainbow council run --mode express --execute "Add request IDs to the access log."
rainbow council check --mode grand "Anything"     # who would sit, nothing is run
rainbow council roles
```

1. Every member states a position without reading the others.
2. The chair reads them all and drafts one proposal.
3. The other members vote on it, again without reading each other.
4. If enough approve (66% unless told otherwise), the proposal is the decision. If not, the chair revises it with the objections and the vote is repeated, for as many rounds as the mode allows. After the last round the chair decides alone, and the record says so.
5. With `--execute`, one member carries the decision out and another reviews the work, up to two fixes.

The stock line-ups seat 3 (`express`), 5 (`standard`), 7 (`advanced`), 10 (`expert`) or 14 (`grand`) members; in `adaptive` mode the chair picks the roles the motion needs. The agents you name go round the seats, so a council of ten can run on two CLIs. Naming them as `ROLE:KIND` seats exactly those, and a council file sets every seat, model and brief. Roles, modes and the file format are in [docs/ROOMS.md](docs/ROOMS.md).

The council sits in a room, so the debate can be read with `room show`, and another motion can be put to the same members with `rainbow room say ROOM --council "..."`.

## Runs

Everything above is a run, with an ID, a status and a log:

```sh
rainbow run list --active
rainbow run status 3f2a             # the first characters of an ID are enough
rainbow run logs 3f2a --follow
rainbow run wait 3f2a
rainbow run cancel 3f2a
```

Ctrl-C stops the agents of the run in the foreground. `--json` on any command prints `{"ok":true,"data":...}` or `{"ok":false,"error":{"code","message"}}`. The exit status is 0, 1 for a failure, 2 for a command that was not understood, 130 after an interrupt.

## Inside your agent, over MCP

```sh
rainbow print-mcp --client all
```

prints the one command that registers rAInbow with each of the five CLIs, and the configuration to add by hand instead. For Claude Code:

```sh
claude mcp add rainbow -- rainbow mcp
```

The agent then has tools for everything on this page: `ask_claude` to `ask_opencode`, `rainbow_relay`, `team_run`, `council_run`, the `room_*` and `run_*` tools, and the model settings. Details are in [docs/MCP.md](docs/MCP.md).

## Dashboard

```sh
rainbow web
```

prints a local address that carries an access token. The page shows each room as a floor plan: who sits where, which agent and model each seat runs, who is thinking, how the council voted, and the transcript next to it. Runs, their logs, the installed CLIs and their models have pages of their own.

The dashboard listens on `127.0.0.1` only and is read-only. `rainbow web --control` lets the page speak in rooms, call councils, seat and dismiss members, choose models and stop runs. `--allow-full` extends that to rooms whose agents run without permission checks. `--new-token` replaces the token.

## State

Runs, rooms and model settings are kept in `$XDG_STATE_HOME/rainbow`, or `~/.local/state/rainbow`, in a SQLite database only you can read. Deleting the directory resets rAInbow.

## Documentation

- [docs/ROOMS.md](docs/ROOMS.md): rooms, councils, roles and the council file
- [docs/MCP.md](docs/MCP.md): the MCP server and its tools
- [docs/CLIS.md](docs/CLIS.md): how each CLI is run, flag by flag, with sources
- [docs/SECURITY.md](docs/SECURITY.md): what rAInbow refuses to do
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how the code is organized
- [CHANGELOG.md](CHANGELOG.md)

## License

AGPL-3.0-only, see [LICENSE](LICENSE).
