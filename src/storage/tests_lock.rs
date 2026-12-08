//! The file locks on unix: the lock levels of the handles of one process,
//! and the locks of another process. A child process holds the other
//! locks: the test binary runs [`lock_holder`] again, with the locks in an
//! environment variable. The child tells when it holds the locks, and it
//! keeps them until its standard input closes. No test waits for a time.

use super::file::{FileStorage, Storage};
use super::level::Level;
use super::lock::{Locked, PENDING_BYTE, RESERVED_BYTE, SHARED_FIRST, SHARED_SIZE};
use super::pager::Pager;
use crate::db::Database;
use crate::error::Error;
use crate::reference::TempDir;
use nix::fcntl::{fcntl, FcntlArg};
use nix::libc;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

/// The environment variable that tells [`lock_holder`] which locks to hold:
/// the path, then `r` or `w` with the start and the length of each lock,
/// all separated by `|`.
const HOLDER: &str = "RSQLITE_TEST_LOCK_HOLDER";
/// The line that the child writes when it holds the locks.
const READY: &str = "lock-holder-ready";

/// In the child process: hold the locks of [`HOLDER`] until the standard
/// input closes. In a normal test run it does nothing.
#[test]
fn lock_holder() {
    let Ok(spec) = std::env::var(HOLDER) else {
        return;
    };
    let parts: Vec<&str> = spec.split('|').collect();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(parts[0])
        .unwrap();
    for lock in parts[1..].chunks(3) {
        let kind = if lock[0] == "w" {
            libc::F_WRLCK
        } else {
            libc::F_RDLCK
        };
        let start: i64 = lock[1].parse().unwrap();
        let len: i64 = lock[2].parse().unwrap();
        #[allow(clippy::unnecessary_cast)]
        let flock = libc::flock {
            l_type: kind as libc::c_short,
            l_whence: libc::SEEK_SET as libc::c_short,
            l_start: start as libc::off_t,
            l_len: len as libc::off_t,
            l_pid: 0,
        };
        fcntl(&file, FcntlArg::F_SETLK(&flock)).unwrap();
    }
    println!("{READY}");
    let mut rest = String::new();
    std::io::stdin().read_to_string(&mut rest).unwrap();
}

/// A child process that holds locks on a file.
struct Holder {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Holder {
    /// Start a child that holds `locks`: (`'r'` or `'w'`, start, length).
    /// It returns when the child holds them.
    fn new(path: &Path, locks: &[(char, i64, i64)]) -> Holder {
        let mut spec = path.display().to_string();
        for (kind, start, len) in locks {
            spec.push_str(&format!("|{kind}|{start}|{len}"));
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::tests_lock::lock_holder",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HOLDER, spec)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let ready = out
            .by_ref()
            .lines()
            .map_while(|line| line.ok())
            .any(|line| line.ends_with(READY));
        assert!(ready, "the lock holder stopped before it held the locks");
        Holder { child, out }
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        // Read the rest of the output, so the child can write it and stop.
        let _ = self.out.read_to_end(&mut Vec::new());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "the lock holder failed: {status}");
    }
}

/// A file with some bytes, opened for reading and writing.
fn open(path: &Path) -> File {
    if !path.exists() {
        std::fs::write(path, [0u8; 512]).unwrap();
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap()
}

fn is_busy(result: crate::error::Result<()>) -> bool {
    matches!(result, Err(Error::Busy(m)) if m == "database is locked")
}

#[test]
fn a_handle_goes_up_and_down_the_levels() {
    let dir = TempDir::new("lock-levels");
    let path = dir.file("a.db");
    let mut handle = Locked::join(open(&path)).unwrap();
    handle.lock(Level::Shared).unwrap();
    // A level that the handle has already is kept.
    handle.lock(Level::Shared).unwrap();
    handle.lock(Level::Reserved).unwrap();
    handle.lock(Level::Exclusive).unwrap();
    handle.lock(Level::Reserved).unwrap();
    handle.unlock(Level::Shared);
    handle.unlock(Level::Shared);
    handle.lock(Level::Exclusive).unwrap();
    handle.unlock(Level::None);
    handle.unlock(Level::None);
}

#[test]
fn the_handles_of_one_process_share_the_locks() {
    let dir = TempDir::new("lock-handles");
    let path = dir.file("a.db");
    let mut first = Locked::join(open(&path)).unwrap();
    let mut second = Locked::join(open(&path)).unwrap();

    // A writer with EXCLUSIVE stops a new reader.
    first.lock(Level::Exclusive).unwrap();
    assert!(is_busy(second.lock(Level::Shared)));
    first.unlock(Level::None);

    // Two readers: no reader can take EXCLUSIVE.
    first.lock(Level::Shared).unwrap();
    second.lock(Level::Shared).unwrap();
    assert!(is_busy(first.lock(Level::Exclusive)));
    // One writer at a time.
    first.lock(Level::Reserved).unwrap();
    assert!(is_busy(second.lock(Level::Reserved)));
    assert!(second.reserved_by_other().unwrap());
    assert!(!first.reserved_by_other().unwrap());
    // The close of the second handle keeps the locks of the first.
    drop(second);
    assert!(first.reserved_by_other().is_ok());
    first.lock(Level::Exclusive).unwrap();
    let holder = Locked::join(open(&path)).unwrap();
    assert!(holder.reserved_by_other().unwrap());
}

#[test]
fn a_file_open_for_reading_only_cannot_take_the_write_lock() {
    let dir = TempDir::new("lock-read-only");
    let path = dir.file("a.db");
    drop(open(&path));
    let mut handle = Locked::join(File::open(&path).unwrap()).unwrap();
    handle.lock(Level::Shared).unwrap();
    let err = handle.lock(Level::Reserved).unwrap_err();
    assert!(matches!(&err, Error::Io(_)), "{err:?}");
    assert!(
        err.to_string().contains("cannot lock the database file: "),
        "{err}"
    );
}

#[test]
fn a_writer_of_another_process_stops_a_new_reader() {
    let dir = TempDir::new("lock-other-writer");
    let path = dir.file("a.db");
    let mut handle = Locked::join(open(&path)).unwrap();

    // The other process waits for EXCLUSIVE: it has the pending byte.
    let holder = Holder::new(&path, &[('w', PENDING_BYTE, 1)]);
    assert!(is_busy(handle.lock(Level::Shared)));
    drop(holder);

    // The other process has EXCLUSIVE, but not the pending byte.
    let holder = Holder::new(&path, &[('w', SHARED_FIRST, SHARED_SIZE)]);
    assert!(is_busy(handle.lock(Level::Shared)));
    drop(holder);

    handle.lock(Level::Shared).unwrap();
}

#[test]
fn a_reader_of_another_process_stops_exclusive() {
    let dir = TempDir::new("lock-other-reader");
    let path = dir.file("a.db");
    let mut handle = Locked::join(open(&path)).unwrap();

    // The other process takes SHARED now: it has the pending byte for a
    // moment.
    let holder = Holder::new(&path, &[('r', PENDING_BYTE, 1)]);
    handle.lock(Level::Reserved).unwrap();
    assert!(is_busy(handle.lock(Level::Exclusive)));
    drop(holder);

    // The other process has SHARED. The writer keeps RESERVED.
    let holder = Holder::new(&path, &[('r', SHARED_FIRST, SHARED_SIZE)]);
    assert!(is_busy(handle.lock(Level::Exclusive)));
    assert!(!handle.reserved_by_other().unwrap());
    drop(holder);
    handle.lock(Level::Exclusive).unwrap();
}

#[test]
fn the_write_lock_of_another_process_is_seen() {
    let dir = TempDir::new("lock-other-reserved");
    let path = dir.file("a.db");
    let mut handle = Locked::join(open(&path)).unwrap();
    assert!(!handle.reserved_by_other().unwrap());
    let holder = Holder::new(&path, &[('w', RESERVED_BYTE, 1)]);
    assert!(handle.reserved_by_other().unwrap());
    handle.lock(Level::Shared).unwrap();
    assert!(is_busy(handle.lock(Level::Reserved)));
    drop(holder);
    handle.lock(Level::Reserved).unwrap();
}

#[test]
fn a_pager_opens_while_another_handle_has_exclusive() {
    let dir = TempDir::new("lock-open-busy");
    let path = dir.file("a.db");
    Database::open(&path)
        .unwrap()
        .query("CREATE TABLE t(a)")
        .unwrap();
    let mut writer = FileStorage::open(&path).unwrap();
    writer.lock().unwrap();
    writer.lock_exclusive().unwrap();
    let mut pager = Pager::open(&path).unwrap();
    assert!(is_busy(pager.begin_read()));
    writer.unlock();
    pager.begin_read().unwrap();
    assert_eq!(pager.page_count(), 2);
    pager.end_read();
}
