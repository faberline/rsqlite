//! `DELETE` merges the pages of a table, compared with the reference program.

use crate::reference::{self, Val};
use crate::write::{check, Twins};
use rsqlite::Database;

/// 2000 rows of 100 characters, and two tables.
const SETUP: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); CREATE TABLE keep(x); \
    INSERT INTO keep VALUES (1), (2); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%0100d', i), i FROM n;";

/// The pages in use of the file: the page count minus the free pages.
fn used(db: &std::path::Path) -> i64 {
    let count = |sql: &str| match reference::query(db, sql).unwrap()[0][0] {
        Val::Int(n) => n,
        ref other => panic!("not a number: {other:?}"),
    };
    count("PRAGMA page_count;") - count("PRAGMA freelist_count;")
}

#[test]
fn a_big_delete_matches_the_reference_and_gives_pages_back() {
    let twins = Twins::new("merge", SETUP);
    let before = used(&twins.ours);
    assert!(twins.step("DELETE FROM t WHERE b % 10 <> 0"));
    twins.compare(&["t", "keep"]);
    assert!(used(&twins.ours) * 3 < before);
    assert!(used(&twins.ours) <= used(&twins.theirs) * 2);
}

#[test]
fn deletes_in_pieces_match_the_reference() {
    let twins = Twins::new("merge-pieces", SETUP);
    for statement in [
        "DELETE FROM t WHERE b > 1500",
        "DELETE FROM t WHERE b % 3 = 0",
        "DELETE FROM t WHERE b < 300",
        "DELETE FROM t WHERE b % 7 = 1",
        "DELETE FROM t WHERE b % 2 = 0",
    ] {
        assert!(twins.step(statement));
        twins.compare(&["t", "keep"]);
    }
}

#[test]
fn deleting_every_row_keeps_the_root_page() {
    let twins = Twins::new("merge-all", SETUP);
    let root = reference::query(
        &twins.ours,
        "SELECT rootpage FROM sqlite_schema WHERE name = 't'",
    )
    .unwrap();
    assert!(twins.step("DELETE FROM t"));
    twins.compare(&["t", "keep"]);
    assert_eq!(
        reference::query(
            &twins.ours,
            "SELECT rootpage FROM sqlite_schema WHERE name = 't'"
        )
        .unwrap(),
        root
    );
    assert_eq!(
        reference::query(&twins.ours, "SELECT count(*) FROM t").unwrap(),
        vec![vec![Val::Int(0)]]
    );
    assert!(twins.step("INSERT INTO t VALUES ('x', 1), ('y', 2)"));
    twins.compare(&["t", "keep"]);
}

#[test]
fn a_rolled_back_delete_leaves_the_file_as_it_was() {
    let twins = Twins::new("merge-rollback", SETUP);
    let before = std::fs::read(&twins.ours).unwrap();
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN; DELETE FROM t WHERE b % 10 <> 0; ROLLBACK;")
        .unwrap();
    drop(db);
    assert_eq!(std::fs::read(&twins.ours).unwrap(), before);
    check(&twins.ours);
}

#[test]
fn dropping_tables_merges_the_pages_of_the_schema_table() {
    let setup: String = (0..60)
        .map(|i| format!("CREATE TABLE table_with_a_long_name_{i:03}(a, b, c);"))
        .collect();
    let twins = Twins::new("merge-schema", &format!("PRAGMA page_size = 512; {setup}"));
    for i in 3..60 {
        assert!(twins.step(&format!("DROP TABLE table_with_a_long_name_{i:03}")));
    }
    twins.compare(&[]);
    let count = "SELECT count(*) FROM sqlite_schema";
    assert_eq!(
        reference::query(&twins.ours, count).unwrap(),
        reference::query(&twins.theirs, count).unwrap()
    );
}
