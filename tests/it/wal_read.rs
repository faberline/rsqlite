//! Reads of a database in WAL mode, compared with the reference program. The
//! reference program writes the WAL that these tests read. A change by rsqlite
//! is tested in `wal_write.rs`.

use crate::reference::{self, TempDir, Val};
use rsqlite::Database;
use std::path::{Path, PathBuf};

/// The WAL file of a database file.
fn wal_of(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db.display()))
}

/// Run `script` on a new database in WAL mode, and stop the session before
/// it ends, so the WAL keeps its frames. The pair of files is copied while
/// the session runs. Returns the copied database and its WAL.
fn wal_pair(dir: &TempDir, script: &str) -> (PathBuf, PathBuf) {
    let src = dir.file("src.db");
    let copy = dir.file("copy.db");
    let copy_wal = wal_of(&copy);
    let src_wal = wal_of(&src);
    let session = format!(
        "PRAGMA journal_mode=WAL;\nPRAGMA wal_autocheckpoint=0;\n{script}\n\
         .system cp '{}' '{}'\n.system cp '{}' '{}'\n",
        src.display(),
        copy.display(),
        src_wal.display(),
        copy_wal.display(),
    );
    if let Err(e) = reference::run_script(&src, &session) {
        panic!("the reference program failed: {e}");
    }
    let wal_len = std::fs::metadata(&copy_wal).map(|m| m.len()).unwrap_or(0);
    if wal_len == 0 {
        panic!(
            "the copied WAL file is empty ({wal_len} bytes): the reference program \
             did not keep its frames before the session ended"
        );
    }
    (copy, copy_wal)
}

/// A new copy of the pair `from` in the folder of `dir`, under `name`.
fn fresh(dir: &TempDir, from: &(PathBuf, PathBuf), name: &str) -> PathBuf {
    let db = dir.file(name);
    std::fs::copy(&from.0, &db).unwrap();
    std::fs::copy(&from.1, wal_of(&db)).unwrap();
    db
}

/// The rows of `sql` on rsqlite, as harness values.
fn rows(db: &Path, sql: &str) -> Vec<Vec<Val>> {
    let mut database = Database::open(db).unwrap();
    let result = database.query(sql).unwrap();
    result
        .rows
        .iter()
        .map(|row| row.iter().map(reference::to_val).collect())
        .collect()
}

#[test]
fn a_database_with_a_wal_file_opens_and_reads() {
    let dir = TempDir::new("wal-opens");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b REAL);\n\
         INSERT INTO t(a, b) VALUES ('x', 1.5), ('y', NULL), ('z', 2);",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let theirs = fresh(&dir, &pair, "theirs.db");
    let sql = "SELECT * FROM t ORDER BY id";
    assert_eq!(
        rows(&mine, sql),
        reference::query(&theirs, &format!("{sql};")).unwrap()
    );

    // The table is only in the WAL: the database file alone has no table.
    let only_db = dir.file("only.db");
    std::fs::copy(&pair.0, &only_db).unwrap();
    assert!(Database::open(&only_db).unwrap().query(sql).is_err());
}

#[test]
fn the_newest_version_of_a_page_wins() {
    let dir = TempDir::new("wal-newest");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('one');\n\
         INSERT INTO t(a) VALUES ('two');\n\
         INSERT INTO t(a) VALUES ('three');\n\
         UPDATE t SET a = 'new' WHERE id = 2;\n\
         DELETE FROM t WHERE id = 3;\n\
         INSERT INTO t(a) VALUES ('later');",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let theirs = fresh(&dir, &pair, "theirs.db");
    let sql = "SELECT id, a FROM t WHERE id > 1 ORDER BY id";
    assert_eq!(
        rows(&mine, sql),
        reference::query(&theirs, &format!("{sql};")).unwrap()
    );
}

#[test]
fn a_bigger_table_that_uses_many_pages() {
    let dir = TempDir::new("wal-pages");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)\n\
         INSERT INTO t(a) SELECT printf('row %05d %s', i, hex(randomblob(40))) FROM n;",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let theirs = fresh(&dir, &pair, "theirs.db");
    // Both programs read the same copied pair. The random values were written
    // once, so the two results must be equal.
    for sql in [
        "SELECT * FROM t WHERE id = 1234",
        "SELECT id FROM t WHERE id > 1990 ORDER BY id",
        "SELECT * FROM t ORDER BY id",
    ] {
        assert_eq!(
            rows(&mine, sql),
            reference::query(&theirs, &format!("{sql};")).unwrap(),
            "{sql}"
        );
    }
}

#[test]
fn a_read_never_changes_the_files() {
    let dir = TempDir::new("wal-unchanged");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let (db_before, wal_before) = (
        std::fs::read(&mine).unwrap(),
        std::fs::read(wal_of(&mine)).unwrap(),
    );
    // The close would copy the WAL: the connection stays open.
    let mut database = Database::open(&mine).unwrap();
    let result = database.query("SELECT a FROM t").unwrap();
    assert_eq!(result.rows, [[rsqlite::Value::Text("kept".into())]]);
    assert_eq!(std::fs::read(&mine).unwrap(), db_before);
    assert_eq!(std::fs::read(wal_of(&mine)).unwrap(), wal_before);
}

#[test]
fn a_write_appends_frames_and_leaves_the_database_file() {
    let dir = TempDir::new("wal-appends");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let (db_before, wal_before) = (
        std::fs::read(&mine).unwrap(),
        std::fs::read(wal_of(&mine)).unwrap(),
    );
    let mut database = Database::open(&mine).unwrap();
    database.query("INSERT INTO t(a) VALUES ('q')").unwrap();
    assert_eq!(std::fs::read(&mine).unwrap(), db_before);
    let wal_after = std::fs::read(wal_of(&mine)).unwrap();
    assert!(wal_after.len() > wal_before.len());
    assert_eq!(wal_after[..wal_before.len()], wal_before[..]);
    assert_eq!(
        rows(&mine, "SELECT a FROM t ORDER BY id"),
        vec![vec![Val::Text("kept".into())], vec![Val::Text("q".into())]]
    );
    let check = dir.file("check.db");
    std::fs::copy(&mine, &check).unwrap();
    std::fs::copy(wal_of(&mine), wal_of(&check)).unwrap();
    assert_eq!(
        reference::query(&check, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn the_reference_reads_the_same_pair_after_rsqlite() {
    let dir = TempDir::new("wal-integrity");
    let pair = wal_pair(
        &dir,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT);\n\
         INSERT INTO t(a) VALUES ('kept');",
    );
    let mine = fresh(&dir, &pair, "mine.db");
    let _ = rows(&mine, "SELECT a FROM t");
    let theirs = fresh(&dir, &pair, "theirs.db");
    assert_eq!(
        reference::query(&theirs, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}
