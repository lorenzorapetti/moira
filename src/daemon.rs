//! The daemon: one process that follows Rex for as long as it runs. Its output is
//! its log.

use std::fs::{self, File, TryLockError};
use std::io;

use crate::error::{Error, Kind};
use crate::rex;
use crate::state::Store;
use crate::xdg;

/// Another daemon runs, so this one has nothing to do.
pub struct AlreadyRunning;

/// Runs until Rex ends or something fails. It never waits for Rex or connects
/// again, because connecting can start Rex.
pub fn run() -> Result<AlreadyRunning, Error> {
    let Some(_lock) = lock()? else {
        return Ok(AlreadyRunning);
    };
    // One from a newer moira stops the daemon before it does anything.
    Store::open()?.read()?;
    // Nothing needs the events yet.
    let end = rex::follow(|_event| {});
    Err(end.into())
}

/// Takes the lock that only one daemon can hold, or returns None if another one
/// has it. It ends when the returned file is dropped or the process dies.
fn lock() -> Result<Option<File>, Error> {
    let base = xdg::runtime_base().map_err(|error| {
        let message = format!("can't find the runtime folder: {error}");
        Error::new(Kind::LockFailed, message)
    })?;
    let folder = base.join("moira");
    let file = folder.join("daemon.lock");
    let failed = |error: io::Error| {
        let message = format!("can't lock {}: {error}", file.display());
        Error::new(Kind::LockFailed, message)
    };
    fs::create_dir_all(&folder).map_err(failed)?;
    let lock = File::options().create(true).append(true).open(&file);
    let lock = lock.map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}
