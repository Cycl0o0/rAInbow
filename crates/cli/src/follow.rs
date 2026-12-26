//! Following a run through its events, and saying what each one means.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rainbow_store::Store;
use rainbow_types::{Catalog, Kind, Result, parse_review, parse_vote, shutdown_requested};
use serde_json::Value;

use crate::text::{Paint, clean, err, out};
use crate::views::{EventView, speaker};

const POLL: Duration = Duration::from_millis(150);

/// Follows one run on a thread of its own, for a caller that is busy waiting for it.
#[derive(Default)]
pub struct Follower {
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Follower {
    /// Hand every event of the run to `each` from now on. Without a thread to do it
    /// on, the caller simply hears nothing until the run is over.
    pub fn start(
        &self,
        store: Arc<Store>,
        run_id: &str,
        each: impl FnMut(&EventView) + Send + 'static,
    ) {
        let stop = self.stop.clone();
        let id = run_id.to_owned();
        let thread = thread::Builder::new()
            .name("rainbow-follow".into())
            .spawn(move || drop(follow(&store, &id, 0, &stop, each)));
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = thread.ok();
    }

    /// Hand over what is left and stop.
    pub fn finish(&self) {
        self.stop.store(true, Ordering::Release);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

/// Feed every event of a run after `cursor` to `each`, as they arrive, until the run's
/// last event, `stop`, or a request to shut down. Returns the last event ID seen.
pub fn follow(
    store: &Store,
    run_id: &str,
    mut cursor: i64,
    stop: &AtomicBool,
    mut each: impl FnMut(&EventView),
) -> Result<i64> {
    loop {
        // Read before the query, so that events written just before a stop are still seen.
        let stopping = stop.load(Ordering::Acquire) || shutdown_requested();
        let page = store.events_after(run_id, cursor, 200)?;
        if page.is_empty() {
            // A run closed without a final event, as 0.2 left them, has nothing more to say.
            if stopping || !store.get_run(run_id)?.status.is_active() {
                return Ok(cursor);
            }
            thread::sleep(POLL);
            continue;
        }
        for event in page {
            cursor = event.id;
            let event = EventView::from(event);
            each(&event);
            if event.kind == "done" {
                return Ok(cursor);
            }
        }
    }
}

/// Who an event is about: `Claude (Opus 5.5)`, `build · Codex (ChatGPT, GPT-6.2 Sol)`.
pub fn who(catalog: &Catalog, payload: &Value) -> String {
    let name = payload["agent"].as_str().unwrap_or("agent");
    match payload["kind"].as_str().and_then(Kind::parse) {
        Some(kind) => {
            let title = catalog.title_after(
                kind,
                payload["model"].as_str(),
                payload["model_used"].as_str(),
            );
            speaker(name, kind, &title)
        }
        None => name.to_owned(),
    }
}

/// One line saying what an event means, for progress reports. `None` for events that
/// only repeat what another one said.
pub fn headline(catalog: &Catalog, event: &EventView) -> Option<String> {
    let payload = &event.payload;
    let task = event.task_id.as_deref().unwrap_or("task");
    Some(match event.kind.as_str() {
        "task_start" => format!("{} is working", who(catalog, payload)),
        "reply" => format!("{} replied", who(catalog, payload)),
        "error" => format!(
            "{} failed: {}",
            who(catalog, payload),
            payload["message"].as_str().unwrap_or("unknown error")
        ),
        // A task that never ran is not announced by anything else.
        "task_end" if payload["status"] == "skipped" => match payload["error"].as_str() {
            Some(reason) => format!("{task} skipped: {reason}"),
            None => format!("{task} skipped"),
        },
        "cancel" => "Stopping".to_owned(),
        "log" => payload["message"].as_str()?.to_owned(),
        "tally" => {
            let count = |name: &str| payload[name].as_array().map_or(0, Vec::len);
            let approve = count("approve");
            let voters = approve + count("reject") + count("abstain");
            let round = payload["round"].as_u64().unwrap_or(0);
            if payload["carried"] == true {
                format!("Round {round}: {approve} of {voters} approve, the proposal carries")
            } else {
                format!(
                    "Round {round}: {approve} of {voters} approve, {} needed",
                    payload["needed"].as_u64().unwrap_or(0)
                )
            }
        }
        "done" => {
            let status = payload["status"]
                .as_str()
                .unwrap_or("ended")
                .replace('_', " ");
            match payload["error"].as_str() {
                Some(error) => format!("Run {status}: {error}"),
                None => format!("Run {status}"),
            }
        }
        _ => return None,
    })
}

/// What a reply is within a council, in a few words.
fn phase(payload: &Value) -> Option<String> {
    let text = payload["text"].as_str().unwrap_or_default();
    Some(match payload["phase"].as_str()? {
        "roster" => "seats the council".to_owned(),
        "position" => "position".to_owned(),
        "proposal" => format!("proposal, round {}", payload["round"].as_u64().unwrap_or(1)),
        "vote" => match parse_vote(text) {
            Some(true) => "votes to approve".to_owned(),
            Some(false) => "votes to reject".to_owned(),
            None => "casts no vote".to_owned(),
        },
        "ruling" => "ruling".to_owned(),
        "work" => "work".to_owned(),
        "review" => match parse_review(text) {
            Some(true) => "review: pass".to_owned(),
            Some(false) | None => "review: fail".to_owned(),
        },
        _ => return None,
    })
}

/// Prints events for a person. `log` adds the time of day and keeps everything on
/// standard output; otherwise replies go to standard output and the rest to standard error.
pub struct Reporter {
    catalog: Catalog,
    log: bool,
    out: Paint,
    err: Paint,
}

impl Reporter {
    pub fn new(catalog: Catalog, log: bool) -> Self {
        Self {
            catalog,
            log,
            out: Paint::stdout(),
            err: Paint::stderr(),
        }
    }

    pub fn show(&self, event: &EventView) {
        let payload = &event.payload;
        let time = event.ts.get(11..19).unwrap_or_default();
        if event.kind == "reply" {
            let mut meta = Vec::new();
            if let Some(phase) = phase(payload) {
                meta.push(phase);
            } else if let Some(turn) = payload["turn"].as_u64() {
                meta.push(format!("turn {turn}"));
            }
            if let Some(stats) = payload["stats"].as_str().filter(|s| !s.is_empty()) {
                meta.push(stats.to_owned());
            }
            if self.log {
                meta.insert(0, time.to_owned());
            }
            let who = who(&self.catalog, payload);
            out(&format!(
                "{}  {}\n{}\n",
                self.out.bold(&who),
                self.out.dim(&meta.join(" · ")),
                clean(payload["text"].as_str().unwrap_or_default().trim_end())
            ));
            return;
        }
        let Some(line) = headline(&self.catalog, event) else {
            return;
        };
        let line = clean(&line);
        if self.log {
            out(&format!("{}  {line}", self.out.dim(time)));
        } else if event.kind == "error" {
            err(&self.err.bad(&line));
        } else if event.kind != "done" {
            // The command that follows a run of its own reports the end itself.
            err(&self.err.dim(&line));
        }
    }
}
