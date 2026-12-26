//! The `rainbow` program: the terminal commands, the MCP server and the dashboard's back end.

mod app;
mod cli;
mod client;
mod clients;
mod follow;
mod mcp;
mod ops;
mod render;
mod signals;
mod text;
mod tools;
mod views;
mod web;

use std::process::ExitCode;

pub fn run() -> ExitCode {
    cli::run(std::env::args_os().skip(1))
}
