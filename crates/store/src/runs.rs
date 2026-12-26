use rainbow_types::{
    EVENT_KINDS, Error, EventRecord, Kind, Result, RunKind, RunRecord, RunStatus, STALE_AFTER_SEC,
    SessionRow, TaskRecord, now, unix_now,
};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};

use crate::{Store, db, id_prefix_pattern, rows};

const INTERRUPTED: &str = "Interrupted: the process running it stopped";
const EVENT_TS: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// Which runs to list. The newest come first.
#[derive(Clone, Debug, Default)]
pub struct RunFilter {
    pub status: Option<RunStatus>,
    pub kind: Option<RunKind>,
    pub room_id: Option<String>,
    /// Only runs that are queued or running.
    pub active: bool,
    pub limit: u32,
}

fn timeout(run: &RunRecord) -> Result<i64> {
    i64::try_from(run.timeout_sec).map_err(|_| Error::Usage("Timeout is too large".into()))
}

pub(crate) fn query_all<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    read: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare(sql).map_err(db)?;
    let rows = statement.query_map(params, read).map_err(db)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db)
}

pub(crate) fn insert_run(conn: &Connection, r: &RunRecord) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO runs({},heartbeat_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
            rows::RUN
        ),
        params![
            r.id,
            r.kind.as_str(),
            r.status.as_str(),
            r.goal,
            r.dir,
            r.mode.map(|m| m.as_str()),
            r.auto.as_str(),
            r.created_at,
            r.updated_at,
            r.finished_at,
            r.error,
            r.parallelism,
            r.agree,
            r.rounds,
            timeout(r)?,
            r.parent_client.map(|k| k.as_str()),
            r.cancel_requested,
            r.room_id,
            unix_now(),
        ],
    )
    .map_err(db)?;
    Ok(())
}

pub(crate) fn upsert_task(conn: &Connection, t: &TaskRecord) -> Result<()> {
    let depends = serde_json::to_string(&t.depends).expect("strings serialize");
    conn.execute(
        &format!(
            "INSERT INTO tasks({}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
             ON CONFLICT(run_id,id) DO UPDATE SET name=excluded.name,kind=excluded.kind,
             status=excluded.status,depends_json=excluded.depends_json,prompt=excluded.prompt,
             model=excluded.model,model_used=excluded.model_used,session_id=excluded.session_id,
             worktree=excluded.worktree,exit_code=excluded.exit_code,started_at=excluded.started_at,
             finished_at=excluded.finished_at,error=excluded.error,text=excluded.text,
             stats=excluded.stats",
            rows::TASK
        ),
        params![
            t.id,
            t.run_id,
            t.name,
            t.kind.as_str(),
            t.status.as_str(),
            depends,
            t.prompt,
            t.model,
            t.model_used,
            t.session_id,
            t.worktree,
            t.exit_code,
            t.started_at,
            t.finished_at,
            t.error,
            t.text,
            t.stats,
        ],
    )
    .map_err(db)?;
    Ok(())
}

fn insert_event(
    conn: &Connection,
    run_id: &str,
    task_id: Option<&str>,
    kind: &str,
    payload_json: &str,
) -> Result<EventRecord> {
    conn.query_row(
        &format!(
            "INSERT INTO events(run_id,task_id,ts,kind,payload_json) VALUES (?1,?2,{EVENT_TS},?3,?4)
             RETURNING {}",
            rows::EVENT
        ),
        params![run_id, task_id, kind, payload_json],
        rows::event,
    )
    .map_err(db)
}

fn require_run(conn: &Connection, id: &str) -> Result<()> {
    let found: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1)", [id], |r| {
            r.get(0)
        })
        .map_err(db)?;
    if found {
        Ok(())
    } else {
        Err(Error::not_found(format!("Run {id}")))
    }
}

/// Close the runs whose owner stopped reporting. Their open tasks end with them.
pub(crate) fn reap_stale(conn: &Connection) -> Result<u32> {
    let cutoff = unix_now() - STALE_AFTER_SEC;
    let stale: Vec<String> = query_all(
        conn,
        "SELECT id FROM runs WHERE status IN ('queued','running') AND heartbeat_at<?1",
        [cutoff],
        |r| r.get(0),
    )?;
    let timestamp = now();
    for id in &stale {
        conn.execute(
            "UPDATE tasks SET status=CASE status WHEN 'running' THEN 'failed' ELSE 'skipped' END,
             finished_at=?2, error=COALESCE(error,?3)
             WHERE run_id=?1 AND status IN ('pending','ready','running')",
            params![id, timestamp, INTERRUPTED],
        )
        .map_err(db)?;
        conn.execute(
            "UPDATE runs SET status='failed', error=?3, finished_at=?2, updated_at=?2 WHERE id=?1",
            params![id, timestamp, INTERRUPTED],
        )
        .map_err(db)?;
        for kind in ["run_status", "done"] {
            insert_event(conn, id, None, kind, r#"{"status":"failed"}"#)?;
        }
    }
    Ok(stale.len() as u32)
}

impl Store {
    pub fn insert_run(&self, r: &RunRecord) -> Result<()> {
        insert_run(&self.conn(), r)
    }

    /// Write the fields a run changes while it lives. A cancel request, once made, stays.
    pub fn update_run(&self, r: &RunRecord) -> Result<()> {
        let changed = self
            .conn()
            .execute(
                "UPDATE runs SET status=?2, updated_at=?3, finished_at=?4, error=?5,
                 cancel_requested=MAX(cancel_requested,?6) WHERE id=?1",
                params![
                    r.id,
                    r.status.as_str(),
                    r.updated_at,
                    r.finished_at,
                    r.error,
                    r.cancel_requested
                ],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::not_found(format!("Run {}", r.id)));
        }
        Ok(())
    }

    pub fn get_run(&self, id: &str) -> Result<RunRecord> {
        self.conn()
            .query_row(
                &format!("SELECT {} FROM runs WHERE id=?1", rows::RUN),
                [id],
                rows::run,
            )
            .optional()
            .map_err(db)?
            .ok_or_else(|| Error::not_found(format!("Run {id}")))
    }

    /// Look a run up by its ID or by the first characters of it, when they single one out.
    pub fn find_run(&self, key: &str) -> Result<RunRecord> {
        match self.get_run(key) {
            Err(Error::NotFound(_)) => {}
            found => return found,
        }
        let Some(pattern) = id_prefix_pattern(key) else {
            return Err(Error::not_found(format!("Run {key}")));
        };
        let mut matches = query_all(
            &self.conn(),
            &format!("SELECT {} FROM runs WHERE id LIKE ?1 LIMIT 2", rows::RUN),
            [pattern],
            rows::run,
        )?;
        match matches.len() {
            0 => Err(Error::not_found(format!("Run {key}"))),
            1 => Ok(matches.remove(0)),
            _ => Err(Error::Ambiguous(format!("run ID {key}"))),
        }
    }

    pub fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunRecord>> {
        let mut sql = format!("SELECT {} FROM runs WHERE 1=1", rows::RUN);
        let mut values: Vec<Value> = Vec::new();
        let mut add = |clause: &str, value: String| {
            values.push(value.into());
            sql.push_str(&format!(" AND {clause}?{}", values.len()));
        };
        if let Some(status) = filter.status {
            add("status=", status.as_str().into());
        }
        if let Some(kind) = filter.kind {
            add("kind=", kind.as_str().into());
        }
        if let Some(room) = &filter.room_id {
            add("room_id=", room.clone());
        }
        if filter.active {
            sql.push_str(" AND status IN ('queued','running')");
        }
        let limit = if filter.limit == 0 {
            50
        } else {
            filter.limit.min(500)
        };
        sql.push_str(&format!(
            " ORDER BY created_at DESC, rowid DESC LIMIT {limit}"
        ));
        query_all(&self.conn(), &sql, params_from_iter(values), rows::run)
    }

    pub fn request_cancel(&self, id: &str) -> Result<()> {
        let changed = self
            .conn()
            .execute("UPDATE runs SET cancel_requested=1 WHERE id=?1", [id])
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::not_found(format!("Run {id}")));
        }
        Ok(())
    }

    pub fn cancel_requested(&self, id: &str) -> Result<bool> {
        self.conn()
            .query_row("SELECT cancel_requested FROM runs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)?
            .ok_or_else(|| Error::not_found(format!("Run {id}")))
    }

    /// Record that the run's owner is alive. Returns whether cancellation was requested.
    pub fn heartbeat(&self, id: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "UPDATE runs SET heartbeat_at=?2 WHERE id=?1 RETURNING cancel_requested",
                params![id, unix_now()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?
            .ok_or_else(|| Error::not_found(format!("Run {id}")))
    }

    /// Whether a run is still marked active although its owner stopped reporting.
    pub fn has_stale(&self) -> Result<bool> {
        let cutoff = unix_now() - STALE_AFTER_SEC;
        self.conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE status IN ('queued','running') AND heartbeat_at<?1)",
                [cutoff],
                |r| r.get(0),
            )
            .map_err(db)
    }

    /// Close the runs whose owner stopped reporting. Returns how many there were.
    pub fn reap_stale(&self) -> Result<u32> {
        // The cheap read keeps ordinary opens from taking the write lock.
        if !self.has_stale()? {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db)?;
        let reaped = reap_stale(&tx)?;
        tx.commit().map_err(db)?;
        Ok(reaped)
    }

    pub fn upsert_task(&self, t: &TaskRecord) -> Result<()> {
        upsert_task(&self.conn(), t)
    }

    pub fn tasks(&self, run_id: &str) -> Result<Vec<TaskRecord>> {
        let conn = self.conn();
        require_run(&conn, run_id)?;
        query_all(
            &conn,
            &format!(
                "SELECT {} FROM tasks WHERE run_id=?1 ORDER BY rowid",
                rows::TASK
            ),
            [run_id],
            rows::task,
        )
    }

    pub fn append_event(
        &self,
        run_id: &str,
        task_id: Option<&str>,
        kind: &str,
        payload_json: &str,
    ) -> Result<EventRecord> {
        if !EVENT_KINDS.contains(&kind) {
            return Err(Error::Io(format!("Unknown event kind: {kind}")));
        }
        let conn = self.conn();
        require_run(&conn, run_id)?;
        insert_event(&conn, run_id, task_id, kind, payload_json)
    }

    pub fn events_after(
        &self,
        run_id: &str,
        after_id: i64,
        limit: u32,
    ) -> Result<Vec<EventRecord>> {
        let conn = self.conn();
        require_run(&conn, run_id)?;
        query_all(
            &conn,
            &format!(
                "SELECT {} FROM events WHERE run_id=?1 AND id>?2 ORDER BY id LIMIT ?3",
                rows::EVENT
            ),
            params![run_id, after_id, limit.clamp(1, 500)],
            rows::event,
        )
    }

    /// The events of one kind a run has left, oldest first.
    pub fn events_of(&self, run_id: &str, kind: &str) -> Result<Vec<EventRecord>> {
        query_all(
            &self.conn(),
            &format!(
                "SELECT {} FROM events WHERE run_id=?1 AND kind=?2 ORDER BY id",
                rows::EVENT
            ),
            params![run_id, kind],
            rows::event,
        )
    }

    /// Events of every run after a cursor. Event IDs are unique across the database.
    pub fn all_events_after(&self, after_id: i64, limit: u32) -> Result<Vec<EventRecord>> {
        query_all(
            &self.conn(),
            &format!(
                "SELECT {} FROM events WHERE id>?1 ORDER BY id LIMIT ?2",
                rows::EVENT
            ),
            params![after_id, limit.clamp(1, 500)],
            rows::event,
        )
    }

    pub fn last_event_id(&self) -> Result<i64> {
        self.conn()
            .query_row("SELECT COALESCE(MAX(id),0) FROM events", [], |r| r.get(0))
            .map_err(db)
    }

    /// Remember the latest session of a CLI in a directory, for `ask --continue`.
    pub fn put_session(&self, row: &SessionRow) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO sessions(kind,dir,session_id,updated_at) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(kind,dir) DO UPDATE SET session_id=excluded.session_id,
                 updated_at=excluded.updated_at",
                params![row.kind.as_str(), row.dir, row.session_id, row.updated_at],
            )
            .map_err(db)?;
        Ok(())
    }

    pub fn get_session(&self, kind: Kind, dir: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT session_id FROM sessions WHERE kind=?1 AND dir=?2",
                params![kind.as_str(), dir],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)
    }

    /// Record that rAInbow itself started this session in this directory.
    /// Only such sessions may be resumed later.
    pub fn put_origin(&self, row: &SessionRow) -> Result<()> {
        self.conn()
            .execute(
                "INSERT OR IGNORE INTO session_origins(kind,dir,session_id,created_at)
                 VALUES (?1,?2,?3,?4)",
                params![row.kind.as_str(), row.dir, row.session_id, row.updated_at],
            )
            .map_err(db)?;
        Ok(())
    }

    pub fn has_origin(&self, kind: Kind, dir: &str, session_id: &str) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_origins
                 WHERE kind=?1 AND dir=?2 AND session_id=?3)",
                params![kind.as_str(), dir, session_id],
                |r| r.get(0),
            )
            .map_err(db)
    }
}
