//! Files and directories that have to be complete, or of only one process.

use std::fs::{self, File};
use std::io;
use std::path::Path;

/// Waits until the files in a directory are on the disk.
pub(crate) fn sync(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        File::open(entry?.path())?.sync_all()?;
    }
    sync_directory(directory)
}

/// Waits until the names in a directory are on the disk, where the system can do that.
pub(crate) fn sync_directory(directory: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(directory)?.sync_all()?;
    }
    Ok(())
}

/// Only Unix says it. Elsewhere, this takes them for the same.
pub(crate) fn is_one_file(one: &File, other: &File) -> io::Result<bool> {
    let [one, other] = [one.metadata()?, other.metadata()?];
    #[cfg(unix)]
    let is_one = {
        use std::os::unix::fs::MetadataExt as _;
        (one.dev(), one.ino()) == (other.dev(), other.ino())
    };
    #[cfg(not(unix))]
    let is_one = one.is_file() == other.is_file();
    Ok(is_one)
}
