use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;

use rainbow_types::{
    Argv, Auto, CancelFlag, ContractError as E, Envelope, Kind, NAME, RELAY_ROUNDS_CLI, RelayMode,
    VERSION, WEB_PORT_DEFAULT, state_dir, strip_ansi,
};
use serde_json::{Value, json};

use crate::service::{self as svc, Result, invalid, parse_kind};

const HELP: &str = include_str!("../../../assets/rainbow");

enum Output {
    Silent,
    Text(String, Value),
    Json(Value),
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let mut json = false;
    let mut literal = false;
    let mut argv = Vec::new();
    for arg in args {
        if !literal && arg == "--json" {
            json = true;
        } else {
            literal |= arg == "--";
            argv.push(arg);
        }
    }
    let result = argv
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|_| invalid("Arguments must be UTF-8"))
        })
        .collect::<Result<Vec<_>>>()
        .and_then(|argv| dispatch(&argv, json));
    match result {
        Ok(Output::Silent) => ExitCode::SUCCESS,
        Ok(Output::Text(text, _)) if !json => {
            println!("{}", strip_ansi(text.trim_end_matches('\n')));
            ExitCode::SUCCESS
        }
        Ok(Output::Text(_, data) | Output::Json(data)) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&Envelope::success(data)).expect("JSON Value serializes")
                );
            } else {
                println!("{data:#}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{}", rainbow_types::error_json(&error));
            } else {
                eprintln!("{}: {}", error.code(), strip_ansi(&error.to_string()));
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(argv: &[String], json_output: bool) -> Result<Output> {
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["--help" | "-h" | "help"] => Ok(Output::Text(HELP.to_owned(), json!({"help":HELP}))),
        ["--version" | "version"] => Ok(Output::Text(format!("{NAME} {VERSION}"), svc::version())),
        ["doctor"] => Ok(Output::Json(svc::doctor())),
        ["list-ais"] => {
            let data = svc::list_ais();
            let text = data
                .as_array()
                .into_iter()
                .flatten()
                .map(|agent| {
                    format!(
                        "{}\t{}",
                        agent["kind"].as_str().unwrap_or_default(),
                        if agent["on_path"].as_bool() == Some(true) {
                            "on PATH"
                        } else {
                            "not found"
                        },
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(Output::Text(text, data))
        }
        ["print-mcp"] => Ok(Output::Json(svc::print_mcp())),
        ["mcp"] if !json_output => {
            crate::mcp::serve()?;
            Ok(Output::Silent)
        }
        ["web", tail @ ..] if !json_output => {
            let port = match *tail {
                [] => WEB_PORT_DEFAULT,
                ["--port", value] => number("--port", value)?,
                _ => return Err(invalid("Usage: rainbow web [--port PORT]")),
            };
            rainbow_web::serve(port, &state_dir())?;
            Ok(Output::Silent)
        }
        ["ask", kind, tail @ ..] => ask(parse_kind(kind)?, tail),
        ["relay", tail @ ..] => relay(tail),
        ["team", "run", path] => {
            let source = svc::file_text(Path::new(path))?;
            let input = svc::make_team(&source, CancelFlag::new())?;
            eprintln!("run_id {}", input.run_id);
            svc::execute_team(input).map(Output::Json)
        }
        ["run", "status", run_id] => svc::run_status(run_id).map(Output::Json),
        ["run", "cancel", run_id] => svc::run_cancel(run_id).map(Output::Json),
        ["run", "logs", tail @ ..] => {
            let (ids, after) = positional_logs(tail)?;
            let [id] = ids.as_slice() else {
                return Err(invalid("Usage: rainbow run logs RUN_ID [--after EVENT_ID]"));
            };
            svc::run_logs(id, after).map(Output::Json)
        }
        _ => Err(invalid("Invalid command or options; see rainbow --help")),
    }
}

fn positional_logs<'a>(args: &[&'a str]) -> Result<(Vec<&'a str>, i64)> {
    let mut iter = args.iter().copied();
    let mut ids = Vec::new();
    let mut after = 0;
    while let Some(arg) = iter.next() {
        if arg == "--after" {
            after = number(arg, next_value(arg, &mut iter)?)?;
            if after < 0 {
                return Err(invalid("--after must be non-negative"));
            }
        } else if arg.starts_with('-') {
            return Err(invalid("Unknown run logs option"));
        } else {
            ids.push(arg);
        }
    }
    Ok((ids, after))
}

fn ask(kind: Kind, args: &[&str]) -> Result<Output> {
    let mut options = svc::Ask::default();
    let mut args = args.iter().copied();
    let mut words = Vec::new();
    while let Some(arg) = args.next() {
        match arg {
            "--" => {
                words.extend(args);
                break;
            }
            "--dir" => options.cwd = next_value(arg, &mut args)?.into(),
            "--auto" => options.auto = auto(next_value(arg, &mut args)?)?,
            "--safe" => options.auto = Auto::Safe,
            "--session" => options.session = Some(next_value(arg, &mut args)?.into()),
            "--continue" => options.resume_latest = true,
            "--model" => options.model = Some(next_value(arg, &mut args)?.into()),
            "--timeout" => options.timeout = number(arg, next_value(arg, &mut args)?)?,
            "--pass" => {
                let (target, token) = assignment(next_value(arg, &mut args)?)?;
                if target != kind {
                    return Err(E::BadPass("Pass kind must match the asked agent".into()));
                }
                options.pass.push(token.into());
            }
            _ if arg.starts_with('-') => {
                return Err(invalid(
                    "Unknown ask option; use -- before a literal prompt",
                ));
            }
            _ => words.push(arg),
        }
    }
    options.prompt = words.join(" ");
    let data = svc::ask(kind, options, CancelFlag::new())?;
    Ok(Output::Text(
        data["text"].as_str().unwrap_or_default().to_owned(),
        data,
    ))
}

fn relay(args: &[&str]) -> Result<Output> {
    let mut input = svc::relay_options(RELAY_ROUNDS_CLI);
    let mut kinds = svc::default_agents();
    let mut models = HashMap::new();
    let mut pass = HashMap::<Kind, Vec<String>>::new();
    let mut goal_file: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut words = Vec::new();
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--" => {
                words.extend(args);
                break;
            }
            "--agents" => {
                kinds = next_value(arg, &mut args)?
                    .split(',')
                    .map(parse_kind)
                    .collect::<Result<_>>()?
            }
            "--dir" => input.dir = next_value(arg, &mut args)?.into(),
            "--mode" => {
                input.mode = RelayMode::parse(next_value(arg, &mut args)?)
                    .ok_or_else(|| invalid("Expected pair, force or review"))?
            }
            "--auto" => input.auto = auto(next_value(arg, &mut args)?)?,
            "--safe" => input.auto = Auto::Safe,
            "--timeout" => input.timeout_sec = number(arg, next_value(arg, &mut args)?)?,
            "--rounds" => input.rounds = number(arg, next_value(arg, &mut args)?)?,
            "--agree" => input.agree = number(arg, next_value(arg, &mut args)?)?,
            "--model" => {
                let (kind, model) = assignment(next_value(arg, &mut args)?)?;
                models.insert(kind, model.to_owned());
            }
            "--pass" => {
                let (kind, token) = assignment(next_value(arg, &mut args)?)?;
                pass.entry(kind).or_default().push(token.to_owned());
            }
            "--goal-file" => goal_file = Some(next_value(arg, &mut args)?.into()),
            "--dry-run" => dry_run = true,
            _ if arg.starts_with('-') => {
                return Err(invalid(
                    "Unknown relay option; use -- before a literal goal",
                ));
            }
            _ => words.push(arg),
        }
    }
    input.agents = svc::roster(kinds, &models, &pass)?;
    input.goal = match goal_file {
        Some(path) if words.is_empty() => svc::file_text(&path)?,
        Some(_) => return Err(invalid("Provide a goal or --goal-file, not both")),
        None => words.join(" "),
    };
    if dry_run {
        let argv = svc::dry_relay(input)?;
        let text = format_argv(&argv);
        return Ok(Output::Text(text, json!(argv)));
    }
    let data = svc::execute_relay(input, true)?;
    Ok(Output::Text(
        data["transcript"].as_str().unwrap_or_default().to_owned(),
        data,
    ))
}

fn format_argv(argv: &Argv) -> String {
    std::iter::once(&argv.bin)
        .chain(&argv.args)
        .map(|s| s.replace('\n', "\\n").replace('\r', "\\r"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn auto(s: &str) -> Result<Auto> {
    Auto::parse(s).ok_or_else(|| invalid("Expected full or safe"))
}

fn number<T: FromStr>(name: &str, s: &str) -> Result<T> {
    s.parse()
        .map_err(|_| invalid(format!("Invalid value for {name}")))
}

fn next_value<'a>(name: &str, iter: &mut impl Iterator<Item = &'a str>) -> Result<&'a str> {
    iter.next()
        .filter(|s| !s.is_empty() && !s.starts_with("--"))
        .ok_or_else(|| invalid(format!("Missing value for {name}")))
}

fn assignment(s: &str) -> Result<(Kind, &str)> {
    let (kind, value) = s
        .split_once('=')
        .ok_or_else(|| E::BadPass("Expected KIND=VALUE".into()))?;
    if value.is_empty() {
        return Err(E::BadPass("Expected non-empty value".into()));
    }
    Ok((parse_kind(kind)?, value))
}
