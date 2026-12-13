//! A write finds its row, and the rows that it conflicts with, by a search
//! in the tree. The tests count page reads, not time: a write into a table
//! of 20,000 rows reads a number of pages that comes from the depth of the
//! trees, and a scan of the table reads far more.

use crate::reference::{self, TempDir};
use rsqlite::Database;
use std::path::Path;

/// The most pages that one write reads. A tree of 20,000 rows has three
/// levels or less, and a write reads a few paths: the rowid, each index, the
/// schema.
const LIMIT: u64 = 60;

/// A file with `t(id INTEGER PRIMARY KEY, a UNIQUE, b)` and 20,000 rows, a
/// normal index on `b`, and a `log` table. The values of `a` are the even
/// numbers and the ids are the multiples of 3, so a new value has room.
fn setup(dir: &TempDir) -> std::path::PathBuf {
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a UNIQUE, b);
         CREATE INDEX t_b ON t(b);
         CREATE TABLE plain(a, b);
         CREATE TABLE seq(id INTEGER PRIMARY KEY AUTOINCREMENT, b);
         CREATE TABLE log(x);
         CREATE TABLE trig(x);
         CREATE TRIGGER trig_after AFTER INSERT ON trig BEGIN INSERT INTO log VALUES (new.x); END;
         WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < 20000)
           INSERT INTO t SELECT i * 3, i * 2, printf('%0200d', i % 100) FROM q;
         WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < 20000)
           INSERT INTO plain SELECT i, printf('%0200d', i) FROM q;
         WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < 20000)
           INSERT INTO seq(b) SELECT printf('%0200d', i) FROM q;
         WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < 20000)
           INSERT INTO log SELECT i FROM q;",
    )
    .unwrap();
    db
}

/// The number of page reads of one statement.
fn reads(database: &mut Database, sql: &str) -> u64 {
    let before = database.pages_read();
    database.query(sql).unwrap();
    database.pages_read() - before
}

/// Each statement reads at most `LIMIT` pages.
fn check_writes(db: &Path, statements: &[&str]) {
    let mut database = Database::open(db).unwrap();
    for sql in statements {
        let count = reads(&mut database, sql);
        assert!(count <= LIMIT, "{sql}: {count} page reads");
    }
}

#[test]
fn an_insert_reads_one_path_of_the_tree() {
    let dir = TempDir::new("write-pages-insert");
    let db = setup(&dir);
    let mut database = Database::open(&db).unwrap();
    let scan = reads(&mut database, "SELECT count(*) FROM plain");
    assert!(scan > 10 * LIMIT, "a scan read {scan} pages");
    check_writes(
        &db,
        &[
            // No rowid: the largest rowid is the end of the tree.
            "INSERT INTO plain VALUES (1, 'new')",
            // A rowid in the middle of the table.
            "INSERT INTO t(id, a, b) VALUES (301, 301, 'mid')",
            // A `UNIQUE` index and a normal index.
            "INSERT INTO t(a, b) VALUES (20001, 'last')",
            "INSERT INTO t(id, a, b) VALUES (1, 1, 'first')",
            "INSERT INTO t(id, a, b) VALUES (10000, 10001, 'x')",
            // `AUTOINCREMENT` and a trigger that inserts.
            "INSERT INTO seq(b) VALUES ('next')",
            "INSERT INTO trig VALUES (1)",
        ],
    );
}

#[test]
fn a_conflict_reads_one_path_of_each_tree() {
    let dir = TempDir::new("write-pages-conflict");
    let db = setup(&dir);
    check_writes(
        &db,
        &[
            // The rowid conflicts, then the `UNIQUE` value, then both.
            "INSERT OR REPLACE INTO t(id, a, b) VALUES (3000, 1, 'r1')",
            "INSERT OR REPLACE INTO t(id, a, b) VALUES (3001, 9000, 'r2')",
            "INSERT OR REPLACE INTO t(id, a, b) VALUES (6000, 2000, 'r3')",
            "INSERT OR IGNORE INTO t(id, a, b) VALUES (6003, 7000, 'ignored')",
            "REPLACE INTO plain(rowid, a, b) VALUES (7000, 1, 'r')",
            // An upsert on the rowid and on the `UNIQUE` value.
            "INSERT INTO t(id, a, b) VALUES (9, 9, 'u') ON CONFLICT(id) DO UPDATE SET b = 'up'",
            "INSERT INTO t(id, a, b) VALUES (4, 6, 'u') ON CONFLICT(a) DO UPDATE SET b = 'up'",
            "INSERT INTO t(id, a, b) VALUES (4, 6, 'u') ON CONFLICT DO NOTHING",
        ],
    );
    // A statement that fails reads as few pages.
    let mut database = Database::open(&db).unwrap();
    let before = database.pages_read();
    database
        .query("INSERT INTO t(id, a, b) VALUES (12, 24, 'dup')")
        .unwrap_err();
    assert!(database.pages_read() - before <= LIMIT);
    database
        .query("INSERT INTO t(id, a, b) VALUES (13, 4, 'dup')")
        .unwrap_err();
    assert!(database.pages_read() - before <= 2 * LIMIT);
}

/// The pages that the write part of a statement reads: the pages of the
/// statement, less the pages of the scan that its `WHERE` makes (a scan is
/// the same for a `SELECT` with the same `WHERE`).
fn write_part(database: &mut Database, change: &str, select: &str) -> u64 {
    let scan = reads(database, select);
    reads(database, change).saturating_sub(scan)
}

#[test]
fn an_update_and_a_delete_write_one_path_of_each_tree() {
    let dir = TempDir::new("write-pages-change");
    let db = setup(&dir);
    let mut database = Database::open(&db).unwrap();
    for (change, select) in [
        (
            "UPDATE t SET b = 'changed' WHERE id = 300",
            "SELECT count(*) FROM t WHERE id = 300",
        ),
        (
            "UPDATE t SET a = a + 1 WHERE id = 6",
            "SELECT count(*) FROM t WHERE id = 6",
        ),
        (
            "UPDATE plain SET b = 'changed' WHERE a = 9000",
            "SELECT count(*) FROM plain WHERE a = 9000",
        ),
        (
            "UPDATE t SET id = 1 WHERE id = 3000",
            "SELECT count(*) FROM t WHERE id = 3000",
        ),
        (
            "DELETE FROM t WHERE id = 3300",
            "SELECT count(*) FROM t WHERE id = 3300",
        ),
        (
            "DELETE FROM plain WHERE a = 9000",
            "SELECT count(*) FROM plain WHERE a = 9000",
        ),
    ] {
        let count = write_part(&mut database, change, select);
        assert!(count <= LIMIT, "{change}: {count} page reads");
    }
}

/// An `UPDATE` that keeps the rowid reads one path of the table for each row.
/// To remove the row and add it again reads two paths.
#[test]
fn an_update_of_all_rows_reads_one_path_for_each_row() {
    let dir = TempDir::new("write-pages-update-all");
    let db = setup(&dir);
    let mut database = Database::open(&db).unwrap();
    let rows = 20_000;
    let count = reads(&mut database, "UPDATE plain SET a = a + 1");
    // A tree of 20,000 rows of 200 bytes has three levels or less.
    assert!(
        count < 4 * rows,
        "{count} page reads for {rows} rows: more than one path for each row"
    );
}
