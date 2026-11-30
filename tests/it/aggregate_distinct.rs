//! `DISTINCT` in an aggregate call, and `group_concat`, compared with the
//! reference program.

use crate::differential::{same, same_all, same_error};
use crate::reference::{self, TempDir, Val};
use crate::select::kinds_db;

#[test]
fn each_function_on_each_class() {
    let dir = TempDir::new("aggregate-distinct-classes");
    let db = kinds_db(&dir);
    let mut queries = Vec::new();
    for function in ["count", "sum", "total", "avg", "min", "max", "group_concat"] {
        for column in ["i", "r", "t", "b", "n", "x"] {
            queries.push(format!("SELECT {function}(DISTINCT {column}) FROM kinds"));
            queries.push(format!(
                "SELECT {function}(DISTINCT {column}) FROM kinds WHERE id > 3"
            ));
        }
    }
    for column in ["i", "r", "t", "b", "n", "x"] {
        queries.push(format!("SELECT group_concat({column}) FROM kinds"));
        queries.push(format!("SELECT group_concat({column}, ';') FROM kinds"));
        queries.push(format!("SELECT group_concat({column}, NULL) FROM kinds"));
        queries.push(format!(
            "SELECT group_concat({column}, {column}) FROM kinds"
        ));
    }
    same_all(&db, &queries);
}

#[test]
fn empty_and_one_row() {
    let dir = TempDir::new("aggregate-distinct-empty");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT group_concat(a), group_concat(DISTINCT a), count(DISTINCT a), sum(DISTINCT a), total(DISTINCT a), avg(DISTINCT a) FROM empty",
            "SELECT group_concat(i) FROM kinds WHERE id = 1",
            "SELECT group_concat(i, 'x') FROM kinds WHERE id = 1",
        ],
    );
}

#[test]
fn expressions_and_several_calls() {
    let dir = TempDir::new("aggregate-distinct-expression");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(DISTINCT i), count(i), sum(DISTINCT i) * 2, group_concat(DISTINCT t) || '!' FROM kinds",
            "SELECT group_concat(i + 1, ' ') FROM kinds",
            "SELECT count(DISTINCT i) FROM kinds ORDER BY 1",
        ],
    );
}

#[test]
fn errors_match_the_reference() {
    let dir = TempDir::new("aggregate-distinct-errors");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT group_concat(DISTINCT t, ',') FROM kinds",
        "SELECT count(DISTINCT) FROM kinds",
        "SELECT group_concat() FROM kinds",
        "SELECT group_concat(t, ',', ';') FROM kinds",
        "SELECT sum(DISTINCT i, r) FROM kinds",
        "SELECT group_concat(*) FROM kinds",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn the_file_stays_ok() {
    // The queries above only read. The reference program still checks the file.
    let dir = TempDir::new("aggregate-distinct-integrity");
    let db = kinds_db(&dir);
    same(
        &db,
        &["SELECT count(DISTINCT i), group_concat(t) FROM kinds"],
    );
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}
