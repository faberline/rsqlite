//! Compound `SELECT` (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`), compared
//! with the reference program. SQLite gives no row order for the operators
//! other than `UNION ALL` without `ORDER BY`, so every query of those
//! operators here ends with an `ORDER BY` that covers all result columns.

use crate::differential::{same, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use std::path::PathBuf;

/// The tables `a`, `b`, `c` and `empty`, with NULL rows and a duplicate row.
fn compound_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("compound.db");
    let script = "CREATE TABLE a(x INTEGER, y TEXT);\n\
        CREATE TABLE b(x INTEGER, y TEXT);\n\
        CREATE TABLE c(z);\n\
        CREATE TABLE empty(x, y);\n\
        INSERT INTO a VALUES (1,'p'),(2,'q'),(2,'q'),(3,NULL),(NULL,'n'),(NULL,'n');\n\
        INSERT INTO b VALUES (2,'q'),(3,NULL),(4,'r'),(NULL,'n'),(1,'x');\n\
        INSERT INTO c VALUES (1),(2),(2),(5);\n";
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
fn intersect_keeps_the_common_rows_and_null_equals_null() {
    let dir = TempDir::new("compound-intersect");
    let db = compound_db(&dir);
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
fn except_keeps_the_left_rows_without_a_match() {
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
fn a_chain_of_three_parts_goes_left_to_right() {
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
fn order_by_and_limit_apply_to_the_whole_result() {
    let dir = TempDir::new("compound-order-limit");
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
fn order_by_a_name_of_a_part_or_a_column_of_a_part() {
    let dir = TempDir::new("compound-order-name");
    let db = compound_db(&dir);
    same(
        &db,
        &[
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY z",
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY x DESC",
            "SELECT x+1 AS k FROM a UNION SELECT z FROM c ORDER BY z",
            "SELECT x FROM a UNION SELECT z FROM c ORDER BY a.x",
            "SELECT a.x FROM a UNION SELECT z FROM c ORDER BY a.x",
            "SELECT q.x FROM a AS q UNION SELECT z FROM c ORDER BY q.x",
            "SELECT x FROM a AS q UNION SELECT z FROM c ORDER BY q.x",
            "SELECT a.x FROM a JOIN c ON a.x = c.z UNION SELECT z FROM c ORDER BY c.z",
            "SELECT * FROM c UNION SELECT x FROM a ORDER BY z",
            "SELECT * FROM c UNION SELECT x FROM a ORDER BY x",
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
    let dir = TempDir::new("compound-count");
    let db = compound_db(&dir);
    same_error(&db, "SELECT x, y FROM a UNION SELECT x FROM b");
    same_error(&db, "SELECT x, y FROM a UNION ALL SELECT x FROM b");
    same_error(&db, "SELECT x, y FROM a INTERSECT SELECT x FROM b");
    same_error(&db, "SELECT x, y FROM a EXCEPT SELECT x FROM b");
    same_error(
        &db,
        "SELECT x FROM a UNION SELECT x, y FROM b UNION SELECT x FROM a",
    );
}

#[test]
fn an_order_by_term_that_names_no_column_is_an_error() {
    let dir = TempDir::new("compound-order-error");
    let db = compound_db(&dir);
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY 2");
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY nosuch");
    same_error(&db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY x+0");
}

#[test]
fn the_file_keeps_its_integrity_after_compound_queries() {
    let dir = TempDir::new("compound-integrity");
    let db = compound_db(&dir);
    same(&db, &["SELECT x FROM a UNION SELECT z FROM c ORDER BY 1"]);
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}
