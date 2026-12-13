//! The modes of `PRAGMA wal_checkpoint`, the close of a connection and the
//! end of WAL mode, beside another connection. Each case runs the same steps
//! four times: the caller and the other user are rsqlite or the reference
//! `sqlite3`. The run with two `sqlite3` programs gives the expected result.

use crate::reference::{self, Sqlite3, TempDir};
use rsqlite::{Database, Value};
use std::path::{Path, PathBuf};

/// A connection of rsqlite or of `sqlite3`.
enum User {
    Mine(Box<Database>),
    Other(Sqlite3),
}

impl User {
    fn open(mine: bool, path: &Path) -> User {
        if mine {
            User::Mine(Box::new(Database::open(path).unwrap()))
        } else {
            User::Other(Sqlite3::open(path))
        }
    }

    /// The rows as text with `|` between the values, or the error.
    fn run(&mut self, sql: &str) -> String {
        match self {
            User::Mine(db) => match db.query(sql) {
                Ok(result) => {
                    let text = |value: &Value| match value {
                        Value::Integer(number) => number.to_string(),
                        Value::Text(text) => text.clone(),
                        other => panic!("{other:?}"),
                    };
                    let line = |row: &Vec<Value>| row.iter().map(text).collect::<Vec<_>>();
                    let lines = result.rows.iter().map(|row| line(row).join("|"));
                    lines.collect::<Vec<_>>().join("\n")
                }
                Err(error) => format!("error: {error}"),
            },
            User::Other(program) => {
                let out = program.run(&format!("{sql};")).trim_end().to_string();
                match out.split_once(" near line ") {
                    Some((_, rest)) => format!("error: {}", rest.split_once(": ").unwrap().1),
                    None => out,
                }
            }
        }
    }

    /// Run `sql`, which gives no error.
    fn must(&mut self, sql: &str) {
        let out = self.run(sql);
        assert!(!out.starts_with("error"), "{sql}: {out}");
    }
}

fn side(path: &Path, end: &str) -> PathBuf {
    PathBuf::from(format!("{}{end}", path.display()))
}

/// The sizes of the database file and of the `-wal` file, and if the `-shm`
/// file is there. `None` is a file that does not exist.
fn files(path: &Path) -> String {
    let size = |end: &str| std::fs::metadata(side(path, end)).ok().map(|m| m.len());
    let shm = side(path, "-shm").exists();
    format!("db {:?}, wal {:?}, shm {shm}", size(""), size("-wal"))
}

const LIST: &str = "SELECT group_concat(a) FROM t";

/// A database with five frames in the WAL, and a `sqlite3` program that
/// made them and has no transaction. It makes the later commits too, so the
/// number of frames is the same in each run.
fn make(name: &str) -> (TempDir, PathBuf, Sqlite3) {
    let dir = TempDir::new(name);
    let path = dir.file("a.db");
    let mut maker = Sqlite3::open(&path);
    maker.run(
        "PRAGMA journal_mode = wal; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t(a);\n\
         INSERT INTO t VALUES (1);\nINSERT INTO t VALUES (2);\nINSERT INTO t VALUES (3);",
    );
    (dir, path, maker)
}

/// Run `steps` for each pair of users, and compare with two `sqlite3`.
/// `steps` gets the caller kind and the other kind: `true` is rsqlite.
fn compare(name: &str, steps: impl Fn(bool, bool) -> Vec<String>) {
    let want = steps(false, false);
    for (caller, other) in [(true, true), (true, false), (false, true)] {
        let got = steps(caller, other);
        let who = |mine| if mine { "rsqlite" } else { "sqlite3" };
        let pair = format!("{name}: caller {}, other {}", who(caller), who(other));
        assert_eq!(got, want, "{pair}");
    }
}

/// What the other user does before the checkpoint.
#[derive(Clone, Copy, Debug)]
enum State {
    Nothing,
    Idle,
    NewestReader,
    OldReader,
    Writer,
    OldReaderAndWriter,
    AfterCheckpoint,
    ReaderAfterCheckpoint,
    AfterTruncate,
    ReaderAfterTruncate,
}

use State::*;

impl State {
    /// Bring the database in this state. The result keeps it.
    fn start(self, path: &Path, mine: bool, maker: &mut Sqlite3) -> Vec<User> {
        let reader = || {
            let mut user = User::open(mine, path);
            user.must("BEGIN");
            user.must(LIST);
            user
        };
        let writer = || {
            let mut user = User::open(mine, path);
            user.must("BEGIN");
            user.must("INSERT INTO t VALUES (100)");
            user
        };
        let commit = |maker: &mut Sqlite3| {
            assert_eq!(maker.run("INSERT INTO t VALUES (4);"), "");
        };
        match self {
            Nothing => vec![],
            Idle => {
                let mut user = User::open(mine, path);
                user.must(LIST);
                vec![user]
            }
            NewestReader => vec![reader()],
            OldReader => {
                let user = reader();
                commit(maker);
                vec![user]
            }
            Writer => vec![writer()],
            OldReaderAndWriter => {
                let user = reader();
                commit(maker);
                vec![user, writer()]
            }
            AfterCheckpoint | ReaderAfterCheckpoint => {
                maker.run("PRAGMA wal_checkpoint;");
                let late = matches!(self, ReaderAfterCheckpoint);
                late.then(reader).into_iter().collect()
            }
            AfterTruncate | ReaderAfterTruncate => {
                maker.run("PRAGMA wal_checkpoint = truncate;");
                let late = matches!(self, ReaderAfterTruncate);
                late.then(reader).into_iter().collect()
            }
        }
    }
}

const STATES: [State; 10] = [
    Nothing,
    Idle,
    NewestReader,
    OldReader,
    Writer,
    OldReaderAndWriter,
    AfterCheckpoint,
    ReaderAfterCheckpoint,
    AfterTruncate,
    ReaderAfterTruncate,
];

const MODES: [&str; 5] = ["", "(PASSIVE)", "(FULL)", "(RESTART)", "(TRUNCATE)"];

/// The three values, the files after the checkpoint, the same checkpoint
/// again, and a commit and a checkpoint after it.
#[test]
fn each_mode_gives_the_values_of_the_reference() {
    for state in STATES {
        for mode in MODES {
            compare(&format!("{state:?} {mode}"), |caller, other| {
                let (_dir, path, mut maker) = make("modes");
                let users = state.start(&path, other, &mut maker);
                let mut caller = User::open(caller, &path);
                let sql = format!("PRAGMA wal_checkpoint{mode}");
                let mut seen = vec![caller.run(&sql), files(&path)];
                seen.extend([caller.run(&sql), files(&path), caller.run(LIST)]);
                seen.push(maker.run("INSERT INTO t VALUES (50);"));
                seen.extend([files(&path), caller.run("PRAGMA wal_checkpoint")]);
                drop(users);
                seen.extend([caller.run(&sql), files(&path), caller.run(LIST)]);
                drop((caller, maker));
                let check = reference::query(&path, "PRAGMA integrity_check;").unwrap();
                seen.push(format!("{check:?}"));
                seen
            });
        }
    }
}

/// `BEGIN` alone does not stop a checkpoint. A read or a change does.
#[test]
fn a_checkpoint_in_a_transaction() {
    for before in ["", LIST, "INSERT INTO t VALUES (9)"] {
        for mode in MODES {
            compare(&format!("{before} {mode}"), |caller, _| {
                let (_dir, path, _maker) = make("modes-transaction");
                let mut caller = User::open(caller, &path);
                caller.must("BEGIN");
                if !before.is_empty() {
                    caller.must(before);
                }
                let result = caller.run(&format!("PRAGMA wal_checkpoint{mode}"));
                let rows = caller.run(LIST);
                vec![result, files(&path), rows, caller.run("ROLLBACK")]
            });
        }
    }
}

/// The two users close in both orders. The last one copies the frames and
/// removes the files.
#[test]
fn the_last_close_removes_the_wal_files() {
    for caller_first in [true, false] {
        for last in [
            "",
            "SELECT count(*) FROM t",
            "BEGIN; SELECT count(*) FROM t",
        ] {
            compare(&format!("{caller_first} {last}"), |caller, other| {
                let (_dir, path, maker) = make("modes-close");
                let mut one = User::open(caller, &path);
                let mut two = User::open(other, &path);
                one.must(LIST);
                two.must(LIST);
                drop(maker);
                let (first, mut second) = if caller_first { (one, two) } else { (two, one) };
                if !last.is_empty() {
                    second.must(last);
                }
                let mut seen = vec![files(&path)];
                drop(first);
                seen.push(files(&path));
                drop(second);
                seen.push(files(&path));
                let rows = reference::query(&path, &format!("{LIST}; PRAGMA integrity_check;"));
                seen.push(format!("{:?}", rows.unwrap()));
                seen
            });
        }
    }
}

/// A change that has no commit is gone after the close.
#[test]
fn a_close_in_a_write_transaction_drops_the_change() {
    compare("close in a write", |caller, _| {
        let (_dir, path, maker) = make("modes-close-write");
        let mut caller = User::open(caller, &path);
        caller.must("BEGIN");
        caller.must("INSERT INTO t VALUES (9)");
        drop(maker);
        drop(caller);
        let rows = reference::query(&path, &format!("{LIST};")).unwrap();
        vec![files(&path), format!("{rows:?}")]
    });
}

/// A connection that stopped leaves its WAL. The next connection that reads
/// and closes copies it.
#[test]
fn a_close_after_a_stopped_program_copies_its_frames() {
    compare("stopped program", |caller, _| {
        let (_dir, path, maker) = make("modes-close-stopped");
        maker.kill();
        let mut seen = vec![files(&path)];
        let mut caller = User::open(caller, &path);
        seen.push(caller.run(LIST));
        drop(caller);
        seen.push(files(&path));
        // The database file alone has the rows.
        let copy = path.with_file_name("copy.db");
        std::fs::copy(&path, &copy).unwrap();
        let rows = reference::query(&copy, &format!("{LIST};")).unwrap();
        seen.push(format!("{rows:?}"));
        seen
    });
}

/// `PRAGMA journal_mode = delete` copies the frames and removes the files
/// when no other connection has the WAL open.
#[test]
fn the_end_of_wal_mode() {
    for state in [Nothing, Idle, NewestReader, OldReader, Writer] {
        compare(&format!("delete {state:?}"), |caller, other| {
            let (_dir, path, mut maker) = make("modes-delete");
            let users = state.start(&path, other, &mut maker);
            let mut caller = User::open(caller, &path);
            caller.must(LIST);
            // With no other user, the maker goes too: the caller is alone.
            let keep = if matches!(state, Nothing) {
                drop(maker);
                None
            } else {
                Some(maker)
            };
            let sql = "PRAGMA journal_mode = delete";
            let mut seen = vec![caller.run(sql), files(&path)];
            seen.extend([caller.run("PRAGMA journal_mode"), caller.run(LIST)]);
            drop((users, keep));
            seen.extend([caller.run(sql), files(&path), caller.run(LIST)]);
            caller.must("INSERT INTO t VALUES (60)");
            seen.push(caller.run(LIST));
            drop(caller);
            seen.push(files(&path));
            let check = reference::query(&path, "PRAGMA integrity_check;").unwrap();
            seen.push(format!("{check:?}"));
            seen
        });
    }
}
