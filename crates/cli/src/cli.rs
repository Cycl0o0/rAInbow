//! The terminal front end: arguments in, text or JSON out.
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use rainbow_types::{
    AgentSpec, Auto, CancelFlag, CouncilMode, DEFAULT_MODEL, Decided, Error, Kind, NAME, RelayMode,
    Result, RunKind, RunStatus, SayMode, VERSION, WEB_PORT_DEFAULT, shutdown_requested,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::app::{App, Call, Caller};
use crate::follow::{Follower, Reporter, follow};
use crate::ops::{self, Outcome};
use crate::text::{Paint, err, out};
use crate::{clients, render, signals};

const HELP: &str = include_str!("help.txt");
const INPUT_LIMIT: u64 = 4 * 1024 * 1024;

/// What a command leaves to print once it is done.
struct Shown {
    /// For a person. `None` when the command printed as it went.
    text: Option<String>,
    /// For `--json`.
    data: Value,
    /// The command ran, but what it reports did not go well.
    failed: bool,
}

impl Shown {
    fn new(text: String, data: impl Serialize) -> Result<Self> {
        Ok(Self {
            text: Some(text),
            data: encode(data)?,
            failed: false,
        })
    }
}

fn encode(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::Io(format!("Could not encode the result: {e}")))
}

fn usage(message: impl Into<String>) -> Error {
    Error::Usage(message.into())
}

/// `{"code": ..., "message": ...}`, the shape every front end reports errors in.
pub fn error_value(error: &Error) -> Value {
    json!({"code": error.code(), "message": error.to_string()})
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    signals::install();
    let mut json = false;
    let mut literal = false;
    let mut raw = Vec::new();
    for arg in args {
        if !literal && arg == "--json" {
            json = true;
        } else {
            literal |= arg == "--";
            raw.push(arg);
        }
    }
    let session = Session {
        app: App::new(),
        json,
        out: Paint::stdout(),
        err: Paint::stderr(),
        run_id: Mutex::default(),
    };
    let result = raw
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|_| usage("Arguments must be UTF-8"))
        })
        .collect::<Result<Vec<String>>>()
        .and_then(|argv| {
            let words: Vec<&str> = argv.iter().map(String::as_str).collect();
            session.dispatch(&words)
        });
    match result {
        Ok(shown) => {
            if json {
                out(&json!({"ok": true, "data": shown.data}).to_string());
            } else if let Some(text) = shown.text {
                out(text.trim_end_matches('\n'));
            }
            ExitCode::from(u8::from(shown.failed))
        }
        Err(error) => {
            if json {
                let mut envelope = json!({"ok": false, "error": error_value(&error)});
                if let Some(id) = session.run_id() {
                    envelope["run_id"] = json!(id);
                }
                out(&envelope.to_string());
            } else {
                err(&format!(
                    "{} {}",
                    session.err.bad(&format!("{}:", error.code())),
                    crate::text::clean(&error.to_string())
                ));
            }
            ExitCode::from(match error {
                Error::Cancelled if shutdown_requested() => signals::INTERRUPTED,
                Error::Usage(_)
                | Error::UnknownKind(_)
                | Error::BadPass(_)
                | Error::BadModel(_)
                | Error::BadName(_)
                | Error::BadRole(_)
                | Error::BadParallelism(_)
                | Error::MissingGoal
                | Error::MissingPrompt
                | Error::NeedAgents
                | Error::TooManyAgy => 2,
                _ => 1,
            })
        }
    }
}

struct Session {
    app: Arc<App>,
    json: bool,
    out: Paint,
    err: Paint,
    /// The run this command started or looked at, for error reports.
    run_id: Mutex<Option<String>>,
}

enum Arg<'a> {
    Flag(&'a str),
    Word(&'a str),
}

/// The words of a command line after the command itself.
struct Args<'a> {
    words: std::slice::Iter<'a, &'a str>,
    literal: bool,
}

impl<'a> Args<'a> {
    fn new(words: &'a [&'a str]) -> Self {
        Self {
            words: words.iter(),
            literal: false,
        }
    }

    fn next(&mut self) -> Option<Arg<'a>> {
        let word = *self.words.next()?;
        if self.literal {
            return Some(Arg::Word(word));
        }
        if word == "--" {
            self.literal = true;
            return self.next();
        }
        // A lone dash is a word: it stands for standard input.
        Some(if word.len() > 1 && word.starts_with('-') {
            Arg::Flag(word)
        } else {
            Arg::Word(word)
        })
    }

    /// The value of the flag just read, whatever it looks like.
    fn raw(&mut self, flag: &str) -> Result<&'a str> {
        self.words
            .next()
            .copied()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| usage(format!("{flag} needs a value")))
    }

    /// The value of the flag just read. Another flag in its place is a slip, not a value.
    fn value(&mut self, flag: &str) -> Result<&'a str> {
        self.raw(flag)
            .ok()
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| usage(format!("{flag} needs a value")))
    }

    fn number<T: FromStr>(&mut self, flag: &str) -> Result<T> {
        self.value(flag)?
            .parse()
            .map_err(|_| usage(format!("{flag} needs a number")))
    }

    fn parsed<T>(&mut self, flag: &str, parse: fn(&str) -> Option<T>, expected: &str) -> Result<T> {
        parse(self.value(flag)?).ok_or_else(|| usage(format!("{flag} takes {expected}")))
    }
}

fn unknown(flag: &str, command: &str) -> Error {
    usage(format!(
        "Unknown option {flag} for `rainbow {command}`. Put -- before text that starts with a dash."
    ))
}

fn kind(word: &str) -> Result<Kind> {
    Kind::parse(word).ok_or_else(|| Error::UnknownKind(word.to_owned()))
}

/// `KIND=VALUE`, as `--model` and `--pass` take it.
fn assignment(text: &str) -> Result<(Kind, &str)> {
    let (name, value) = text
        .split_once('=')
        .filter(|(_, value)| !value.is_empty())
        .ok_or_else(|| usage(format!("Expected KIND=VALUE, got {text}")))?;
    Ok((kind(name)?, value))
}

fn auto(args: &mut Args, flag: &str) -> Result<Auto> {
    args.parsed(flag, Auto::parse, "safe or full")
}

fn read_input(path: &str) -> Result<String> {
    if path != "-" {
        return ops::read_text_file(Path::new(path));
    }
    let mut text = String::new();
    std::io::stdin()
        .lock()
        .take(INPUT_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| Error::Io(format!("Could not read standard input: {}", e.kind())))?;
    if text.len() as u64 > INPUT_LIMIT {
        return Err(Error::Io("Standard input is larger than 4 MiB".into()));
    }
    Ok(text)
}

/// Words on the command line or the contents of a file, one of the two.
fn words_or_file(words: &[&str], file: Option<&str>, what: &str) -> Result<String> {
    match file {
        Some(_) if !words.is_empty() => Err(usage(format!(
            "Give the {what} as words or as a file, not both"
        ))),
        Some(path) => read_input(path),
        None => Ok(words.join(" ")),
    }
}

fn council_args(rest: &[&str], command: &str) -> Result<ops::CouncilArgs> {
    let mut request = ops::CouncilArgs::default();
    let mut words = Vec::new();
    let mut motion_file = None;
    let mut args = Args::new(rest);
    while let Some(arg) = args.next() {
        match arg {
            Arg::Word(word) => words.push(word),
            Arg::Flag("--mode") => {
                request.mode = Some(args.parsed(
                    "--mode",
                    CouncilMode::parse,
                    "express, standard, advanced, expert, grand or adaptive",
                )?);
            }
            Arg::Flag("--agents") => {
                request.agents = args
                    .value("--agents")?
                    .split(',')
                    .map(AgentSpec::parse)
                    .collect::<Result<_>>()?;
            }
            Arg::Flag("--name") => request.name = Some(args.value("--name")?.to_owned()),
            Arg::Flag("--rounds") => request.rounds = Some(args.number("--rounds")?),
            Arg::Flag("--threshold") => request.threshold = Some(args.number("--threshold")?),
            Arg::Flag("--parallelism") => request.parallelism = Some(args.number("--parallelism")?),
            Arg::Flag("--execute") => request.execute = Some(true),
            Arg::Flag("--file") => request.path = Some(args.value("--file")?.into()),
            Arg::Flag("--motion-file") => motion_file = Some(args.value("--motion-file")?),
            Arg::Flag("--dir") => request.cwd = Some(args.value("--dir")?.into()),
            Arg::Flag("--auto") => request.auto = Some(auto(&mut args, "--auto")?),
            Arg::Flag("--safe") => request.auto = Some(Auto::Safe),
            Arg::Flag("--timeout") => request.timeout = Some(args.number("--timeout")?),
            Arg::Flag(flag) => return Err(unknown(flag, command)),
        }
    }
    request.motion = words_or_file(&words, motion_file, "motion")?;
    Ok(request)
}

/// Prints what happens in the run a command started, while the command waits for it.
struct Live<'a> {
    session: &'a Session,
    follower: Follower,
}

impl<'a> Live<'a> {
    fn new(session: &'a Session) -> Self {
        Self {
            session,
            follower: Follower::default(),
        }
    }

    fn started(&self, run_id: &str) {
        self.session.note_run(run_id);
        if self.session.json {
            return;
        }
        err(&self.session.err.dim(&format!("run {run_id}")));
        // Without a printer the command still works; it just reports at the end only.
        if let Ok(store) = self.session.app.store()
            && let Ok(catalog) = store.catalog()
        {
            let reporter = Reporter::new(catalog, false);
            self.follower
                .start(store, run_id, move |event| reporter.show(event));
        }
    }

    /// Print what is left and stop following.
    fn finish(&self) {
        self.follower.finish();
    }
}

impl Session {
    fn call<'a>(&'a self, started: &'a (dyn Fn(&str) + Sync)) -> Call<'a> {
        Call {
            app: &self.app,
            caller: Caller::Cli,
            cancel: CancelFlag::new(),
            started,
        }
    }

    fn quiet(&self) -> Call<'_> {
        Call::new(&self.app, Caller::Cli)
    }

    fn note_run(&self, id: &str) {
        *self.run_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(id.to_owned());
    }

    fn run_id(&self) -> Option<String> {
        self.run_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn dispatch(&self, words: &[&str]) -> Result<Shown> {
        match words {
            [] | ["help" | "--help" | "-h"] => {
                Shown::new(format!("{NAME} {VERSION}\n\n{HELP}"), json!({"help": HELP}))
            }
            ["version" | "--version" | "-V"] => {
                Shown::new(format!("{NAME} {VERSION}"), ops::version())
            }
            ["list-ais"] => {
                let agents = ops::list_ais(&self.quiet())?;
                Shown::new(render::agents(self.out, &agents), &agents)
            }
            ["doctor"] => {
                let report = ops::doctor(&self.quiet())?;
                Shown::new(render::doctor(self.out, &report), &report)
            }
            ["print-mcp", rest @ ..] => self.print_mcp(rest),
            ["mcp"] if !self.json => {
                crate::mcp::serve(&self.app)?;
                Ok(Shown {
                    text: None,
                    data: Value::Null,
                    failed: false,
                })
            }
            ["web", rest @ ..] if !self.json => self.web(rest),
            ["mcp" | "web", ..] => Err(usage(
                "This command serves until stopped and has no JSON output",
            )),
            ["ask", who, rest @ ..] => self.ask(kind(who)?, rest),
            ["ask"] => Err(usage("Usage: rainbow ask KIND [options] PROMPT")),
            ["relay", rest @ ..] => self.relay(rest),
            ["team", "run", rest @ ..] => self.team_run(rest),
            ["team", "check", path] => {
                let plan = ops::team_check(
                    &self.quiet(),
                    ops::TeamArgs {
                        path: Some((*path).into()),
                        ..Default::default()
                    },
                )?;
                Shown::new(render::plan(self.out, &plan), &plan)
            }
            ["team", ..] => Err(usage(
                "Usage: rainbow team run FILE [--parallelism N] [--dir DIR], or rainbow team check FILE",
            )),
            ["room", rest @ ..] => self.room(rest),
            ["council", rest @ ..] => self.council(rest),
            ["models", rest @ ..] => self.models(rest),
            ["run", rest @ ..] => self.runs(rest),
            [other, ..] => Err(usage(format!(
                "Unknown command: {other}. See rainbow --help."
            ))),
        }
    }

    fn print_mcp(&self, rest: &[&str]) -> Result<Shown> {
        let kinds: Vec<Kind> = match rest {
            [] => {
                let config = clients::generic();
                return Shown::new(format!("{config:#}"), &config);
            }
            ["--client", "all"] => Kind::ALL.to_vec(),
            ["--client", name] => vec![kind(name)?],
            _ => return Err(usage("Usage: rainbow print-mcp [--client KIND|all]")),
        };
        let setups: Vec<_> = kinds.into_iter().map(clients::setup).collect();
        Shown::new(clients::text(&setups), &setups)
    }

    fn web(&self, rest: &[&str]) -> Result<Shown> {
        let mut options = crate::web::Options {
            port: WEB_PORT_DEFAULT,
            control: false,
            allow_full: false,
            new_token: false,
        };
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Flag("--port") => options.port = args.number("--port")?,
                Arg::Flag("--control") => options.control = true,
                Arg::Flag("--allow-full") => options.allow_full = true,
                Arg::Flag("--new-token") => options.new_token = true,
                Arg::Flag(flag) => return Err(unknown(flag, "web")),
                Arg::Word(_) => {
                    return Err(usage(
                        "Usage: rainbow web [--port PORT] [--control] [--allow-full] [--new-token]",
                    ));
                }
            }
        }
        if options.allow_full && !options.control {
            return Err(usage(
                "--allow-full only makes sense together with --control",
            ));
        }
        crate::web::serve(&self.app, &options)?;
        Ok(Shown {
            text: None,
            data: Value::Null,
            failed: false,
        })
    }

    fn ask(&self, kind: Kind, rest: &[&str]) -> Result<Shown> {
        let mut request = ops::AskArgs::default();
        let mut words = Vec::new();
        let mut file = None;
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Word(word) => words.push(word),
                Arg::Flag("--model") => request.model = Some(args.value("--model")?.into()),
                Arg::Flag("--continue") => request.resume = true,
                Arg::Flag("--session") => request.session = Some(args.value("--session")?.into()),
                Arg::Flag("--dir") => request.cwd = Some(args.value("--dir")?.into()),
                Arg::Flag("--auto") => request.auto = Some(auto(&mut args, "--auto")?),
                Arg::Flag("--safe") => request.auto = Some(Auto::Safe),
                Arg::Flag("--timeout") => request.timeout = Some(args.number("--timeout")?),
                Arg::Flag("--file") => file = Some(args.value("--file")?),
                Arg::Flag("--pass") => {
                    let value = args.raw("--pass")?;
                    // `--pass claude=--verbose` as before, or just `--pass --verbose`.
                    let token = match value.split_once('=') {
                        Some((name, token)) if Kind::parse(name).is_some() => {
                            if Kind::parse(name) != Some(kind) {
                                return Err(Error::BadPass(format!(
                                    "{value} is for another agent than the one asked"
                                )));
                            }
                            token
                        }
                        _ => value,
                    };
                    request.pass.push(token.to_owned());
                }
                Arg::Flag(flag) => return Err(unknown(flag, "ask")),
            }
        }
        request.prompt = words_or_file(&words, file, "prompt")?;
        let catalog = self.app.catalog()?;
        let model = catalog.choose(kind, request.model.as_deref());
        let agent = catalog.title(kind, model.as_deref());
        let started = |id: &str| {
            self.note_run(id);
            if !self.json {
                err(&self.err.dim(&format!("{agent} is working · run {id}")));
            }
        };
        let Outcome::Done(reply) = ops::ask(&self.call(&started), kind, request)? else {
            unreachable!("the terminal waits for its runs");
        };
        if !self.json {
            let mut facts = vec![reply.agent.clone()];
            facts.extend(Some(reply.stats.clone()).filter(|stats| !stats.is_empty()));
            facts.extend(reply.session.as_ref().map(|id| format!("session {id}")));
            err(&self.err.dim(&facts.join(" · ")));
        }
        Shown::new(crate::text::clean(&reply.text), &reply)
    }

    fn relay(&self, rest: &[&str]) -> Result<Shown> {
        let mut request = ops::RelayArgs::default();
        let mut words = Vec::new();
        let mut file = None;
        let mut dry_run = false;
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Word(word) => words.push(word),
                Arg::Flag("--agents") => {
                    request.agents = Some(
                        args.value("--agents")?
                            .split(',')
                            .map(AgentSpec::parse)
                            .collect::<Result<_>>()?,
                    );
                }
                Arg::Flag("--mode") => {
                    request.mode =
                        Some(args.parsed("--mode", RelayMode::parse, "pair, force or review")?);
                }
                Arg::Flag("--rounds") => request.rounds = Some(args.number("--rounds")?),
                Arg::Flag("--agree") => request.agree = Some(args.number("--agree")?),
                Arg::Flag("--dir") => request.cwd = Some(args.value("--dir")?.into()),
                Arg::Flag("--auto") => request.auto = Some(auto(&mut args, "--auto")?),
                Arg::Flag("--safe") => request.auto = Some(Auto::Safe),
                Arg::Flag("--timeout") => request.timeout = Some(args.number("--timeout")?),
                Arg::Flag("--model") => {
                    let (kind, model) = assignment(args.value("--model")?)?;
                    request.models.insert(kind, model.to_owned());
                }
                Arg::Flag("--pass") => {
                    let (kind, token) = assignment(args.raw("--pass")?)
                        .map_err(|_| Error::BadPass("Expected KIND=FLAG".into()))?;
                    request.pass.entry(kind).or_default().push(token.to_owned());
                }
                Arg::Flag("--goal-file" | "--file") => file = Some(args.value("--goal-file")?),
                Arg::Flag("--dry-run") => dry_run = true,
                Arg::Flag(flag) => return Err(unknown(flag, "relay")),
            }
        }
        request.goal = words_or_file(&words, file, "goal")?;
        if dry_run {
            let argv = ops::relay_dry(&self.quiet(), request)?;
            return Shown::new(render::argv(&argv), &argv);
        }
        let live = Live::new(self);
        let started = |id: &str| live.started(id);
        let result = ops::relay(&self.call(&started), request);
        live.finish();
        let Outcome::Done(relay) = result? else {
            unreachable!("the terminal waits for its runs");
        };
        if !self.json {
            err(&self.err.dim(&if relay.converged {
                format!("The agents signed off after {} turns.", relay.turns_run)
            } else {
                format!(
                    "Stopped at the limit of {} turns without a sign-off.",
                    relay.turns_run
                )
            }));
        }
        Ok(Shown {
            text: None,
            data: encode(&relay)?,
            failed: false,
        })
    }

    fn team_run(&self, rest: &[&str]) -> Result<Shown> {
        let mut request = ops::TeamArgs::default();
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Word(path) if request.path.is_none() => request.path = Some(path.into()),
                Arg::Word(_) => return Err(usage("Give one team file")),
                Arg::Flag("--parallelism") => {
                    request.parallelism = Some(args.number("--parallelism")?)
                }
                Arg::Flag("--dir") => request.cwd = Some(args.value("--dir")?.into()),
                Arg::Flag(flag) => return Err(unknown(flag, "team run")),
            }
        }
        if request.path.is_none() {
            return Err(usage(
                "Usage: rainbow team run FILE [--parallelism N] [--dir DIR]",
            ));
        }
        let live = Live::new(self);
        let started = |id: &str| live.started(id);
        let result = ops::team_run(&self.call(&started), request);
        live.finish();
        match result {
            Ok(Outcome::Done(view)) => Shown::new(render::run(self.out, &view), &view),
            Ok(Outcome::Started(_)) => unreachable!("the terminal waits for its runs"),
            Err(error) => {
                // The table says which task failed and which were skipped because of it.
                if !self.json
                    && let Some(id) = self.run_id()
                    && let Ok(view) = ops::run_status(&self.quiet(), ops::RunRef { run_id: id })
                {
                    out(&render::run(self.out, &view));
                }
                Err(error)
            }
        }
    }

    fn room(&self, rest: &[&str]) -> Result<Shown> {
        let call = self.quiet();
        match rest {
            ["create", name, rest @ ..] => {
                let mut request = ops::RoomCreateArgs {
                    name: (*name).to_owned(),
                    ..Default::default()
                };
                let mut args = Args::new(rest);
                while let Some(arg) = args.next() {
                    match arg {
                        Arg::Word(spec) => request.agents.push(AgentSpec::parse(spec)?),
                        Arg::Flag("--topic") => request.topic = args.value("--topic")?.to_owned(),
                        Arg::Flag("--dir") => request.cwd = Some(args.value("--dir")?.into()),
                        Arg::Flag("--auto") => request.auto = Some(auto(&mut args, "--auto")?),
                        Arg::Flag("--safe") => request.auto = Some(Auto::Safe),
                        Arg::Flag("--timeout") => request.timeout = Some(args.number("--timeout")?),
                        Arg::Flag(flag) => return Err(unknown(flag, "room create")),
                    }
                }
                let room = ops::room_create(&call, request)?;
                Shown::new(render::room(self.out, &room), &room)
            }
            ["list"] | ["list", "--all"] => {
                let rooms = ops::room_list(
                    &call,
                    ops::RoomListArgs {
                        all: rest.len() == 2,
                    },
                )?;
                Shown::new(render::rooms(self.out, &rooms), &rooms)
            }
            ["show", room, rest @ ..] => {
                let limit = match rest {
                    [] => None,
                    ["--last", count] => {
                        Some(count.parse().map_err(|_| usage("--last needs a number"))?)
                    }
                    _ => return Err(usage("Usage: rainbow room show ROOM [--last N]")),
                };
                let detail = ops::room_show(
                    &call,
                    ops::RoomShowArgs {
                        room: (*room).to_owned(),
                        after: None,
                        limit,
                    },
                )?;
                Shown::new(render::room_detail(self.out, &detail), &detail)
            }
            ["say", room, rest @ ..] => self.room_say(room, rest),
            ["invite", room, spec, rest @ ..] => {
                let (role, rest) = match rest {
                    ["--role", role, rest @ ..] => (Some((*role).to_owned()), rest),
                    rest => (None, rest),
                };
                let brief = match rest {
                    [] => String::new(),
                    ["--brief", brief @ ..] if !brief.is_empty() => brief.join(" "),
                    _ => {
                        return Err(usage(
                            "Usage: rainbow room invite ROOM AGENT [--role ROLE] [--brief TEXT]",
                        ));
                    }
                };
                let view = ops::room_invite(
                    &call,
                    ops::RoomInviteArgs {
                        room: (*room).to_owned(),
                        agent: AgentSpec::parse(spec)?,
                        role,
                        brief,
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["role", room, member, role] => {
                let view = ops::room_set_member(
                    &call,
                    ops::RoomMemberArgs {
                        room: (*room).to_owned(),
                        member: (*member).to_owned(),
                        model: None,
                        brief: None,
                        role: Some((*role).to_owned()),
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["dismiss", room, member] => {
                let view = ops::room_dismiss(
                    &call,
                    ops::RoomMemberRef {
                        room: (*room).to_owned(),
                        member: (*member).to_owned(),
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["model", room, member, model] => {
                let view = ops::room_set_member(
                    &call,
                    ops::RoomMemberArgs {
                        room: (*room).to_owned(),
                        member: (*member).to_owned(),
                        model: Some((*model).to_owned()),
                        brief: None,
                        role: None,
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["brief", room, member, text @ ..] => {
                let view = ops::room_set_member(
                    &call,
                    ops::RoomMemberArgs {
                        room: (*room).to_owned(),
                        member: (*member).to_owned(),
                        model: None,
                        brief: Some(text.join(" ")),
                        role: None,
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["topic", room, text @ ..] => {
                let view = ops::room_update(
                    &call,
                    ops::RoomUpdateArgs {
                        room: (*room).to_owned(),
                        topic: Some(text.join(" ")),
                        closed: None,
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            [action @ ("close" | "reopen"), room] => {
                let view = ops::room_update(
                    &call,
                    ops::RoomUpdateArgs {
                        room: (*room).to_owned(),
                        topic: None,
                        closed: Some(*action == "close"),
                    },
                )?;
                Shown::new(render::room(self.out, &view), &view)
            }
            ["delete", room] => {
                let deleted = ops::room_delete(
                    &call,
                    ops::RoomRef {
                        room: (*room).to_owned(),
                    },
                )?;
                Shown::new(format!("Deleted room {}.", deleted.room), &deleted)
            }
            ["export", room, rest @ ..] => {
                let markdown = match rest {
                    [] | ["--format", "md"] => true,
                    ["--format", "json"] => false,
                    _ => return Err(usage("Usage: rainbow room export ROOM [--format md|json]")),
                };
                let (view, messages) = ops::room_transcript(&call, room)?;
                let data = json!({"room": view, "messages": messages});
                if markdown {
                    Shown::new(render::room_markdown(&view, &messages), &data)
                } else {
                    Shown::new(format!("{data:#}"), &data)
                }
            }
            _ => Err(usage(
                "Usage: rainbow room create|list|show|say|invite|dismiss|model|role|brief|topic|close|reopen|delete|export ... (see rainbow --help)",
            )),
        }
    }

    fn room_say(&self, room: &str, rest: &[&str]) -> Result<Shown> {
        let mut request = ops::RoomSayArgs {
            room: room.to_owned(),
            ..Default::default()
        };
        let mut words = Vec::new();
        let mut file = None;
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Word(word) => words.push(word),
                Arg::Flag("--to") => {
                    request
                        .to
                        .extend(args.value("--to")?.split(',').map(str::to_owned));
                }
                Arg::Flag("--relay") => request.mode = Some(SayMode::Relay),
                Arg::Flag("--council") => request.mode = Some(SayMode::Council),
                Arg::Flag("--rounds") => request.rounds = Some(args.number("--rounds")?),
                Arg::Flag("--agree") => request.agree = Some(args.number("--agree")?),
                Arg::Flag("--threshold") => request.threshold = Some(args.number("--threshold")?),
                Arg::Flag("--parallelism") => {
                    request.parallelism = Some(args.number("--parallelism")?);
                }
                Arg::Flag("--execute") => request.execute = Some(true),
                Arg::Flag("--file") => file = Some(args.value("--file")?),
                Arg::Flag(flag) => return Err(unknown(flag, "room say")),
            }
        }
        request.text = words_or_file(&words, file, "message")?;
        let live = Live::new(self);
        let started = |id: &str| live.started(id);
        let result = ops::room_say(&self.call(&started), request);
        live.finish();
        let Outcome::Done(said) = result? else {
            unreachable!("the terminal waits for its runs");
        };
        if said.council.is_some() {
            return self.decided(&said, false);
        }
        if !self.json {
            let asked = said.replies.len() + said.failures.len();
            let line = match said.converged {
                Some(true) => format!("The members signed off after {} turns.", said.replies.len()),
                Some(false) => format!(
                    "Stopped after {} turns without a sign-off.",
                    said.replies.len()
                ),
                None if said.failures.is_empty() => String::new(),
                None => format!("{} of {asked} replied.", said.replies.len()),
            };
            if !line.is_empty() {
                err(&self.err.dim(&line));
            }
        }
        Ok(Shown {
            text: None,
            failed: !said.failures.is_empty(),
            data: encode(&said)?,
        })
    }

    fn council(&self, rest: &[&str]) -> Result<Shown> {
        match rest {
            ["roles"] => {
                let roles = ops::council_roles();
                Shown::new(render::roles(self.out, &roles), &roles)
            }
            ["check", rest @ ..] => {
                let request = council_args(rest, "council check")?;
                let plan = ops::council_check(&self.quiet(), request)?;
                Shown::new(render::council_plan(self.out, &plan), &plan)
            }
            ["run", rest @ ..] => {
                let request = council_args(rest, "council run")?;
                let live = Live::new(self);
                let started = |id: &str| live.started(id);
                let result = ops::council_run(&self.call(&started), request);
                live.finish();
                let Outcome::Done(said) = result? else {
                    unreachable!("the terminal waits for its runs");
                };
                self.decided(&said, true)
            }
            _ => Err(usage(
                "Usage: rainbow council run [options] MOTION | check [options] [MOTION] | roles (see rainbow --help)",
            )),
        }
    }

    /// Say how a council ended, once its members have been printed as they spoke.
    fn decided(&self, said: &ops::SayView, new_room: bool) -> Result<Shown> {
        let Some(council) = &said.council else {
            return Err(Error::Io("The council ended without a decision".into()));
        };
        let reviewed = council
            .work
            .as_ref()
            .is_none_or(|work| work.passed == Some(true));
        if !self.json {
            let mut lines = Vec::new();
            let last = council.rounds.last();
            lines.push(match (council.outcome, last) {
                (Decided::Carried, Some(tally)) => format!(
                    "Carried in round {}: {} of {} approve the proposal of {}.",
                    tally.round,
                    tally.approve.len(),
                    tally.approve.len() + tally.reject.len() + tally.abstain.len(),
                    council.chair
                ),
                _ => format!(
                    "No proposal got the votes in {} {}, so {} decided.",
                    council.rounds.len(),
                    if council.rounds.len() == 1 {
                        "round"
                    } else {
                        "rounds"
                    },
                    council.chair
                ),
            });
            if !council.dissent.is_empty() {
                lines.push(format!("Against: {}.", council.dissent.join(", ")));
            }
            if let Some(work) = &council.work {
                lines.push(format!(
                    "Carried out by {}, reviewed by {}: {}.",
                    work.executor,
                    work.reviewer,
                    match work.passed {
                        Some(true) => "passed".to_owned(),
                        Some(false) => format!("not passed after {} hand-ins", work.attempts),
                        None => "not reviewed".to_owned(),
                    }
                ));
            }
            for failure in &said.failures {
                lines.push(format!(
                    "{} did not answer: {}",
                    failure.agent, failure.message
                ));
            }
            if new_room {
                lines.push(format!(
                    "The council sits in room {0}. Put another motion with: rainbow room say {0} --council MOTION",
                    said.room
                ));
            }
            for line in lines {
                err(&self.err.dim(&crate::text::clean(&line)));
            }
        }
        Ok(Shown {
            text: None,
            failed: !reviewed,
            data: encode(said)?,
        })
    }

    fn models(&self, rest: &[&str]) -> Result<Shown> {
        let call = self.quiet();
        match rest {
            [] | ["list"] => {
                let models = ops::models(&call, ops::ModelsArgs::default())?;
                Shown::new(render::models(self.out, &models), &models)
            }
            ["default", name, model] => {
                let view = ops::set_default_model(
                    &call,
                    ops::DefaultModelArgs {
                        kind: kind(name)?,
                        model: Some((*model).to_owned()),
                    },
                )?;
                let text = if *model == DEFAULT_MODEL {
                    format!(
                        "{} follows its own default again: {}.",
                        view.label, view.agent
                    )
                } else {
                    format!("{} now runs {}.", view.label, view.agent)
                };
                Shown::new(text, &view)
            }
            ["discover"] | ["discover", _] => {
                let kind = rest.get(1).map(|name| kind(name)).transpose()?;
                let found = ops::discover_models(&call, ops::ModelsArgs { kind })?;
                Shown::new(render::discovery(self.out, &found), &found)
            }
            ["add", name, model, rest @ ..] => {
                let label = match rest {
                    [] => None,
                    ["--label", label @ ..] if !label.is_empty() => Some(label.join(" ")),
                    _ => return Err(usage("Usage: rainbow models add KIND MODEL [--label TEXT]")),
                };
                let view = ops::add_model(
                    &call,
                    ops::ModelArgs {
                        kind: kind(name)?,
                        model: (*model).to_owned(),
                        label,
                    },
                )?;
                Shown::new(format!("Added {model} for {}.", view.label), &view)
            }
            ["remove", name, model] => {
                let view = ops::remove_model(
                    &call,
                    ops::ModelArgs {
                        kind: kind(name)?,
                        model: (*model).to_owned(),
                        label: None,
                    },
                )?;
                Shown::new(format!("Removed {model} from {}.", view.label), &view)
            }
            [name] | ["list", name] => {
                let models = ops::models(
                    &call,
                    ops::ModelsArgs {
                        kind: Some(kind(name)?),
                    },
                )?;
                Shown::new(render::models(self.out, &models), &models)
            }
            _ => Err(usage(
                "Usage: rainbow models [KIND] | default KIND MODEL | discover [KIND] | add KIND MODEL [--label TEXT] | remove KIND MODEL",
            )),
        }
    }

    fn runs(&self, rest: &[&str]) -> Result<Shown> {
        let call = self.quiet();
        match rest {
            ["list", rest @ ..] => {
                let mut request = ops::RunListArgs::default();
                let mut args = Args::new(rest);
                while let Some(arg) = args.next() {
                    match arg {
                        Arg::Flag("--active") => request.active = true,
                        Arg::Flag("--kind") => {
                            request.kind = Some(args.parsed(
                                "--kind",
                                RunKind::parse,
                                "ask, relay, team, room or council",
                            )?);
                        }
                        Arg::Flag("--status") => {
                            request.status = Some(args.parsed(
                                "--status",
                                RunStatus::parse,
                                "queued, running, succeeded, failed, cancelled or timed_out",
                            )?);
                        }
                        Arg::Flag("--room") => {
                            request.room = Some(args.value("--room")?.to_owned())
                        }
                        Arg::Flag("--limit") => request.limit = Some(args.number("--limit")?),
                        Arg::Flag(flag) => return Err(unknown(flag, "run list")),
                        Arg::Word(_) => return Err(usage("rainbow run list takes options only")),
                    }
                }
                let runs = ops::run_list(&call, request)?;
                Shown::new(render::runs(self.out, &runs), &runs)
            }
            ["status", id] => {
                let view = ops::run_status(
                    &call,
                    ops::RunRef {
                        run_id: (*id).to_owned(),
                    },
                )?;
                Shown::new(render::run(self.out, &view), &view)
            }
            ["logs", id, rest @ ..] => self.run_logs(id, rest),
            ["wait", id, rest @ ..] => {
                let timeout = match rest {
                    [] => None,
                    ["--timeout", seconds] => Some(
                        seconds
                            .parse()
                            .map_err(|_| usage("--timeout needs a number"))?,
                    ),
                    _ => return Err(usage("Usage: rainbow run wait RUN [--timeout SEC]")),
                };
                let view = ops::run_wait(
                    &call,
                    ops::RunWaitArgs {
                        run_id: (*id).to_owned(),
                        timeout,
                    },
                )?;
                let mut shown = Shown::new(render::run(self.out, &view), &view)?;
                shown.failed = view.run.record.status != RunStatus::Succeeded;
                Ok(shown)
            }
            ["cancel", id] => {
                let cancelled = ops::run_cancel(
                    &call,
                    ops::RunRef {
                        run_id: (*id).to_owned(),
                    },
                )?;
                let text = if cancelled.cancel_requested {
                    format!("Asked run {} to stop.", cancelled.run_id)
                } else {
                    format!(
                        "Run {} is already over: {}.",
                        cancelled.run_id,
                        crate::views::outcome(cancelled.status)
                    )
                };
                Shown::new(text, &cancelled)
            }
            _ => Err(usage(
                "Usage: rainbow run list | status RUN | logs RUN [--after EVENT] [--follow] | wait RUN [--timeout SEC] | cancel RUN",
            )),
        }
    }

    fn run_logs(&self, id: &str, rest: &[&str]) -> Result<Shown> {
        let mut after: u64 = 0;
        let mut following = false;
        let mut args = Args::new(rest);
        while let Some(arg) = args.next() {
            match arg {
                Arg::Flag("--after") => after = args.number("--after")?,
                Arg::Flag("--follow" | "-f") => following = true,
                Arg::Flag(flag) => return Err(unknown(flag, "run logs")),
                Arg::Word(_) => {
                    return Err(usage(
                        "Usage: rainbow run logs RUN [--after EVENT] [--follow]",
                    ));
                }
            }
        }
        let call = self.quiet();
        let events = ops::run_logs(
            &call,
            ops::RunLogsArgs {
                run_id: id.to_owned(),
                after,
                limit: Some(2000),
            },
        )?;
        let reporter = Reporter::new(self.app.catalog()?, true);
        if !following {
            if !self.json {
                events.iter().for_each(|event| reporter.show(event));
            }
            return Ok(Shown {
                text: None,
                data: encode(&events)?,
                failed: false,
            });
        }
        // Following prints as it goes in both modes: one JSON event per line with --json.
        let show = |event: &crate::views::EventView| {
            if self.json {
                out(&serde_json::to_string(event).unwrap_or_default());
            } else {
                reporter.show(event);
            }
        };
        events.iter().for_each(show);
        let ended = events.last().is_some_and(|event| event.kind == "done");
        if !ended {
            let run = ops::run_status(
                &call,
                ops::RunRef {
                    run_id: id.to_owned(),
                },
            )?;
            let store = self
                .app
                .read()?
                .ok_or_else(|| Error::not_found(format!("Run {id}")))?;
            let cursor = events.last().map_or(after as i64, |event| event.id);
            follow(
                &store,
                &run.run.record.id,
                cursor,
                &AtomicBool::new(false),
                show,
            )?;
        }
        // The lines above were the output; the JSON envelope would only repeat them.
        std::process::exit(0);
    }
}
