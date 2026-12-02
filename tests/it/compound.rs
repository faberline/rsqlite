//! A compound `SELECT` (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`), compared
//! with the reference program. SQLite gives no order to the rows of `UNION`,
//! `INTERSECT` and `EXCEPT` without `ORDER BY`, so each such query orders all
//! of its columns.

use crate::differential::{same, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use std::path::PathBuf;

/// The tables `a`, `b`, `c` and `empty`, with NULLs and repeated rows.
fn compound_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("compound.db");
    let script = "CREATE TABLE a(x INTEGER, y TEXT);\n\
        CREATE TABLE b(x INTEGER, y TEXT);\n\
        CREATE TABLE c(z);\n\
        CREATE TABLE empty(x, y);\n\
        INSERT INTO a VALUES (1,'p'), (2,'q'), (2,'q'), (3,NULL), (NULL,'n'), (NULL,'n');\n\
        INSERT INTO b VALUES (2,'q'), (3,NULL), (4,'r'), (NULL,'n'), (1,'x');\n\
        INSERT INTO c VALUES (1), (2), (2), (5);\n";
    reference::exec(&db, script).unwrap();
    db
}

#[test]
fn union_removes_duplicates() {
    let dir = TempDir::new("compound-union");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1, 2",
            "SELECT x FROM a UNION SELECT z FROM c ORDER BY 1",
            "SELECT x FROM a UNION SELECT x FROM empty ORDER BY 1",
        ],
    );
}

#[test]
fn union_all_keeps_duplicates() {
    let dir = TempDir::new("compound-union-all");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x, y FROM a UNION ALL SELECT x, y FROM b",
            "SELECT x FROM a UNION ALL SELECT z FROM c ORDER BY 1",
            "SELECT 1 UNION ALL SELECT 1",
        ],
    );
}

#[test]
fn intersect_keeps_the_rows_of_both_sides_once() {
    let dir = TempDir::new("compound-intersect");
    let db = compound_db(&dir);
    // The NULL rows are in both sides: NULL equals NULL here.
    same(
        &db,
        &[
            "SELECT x, y FROM a INTERSECT SELECT x, y FROM b ORDER BY 1, 2",
            "SELECT x FROM a INTERSECT SELECT z FROM c ORDER BY 1",
            "SELECT x FROM a INTERSECT SELECT x FROM empty ORDER BY 1",
        ],
    );
}

#[test]
fn except_keeps_the_rows_of_the_left_side_without_an_equal_row() {
    let dir = TempDir::new("compound-except");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x, y FROM a EXCEPT SELECT x, y FROM b ORDER BY 1, 2",
            "SELECT x FROM a EXCEPT SELECT z FROM c ORDER BY 1",
            "SELECT x FROM empty EXCEPT SELECT x FROM a ORDER BY 1",
        ],
    );
}

#[test]
fn a_chain_of_three_parts_goes_from_left_to_right() {
    let dir = TempDir::new("compound-chain");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x FROM a UNION SELECT x FROM b EXCEPT SELECT z FROM c ORDER BY 1",
            "SELECT x FROM a EXCEPT SELECT z FROM c UNION SELECT x FROM b ORDER BY 1",
            "SELECT x FROM a UNION ALL SELECT x FROM b UNION ALL SELECT z FROM c ORDER BY 1",
            "SELECT x FROM a INTERSECT SELECT x FROM b UNION SELECT z FROM c ORDER BY 1",
        ],
    );
}

#[test]
fn order_by_and_limit_belong_to_the_whole_result() {
    let dir = TempDir::new("compound-order");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1 DESC, 2",
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1 DESC, 2 LIMIT 3",
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1, 2 LIMIT 2 OFFSET 2",
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY k DESC",
            "SELECT x AS k FROM a UNION ALL SELECT z FROM c ORDER BY k LIMIT 4",
        ],
    );
}

#[test]
fn the_column_names_are_the_names_of_the_first_select() {
    let dir = TempDir::new("compound-names");
    let db = compound_db(&dir);
    same_names(
        &db,
        "SELECT x AS first_name, y FROM a UNION SELECT x, y FROM b ORDER BY 1, 2",
    );
}

#[test]
fn a_different_column_count_is_an_error() {
    let dir = TempDir::new("compound-columns");
    let db = compound_db(&dir);
    for sql in [
        "SELECT x, y FROM a UNION SELECT x FROM b",
        "SELECT x, y FROM a UNION ALL SELECT x FROM b",
        "SELECT x, y FROM a INTERSECT SELECT x FROM b",
        "SELECT x, y FROM a EXCEPT SELECT x FROM b",
        "SELECT x FROM a UNION SELECT x, y FROM b UNION SELECT x FROM a",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn an_order_by_that_matches_no_column_is_an_error() {
    let dir = TempDir::new("compound-order-error");
    let db = compound_db(&dir);
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY 2");
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY nosuch");
    // An expression is not a position or a name of a result column.
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY x + 0");
}

#[test]
fn a_compound_select_changes_no_file_and_the_file_stays_ok() {
    let dir = TempDir::new("compound-integrity");
    let db = compound_db(&dir);
    let rows = reference::query(
        &db,
        "SELECT x FROM a UNION SELECT z FROM c EXCEPT SELECT x FROM b ORDER BY 1",
    )
    .unwrap();
    // {1, 2, 3, NULL} + {1, 2, 5} minus {1, 2, 3, 4, NULL} is {5}.
    assert_eq!(rows, [[Val::Int(5)]]);
    let integrity = reference::query(&db, "PRAGMA integrity_check").unwrap();
    assert_eq!(integrity, [[Val::Text("ok".into())]]);
}
