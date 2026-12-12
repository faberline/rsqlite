//! The real path of a database. The journal, the WAL and the `-shm` file go
//! beside the real file, not beside a link to it, so a program that opens
//! the real path finds them.

use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

/// The most links that a path of a file that does not exist can pass. It is
/// the limit that the system has for a file that exists.
#[cfg(target_os = "macos")]
const MAX_LINKS: usize = 32;
#[cfg(not(target_os = "macos"))]
const MAX_LINKS: usize = 40;

/// The folder that holds `path`: its parent, or the current folder when the
/// path has no parent part. A link is not followed.
pub(super) fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// The absolute path of the file that `path` names, with no link in it.
///
/// - A file that exists: its real path.
/// - A link that leads to a file that does not exist: the new file is made
///   beside the target, so the result is the real folder of the target and
///   the name of the target.
/// - A path with no link, in a folder that does not exist: `path` as it is.
///   Every file that is made from it fails, and no file is made.
/// - A link that leads to a folder that does not exist, a loop of links and a
///   chain of too many links are errors.
pub(super) fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    resolve(path, MAX_LINKS)
}

/// [`real_path`], with at most `max_links` links that lead to a file that
/// does not exist. A loop, and a chain that is longer than the system allows,
/// stop before this: `canonicalize` gives their error. The count keeps the
/// call finite when another program changes the links while it runs.
pub(super) fn resolve(path: &Path, max_links: usize) -> std::io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    let mut links = 0;
    loop {
        match std::fs::canonicalize(&current) {
            Ok(real) => return Ok(real),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            Err(_) => {}
        }
        let is_link = std::fs::symlink_metadata(&current).is_ok_and(|m| m.is_symlink());
        if is_link {
            links += 1;
            if links > max_links {
                return Err(Error::other("too many levels of symbolic links"));
            }
            let target = std::fs::read_link(&current)?;
            current = if target.is_absolute() {
                target
            } else {
                folder_of(&current).join(target)
            };
            continue;
        }
        let Some(name) = current.file_name() else {
            return Ok(path.to_path_buf());
        };
        return match std::fs::canonicalize(folder_of(&current)) {
            Ok(folder) => Ok(folder.join(name)),
            Err(e) if e.kind() == ErrorKind::NotFound && links == 0 => Ok(path.to_path_buf()),
            Err(e) => Err(e),
        };
    }
}
