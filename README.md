# rAInbow

Local orchestrator for Claude Code, Codex, Agy (Antigravity), Grok and OpenCode. The binary is called `rainbow`. It runs the agents it finds in `PATH`; it does not install them.

## Build

On macOS or Linux, with Rust 1.93 or newer:

```sh
cargo check --workspace
cargo build --release --bin rainbow
./target/release/rainbow version
./target/release/rainbow doctor --json
```

## From the terminal

```sh
rainbow list-ais
rainbow ask claude --safe --dir . "Explain how this repository is organized."
rainbow relay --agents claude,codex --mode review --safe --dir . "Fix the tests in this repository."
rainbow team run team.toml
rainbow run status ID
rainbow run logs ID --after 0
rainbow run cancel ID
```

`relay --dry-run --json` prints the command for the first turn without running an agent. `team run` takes a TOML file where each task sets its agent, its prompt and its dependencies. Example:

```toml
schema = 1
goal = "Check a fix"
dir = "."
parallelism = 2
auto = "safe"

[[task]]
id = "fix"
kind = "codex"
prompt = "Fix the build failure in the library."

[[task]]
id = "check"
kind = "claude"
prompt = "Review the fix and run the repository's tests."
depends = ["fix"]
```

Give it a project directory: `/` and your home directory are refused. `--safe` reduces the permissions requested from the agent CLI, but it is not a sandbox. `safe` mode is the default everywhere; `--auto full` (or `auto = "full"` in a team) lets the agent run commands without asking.

## Connect over MCP

Run `rainbow print-mcp` to get a sample JSON configuration, then add the server to your client by hand. The transport is **stdio**, the command is `rainbow`, and the only argument is `mcp`. If your client cannot find the binary, give it the absolute path. Pick a project directory, or pass `cwd` to the tools that take it. rAInbow does not change any client configuration.

## Local dashboard

`rainbow web --port 7391` starts the read-only dashboard on `127.0.0.1`. To open it, take the token from `web.token` in the state directory and add `?token=TOKEN` to the local address. The state and the token stay in `$XDG_STATE_HOME/rainbow` if that base is usable, otherwise in `~/.local/state/rainbow`.

## License

AGPL-3.0, see [LICENSE](LICENSE).
