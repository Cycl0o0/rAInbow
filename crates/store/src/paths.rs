//! Where the state lives on disk: a private directory that is never reached through a
//! symbolic link of its own, holding files only the owner can read.
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rainbow_types::{DB_FILENAME, Error, Result, STATE_DIR_MODE, STATE_FILE_MODE, no_follow};

fn io(e: std::io::Error) -> Error {
    Error::Io(format!("State directory: {}", e.kind()))
}

fn invalid() -> Error {
    Error::Io("Invalid state directory".into())
}

/// Refuse a relative path, the filesystem root and the home directory.
fn validate(dir: &Path) -> Result<()> {
    if !dir.is_absolute() {
        return Err(invalid());
    }
    let mut ancestor = dir;
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or_else(invalid)?;
    }
    if ancestor == dir {
        let canonical = fs::canonicalize(dir).map_err(io)?;
        let home = std::env::var_os("HOME").and_then(|home| fs::canonicalize(home).ok());
        if canonical.parent().is_none() || home.as_ref() == Some(&canonical) {
            return Err(invalid());
        }
    }
    Ok(())
}

/// SQLite's NOFOLLOW refuses a link anywhere in the path, and macOS has links above its
/// temporary directories. Resolve the ancestors, but never the state directory itself.
fn resolve(dir: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => fs::canonicalize(dir).map_err(io),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(Error::not_found("State")),
        Err(e) => Err(io(e)),
    }
}

/// Make an existing state file private, and say whether there is one.
///
/// The file is never opened here. SQLite guards the database, its write-ahead log and
/// its shared-memory file with POSIX locks, and a process loses all of its locks on a
/// file when it closes any descriptor of that file. A handle of our own, opened and
/// closed while SQLite has the file open, would leave the next process to believe it is
/// alone: it resets the shared-memory file under the one that is still running.
fn make_private(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => Err(Error::Io("Invalid state file".into())),
        Ok(meta) => {
            if meta.permissions().mode() & 0o7777 != STATE_FILE_MODE {
                fs::set_permissions(path, fs::Permissions::from_mode(STATE_FILE_MODE))
                    .map_err(io)?;
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io(e)),
    }
}

/// Tighten the write-ahead log and shared-memory files next to the database. SQLite
/// creates them with the mode of the database, so this only repairs what was changed.
pub(crate) fn secure_sidecars(dir: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm"] {
        make_private(&dir.join(format!("{DB_FILENAME}{suffix}")))?;
    }
    Ok(())
}

/// Create the state directory and database file if needed and return the database path.
pub(crate) fn prepare(dir: &Path) -> Result<PathBuf> {
    validate(dir)?;
    DirBuilder::new()
        .recursive(true)
        .mode(STATE_DIR_MODE)
        .create(dir)
        .map_err(io)?;
    validate(dir)?;
    let dir = resolve(dir)?;
    no_follow(OpenOptions::new().read(true))
        .open(&dir)
        .and_then(|d| d.set_permissions(fs::Permissions::from_mode(STATE_DIR_MODE)))
        .map_err(io)?;
    let path = dir.join(DB_FILENAME);
    if !make_private(&path)? {
        // A file that did not exist is not open in SQLite, so this handle costs no lock.
        let made = no_follow(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(STATE_FILE_MODE),
        )
        .open(&path);
        match made {
            Ok(_) => {}
            // Another process made it in the meantime.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io(e)),
        }
        make_private(&path)?;
    }
    secure_sidecars(&dir)?;
    Ok(path)
}

/// The database path of an existing state directory, or `NotFound` when there is none yet.
pub(crate) fn existing(dir: &Path) -> Result<PathBuf> {
    validate(dir)?;
    let path = resolve(dir)?.join(DB_FILENAME);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => Ok(path),
        Ok(_) => Err(Error::Io("Invalid state file".into())),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(Error::not_found("State")),
        Err(e) => Err(io(e)),
    }
}
