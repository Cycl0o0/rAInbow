# Security

These are the rules rAInbow is built to. Where one of them makes something less convenient, the rule stays.

What they are for: rAInbow starts coding agents that can change files and run commands. A prompt, a web page an agent reads, or the output of another agent must not be able to turn that into an agent running in your home directory, a dashboard reachable from the network, a secret in a log, or text being run as a command.

## 1. Where agents may work

An agent is never started in `/` or in your home directory. The working directory is made absolute and resolved through symbolic links first, and both forms are compared, so a link to either is refused too. A directory inside the home directory is fine. If `HOME` is not set, only `/` is refused.

This holds for every way of starting an agent (`ask`, relays, teams, rooms, councils, the MCP tools, the dashboard) and in both permission modes. No option, file key or tool argument turns it off.

A conversation is resumed only if rAInbow started it in the same directory. Codex gives a resumed session the directories it could write to before; a session from elsewhere is refused (`unverified_session`) because it could bring more access than this run should have.

## 2. How processes are started

Every process is started directly, with its arguments as a list. No shell is involved anywhere: nothing is joined into a command line, and no quotes, globs or variables are expanded. The prompt is one argument. Standard input of the process is closed.

rAInbow starts three kinds of process:

- one of the five CLIs, with the arguments listed in [CLIS.md](CLIS.md);
- `git worktree add --detach`, for a team task that asks for a worktree of its own;
- `/bin/ps -o ppid=` and `-o comm=`, to find out which client started the MCP server. The command line of other processes is never read: it may hold a key.

Extra arguments for a CLI (`--pass`) are accepted only from a closed list. No accepted argument can change the directory, the session, the permissions, the sandbox or the configuration of the CLI.

## 3. How processes are stopped

A CLI runs in a process group of its own. When its time is up, or its run is cancelled, the whole group is killed with `SIGKILL` and rAInbow waits up to 5 seconds for it. A polite signal would leave behind the servers and test runners an agent started.

A run is cancelled by:

- Ctrl-C, `SIGTERM` or `SIGHUP` to the `rainbow` process that runs it; a second signal makes it leave at once;
- `rainbow run cancel`, the `run_cancel` tool or the Stop button of the dashboard, from any process: the request is stored, and the process that owns the run sees it within 200 ms;
- the MCP client cancelling its call or closing the connection;
- the dashboard being stopped, for runs started from its page.

Replies already given are kept. Work an agent did on disk is left as it is: rAInbow merges nothing, cleans nothing and removes no worktree.

A run whose process died without closing it is marked as failed by the next `rainbow` command that looks at it, once it has shown no sign of life for 30 seconds.

## 4. What is kept, and how

The state directory is `$XDG_STATE_HOME/rainbow`, or `~/.local/state/rainbow`. It has mode `0700`. The database, its two SQLite companion files and `web.token` have mode `0600`. The modes are checked and repaired each time the state is opened.

rAInbow corrects those modes by path and does not open the SQLite files itself. Closing any descriptor of a file drops the locks the process holds on it, and SQLite's locks are what tell two processes apart; a `rainbow` process that lost them could have its shared memory truncated under it by the next one.

The database holds your prompts, the agents' replies, the room transcripts and the model settings. It is not encrypted. Anyone who can read your files can read it.

## 5. Environment

rAInbow reads five variables: `PATH` to find the CLIs, `HOME` and `XDG_STATE_HOME` to find its state and to know which directory to refuse, `NO_COLOR` and `TERM` to decide about colour.

It writes no variable anywhere: not to the database, not to an event, not to `doctor`, not to the dashboard. The CLIs inherit the environment rAInbow was started with, which is how they find their own keys; rAInbow does not read, set or show those.

## 6. What agents say is data

The output of a CLI is parsed, stored and shown. It is never passed to a shell, never written to a file and run, and never treated as an instruction to rAInbow. In the dashboard it is put on the page as text, never as markup. Standard error is used for the error message only, cut to 800 characters.

Changes to files are made by the agent's CLI, under its own permission rules. rAInbow does not replay commands an agent quotes, and it makes no commits.

## 7. Client configuration

rAInbow does not read or write the configuration of any client: nothing under `~/.claude*`, `~/.codex`, `~/.grok`, `~/.gemini` or `~/.config/opencode`, and no `.mcp.json`, `AGENTS.md` or `.agents/` in a project. `rainbow print-mcp` prints what to run or paste, and stops there.

## 8. Network and git

The binary contains no HTTP client. It downloads nothing, reports nothing and checks for no updates. The only socket it opens is the dashboard's, on `127.0.0.1`.

It never pushes, adds a remote or merges. A worktree it creates is local and detached.

## 9. Dashboard

- It listens on `127.0.0.1` only. There is no option for another address; only the port can be chosen. rAInbow starts no tunnel.
- Every request needs the access token: 32 random bytes from `/dev/urandom`, kept in `web.token`. It is compared in constant time. `rainbow web --new-token` replaces it.
- `rainbow web` prints the address with the token on standard output each time it starts, so that the page can be opened. Treat that line like a password: anyone who has it, and can reach the port from your machine, can do what the dashboard was started to allow.
- The page takes the token out of the address bar as soon as it loads and keeps it for the tab only. There are no cookies. The token is accepted in the address for the page itself and for the event stream, which a browser cannot give a header; everything else takes it in the `Authorization` header only.
- A request must name this server (`127.0.0.1:PORT` or `localhost:PORT`) in its `Host` header, and a call that carries an `Origin` header must come from this server too. That keeps a page on another site from using your browser to talk to the dashboard.
- The page is one document. Its script and styles are part of it and are allowed by a one-time value in the content security policy; it loads nothing from anywhere else, cannot be framed, and is not cached.
- It is read-only unless started with `--control`. Without it, the server refuses every call that changes something, whatever the page sends. With it, the page can speak in rooms, call councils, change members and models, and stop runs.
- Agents in `full` mode can be started from the page only when the dashboard runs with `--allow-full` as well.

## 10. MCP server

The MCP server speaks on standard input and output only. An MCP client can do what the command line can, including running agents in `full` mode if it asks for that: it runs with your rights, and which tools it may call without asking is decided in the client. rAInbow's own limits (the working directory, the closed list of extra arguments, the session rule) apply to it as to everything else.

Runs started through the server are stopped when the client goes away.

## 11. What is not a barrier

- `safe` mode is not a sandbox. It starts each CLI with the narrowest documented setting that still lets it edit files. What that setting holds back is up to the CLI. For Grok and OpenCode there is no such flag, and `safe` means their own default.
- In a council, members are told not to change files while they deliberate. That is a sentence in a prompt. Nothing enforces it.
- A role or a brief shapes what an agent is asked. It restricts nothing.
- Prompts are not filtered. What you, a file or another agent put into a prompt reaches the CLI as it is.
- An agent started in `full` mode can do whatever its CLI lets it, including opening ports and reading files outside the directory. rAInbow adds no flag that invites it to, and kills its process group when the run ends by timeout or cancellation.
