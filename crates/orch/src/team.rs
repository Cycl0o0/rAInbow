use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use rainbow_agents::{TurnIo, which};
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, Auto, CANCEL_POLL, CancelFlag, Catalog, DEFAULT_PARALLELISM, Error, Kind, Result,
    RunKind, TaskRecord, TaskStatus, TeamFile, check_work_dir, clamp_parallelism, frame_ask,
    frame_handoff,
};
use serde::Serialize;
use serde_json::json;

use crate::run::{Run, new_record, path_string, timeout_or_default};
use crate::turn::{Played, check_turn, new_slot, new_task, play, preset_grok};
use crate::worktree;

pub struct TeamIn {
    pub file: TeamFile,
    /// Where the agents work when the file names no directory.
    pub dir: PathBuf,
    /// Overrides the file's parallelism.
    pub parallelism: Option<u8>,
    pub cancel: CancelFlag,
    pub parent_client: Option<Kind>,
}

/// What a team file would do, for `team check`.
#[derive(Clone, Debug, Serialize)]
pub struct TeamPlan {
    pub goal: String,
    pub auto: Auto,
    pub parallelism: u8,
    pub handoff: bool,
    /// Tasks of one stage can run side by side.
    pub stages: Vec<Vec<PlanTask>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanTask {
    pub id: String,
    pub kind: Kind,
    /// The agent with its model, for example `Codex (ChatGPT, GPT-6.2 Sol)`.
    pub agent: String,
    pub model: Option<String>,
    pub installed: bool,
    pub depends: Vec<String>,
    pub worktree: bool,
    pub timeout_sec: u64,
}

pub fn team_plan(catalog: &Catalog, file: &TeamFile) -> TeamPlan {
    let stages = file
        .stages()
        .into_iter()
        .map(|stage| {
            stage
                .into_iter()
                .map(|task| {
                    let model = catalog.choose(task.kind, file.model_for(task));
                    PlanTask {
                        id: task.id.clone(),
                        kind: task.kind,
                        agent: catalog.title(task.kind, model.as_deref()),
                        model,
                        installed: which(task.kind).is_some(),
                        depends: task.depends.clone(),
                        worktree: task.worktree,
                        timeout_sec: timeout_or_default(
                            task.timeout_sec.or(file.timeout_sec).unwrap_or(0),
                        ),
                    }
                })
                .collect()
        })
        .collect();
    TeamPlan {
        goal: file.goal.clone(),
        auto: file.auto.unwrap_or(Auto::Safe),
        parallelism: file.parallelism.unwrap_or(DEFAULT_PARALLELISM),
        handoff: file.handoff,
        stages,
    }
}

struct Job {
    task: TaskRecord,
    slot: AgentSlot,
    /// Tasks that wait for this one.
    dependents: Vec<usize>,
    /// Dependencies that have not succeeded yet.
    waiting_on: usize,
    worktree: bool,
    timeout: Duration,
}

/// A team that is checked and stored, ready to run.
pub struct Team {
    run: Run,
    jobs: Vec<Job>,
    dir: PathBuf,
    handoff: bool,
}

pub fn team_prepare(store: &Arc<Store>, input: TeamIn) -> Result<Team> {
    let file = &input.file;
    let dir = check_work_dir(&match &file.dir {
        Some(dir) => PathBuf::from(dir),
        None => input.dir.clone(),
    })?;
    let parallelism = clamp_parallelism(
        input
            .parallelism
            .or(file.parallelism)
            .unwrap_or(DEFAULT_PARALLELISM),
    )?;
    let auto = file.auto.unwrap_or(Auto::Safe);
    let mut record = new_record(
        RunKind::Team,
        &file.goal,
        &dir,
        auto,
        file.timeout_sec.unwrap_or(0),
        input.parent_client,
    )?;
    record.parallelism = parallelism;

    let catalog = store.catalog()?;
    let index_of: HashMap<&str, usize> = file
        .task
        .iter()
        .enumerate()
        .map(|(index, task)| (task.id.as_str(), index))
        .collect();
    let mut jobs = Vec::with_capacity(file.task.len());
    for spec in &file.task {
        let mut slot = new_slot(
            &catalog,
            spec.kind,
            &spec.id,
            file.model_for(spec),
            &spec.pass,
        );
        preset_grok(&mut slot)?;
        let timeout = Duration::from_secs(timeout_or_default(
            spec.timeout_sec.unwrap_or(record.timeout_sec),
        ));
        let io = TurnIo {
            dir: dir.clone(),
            timeout,
            cancel: input.cancel.clone(),
            codex_last: None,
        };
        check_turn(&slot, &frame_ask(&slot, &spec.prompt), auto, &io)?;
        let mut task = new_task(&record.id, &spec.id, &slot, &spec.prompt);
        task.depends.clone_from(&spec.depends);
        jobs.push(Job {
            task,
            slot,
            dependents: Vec::new(),
            waiting_on: spec.depends.len(),
            worktree: spec.worktree,
            timeout,
        });
    }
    for (index, spec) in file.task.iter().enumerate() {
        for dependency in &spec.depends {
            jobs[index_of[dependency.as_str()]].dependents.push(index);
        }
    }

    let run = Run::start(store, record, input.cancel)?;
    for job in &jobs {
        store.upsert_task(&job.task)?;
    }
    Ok(Team {
        run,
        jobs,
        dir,
        handoff: input.file.handoff,
    })
}

/// Run the tasks of a team file, as many side by side as its parallelism allows.
pub fn team(store: &Arc<Store>, input: TeamIn) -> Result<()> {
    team_prepare(store, input)?.execute()
}

struct Finished {
    index: usize,
    task: TaskRecord,
    result: Result<Played>,
}

impl Team {
    pub fn id(&self) -> &str {
        self.run.id()
    }

    /// Fails with the first error among the tasks. Tasks behind a failed one are skipped.
    pub fn execute(mut self) -> Result<()> {
        let (run, jobs) = (&self.run, &mut self.jobs);
        let result = thread::scope(|scope| {
            let result = schedule(scope, run, jobs, &self.dir, self.handoff);
            if result.is_err() {
                // Workers still running are stopped before the scope waits for them.
                run.cancel.cancel();
            }
            result
        })
        .and_then(|failure| {
            if self.run.cancel.is_cancelled() {
                for job in &mut self.jobs {
                    if job.task.status.is_open() {
                        self.run.skip_task(&mut job.task, "Cancelled")?;
                    }
                }
                return Err(Error::Cancelled);
            }
            failure.map_or(Ok(()), Err)
        });
        self.run.finish(result.as_ref().err())?;
        result
    }
}

/// Start tasks as their dependencies succeed and collect what the workers report.
/// Returns the failure the run should be remembered by, if any task failed.
fn schedule<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    run: &'env Run,
    jobs: &mut [Job],
    dir: &Path,
    handoff: bool,
) -> Result<Option<Error>> {
    let mut ready = VecDeque::new();
    for (index, job) in jobs.iter_mut().enumerate() {
        if job.waiting_on == 0 {
            mark_ready(run, &mut job.task)?;
            ready.push_back(index);
        }
    }
    let (done, finished) = mpsc::channel::<Finished>();
    let mut running = 0;
    let mut failure = None;
    loop {
        while running < run.record.parallelism && !run.cancel.is_cancelled() {
            let Some(index) = ready.pop_front() else {
                break;
            };
            let upstream: Vec<(&str, &str)> = if handoff {
                jobs[index]
                    .task
                    .depends
                    .iter()
                    .filter_map(|id| jobs.iter().find(|job| job.task.id == *id))
                    .map(|job| (job.task.id.as_str(), job.task.text.as_deref().unwrap_or("")))
                    .collect()
            } else {
                Vec::new()
            };
            let job = &jobs[index];
            let prompt = frame_ask(&job.slot, &frame_handoff(&job.task.prompt, &upstream));
            let worker = Worker {
                run,
                index,
                task: job.task.clone(),
                slot: job.slot.clone(),
                prompt,
                worktree: job.worktree,
                io: TurnIo {
                    dir: dir.to_owned(),
                    timeout: job.timeout,
                    cancel: run.cancel.clone(),
                    codex_last: None,
                },
            };
            jobs[index].task.status = TaskStatus::Running;
            let done = done.clone();
            let spawned = thread::Builder::new()
                .name(format!("rainbow-task-{}", jobs[index].task.id))
                .spawn_scoped(scope, move || {
                    let _ = done.send(worker.work());
                });
            if let Err(e) = spawned {
                let error = Error::Io(format!("Could not start a task worker: {}", e.kind()));
                run.end_task(&mut jobs[index].task, Some(&error))?;
                skip_dependents(run, jobs, index)?;
                remember(&mut failure, error);
                continue;
            }
            running += 1;
        }
        if running == 0 {
            break;
        }
        let Finished {
            index,
            task,
            result,
        } = match finished.recv_timeout(CANCEL_POLL) {
            Ok(finished) => finished,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Io("Task workers stopped unexpectedly".into()));
            }
        };
        running -= 1;
        jobs[index].task = task;
        if let Err(error) = &result {
            // A worker that failed before its turn began has not closed its task.
            if jobs[index].task.status.is_open() {
                run.end_task(&mut jobs[index].task, Some(error))?;
            }
        }
        match result {
            Ok(_) => {
                for at in 0..jobs[index].dependents.len() {
                    let next = jobs[index].dependents[at];
                    let dependent = &mut jobs[next];
                    if dependent.task.status == TaskStatus::Pending {
                        dependent.waiting_on -= 1;
                        if dependent.waiting_on == 0 && !run.cancel.is_cancelled() {
                            mark_ready(run, &mut dependent.task)?;
                            ready.push_back(next);
                        }
                    }
                }
            }
            Err(error) => {
                if !run.cancel.is_cancelled() {
                    skip_dependents(run, jobs, index)?;
                }
                remember(&mut failure, error);
            }
        }
    }
    Ok(failure)
}

struct Worker<'a> {
    run: &'a Run,
    index: usize,
    task: TaskRecord,
    slot: AgentSlot,
    prompt: String,
    worktree: bool,
    io: TurnIo,
}

impl Worker<'_> {
    fn work(mut self) -> Finished {
        let index = self.index;
        let before = self.task.clone();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let result = self.turn();
            Finished {
                index,
                task: self.task,
                result,
            }
        }))
        .unwrap_or_else(|_| Finished {
            index,
            task: before,
            result: Err(Error::Io("A task worker stopped unexpectedly".into())),
        })
    }

    fn turn(&mut self) -> Result<Played> {
        if self.worktree {
            let dir = worktree::create(&self.io, self.run.id(), &self.task.id)?;
            self.task.worktree = Some(path_string(&dir)?);
            self.io.dir = dir;
        }
        play(
            self.run,
            &mut self.task,
            &self.slot,
            &self.prompt,
            &self.io,
            &json!({}),
        )
    }
}

fn mark_ready(run: &Run, task: &mut TaskRecord) -> Result<()> {
    task.status = TaskStatus::Ready;
    run.store.upsert_task(task)?;
    run.event(Some(&task.id), "task_ready", json!({"status": "ready"}))
}

/// Skip every task that can no longer run because `failed` did not succeed.
fn skip_dependents(run: &Run, jobs: &mut [Job], failed: usize) -> Result<()> {
    let mut blocked = VecDeque::from([failed]);
    while let Some(parent) = blocked.pop_front() {
        let reason = format!("Dependency {} did not succeed", jobs[parent].task.id);
        for at in 0..jobs[parent].dependents.len() {
            let index = jobs[parent].dependents[at];
            if jobs[index].task.status == TaskStatus::Pending {
                run.skip_task(&mut jobs[index].task, &reason)?;
                blocked.push_back(index);
            }
        }
    }
    Ok(())
}

/// Keep the first failure, except that a real failure tells more than a timeout.
fn remember(first: &mut Option<Error>, error: Error) {
    if first.is_none() || (*first == Some(Error::Timeout) && error != Error::Timeout) {
        *first = Some(error);
    }
}
