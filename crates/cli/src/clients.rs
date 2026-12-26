//! How to register rAInbow's MCP server with each supported client. rAInbow prints
//! this and never writes a client's configuration itself.
use rainbow_types::Kind;
use serde::Serialize;
use serde_json::{Value, json};

/// The server entry most clients share.
pub fn generic() -> Value {
    json!({"mcpServers": {"rainbow": {"command": "rainbow", "args": ["mcp"]}}})
}

#[derive(Clone, Debug, Serialize)]
pub struct Setup {
    pub kind: Kind,
    pub client: &'static str,
    /// The client's own command that registers the server.
    pub command: Vec<&'static str>,
    /// Where that command writes, and what else it can do.
    pub scope: &'static str,
    /// The file to edit by hand instead.
    pub file: &'static str,
    /// What to put in that file.
    pub snippet: String,
}

const TOML_ENTRY: &str = "[mcp_servers.rainbow]\ncommand = \"rainbow\"\nargs = [\"mcp\"]";

fn pretty(value: &Value) -> String {
    format!("{value:#}")
}

pub fn setup(kind: Kind) -> Setup {
    match kind {
        Kind::Claude => Setup {
            kind,
            client: "Claude Code",
            command: vec!["claude", "mcp", "add", "rainbow", "--", "rainbow", "mcp"],
            scope: "Registers it for you in the current project. Add --scope user for every \
                    project, or --scope project to share it through .mcp.json.",
            file: ".mcp.json in the project",
            snippet: pretty(&generic()),
        },
        Kind::Codex => Setup {
            kind,
            client: "Codex",
            command: vec!["codex", "mcp", "add", "rainbow", "--", "rainbow", "mcp"],
            scope: "Writes ~/.codex/config.toml.",
            file: "~/.codex/config.toml",
            snippet: TOML_ENTRY.to_owned(),
        },
        Kind::Agy => Setup {
            kind,
            client: "Antigravity",
            command: vec!["agy", "mcp", "add", "rainbow", "--", "rainbow", "mcp"],
            scope: "Writes ~/.gemini/config/mcp_config.json, for all your projects.",
            file: "~/.gemini/config/mcp_config.json, or .agents/mcp_config.json in a workspace",
            snippet: pretty(&generic()),
        },
        Kind::Grok => Setup {
            kind,
            client: "Grok",
            command: vec!["grok", "mcp", "add", "rainbow", "--", "rainbow", "mcp"],
            scope: "Writes ~/.grok/config.toml. Add --scope project for .grok/config.toml \
                    in the current directory.",
            file: "~/.grok/config.toml, or .grok/config.toml in a project",
            snippet: TOML_ENTRY.to_owned(),
        },
        Kind::Opencode => Setup {
            kind,
            client: "OpenCode",
            command: vec!["opencode", "mcp", "add", "rainbow", "--", "rainbow", "mcp"],
            scope: "Writes the project configuration. Add --global for every project.",
            file: "opencode.json in the project, or ~/.config/opencode/opencode.json",
            snippet: pretty(&json!({
                "mcp": {"servers": {"rainbow": {"type": "local", "command": ["rainbow", "mcp"]}}}
            })),
        },
    }
}

pub fn text(setups: &[Setup]) -> String {
    setups
        .iter()
        .map(|setup| {
            format!(
                "{}\n  {}\n  {}\n\n  Or add this to {}:\n\n{}\n",
                setup.client,
                setup.command.join(" "),
                setup.scope,
                setup.file,
                setup
                    .snippet
                    .lines()
                    .map(|line| format!("    {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
