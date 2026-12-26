//! The access token, kept in a file only its owner can read.
use std::fs::{OpenOptions, Permissions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use rainbow_types::{Error, Result, TOKEN_FILENAME, WEB_TOKEN_BYTES, new_token, no_follow};

fn io(what: &str, error: &std::io::Error) -> Error {
    Error::Io(format!("{what}: {}", error.kind()))
}

fn well_formed(bytes: &[u8]) -> bool {
    bytes.len() == WEB_TOKEN_BYTES * 2
        && bytes
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// The token stored in `dir`, made when there is none yet or `renew` asks for another.
/// The file is never reached through a symbolic link or a second hard link.
pub fn load(dir: &Path, renew: bool) -> Result<String> {
    let path = dir.join(TOKEN_FILENAME);
    let mut options = OpenOptions::new();
    no_follow(options.read(true).write(true).mode(0o600));
    let mut file = options
        .create_new(true)
        .open(&path)
        .or_else(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => options.create_new(false).open(&path),
            _ => Err(error),
        })
        .map_err(|e| io("Could not open the token file", &e))?;
    // Two dashboards starting at once must agree on one token.
    file.lock()
        .map_err(|e| io("Could not lock the token file", &e))?;
    let metadata = file
        .metadata()
        .map_err(|e| io("Could not check the token file", &e))?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(Error::Io(
            "The token file is not a plain file of its own".into(),
        ));
    }
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(|e| io("Could not protect the token file", &e))?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(WEB_TOKEN_BYTES as u64 * 2 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io("Could not read the token file", &e))?;
    if !renew && well_formed(&bytes) {
        return String::from_utf8(bytes).map_err(|_| Error::Io("The token is not text".into()));
    }
    let token = new_token()?;
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.set_len(0))
        .and_then(|()| file.write_all(token.as_bytes()))
        .and_then(|()| file.sync_all())
        .map_err(|e| io("Could not write the token file", &e))?;
    Ok(token)
}
