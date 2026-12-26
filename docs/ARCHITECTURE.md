# How the code is organized

rAInbow is one binary built from six crates. Each depends only on the ones above it in this list.

| crate | directory | what is in it |
|---|---|---|
| `rainbow-types` | `crates/types` | The vocabulary and every rule that needs no I/O: the five kinds, agent specs (`[NAME:]KIND[=MODEL]`), records, errors, team and council files, the command line for each CLI (`args.rs`), the parsers of their output (`parse.rs`), the prompts (`prompts.rs`), and the checks of directories, extra flags and tokens (`security.rs`). |
| `rainbow-store` | `crates/store` | The state, in SQLite: runs, tasks and events (`runs.rs`), rooms, members and messages (`rooms.rs`), models and defaults (`models.rs`), and where the files live and who may read them (`paths.rs`). |
| `rainbow-agents` | `crates/agents` | One turn of one CLI: start it, capture it, stop it, read the result (`run_turn`). Also asks a CLI for its models. |
| `rainbow-orch` | `crates/orch` | Everything made of turns: `ask`, `relay`, `team`, `room`, `council`. `run.rs` keeps a run alive in the store and closes it; `turn.rs` plays one turn inside a run; `worktree.rs` makes git worktrees for team tasks. |
| `rainbow-web` | `crates/web` | The dashboard: a small HTTP server on `std::net` and the page it serves. It knows nothing of runs or rooms; it hands calls to a `Backend`. |
| `rainbow` | `crates/cli` | The binary: the command line, the MCP server and the dashboard's back end. |

The dependencies (`serde`, `serde_json`, `toml`, `rusqlite` with SQLite built in) are in `vendor/`, so a build needs no network.

## One set of operations, three front ends

`crates/cli/src/ops.rs` holds every operation as a function from a typed input to a typed result: `ask`, `relay`, `team_run`, `council_run`, `room_say`, `run_cancel`, `set_default_model` and so on. Nothing else in the binary starts an agent or changes the state.

Three front ends call them:

- `cli.rs` parses the command line into those inputs and prints the results through `render.rs`, or as they are with `--json`.
- `mcp.rs` serves them as MCP tools.
- `web.rs` serves them to the dashboard's page.

`tools.rs` is the table the last two share: for each tool its name, title, input schema, whether it changes anything, and the operation it calls. A new feature is an operation plus a row in that table, and a subcommand if it belongs on the command line.

Each call carries who is asking (`Caller`). That decides whether the caller waits: the command line always does, an MCP client chooses with `wait`, the dashboard never does and gets the ID of the run to watch. It is also where a read-only dashboard is refused.

## Runs

Whatever starts an agent is a run. A run has a row in `runs`, one row in `tasks` for each turn or team task, and a stream of rows in `events`. `run logs --follow`, the MCP progress notifications and the dashboard's live updates all read that stream; nothing is passed between processes any other way.

`orch::run::Run` owns a run while it works:

- it writes the record, then reports every 5 seconds that the run is alive;
- it checks every 200 ms whether another process asked for the run to be cancelled, which is how `rainbow run cancel` reaches a run in a different process;
- when it goes out of scope it closes the run, whatever happened.

If the process dies instead, the run stops reporting. The next process that opens the state closes any run silent for 30 seconds as failed.

## Turns

`agents::run_turn` is the only place a CLI is started. It checks the working directory, builds the arguments (`types::build_args`), starts the CLI in a process group of its own with its output captured, kills the group on timeout or cancellation, and parses what was printed into a `TurnResult`: the reply, the session ID, usage figures, the model the CLI says it ran, and the error if the turn failed.

The arguments and the parsers are pure functions in `rainbow-types`, tested against recorded output. [CLIS.md](CLIS.md) lists them with their sources.

## Rooms and councils

A room is rows in `rooms`, `room_members` and `room_messages`. Each member row keeps the CLI session of that seat and the last message the member has been shown, so a turn can be given exactly what the member has not read.

`orch/src/room.rs` works out who answers a message, plays the turns of a round or a relay, and records the replies as messages. `orch/src/council.rs` builds on it: it seats the members (`council_plan`), runs the blind steps in parallel, counts the votes and records each step as a tagged message (position, proposal, vote, ruling, work, review). A council is a room whose members have roles, one of them the chair; there is no separate council state.

## State

One SQLite database, `state.sqlite`, in WAL mode. Its tables: `meta`, `runs`, `tasks`, `events`, `sessions`, `session_origins`, `rooms`, `room_members`, `room_messages`, `models`, `agent_prefs`. `crates/types/src/schema.sql` is the schema; state written by 0.2 is upgraded in place the first time it is opened.

Commands that only look (`run list`, `room show`, `models`, `doctor` and the like) open the state read-only and do not create it. The state directory appears the first time something is stored.

## MCP server

`mcp.rs` reads one JSON message per line from standard input. Requests that are answered at once (`initialize`, `tools/list`, `ping`, `server/discover`) are handled on the reading thread. Each tool call gets a thread and a cancel flag kept under its request ID, so that `notifications/cancelled` can stop it. When standard input closes, the server asks every run it started to stop and waits for them to close before it exits.

## Dashboard

`crates/web` answers three routes: `GET /` (the page), `GET /api/events` (server-sent events) and `POST /api/call/TOOL`. The page is `ui/index.html` with `style.css` and the four scripts pasted in when the binary is built, so it is one self-contained document: no framework, no build step, nothing fetched. `core.js` holds the helpers and the connection, `room.js` the floor plan and the transcript, `pages.js` the other pages, `main.js` the routing.

The event stream sends the rows of `events` as they appear and a `change` message when a room, a member or a model setting changed; the page then asks again for what it shows.

## Tests

- `rainbow-types`: the rules, as unit tests: arguments, parsers, prompts, file formats, directory checks.
- `rainbow-store`: against a real database in a temporary directory, including two processes sharing it.
- `rainbow-agents`: `tests/adapters.rs` runs `fake-agent.sh` under the name of each CLI and compares the arguments it received with the documented ones.
- `rainbow-orch`: `tests/orchestration.rs` plays relays, teams, rooms and councils against `scripted-agent.sh`.
- `rainbow-web`: the server against a fake back end.
- `rainbow`: `tests/frontend.rs` runs the built binary: the command line, an MCP session over pipes, the dashboard over HTTP.

No test starts a real CLI or uses the network.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

## Releases

The `Release` workflow publishes a version. It starts when a tag `vX.Y.Z` is pushed, or by hand from the Actions page with the tag to release, which it then creates on the commit it runs from. The tag has to match the version in `Cargo.toml`. The workflow builds the binaries for Linux and macOS on x86-64 and ARM64, then creates the release with them, with `SHA256SUMS.txt`, and with that version's section of `CHANGELOG.md` as notes. CI builds the same binaries on every push, so a build that broke is found before a release.
