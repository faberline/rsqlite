//! Joins in a `SELECT`, compared with the reference program: a comma list, a
//! `JOIN` with `ON`, `INNER JOIN`, `CROSS JOIN`, `LEFT JOIN`, three tables and
//! a self join.

use crate::differential::{same, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use std::path::PathBuf;

/// The tables `a`, `b`, `c`, `empty` and `t`, with NULLs in the join columns.
fn joins_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("joins.db");
    let script = "CREATE TABLE a(id INTEGER PRIMARY KEY, n INTEGER, s TEXT);\n\
        CREATE TABLE b(aid INTEGER, v TEXT);\n\
        CREATE TABLE c(id INTEGER PRIMARY KEY, aid INTEGER, w);\n\
        CREATE TABLE empty(id, z);\n\
        CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER);\n\
        INSERT INTO a(n, s) VALUES (10, 'x'), (20, 'y'), (20, 'z'), (NULL, 'w'), (5, 'v');\n\
        INSERT INTO b VALUES (1, 'p'), (1, 'q'), (3, 'r'), (5, 's'), (NULL, 't'), (9, 'u');\n\
        INSERT INTO c(aid, w) VALUES (1, 1.5), (3, 'q'), (3, NULL), (NULL, x'41');\n\
        INSERT INTO t(n) VALUES (3), (1), (2), (2);\n";
    reference::exec(&db, script).unwrap();
    db
}

#[test]
fn a_comma_list_is_a_cross_join() {
    let dir = TempDir::new("join-comma");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a, b",
            "SELECT a.id, b.v FROM a, b",
            "SELECT * FROM a, b WHERE a.id = b.aid",
            "SELECT * FROM b, a WHERE a.id = b.aid",
        ],
    );
}

#[test]
fn join_on_is_an_inner_join() {
    let dir = TempDir::new("join-on");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a JOIN b ON a.id = b.aid",
            "SELECT * FROM a INNER JOIN b ON a.id = b.aid",
            "SELECT * FROM a CROSS JOIN b",
            "SELECT * FROM a JOIN b",
            "SELECT * FROM a JOIN b ON a.id = b.aid WHERE a.n > 5",
            "SELECT a.s, b.v FROM a JOIN b ON b.aid = a.id AND b.v <> 'p'",
        ],
    );
}

#[test]
fn three_tables() {
    let dir = TempDir::new("join-three");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v, c.w FROM a, b, c WHERE a.id = b.aid AND b.aid = c.aid ORDER BY 1, 2, 3",
            "SELECT * FROM a JOIN b ON a.id = b.aid JOIN c ON c.aid = b.aid ORDER BY 1, 2, 3, 4, 5, 6, 7, 8",
        ],
    );
}

#[test]
fn a_self_join() {
    let dir = TempDir::new("join-self");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT x.id, y.id FROM t x JOIN t y ON x.n < y.n",
            "SELECT * FROM t AS x, t AS y WHERE x.id < y.id",
            "SELECT x.n, y.n FROM t x, t y WHERE x.n = y.n AND x.id <> y.id",
        ],
    );
}

#[test]
fn an_empty_table_gives_no_row() {
    let dir = TempDir::new("join-empty");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a, empty",
            "SELECT * FROM empty, a",
            "SELECT * FROM a JOIN empty ON 1",
        ],
    );
}

#[test]
fn null_never_equals_null() {
    let dir = TempDir::new("join-null");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v FROM a JOIN b ON a.n = b.aid",
            "SELECT * FROM b x JOIN b y ON x.aid = y.aid",
            "SELECT * FROM b, c WHERE b.aid = c.aid ORDER BY 1, 2, 3, 4, 5",
        ],
    );
}

#[test]
fn order_by_and_limit_over_a_join() {
    let dir = TempDir::new("join-order");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v FROM a, b ORDER BY b.v DESC, a.id",
            "SELECT a.id, b.v FROM a, b ORDER BY 2, 1 LIMIT 7",
            "SELECT a.id, b.v FROM a, b LIMIT 5 OFFSET 3",
            "SELECT a.id, b.v FROM a, b ORDER BY a.n",
        ],
    );
}

#[test]
fn rowid_names() {
    let dir = TempDir::new("join-rowid");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT x.rowid, y.rowid FROM b x, b y WHERE x.aid = y.aid",
            "SELECT b.rowid, v FROM b, a WHERE a.id = b.aid",
        ],
    );
}

#[test]
fn result_column_names() {
    let dir = TempDir::new("join-names");
    let db = joins_db(&dir);
    same_names(&db, "SELECT * FROM a, b");
    same_names(&db, "SELECT a.id, b.v, n AS num FROM a, b");
    same_names(&db, "SELECT * FROM t x, t y");
    same_names(&db, "SELECT a.id, c.id FROM a, c");
    same_names(&db, "SELECT b.rowid, a.rowid FROM a, b");
}

#[test]
fn an_error_text_is_the_text_of_the_reference() {
    let dir = TempDir::new("join-errors");
    let db = joins_db(&dir);
    same_error(&db, "SELECT id FROM a, c");
    same_error(&db, "SELECT rowid FROM a, b");
    same_error(&db, "SELECT z.a FROM a, b");
    same_error(&db, "SELECT a.nope FROM a, b");
    same_error(&db, "SELECT * FROM a JOIN nope ON 1");
    same_error(&db, "SELECT t.id FROM t x, t y");
}

#[test]
fn a_left_join_keeps_the_rows_with_no_match() {
    let dir = TempDir::new("join-left");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a LEFT JOIN b ON a.id = b.aid",
            "SELECT a.id, b.v FROM a LEFT OUTER JOIN b ON a.id = b.aid",
            "SELECT * FROM a LEFT JOIN b ON a.n = b.aid",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid",
        ],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn where_after_a_left_join() {
    let dir = TempDir::new("join-left-where");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a LEFT JOIN b ON a.id = b.aid WHERE b.aid IS NULL",
            "SELECT * FROM a LEFT JOIN b ON a.id = b.aid WHERE b.aid = 1",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid WHERE b.v IS NOT NULL",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid WHERE a.n > 5",
        ],
    );
}

#[test]
fn the_on_condition_of_a_left_join_is_not_the_where_condition() {
    let dir = TempDir::new("join-left-on");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid AND b.v <> 'p'",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid WHERE b.v <> 'p'",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid AND a.n > 5",
        ],
    );
}

#[test]
fn three_tables_with_left_joins() {
    let dir = TempDir::new("join-left-three");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v, c.w FROM a LEFT JOIN b ON a.id = b.aid LEFT JOIN c ON c.aid = b.aid ORDER BY 1, 2, 3",
            "SELECT a.id, b.v, c.w FROM a JOIN b ON a.id = b.aid LEFT JOIN c ON c.aid = a.id ORDER BY 1, 2, 3",
            "SELECT a.id, b.v, c.w FROM a LEFT JOIN b ON a.id = b.aid JOIN c ON c.aid = b.aid ORDER BY 1, 2, 3",
        ],
    );
}

#[test]
fn order_by_and_limit_over_a_left_join() {
    let dir = TempDir::new("join-left-order");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid ORDER BY b.v DESC, a.id",
            "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid ORDER BY a.id, b.v LIMIT 3 OFFSET 1",
        ],
    );
}

#[test]
fn a_left_join_with_an_empty_table() {
    let dir = TempDir::new("join-left-empty");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a LEFT JOIN empty ON a.id = empty.id",
            "SELECT * FROM empty LEFT JOIN a ON a.id = empty.id",
            "SELECT * FROM a LEFT JOIN empty ON 1",
        ],
    );
}

#[test]
fn the_rowid_of_a_missing_row_is_null() {
    let dir = TempDir::new("join-left-rowid");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT a.id, b.rowid FROM a LEFT JOIN b ON a.id = b.aid",
            "SELECT a.id, x.rowid FROM a LEFT JOIN b x ON a.id = x.aid",
        ],
    );
}

#[test]
fn a_left_join_with_an_aggregate_and_names() {
    let dir = TempDir::new("join-left-agg");
    let db = joins_db(&dir);
    same(
        &db,
        &["SELECT count(*), count(b.v), sum(b.aid) FROM a LEFT JOIN b ON a.id = b.aid"],
    );
    same_names(&db, "SELECT * FROM a LEFT JOIN b ON a.id = b.aid");
}

#[test]
fn a_left_join_error_text() {
    let dir = TempDir::new("join-left-errors");
    let db = joins_db(&dir);
    same_error(&db, "SELECT * FROM a LEFT JOIN nope ON 1");
    same_error(&db, "SELECT * FROM a LEFT JOIN b ON a.zzz = b.aid");
}

#[test]
fn the_file_is_still_correct() {
    let dir = TempDir::new("join-integrity");
    let db = joins_db(&dir);
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn an_aggregate_over_a_join_counts_the_joined_rows() {
    let dir = TempDir::new("join-aggregate");
    let db = joins_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*), sum(a.n) FROM a, b",
            "SELECT count(*), sum(a.n) FROM a JOIN b ON a.id = b.aid",
            "SELECT count(*), total(b.aid), min(a.s), max(b.v) FROM a CROSS JOIN b",
        ],
    );
}
