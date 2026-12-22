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
    let open = || -> io::Result<File> {
        let folder = xdg::runtime_base()?.join("moira");
        fs::create_dir_all(&folder)?;
        File::options()
            .create(true)
            .append(true)
            .open(folder.join("daemon.lock"))
    };
    let failed = |error: io::Error| {
        let message = format!("can't lock daemon.lock in the runtime folder: {error}");
        Error::new(Kind::LockFailed, message)
    };
    let file = open().map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}
