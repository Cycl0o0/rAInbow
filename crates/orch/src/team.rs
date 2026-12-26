use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use rainbow_agents::{TurnIo, TurnResult, run_turn};
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, Auto, CANCEL_POLL, CancelFlag, ContractError, Kind, RunKind, RunRecord, RunStatus,
    TaskRecord, TaskStatus, TeamFile, check_work_dir, clamp_parallelism, frame_ask, validate_team,
};

use crate::state::{CancelWatch, Result, Run, now, object, path_string};
use crate::{preset_grok, timeout_secs, turn_error, worktree};

pub struct TeamIn {
    pub file: TeamFile,
    pub dir: PathBuf,
    pub cancel: CancelFlag,
    pub store: Arc<Store>,
    pub run_id: String,
    pub parallelism: u8,
}

pub fn team_start(input: TeamIn) -> Result<()> {
    let dir = check_work_dir(&input.dir)?;
    validate_team(&input.file)?;
    let parallelism = clamp_parallelism(input.parallelism)?;
    if input.file.task.iter().any(|t| t.worktree) && !worktree::valid_component(&input.run_id) {
        return Err(ContractError::BadTeam("Invalid run ID for worktree".into()));
    }
    let timestamp = now();
    let mut run = Run {
        store: Some(&input.store),
        record: RunRecord {
            id: input.run_id.clone(),
            kind: RunKind::Team,
            status: RunStatus::Running,
            goal: input.file.goal.clone(),
            dir: path_string(&dir)?,
            mode: None,
            auto: input
                .file
                .auto
                .as_deref()
                .and_then(Auto::parse)
                .unwrap_or(Auto::Safe),
            created_at: timestamp.clone(),
            updated_at: timestamp,
            finished_at: None,
            error: None,
            parallelism,
            agree: 0,
            rounds: 0,
            timeout_sec: timeout_secs(input.file.timeout_sec.unwrap_or(0)),
            parent_client: None,
            cancel_requested: false,
        },
    };
    let mut jobs = make_jobs(&input)?;
    run.start()?;
    let result = execute(&input, &run, &dir, &mut jobs);
    let status = match &result {
        Ok(()) => RunStatus::Succeeded,
        Err(ContractError::Cancelled) => RunStatus::Cancelled,
        Err(ContractError::Timeout) => RunStatus::TimedOut,
        Err(_) => RunStatus::Failed,
    };
    run.finish(status, result.as_ref().err())?;
    result
}

struct Job {
    task: TaskRecord,
    slot: AgentSlot,
    outgoing: Vec<usize>,
    remaining: usize,
    worktree: bool,
}

fn make_jobs(input: &TeamIn) -> Result<Vec<Job>> {
    let mut jobs = Vec::with_capacity(input.file.task.len());
    let mut indices = HashMap::with_capacity(input.file.task.len());
    for (index, spec) in input.file.task.iter().enumerate() {
        let kind =
            Kind::parse(&spec.kind).ok_or_else(|| ContractError::UnknownKind(spec.kind.clone()))?;
        let mut slot = AgentSlot::new(kind, &spec.id);
        slot.model.clone_from(&spec.model);
        slot.extra.clone_from(&spec.pass);
        preset_grok(&mut slot)?;
        indices.insert(&spec.id, index);
        jobs.push(Job {
            task: TaskRecord {
                id: spec.id.clone(),
                run_id: input.run_id.clone(),
                name: spec.id.clone(),
                kind,
                status: TaskStatus::Pending,
                depends: spec.depends.clone(),
                prompt: spec.prompt.clone(),
                model: spec.model.clone(),
                session_id: None,
                worktree: None,
                exit_code: None,
                started_at: None,
                finished_at: None,
                error: None,
                text: None,
            },
            slot,
            outgoing: Vec::new(),
            remaining: spec.depends.len(),
            worktree: spec.worktree,
        });
    }
    for (index, spec) in input.file.task.iter().enumerate() {
        for dep in &spec.depends {
            jobs[indices[dep]].outgoing.push(index);
        }
    }
    Ok(jobs)
}

fn execute(input: &TeamIn, run: &Run<'_>, dir: &Path, jobs: &mut [Job]) -> Result<()> {
    for job in jobs.iter() {
        input.store.upsert_task(&job.task)?;
    }
    run.refresh_cancel(&input.cancel)?;
    let mut watch = CancelWatch::start(
        input.store.clone(),
        input.run_id.clone(),
        input.cancel.clone(),
    )?;
    let io = TurnIo {
        dir: dir.to_owned(),
        timeout: Duration::from_secs(run.record.timeout_sec),
        cancel: input.cancel.clone(),
        codex_last: None,
    };
    let exec = thread::scope(|scope| {
        let result = schedule(scope, &input.store, run, &io, jobs);
        if result.is_err() {
            // On a persistence or scheduler error, stop sibling workers before scope joins them.
            input.cancel.cancel();
        }
        result
    });
    watch.stop()?;
    run.refresh_cancel(&input.cancel)?;
    let failure = exec?;
    if input.cancel.is_cancelled() {
        for job in jobs.iter_mut() {
            if matches!(job.task.status, TaskStatus::Pending | TaskStatus::Ready) {
                finish_task(
                    &input.store,
                    run,
                    &mut job.task,
                    TaskStatus::Skipped,
                    Some(&ContractError::Cancelled),
                )?;
            }
        }
        return Err(ContractError::Cancelled);
    }
    failure.map_or(Ok(()), Err)
}

struct Completion {
    index: usize,
    dir: Option<PathBuf>,
    result: Result<TurnResult>,
}

fn schedule<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    store: &Store,
    run: &Run<'_>,
    io: &TurnIo,
    jobs: &mut [Job],
) -> Result<Option<ContractError>> {
    let mut ready = VecDeque::new();
    for (index, job) in jobs.iter_mut().enumerate() {
        if job.remaining == 0 && !io.cancel.is_cancelled() {
            mark_ready(store, run, &mut job.task)?;
            ready.push_back(index);
        }
    }
    let (tx, rx) = mpsc::channel::<Completion>();
    let mut running = 0;
    let mut failure = None;
    loop {
        while running < run.record.parallelism && !io.cancel.is_cancelled() {
            let Some(index) = ready.pop_front() else {
                break;
            };
            let job = &mut jobs[index];
            job.task.status = TaskStatus::Running;
            job.task.started_at = Some(now());
            store.upsert_task(&job.task)?;
            run.event(
                Some(&job.task.id),
                "task_start",
                &object(&[("status", "running")]),
            )?;
            let tx = tx.clone();
            let slot = job.slot.clone();
            let prompt = frame_ask(&slot, &job.task.prompt);
            let task_id = job.worktree.then(|| job.task.id.clone());
            let run_id = run.record.id.clone();
            let auto = run.record.auto;
            let mut io = TurnIo {
                dir: io.dir.clone(),
                timeout: io.timeout,
                cancel: io.cancel.clone(),
                codex_last: None,
            };
            if let Err(error) = thread::Builder::new().spawn_scoped(scope, move || {
                let completion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let dir = match task_id {
                        Some(id) => match worktree::create(&io, &run_id, &id) {
                            Ok(dir) => {
                                io.dir = dir.clone();
                                Some(dir)
                            }
                            Err(error) => {
                                return Completion {
                                    index,
                                    dir: None,
                                    result: Err(error),
                                };
                            }
                        },
                        None => None,
                    };
                    Completion {
                        index,
                        dir,
                        result: run_turn(&slot, &prompt, auto, &io),
                    }
                }))
                .unwrap_or_else(|_| Completion {
                    index,
                    dir: None,
                    result: Err(ContractError::Io("Task worker stopped".into())),
                });
                let _ = tx.send(completion);
            }) {
                let error = ContractError::Io(format!("Start task worker: {error}"));
                finish_task(store, run, &mut job.task, TaskStatus::Failed, Some(&error))?;
                skip_dependents(store, run, jobs, index)?;
                remember_failure(&mut failure, error);
                continue;
            }
            running += 1;
        }
        if running == 0 {
            break;
        }
        let Completion { index, dir, result } = match rx.recv_timeout(CANCEL_POLL) {
            Ok(completion) => completion,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(ContractError::Io("Task workers disconnected".into()));
            }
        };
        running -= 1;
        let (status, error) = complete(
            store,
            run,
            io,
            &mut jobs[index].task,
            dir.as_deref(),
            result,
        )?;
        if let Some(error) = error {
            remember_failure(&mut failure, error);
        }
        if io.cancel.is_cancelled() {
            continue;
        }
        if status == TaskStatus::Succeeded {
            // Only the scheduler changes dependency counts; workers only run their own turn.
            for offset in 0..jobs[index].outgoing.len() {
                let next = jobs[index].outgoing[offset];
                let child = &mut jobs[next];
                if child.task.status == TaskStatus::Pending {
                    child.remaining -= 1;
                    if child.remaining == 0 {
                        mark_ready(store, run, &mut child.task)?;
                        ready.push_back(next);
                    }
                }
            }
        } else {
            skip_dependents(store, run, jobs, index)?;
        }
    }
    Ok(failure)
}

fn complete(
    store: &Store,
    run: &Run<'_>,
    io: &TurnIo,
    task: &mut TaskRecord,
    dir: Option<&Path>,
    result: Result<TurnResult>,
) -> Result<(TaskStatus, Option<ContractError>)> {
    task.worktree = dir.map(path_string).transpose()?;
    let error = match result {
        Ok(result) => {
            run.record_origin(task.kind, dir.unwrap_or(&io.dir), &result)?;
            let error = turn_error(&result);
            task.exit_code = result.exit;
            task.session_id = result.outcome.session;
            if !result.outcome.text.is_empty() {
                run.event(
                    Some(&task.id),
                    "reply",
                    &object(&[
                        ("text", &result.outcome.text),
                        ("stats", &result.outcome.stats),
                    ]),
                )?;
                task.text = Some(result.outcome.text);
            }
            error
        }
        Err(error) => Some(error),
    };
    let error = if io.cancel.is_cancelled() {
        Some(ContractError::Cancelled)
    } else {
        error
    };
    let status = match &error {
        None => TaskStatus::Succeeded,
        Some(ContractError::Cancelled) => TaskStatus::Cancelled,
        Some(ContractError::Timeout) => TaskStatus::TimedOut,
        Some(_) => TaskStatus::Failed,
    };
    finish_task(store, run, task, status, error.as_ref())?;
    Ok((status, error))
}

fn mark_ready(store: &Store, run: &Run<'_>, task: &mut TaskRecord) -> Result<()> {
    task.status = TaskStatus::Ready;
    store.upsert_task(task)?;
    run.event(
        Some(&task.id),
        "task_ready",
        &object(&[("status", "ready")]),
    )
}

fn skip_dependents(store: &Store, run: &Run<'_>, jobs: &mut [Job], index: usize) -> Result<()> {
    let mut blocked = VecDeque::from([index]);
    while let Some(parent) = blocked.pop_front() {
        for offset in 0..jobs[parent].outgoing.len() {
            let index = jobs[parent].outgoing[offset];
            let reason = format!("Dependency {} did not succeed", jobs[parent].task.id);
            let task = &mut jobs[index].task;
            if task.status == TaskStatus::Pending {
                task.error = Some(reason);
                finish_task(store, run, task, TaskStatus::Skipped, None)?;
                blocked.push_back(index);
            }
        }
    }
    Ok(())
}

fn finish_task(
    store: &Store,
    run: &Run<'_>,
    task: &mut TaskRecord,
    status: TaskStatus,
    error: Option<&ContractError>,
) -> Result<()> {
    task.status = status;
    task.finished_at = Some(now());
    if let Some(error) = error {
        task.error = Some(error.to_string());
    }
    store.upsert_task(task)?;
    if let Some(error) = error
        && status != TaskStatus::Skipped
    {
        run.event(
            Some(&task.id),
            "error",
            &object(&[("code", error.code()), ("message", &error.to_string())]),
        )?;
    }
    run.event(
        Some(&task.id),
        "task_end",
        &object(&[
            ("status", status.as_str()),
            ("error", task.error.as_deref().unwrap_or("")),
        ]),
    )
}

fn remember_failure(first: &mut Option<ContractError>, error: ContractError) {
    // A hard failure wins over timeout when independent branches fail differently.
    if first.is_none()
        || (*first == Some(ContractError::Timeout) && error != ContractError::Timeout)
    {
        *first = Some(error);
    }
}
