//! What the three front ends share: where the state lives, who started this process,
//! and the work that carries on in the background.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rainbow_store::Store;
use rainbow_types::{CancelFlag, Catalog, Error, Kind, Result, STALE_AFTER_SEC, state_dir};

/// Runs one process carries in the background at a time.
const MAX_JOBS: usize = 16;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct App {
    state: PathBuf,
    writer: Mutex<Option<Arc<Store>>>,
    reader: Mutex<Option<Arc<Store>>>,
    tidied: Mutex<Option<Instant>>,
    jobs: Arc<Jobs>,
    parent: OnceLock<Option<Kind>>,
}

impl App {
    pub fn new() -> Arc<Self> {
        Self::at(state_dir())
    }

    /// An app that keeps its state in `state` rather than the user's own directory.
    pub fn at(state: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            state,
            writer: Mutex::default(),
            reader: Mutex::default(),
            tidied: Mutex::default(),
            jobs: Arc::default(),
            parent: OnceLock::new(),
        })
    }

    pub fn state_dir(&self) -> &Path {
        &self.state
    }

    /// The state, created on first use.
    pub fn store(&self) -> Result<Arc<Store>> {
        let mut writer = lock(&self.writer);
        if let Some(store) = writer.as_ref() {
            return Ok(store.clone());
        }
        let store = Arc::new(Store::open(&self.state)?);
        *writer = Some(store.clone());
        Ok(store)
    }

    /// The state for reading, or `None` while rAInbow has stored nothing. Looking never
    /// creates it. Runs whose process died are closed on the way, at most every few seconds.
    pub fn read(&self) -> Result<Option<Arc<Store>>> {
        let due = {
            let mut tidied = lock(&self.tidied);
            let due = tidied
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(STALE_AFTER_SEC as u64 / 6));
            if due {
                *tidied = Some(Instant::now());
            }
            due
        };
        if let Some(store) = lock(&self.writer).clone() {
            if due {
                store.reap_stale()?;
            }
            return Ok(Some(store));
        }
        let mut reader = lock(&self.reader);
        if let Some(store) = reader.as_ref() {
            if due && store.has_stale()? {
                drop(Store::open(&self.state)?);
            }
            return Ok(Some(store.clone()));
        }
        match Store::open_readonly(&self.state) {
            Ok(store) => {
                let store = Arc::new(store);
                *reader = Some(store.clone());
                Ok(Some(store))
            }
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The models and defaults on record; empty before anything was stored.
    pub fn catalog(&self) -> Result<Catalog> {
        match self.read()? {
            Some(store) => store.catalog(),
            None => Ok(Catalog::default()),
        }
    }

    /// The supported client this process was started from, if any. Looked up once.
    pub fn parent_client(&self) -> Option<Kind> {
        *self
            .parent
            .get_or_init(|| crate::client::detect().map(|hit| hit.kind))
    }

    pub fn jobs(&self) -> &Arc<Jobs> {
        &self.jobs
    }
}

/// Counts the background runs of this process.
#[derive(Default)]
pub struct Jobs {
    running: Mutex<usize>,
    idle: Condvar,
}

/// One place among the background runs, held until dropped.
pub struct Slot(Arc<Jobs>);

impl Jobs {
    pub fn reserve(self: &Arc<Self>) -> Result<Slot> {
        let mut running = lock(&self.running);
        if *running >= MAX_JOBS {
            return Err(Error::Busy(format!(
                "{MAX_JOBS} runs are already in progress in this process"
            )));
        }
        *running += 1;
        Ok(Slot(self.clone()))
    }

    /// Wait until no background run is left.
    pub fn wait(&self) {
        let mut running = lock(&self.running);
        while *running > 0 {
            running = self
                .idle
                .wait(running)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Slot {
    /// Do `work` on a thread of its own. The place is given back when it ends.
    pub fn run(self, work: impl FnOnce() + Send + 'static) -> Result<()> {
        thread::Builder::new()
            .name("rainbow-run".into())
            .spawn(move || {
                let _slot = self;
                work();
            })
            .map(drop)
            .map_err(|e| Error::Io(format!("Could not start a worker thread: {}", e.kind())))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *lock(&self.0.running) -= 1;
        self.0.idle.notify_all();
    }
}

/// Who is asking. The dashboard may be limited to looking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    Cli,
    Mcp,
    Web { control: bool, allow_full: bool },
}

/// One request from a front end.
pub struct Call<'a> {
    pub app: &'a Arc<App>,
    pub caller: Caller,
    /// Stops work this call is waiting for. Background runs are stopped through the state.
    pub cancel: CancelFlag,
    /// Told the ID of a run as soon as the run is on record.
    pub started: &'a (dyn Fn(&str) + Sync),
}

impl<'a> Call<'a> {
    pub fn new(app: &'a Arc<App>, caller: Caller) -> Self {
        Self {
            app,
            caller,
            cancel: CancelFlag::new(),
            started: &|_| {},
        }
    }
}
