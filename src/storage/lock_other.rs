//! The file lock on platforms that are not unix: the whole-file lock of the
//! standard library for RESERVED and more. SHARED takes no lock. Such a lock
//! does not work together with the locks of SQLite.

use super::level::Level;
use crate::error::{Error, Result};
use std::fs::File;

/// One handle of a database file, with its own lock level.
#[derive(Debug)]
pub struct Locked {
    file: File,
    level: Level,
}

impl Locked {
    /// A handle of `file`.
    pub fn join(file: File) -> Result<Locked> {
        Ok(Locked {
            file,
            level: Level::None,
        })
    }

    /// The open file.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Take the lock `want` or a stronger one.
    pub fn lock(&mut self, want: Level) -> Result<()> {
        if want >= Level::Reserved && self.level < Level::Reserved {
            let busy = |_| Error::Busy("database is locked".to_string());
            self.file.try_lock().map_err(busy)?;
        }
        self.level = self.level.max(want);
        Ok(())
    }

    /// Go down to the level `to`.
    pub fn unlock(&mut self, to: Level) {
        if self.level >= Level::Reserved && to < Level::Reserved {
            let _ = self.file.unlock();
        }
        self.level = self.level.min(to);
    }

    /// The `-shm` file has no lock here.
    pub fn hold_dms(&mut self) -> Result<()> {
        Ok(())
    }

    /// No other user is seen.
    pub fn reserved_by_other(&self) -> Result<bool> {
        Ok(false)
    }
}
