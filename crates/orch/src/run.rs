//! A run as the store sees it: created once, kept alive while it works, always closed.
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rainbow_store::Store;
use rainbow_types::{
    Auto, CANCEL_POLL, CancelFlag, DEFAULT_TIMEOUT_SEC, Error, HEARTBEAT_SEC, Kind, Result,
    RunKind, RunRecord, RunStatus, TaskRecord, TaskStatus, new_id, now,
};
use serde_json::{Value, json};

pub(crate) fn path_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Io("Directory is not UTF-8".into()))
}

pub(crate) fn timeout_or_default(seconds: u64) -> u64 {
    if seconds == 0 {
        DEFAULT_TIMEOUT_SEC
    } else {
        seconds
    }
}

pub(crate) fn run_status(error: Option<&Error>) -> RunStatus {
    match error {
        None => RunStatus::Succeeded,
        Some(Error::Cancelled) => RunStatus::Cancelled,
        Some(Error::Timeout) => RunStatus::TimedOut,
        Some(_) => RunStatus::Failed,
    }
}

pub(crate) fn task_status(error: Option<&Error>) -> TaskStatus {
    match error {
        None => TaskStatus::Succeeded,
        Some(Error::Cancelled) => TaskStatus::Cancelled,
        Some(Error::Timeout) => TaskStatus::TimedOut,
        Some(_) => TaskStatus::Failed,
    }
}

/// A new run record in the running state. Callers fill in what their kind of run adds.
pub(crate) fn new_record(
    kind: RunKind,
    goal: &str,
    dir: &Path,
    auto: Auto,
    timeout_sec: u64,
    parent_client: Option<Kind>,
) -> Result<RunRecord> {
    let timestamp = now();
    Ok(RunRecord {
        id: new_id()?,
        kind,
        status: RunStatus::Running,
        goal: goal.to_owned(),
        dir: path_string(dir)?,
        mode: None,
        auto,
        created_at: timestamp.clone(),
        updated_at: timestamp,
        finished_at: None,
        error: None,
        parallelism: 1,
        agree: 0,
        rounds: 0,
        timeout_sec: timeout_or_default(timeout_sec),
        parent_client,
        cancel_requested: false,
        room_id: None,
    })
}

/// Keeps a run alive in the store and closes it when dropped, whatever happened.
pub(crate) struct Run {
    pub store: Arc<Store>,
    pub record: RunRecord,
    pub cancel: CancelFlag,
    watcher: Option<Watcher>,
    finished: bool,
}

impl Run {
    /// Store a new run and start watching it.
    pub fn start(store: &Arc<Store>, record: RunRecord, cancel: CancelFlag) -> Result<Self> {
        store.insert_run(&record)?;
        Self::attach(store, record, cancel)
    }

    /// Take charge of a run that is already stored.
    pub fn attach(store: &Arc<Store>, record: RunRecord, cancel: CancelFlag) -> Result<Self> {
        let mut run = Self {
            store: store.clone(),
            record,
            cancel,
            watcher: None,
            finished: false,
        };
        run.event(None, "run_status", json!({"status": "running"}))?;
        run.watcher = Some(Watcher::start(
            store.clone(),
            run.record.id.clone(),
            run.cancel.clone(),
        )?);
        Ok(run)
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.record.timeout_sec)
    }

    pub fn event(&self, task: Option<&str>, kind: &str, payload: Value) -> Result<()> {
        self.store
            .append_event(&self.record.id, task, kind, &payload.to_string())?;
        Ok(())
    }

    /// Close a task and tell the event log.
    pub fn end_task(&self, task: &mut TaskRecord, error: Option<&Error>) -> Result<()> {
        self.close_task(task, task_status(error), error.map(ToString::to_string))
    }

    /// Close a task that never ran.
    pub fn skip_task(&self, task: &mut TaskRecord, reason: &str) -> Result<()> {
        self.close_task(task, TaskStatus::Skipped, Some(reason.to_owned()))
    }

    fn close_task(
        &self,
        task: &mut TaskRecord,
        status: TaskStatus,
        error: Option<String>,
    ) -> Result<()> {
        task.status = status;
        task.finished_at = Some(now());
        task.error = error;
        self.store.upsert_task(task)?;
        self.event(
            Some(&task.id),
            "task_end",
            json!({"status": status, "error": task.error}),
        )
    }

    /// Close the run. `error` decides whether it succeeded, failed, timed out or was cancelled.
    pub fn finish(&mut self, error: Option<&Error>) -> Result<()> {
        self.close(run_status(error), error.map(ToString::to_string))
    }

    /// Close the run with a status and the reason for it.
    pub fn close(&mut self, status: RunStatus, error: Option<String>) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.watcher = None;
        self.record.status = status;
        self.record.updated_at = now();
        self.record.finished_at = Some(self.record.updated_at.clone());
        self.record.error = error;
        self.store.update_run(&self.record)?;
        if status == RunStatus::Cancelled {
            self.event(None, "cancel", json!({}))?;
        }
        self.event(None, "run_status", json!({"status": status}))?;
        self.event(
            None,
            "done",
            json!({"status": status, "error": self.record.error}),
        )
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish(Some(&Error::Io("Interrupted before it finished".into())));
        }
    }
}

/// Reports to the store that the run is alive and picks up cancel requests made by
/// other processes.
struct Watcher {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    fn start(store: Arc<Store>, id: String, cancel: CancelFlag) -> Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rainbow-run".into())
            .spawn(move || {
                let beat = Duration::from_secs(HEARTBEAT_SEC as u64);
                let mut last_beat = Instant::now();
                while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(CANCEL_POLL) {
                    // A read that fails is tried again on the next round.
                    if !cancel.is_cancelled() && store.cancel_requested(&id).unwrap_or(false) {
                        cancel.cancel();
                    }
                    if last_beat.elapsed() >= beat {
                        let _ = store.heartbeat(&id);
                        last_beat = Instant::now();
                    }
                }
            })
            .map_err(|e| Error::Io(format!("Could not watch the run: {}", e.kind())))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
