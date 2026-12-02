//! `DELETE` merges the pages of an index, compared with the reference program.
//!
//! The pages of the index alone are the pages in use of a file with the index
//! minus the pages in use of a file without it. The two files get the same
//! statements, so their tables have the same pages.

use crate::differential::same_all;
use crate::reference::{self, Val};
use crate::write::Twins;
use std::path::Path;

/// 2000 rows. The text `a` is in another order than `b`, so a delete of rows
/// in the order of `b` removes keys all over the index.
const SETUP: &str = "PRAGMA page_size = 512; CREATE TABLE t(a TEXT, b); \
    WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
    INSERT INTO t SELECT printf('%080d', (i * 7919) % 2000), i FROM n;";

const INDEX: &str = "CREATE INDEX t_a ON t(a);";

/// The pages in use of the file: the page count minus the free pages.
fn used(db: &Path) -> i64 {
    let count = |sql: &str| match reference::query(db, sql).unwrap()[0][0] {
        Val::Int(n) => n,
        ref other => panic!("not a number: {other:?}"),
    };
    count("PRAGMA page_count;") - count("PRAGMA freelist_count;")
}

/// The pages of the index: the file with it, minus the file without it.
fn index_pages(indexed: &Path, plain: &Path) -> i64 {
    used(indexed) - used(plain)
}

/// Lookups of the rows `b` of `SETUP`. The first query of each pair uses the
/// index (`a = literal`), the second one reads the table (a range).
fn lookups(rows: &[i64]) -> Vec<String> {
    let mut queries = Vec::new();
    for b in rows {
        let key = format!("'{:080}'", b * 7919 % 2000);
        queries.push(format!("SELECT b FROM t WHERE a = {key} ORDER BY b"));
        queries.push(format!(
            "SELECT b FROM t WHERE a >= {key} AND a <= {key} ORDER BY b"
        ));
    }
    queries
}

#[test]
fn a_big_delete_gives_index_pages_back() {
    let indexed = Twins::new("index-merge", &format!("{SETUP} {INDEX}"));
    let plain = Twins::new("index-merge-plain", SETUP);
    let before = index_pages(&indexed.ours, &plain.ours);
    let delete = "DELETE FROM t WHERE b % 10 <> 0";
    assert!(indexed.step(delete));
    assert!(plain.step(delete));
    indexed.compare(&["t"]);
    plain.compare(&["t"]);
    let ours = index_pages(&indexed.ours, &plain.ours);
    let theirs = index_pages(&indexed.theirs, &plain.theirs);
    assert!(ours * 4 < before, "{ours} index pages of {before}");
    assert!(
        ours <= theirs * 2,
        "{ours} index pages, the reference {theirs}"
    );
    // Kept rows (multiples of 10) and deleted rows (the others).
    same_all(
        &indexed.ours,
        &lookups(&[10, 20, 990, 1000, 2000, 7, 11, 1999]),
    );
}

#[test]
fn deletes_in_pieces_match_the_reference() {
    let twins = Twins::new("index-merge-pieces", &format!("{SETUP} {INDEX}"));
    let statements = [
        "DELETE FROM t WHERE b > 1500",
        "DELETE FROM t WHERE b % 3 = 0",
        "DELETE FROM t WHERE b < 300",
        "DELETE FROM t WHERE b % 7 = 1",
        "DELETE FROM t WHERE b % 2 = 0",
    ];
    let rows = [301, 302, 305, 1000, 1499, 1500, 1501, 2, 300];
    for statement in statements {
        assert!(twins.step(statement));
        twins.compare(&["t"]);
        same_all(&twins.ours, &lookups(&rows));
    }
}

#[test]
fn deleting_every_row_keeps_the_index_root() {
    let twins = Twins::new("index-merge-all", &format!("{SETUP} {INDEX}"));
    let root = "SELECT rootpage FROM sqlite_schema WHERE name = 't_a'";
    let before = reference::query(&twins.ours, root).unwrap();
    assert!(twins.step("DELETE FROM t"));
    twins.compare(&["t"]);
    assert_eq!(reference::query(&twins.ours, root).unwrap(), before);
    let count = reference::query(&twins.ours, "SELECT count(*) FROM t").unwrap();
    assert_eq!(count, [[Val::Int(0)]]);
    same_all(&twins.ours, &lookups(&[10, 7]));
    // A new insert works and the index finds the row.
    assert!(twins.step("INSERT INTO t VALUES ('x', 1), ('y', 2)"));
    twins.compare(&["t"]);
    same_all(&twins.ours, &["SELECT b FROM t WHERE a = 'x'".to_string()]);
}
