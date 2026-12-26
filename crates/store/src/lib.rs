//! SQLite persistence for runs, tasks, events and session provenance.
use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rainbow_types::{
    Auto, ContractError, DB_FILENAME, EVENT_KINDS, EventRecord, Kind, RelayMode, RunKind,
    RunRecord, RunStatus, SCHEMA_SQL, SCHEMA_VERSION, STATE_DIR_MODE, STATE_FILE_MODE, SessionRow,
    TaskRecord, TaskStatus,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};

type Result<T> = std::result::Result<T, ContractError>;

fn io_error(_: impl std::fmt::Display) -> ContractError {
    ContractError::Io("State storage error".into())
}
fn invalid_data() -> ContractError {
    ContractError::Parse("Invalid state record".into())
}

// Check both the supplied name and resolved ancestors, including when the leaf does not exist.
fn validate_path(dir: &Path) -> Result<()> {
    fn forbidden(path: &Path) -> bool {
        path.to_string_lossy()
            .to_ascii_lowercase()
            .contains(concat!("rainbow", "-code"))
    }
    if !dir.is_absolute() || forbidden(dir) {
        return Err(ContractError::Io("Invalid state directory".into()));
    }
    let mut ancestor = dir;
    while !ancestor.exists() {
        ancestor = ancestor
            .parent()
            .ok_or_else(|| ContractError::Io("Invalid state directory".into()))?;
    }
    let canonical = fs::canonicalize(ancestor).map_err(io_error)?;
    if forbidden(&canonical)
        || (ancestor == dir
            && (canonical.parent().is_none()
                || std::env::var_os("HOME")
                    .and_then(|p| fs::canonicalize(p).ok())
                    .as_ref()
                    == Some(&canonical)))
    {
        return Err(ContractError::Io("Invalid state directory".into()));
    }
    Ok(())
}

// SQLite's NOFOLLOW refuses a symlink anywhere in the path, and macOS has them above its own
// directories (/var). Resolve the ancestors, but never the state directory itself.
fn resolve(dir: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => fs::canonicalize(dir).map_err(io_error),
        Ok(_) => Err(ContractError::Io("Invalid state directory".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ContractError::NotFound),
        Err(e) => Err(io_error(e)),
    }
}

// Reject a symlink atomically when opening files for permission changes.
fn nofollow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    options.custom_flags(0x100);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    options.custom_flags(0x20000);
    options
}
fn regular_file(path: &Path, create: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(ContractError::Io("Invalid state file".into()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ContractError::NotFound),
        Err(e) => return Err(io_error(e)),
    }
    if create {
        let file = nofollow(
            OpenOptions::new()
                .write(true)
                .create(true)
                .mode(STATE_FILE_MODE),
        )
        .open(path)
        .map_err(io_error)?;
        file.set_permissions(fs::Permissions::from_mode(STATE_FILE_MODE))
            .map_err(io_error)?;
    }
    Ok(())
}
fn sidecars(dir: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm"] {
        let path = dir.join(format!("{DB_FILENAME}{suffix}"));
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => nofollow(OpenOptions::new().read(true))
                .open(path)
                .map_err(io_error)?
                .set_permissions(fs::Permissions::from_mode(STATE_FILE_MODE))
                .map_err(io_error)?,
            Ok(_) => return Err(ContractError::Io("Invalid state file".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(())
}

pub struct Store {
    conn: Mutex<Connection>,
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        validate_path(dir)?;
        DirBuilder::new()
            .recursive(true)
            .mode(STATE_DIR_MODE)
            .create(dir)
            .map_err(io_error)?;
        validate_path(dir)?;
        let dir = &resolve(dir)?;
        nofollow(OpenOptions::new().read(true))
            .open(dir)
            .map_err(io_error)?
            .set_permissions(fs::Permissions::from_mode(STATE_DIR_MODE))
            .map_err(io_error)?;
        let path = dir.join(DB_FILENAME);
        regular_file(&path, true)?;
        sidecars(dir)?;
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io_error)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(io_error)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )
        .map_err(io_error)?;
        conn.execute_batch(SCHEMA_SQL).map_err(io_error)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(key,value) VALUES ('schema',?1)",
            [SCHEMA_VERSION],
        )
        .map_err(io_error)?;
        let version: String = conn
            .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| {
                r.get(0)
            })
            .map_err(io_error)?;
        if version != SCHEMA_VERSION {
            return Err(ContractError::Io("Unsupported state schema".into()));
        }
        sidecars(dir)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }
    pub fn open_readonly(dir: &Path) -> Result<Self> {
        validate_path(dir)?;
        let path = resolve(dir)?.join(DB_FILENAME);
        regular_file(&path, false)?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io_error)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(io_error)?;
        conn.execute_batch("PRAGMA query_only=ON; PRAGMA foreign_keys=ON;")
            .map_err(io_error)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }
    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(io_error)
    }
    pub fn insert_run(&self, r: &RunRecord) -> Result<()> {
        check_timeout(r)?;
        self.conn()?.execute("INSERT INTO runs VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)", run_params(r)).map_err(io_error)?;
        Ok(())
    }
    pub fn update_run(&self, r: &RunRecord) -> Result<()> {
        check_timeout(r)?;
        let n = self.conn()?.execute("UPDATE runs SET kind=?2,status=?3,goal=?4,dir=?5,mode=?6,auto=?7,created_at=?8,updated_at=?9,finished_at=?10,error=?11,parallelism=?12,agree=?13,rounds=?14,timeout_sec=?15,parent_client=?16,cancel_requested=MAX(cancel_requested,?17) WHERE id=?1", run_params(r)).map_err(io_error)?;
        if n == 0 {
            return Err(ContractError::NotFound);
        }
        Ok(())
    }
    pub fn get_run(&self, id: &str) -> Result<RunRecord> {
        self.conn()?
            .query_row("SELECT * FROM runs WHERE id=?1", [id], read_run)
            .optional()
            .map_err(io_error)?
            .ok_or(ContractError::NotFound)
    }
    pub fn list_runs(&self, limit: u32) -> Result<Vec<RunRecord>> {
        let conn = self.conn()?;
        let mut s = conn
            .prepare("SELECT * FROM runs ORDER BY created_at DESC,id DESC LIMIT ?1")
            .map_err(io_error)?;
        let result = s
            .query_map([limit.min(500)], read_run)
            .map_err(io_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io_error)?;
        Ok(result)
    }
    pub fn request_cancel(&self, id: &str) -> Result<()> {
        if self
            .conn()?
            .execute("UPDATE runs SET cancel_requested=1 WHERE id=?1", [id])
            .map_err(io_error)?
            == 0
        {
            return Err(ContractError::NotFound);
        }
        Ok(())
    }
    pub fn cancel_requested(&self, id: &str) -> Result<bool> {
        self.conn()?
            .query_row("SELECT cancel_requested FROM runs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(io_error)?
            .ok_or(ContractError::NotFound)
    }
    pub fn upsert_task(&self, t: &TaskRecord) -> Result<()> {
        let conn = self.conn()?;
        // json_quote is SQLite's JSON encoder, avoiding a second JSON implementation.
        let mut depends = String::from("[");
        for (i, d) in t.depends.iter().enumerate() {
            if i > 0 {
                depends.push(',');
            }
            let quoted: String = conn
                .query_row("SELECT json_quote(?1)", [d], |r| r.get(0))
                .map_err(io_error)?;
            depends.push_str(&quoted);
        }
        depends.push(']');
        conn.execute("INSERT INTO tasks VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15) ON CONFLICT(run_id,id) DO UPDATE SET name=excluded.name,kind=excluded.kind,status=excluded.status,depends_json=excluded.depends_json,prompt=excluded.prompt,model=excluded.model,session_id=excluded.session_id,worktree=excluded.worktree,exit_code=excluded.exit_code,started_at=excluded.started_at,finished_at=excluded.finished_at,error=excluded.error,text=excluded.text", params![t.id,t.run_id,t.name,t.kind.as_str(),t.status.as_str(),depends,t.prompt,t.model,t.session_id,t.worktree,t.exit_code,t.started_at,t.finished_at,t.error,t.text]).map_err(io_error)?;
        Ok(())
    }
    pub fn tasks(&self, run_id: &str) -> Result<Vec<TaskRecord>> {
        let conn = self.conn()?;
        require_run(&conn, run_id)?;
        let mut stmt = conn
            .prepare("SELECT * FROM tasks WHERE run_id=?1 ORDER BY rowid")
            .map_err(io_error)?;
        let rows = stmt
            .query_map([run_id], |r| Ok((read_task(r)?, r.get::<_, String>(5)?)))
            .map_err(io_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io_error)?;
        let mut tasks = Vec::with_capacity(rows.len());
        for (mut task, json) in rows {
            let valid: bool = conn.query_row("SELECT CASE WHEN json_valid(?1) THEN json_type(?1)='array' AND NOT EXISTS (SELECT 1 FROM json_each(?1) WHERE type!='text') ELSE 0 END", [&json], |r| r.get(0)).map_err(io_error)?;
            if !valid {
                return Err(invalid_data());
            }
            let mut s = conn
                .prepare("SELECT value FROM json_each(?1) ORDER BY key")
                .map_err(io_error)?;
            task.depends = s
                .query_map([json], |r| r.get(0))
                .map_err(io_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(io_error)?;
            tasks.push(task);
        }
        Ok(tasks)
    }
    pub fn append_event(
        &self,
        run_id: &str,
        task_id: Option<&str>,
        kind: &str,
        payload_json: &str,
    ) -> Result<EventRecord> {
        if !EVENT_KINDS.contains(&kind) {
            return Err(ContractError::Parse("Invalid event kind".into()));
        }
        let conn = self.conn()?;
        require_run(&conn, run_id)?;
        conn.query_row("INSERT INTO events(run_id,task_id,ts,kind,payload_json) VALUES (?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?3,?4) RETURNING *", params![run_id,task_id,kind,payload_json], read_event).map_err(io_error)
    }
    pub fn events_after(
        &self,
        run_id: &str,
        after_id: i64,
        limit: u32,
    ) -> Result<Vec<EventRecord>> {
        let conn = self.conn()?;
        require_run(&conn, run_id)?;
        let mut stmt = conn
            .prepare("SELECT * FROM events WHERE run_id=?1 AND id>?2 ORDER BY id LIMIT ?3")
            .map_err(io_error)?;
        let events = stmt
            .query_map(params![run_id, after_id, limit.min(500)], read_event)
            .map_err(io_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io_error)?;
        Ok(events)
    }
    /// Global cursor for authenticated SSE consumers. Event IDs are database-wide.
    pub fn all_events_after(&self, after_id: i64, limit: u32) -> Result<Vec<EventRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare("SELECT * FROM events WHERE id>?1 ORDER BY id LIMIT ?2")
            .map_err(io_error)?;
        let events = stmt
            .query_map(params![after_id, limit.min(500)], read_event)
            .map_err(io_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io_error)?;
        Ok(events)
    }
    pub fn put_session(&self, row: &SessionRow) -> Result<()> {
        self.conn()?.execute("INSERT INTO sessions VALUES (?1,?2,?3,?4) ON CONFLICT(kind,dir) DO UPDATE SET session_id=excluded.session_id,updated_at=excluded.updated_at", params![row.kind.as_str(),row.dir,row.session_id,row.updated_at]).map_err(io_error)?;
        Ok(())
    }
    pub fn get_session(&self, kind: Kind, dir: &str) -> Result<Option<SessionRow>> {
        self.conn()?
            .query_row(
                "SELECT kind,dir,session_id,updated_at FROM sessions WHERE kind=?1 AND dir=?2",
                params![kind.as_str(), dir],
                |r| {
                    Ok(SessionRow {
                        kind: parse_col(r, 0, Kind::parse)?,
                        dir: r.get(1)?,
                        session_id: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(io_error)
    }
    pub fn put_origin(&self, row: &SessionRow) -> Result<()> {
        self.conn()?
            .execute(
                "INSERT OR IGNORE INTO session_origins VALUES (?1,?2,?3,?4)",
                params![row.kind.as_str(), row.dir, row.session_id, row.updated_at],
            )
            .map_err(io_error)?;
        Ok(())
    }
    pub fn has_origin(&self, kind: Kind, dir: &str, session_id: &str) -> Result<bool> {
        self.conn()?.query_row("SELECT EXISTS(SELECT 1 FROM session_origins WHERE kind=?1 AND dir=?2 AND session_id=?3)", params![kind.as_str(),dir,session_id], |r| r.get(0)).map_err(io_error)
    }
}

fn require_run(conn: &Connection, id: &str) -> Result<()> {
    let found: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1)", [id], |r| {
            r.get(0)
        })
        .map_err(io_error)?;
    if found {
        Ok(())
    } else {
        Err(ContractError::NotFound)
    }
}
fn parse_col<T>(r: &Row<'_>, index: usize, parse: fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    let value: String = r.get(index)?;
    parse(&value).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid state record",
            )),
        )
    })
}
fn parse_opt_col<T>(
    r: &Row<'_>,
    index: usize,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<Option<T>> {
    let v: Option<String> = r.get(index)?;
    v.map(|s| {
        parse(&s).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Invalid state record",
                )),
            )
        })
    })
    .transpose()
}
fn read_run(r: &Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: r.get(0)?,
        kind: parse_col(r, 1, RunKind::parse)?,
        status: parse_col(r, 2, RunStatus::parse)?,
        goal: r.get(3)?,
        dir: r.get(4)?,
        mode: parse_opt_col(r, 5, RelayMode::parse)?,
        auto: parse_col(r, 6, Auto::parse)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        finished_at: r.get(9)?,
        error: r.get(10)?,
        parallelism: r.get(11)?,
        agree: r.get(12)?,
        rounds: r.get(13)?,
        timeout_sec: u64::try_from(r.get::<_, i64>(14)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                14,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?,
        parent_client: parse_opt_col(r, 15, Kind::parse)?,
        cancel_requested: r.get(16)?,
    })
}
fn read_task(r: &Row<'_>) -> rusqlite::Result<TaskRecord> {
    Ok(TaskRecord {
        id: r.get(0)?,
        run_id: r.get(1)?,
        name: r.get(2)?,
        kind: parse_col(r, 3, Kind::parse)?,
        status: parse_col(r, 4, TaskStatus::parse)?,
        depends: Vec::new(),
        prompt: r.get(6)?,
        model: r.get(7)?,
        session_id: r.get(8)?,
        worktree: r.get(9)?,
        exit_code: r.get(10)?,
        started_at: r.get(11)?,
        finished_at: r.get(12)?,
        error: r.get(13)?,
        text: r.get(14)?,
    })
}
fn read_event(r: &Row<'_>) -> rusqlite::Result<EventRecord> {
    Ok(EventRecord {
        id: r.get(0)?,
        run_id: r.get(1)?,
        task_id: r.get(2)?,
        ts: r.get(3)?,
        kind: r.get(4)?,
        payload_json: r.get(5)?,
    })
}
fn check_timeout(r: &RunRecord) -> Result<()> {
    i64::try_from(r.timeout_sec)
        .map(|_| ())
        .map_err(|_| ContractError::Parse("Timeout exceeds storage range".into()))
}
fn run_params(r: &RunRecord) -> impl rusqlite::Params {
    // params_from_iter owns its values, avoiding references to enum string temporaries.
    use rusqlite::types::Value;
    let mut v: Vec<Value> = Vec::new();
    v.push(r.id.clone().into());
    v.push(r.kind.as_str().to_owned().into());
    v.push(r.status.as_str().to_owned().into());
    v.push(r.goal.clone().into());
    v.push(r.dir.clone().into());
    v.push(r.mode.map(|x| x.as_str().to_owned()).into());
    v.push(r.auto.as_str().to_owned().into());
    v.push(r.created_at.clone().into());
    v.push(r.updated_at.clone().into());
    v.push(r.finished_at.clone().into());
    v.push(r.error.clone().into());
    v.push(i64::from(r.parallelism).into());
    v.push(i64::from(r.agree).into());
    v.push(i64::from(r.rounds).into());
    // The range is checked before constructing parameters.
    v.push((r.timeout_sec as i64).into());
    v.push(r.parent_client.map(|x| x.as_str().to_owned()).into());
    v.push(i64::from(r.cancel_requested).into());
    rusqlite::params_from_iter(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "rainbow-store-{}",
                rainbow_types::new_id().unwrap()
            )))
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn run(id: &str) -> RunRecord {
        RunRecord {
            id: id.into(),
            kind: RunKind::Team,
            status: RunStatus::Queued,
            goal: "goal".into(),
            dir: "/work".into(),
            mode: None,
            auto: Auto::Safe,
            created_at: "2026-12-26T08:00:00Z".into(),
            updated_at: "2026-12-26T08:00:00Z".into(),
            finished_at: None,
            error: None,
            parallelism: 2,
            agree: 2,
            rounds: 8,
            timeout_sec: 30,
            parent_client: None,
            cancel_requested: false,
        }
    }
    #[test]
    fn storage_roundtrip_and_permissions() {
        let temp = Scratch::new();
        let store = Store::open(&temp.0).unwrap();
        assert_eq!(
            fs::metadata(&temp.0).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for file in [DB_FILENAME, "state.sqlite-wal", "state.sqlite-shm"] {
            let path = temp.0.join(file);
            if path.exists() {
                assert_eq!(
                    fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        let r = run("run-a");
        store.insert_run(&r).unwrap();
        assert_eq!(store.get_run(&r.id).unwrap(), r);
        assert_eq!(store.tasks(&r.id).unwrap().len(), 0);
        let t = TaskRecord {
            id: "task".into(),
            run_id: r.id.clone(),
            name: "name".into(),
            kind: Kind::Codex,
            status: TaskStatus::Pending,
            depends: vec!["a\"b".into(), "line\nnext".into()],
            prompt: "prompt".into(),
            model: None,
            session_id: None,
            worktree: None,
            exit_code: None,
            started_at: None,
            finished_at: None,
            error: None,
            text: None,
        };
        store.upsert_task(&t).unwrap();
        assert_eq!(store.tasks(&r.id).unwrap(), vec![t]);
        let first = store
            .append_event(&r.id, None, "log", "plain text")
            .unwrap();
        let second = store.append_event(&r.id, None, "done", "{}").unwrap();
        assert_eq!(
            store.events_after(&r.id, first.id, 999).unwrap(),
            vec![second.clone()]
        );
        assert_eq!(store.all_events_after(first.id, 500).unwrap(), vec![second]);
        store.request_cancel(&r.id).unwrap();
        store.update_run(&r).unwrap();
        assert!(store.cancel_requested(&r.id).unwrap());
        assert!(matches!(
            store.get_run("unknown"),
            Err(ContractError::NotFound)
        ));
        let readonly = Store::open_readonly(&temp.0).unwrap();
        assert!(readonly.cancel_requested(&r.id).unwrap());
        assert!(readonly.request_cancel(&r.id).is_err());
    }
    #[test]
    fn provenance_is_not_replaced() {
        let temp = Scratch::new();
        let store = Store::open(&temp.0).unwrap();
        let mut row = SessionRow {
            kind: Kind::Codex,
            dir: "/work".into(),
            session_id: "one".into(),
            updated_at: "first".into(),
        };
        store.put_session(&row).unwrap();
        store.put_origin(&row).unwrap();
        row.session_id = "two".into();
        store.put_session(&row).unwrap();
        store.put_origin(&row).unwrap();
        assert_eq!(
            store
                .get_session(Kind::Codex, "/work")
                .unwrap()
                .unwrap()
                .session_id,
            "two"
        );
        assert!(store.has_origin(Kind::Codex, "/work", "one").unwrap());
        assert!(store.has_origin(Kind::Codex, "/work", "two").unwrap());
        assert!(!store.has_origin(Kind::Codex, "/elsewhere", "one").unwrap());
    }
    #[test]
    fn symlink_above_the_state_directory_only() {
        let temp = Scratch::new();
        let real = temp.0.join("real");
        fs::create_dir_all(&real).unwrap();
        let link = temp.0.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let state = link.join("rainbow");
        Store::open(&state)
            .unwrap()
            .insert_run(&run("one"))
            .unwrap();
        assert!(Store::open_readonly(&state).unwrap().get_run("one").is_ok());
        assert!(Store::open(&link).is_err());
        assert!(Store::open_readonly(&link).is_err());
    }
    #[test]
    fn reject_legacy_and_absent_readonly() {
        let temp = Scratch::new();
        assert!(matches!(
            Store::open_readonly(&temp.0),
            Err(ContractError::NotFound)
        ));
        let bad = temp.0.join(concat!("rainbow", "-code"));
        assert!(Store::open(&bad).is_err());
        assert!(!bad.exists());
        assert!(Store::open(Path::new("/")).is_err());
    }
}
