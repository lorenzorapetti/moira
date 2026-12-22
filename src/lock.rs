//! Files that processes lock to keep out of each other's way.

use std::fs::File;
use std::io;
use std::path::Path;

/// Opens a file to lock, and creates it if needed. It never changes what the file
/// holds. The lock ends when the returned file is dropped or the process dies.
pub fn open(file: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(file)
}
