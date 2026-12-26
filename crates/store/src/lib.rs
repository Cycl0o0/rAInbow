//! SQLite persistence: runs, tasks and events, session provenance, rooms and the model catalog.

mod models;
mod paths;
mod rooms;
mod rows;
mod runs;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rainbow_types::{Error, Result, SCHEMA_SQL, SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

pub use rooms::NewMessage;
pub use runs::RunFilter;

pub struct Store {
    conn: Mutex<Connection>,
}

pub(crate) fn db(e: rusqlite::Error) -> Error {
    Error::Io(format!("State storage error: {e}"))
}

/// Columns added to the tables of schema 1. New tables come from `SCHEMA_SQL`.
const UPGRADE_FROM_1: &str = "
ALTER TABLE runs ADD COLUMN heartbeat_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE runs ADD COLUMN room_id TEXT;
ALTER TABLE tasks ADD COLUMN model_used TEXT;
ALTER TABLE tasks ADD COLUMN stats TEXT;
";

fn schema_version(conn: &Connection) -> Result<Option<u32>> {
    let has_meta: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta')",
            [],
            |r| r.get(0),
        )
        .map_err(db)?;
    if !has_meta {
        return Ok(None);
    }
    let value: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db)?;
    match value {
        None => Ok(None),
        Some(text) => text
            .parse()
            .map(Some)
            .map_err(|_| Error::Io("State has an unreadable schema version".into())),
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    if schema_version(conn)? == Some(SCHEMA_VERSION) {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    // Another process may have upgraded while this one waited for the lock.
    match schema_version(&tx)? {
        Some(SCHEMA_VERSION) => return Ok(()),
        None => {}
        Some(1) => tx.execute_batch(UPGRADE_FROM_1).map_err(db)?,
        Some(other) => {
            return Err(Error::Io(format!(
                "State uses schema {other}; this rAInbow reads up to schema {SCHEMA_VERSION}"
            )));
        }
    }
    tx.execute_batch(SCHEMA_SQL).map_err(db)?;
    tx.execute(
        "INSERT INTO meta(key,value) VALUES ('schema',?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [SCHEMA_VERSION.to_string()],
    )
    .map_err(db)?;
    tx.commit().map_err(db)
}

impl Store {
    /// Open the state for reading and writing, creating or upgrading it as needed.
    /// Runs left behind by a process that died are closed as failed.
    pub fn open(dir: &Path) -> Result<Self> {
        let path = paths::prepare(dir)?;
        let mut conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )
        .map_err(db)?;
        migrate(&mut conn)?;
        paths::secure_sidecars(path.parent().expect("the database is inside a directory"))?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.reap_stale()?;
        Ok(store)
    }

    /// Open existing state without the ability to change it. `NotFound` when rAInbow has
    /// not stored anything yet. State written by an older version is upgraded first, and
    /// runs left behind by a process that died are closed, both through a writing handle
    /// that is dropped again.
    pub fn open_readonly(dir: &Path) -> Result<Self> {
        let connect = || -> Result<Connection> {
            let conn = Connection::open_with_flags(
                paths::existing(dir)?,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .map_err(db)?;
            conn.busy_timeout(Duration::from_secs(5)).map_err(db)?;
            conn.execute_batch("PRAGMA query_only=ON; PRAGMA foreign_keys=ON;")
                .map_err(db)?;
            Ok(conn)
        };
        let mut conn = connect()?;
        if schema_version(&conn)? != Some(SCHEMA_VERSION) {
            drop(conn);
            drop(Self::open(dir)?);
            conn = connect()?;
        }
        let store = Self {
            conn: Mutex::new(conn),
        };
        if store.has_stale()? {
            drop(Self::open(dir)?);
        }
        Ok(store)
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A counter that moves whenever rooms, members or model settings change.
    /// Run activity is visible through events instead.
    pub fn revision(&self) -> Result<i64> {
        let value: Option<String> = self
            .conn()
            .query_row("SELECT value FROM meta WHERE key='revision'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)?;
        Ok(value.and_then(|v| v.parse().ok()).unwrap_or(0))
    }
}

pub(crate) fn bump_revision(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key,value) VALUES ('revision','1')
         ON CONFLICT(key) DO UPDATE SET value=CAST(value AS INTEGER)+1",
        [],
    )
    .map_err(db)?;
    Ok(())
}

/// Turn user input into a `LIKE` pattern that matches IDs starting with it.
pub(crate) fn id_prefix_pattern(prefix: &str) -> Option<String> {
    let valid = prefix.len() >= 4 && prefix.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    valid.then(|| format!("{}%", prefix.to_ascii_lowercase()))
}
