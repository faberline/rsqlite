//! Tests of the lookup by index.

use std::path::PathBuf;

use crate::btree::delete_row;
use crate::db::Database;
use crate::schema::read_schema;
use crate::sql::{CompareOp, Expr};
use crate::storage::{MemStorage, Pager};
use crate::value::Value;

use super::lookup::index_rows;
use super::table::Table;

/// A database file that a test removes at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("rsqlite-lookup-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("db-journal"));
    }
}

const INDEX_A: &str = "CREATE INDEX t_a ON t(a);";

/// A table of `rows` rows: `a` is `i % 500`, `b` is one of three texts, and
/// `c` is a unique text of 200 characters, so the rows take many pages.
fn table_setup(rows: usize) -> String {
    let values: Vec<String> = (0..rows)
        .map(|i| format!("({}, 'x{}', '{:0>200}')", i % 500, i % 3, i))
        .collect();
    format!(
        "CREATE TABLE t(a INTEGER, b TEXT, c); INSERT INTO t VALUES {};",
        values.join(",")
    )
}

/// Two databases with the same rows: `indexed` has `index_sql`, `plain` has
/// no index.
fn pair(index_sql: &str, rows: usize) -> (Database, Database) {
    let setup = table_setup(rows);
    let mut plain = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    plain.query(&setup).unwrap();
    let mut indexed = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    indexed.query(&setup).unwrap();
    indexed.query(index_sql).unwrap();
    (indexed, plain)
}

/// The result of `sql` on both databases, which must be the same: the rows,
/// or the error text.
fn same(
    indexed: &mut Database,
    plain: &mut Database,
    sql: &str,
) -> Result<Vec<Vec<Value>>, String> {
    let got = indexed
        .query(sql)
        .map(|result| result.rows)
        .map_err(|e| e.to_string());
    let want = plain
        .query(sql)
        .map(|result| result.rows)
        .map_err(|e| e.to_string());
    assert_eq!(got, want, "{sql}");
    got
}

/// The number of page reads of one query.
fn reads(db: &mut Database, sql: &str) -> u64 {
    let before = db.pages_read();
    db.query(sql).unwrap();
    db.pages_read() - before
}

#[test]
fn an_equality_on_the_first_column_uses_the_index() {
    // A big table: a lookup reads the path of each row it finds, a scan reads all pages.
    let (mut indexed, mut plain) = pair(INDEX_A, 4000);
    let rows = same(&mut indexed, &mut plain, "SELECT c FROM t WHERE a = 7").unwrap();
    assert_eq!(rows.len(), 8);
    let lookup = reads(&mut indexed, "SELECT c FROM t WHERE a = 7");
    let scan = reads(&mut indexed, "SELECT count(*) FROM t");
    assert!(
        lookup * 10 < scan,
        "a lookup read {lookup} pages, a scan {scan}"
    );
}

#[test]
fn an_and_of_terms_keeps_the_other_terms() {
    let (mut indexed, mut plain) = pair(INDEX_A, 2000);
    for sql in [
        "SELECT c FROM t WHERE a = 7 AND b = 'x1'",
        "SELECT c FROM t WHERE b = 'x1' AND a = 7",
        "SELECT c FROM t WHERE (b = 'x1' AND a = 7) AND a = 7",
        "SELECT c FROM t WHERE a = 7 AND a = 8",
    ] {
        same(&mut indexed, &mut plain, sql).unwrap();
    }
    let rows = same(
        &mut indexed,
        &mut plain,
        "SELECT c FROM t WHERE a = 7 AND a = 8",
    )
    .unwrap();
    assert!(rows.is_empty());
}

#[test]
fn a_literal_on_the_left_and_a_qualifier_work() {
    let (mut indexed, mut plain) = pair(INDEX_A, 2000);
    for sql in [
        "SELECT c FROM t WHERE 7 = a",
        "SELECT c FROM t WHERE t.a = 7",
        "SELECT x.c FROM t x WHERE x.a = 7",
    ] {
        same(&mut indexed, &mut plain, sql).unwrap();
    }
    // The other name is not a table name here: the same error without the index.
    assert!(same(
        &mut indexed,
        &mut plain,
        "SELECT c FROM t WHERE other.a = 7"
    )
    .is_err());
}

#[test]
fn the_affinity_of_the_column_converts_the_probe() {
    let (mut indexed, mut plain) =
        pair("CREATE INDEX t_a ON t(a); CREATE INDEX t_b ON t(b);", 2000);
    for sql in [
        "SELECT c FROM t WHERE a = '7'",
        "SELECT c FROM t WHERE a = 7.0",
        "SELECT c FROM t WHERE b = 7",
        "SELECT c FROM t WHERE b = 'x1'",
    ] {
        same(&mut indexed, &mut plain, sql).unwrap();
    }
    let rows = same(&mut indexed, &mut plain, "SELECT c FROM t WHERE a = '7'").unwrap();
    assert_eq!(rows.len(), 4);
}

#[test]
fn a_null_literal_and_no_index_use_a_scan() {
    let (mut indexed, mut plain) = pair(INDEX_A, 2000);
    let rows = same(&mut indexed, &mut plain, "SELECT c FROM t WHERE a = NULL").unwrap();
    assert!(rows.is_empty());
    for sql in [
        "SELECT count(*) FROM t WHERE b = 'x1'",
        "SELECT count(*) FROM t WHERE a > 497",
        "SELECT count(*) FROM t WHERE a = 7 OR a = 8",
        "SELECT count(*) FROM t WHERE a = b",
        "SELECT count(*) FROM t WHERE 7 = 7",
        "SELECT count(*) FROM t",
    ] {
        same(&mut indexed, &mut plain, sql).unwrap();
    }
}

#[test]
fn a_join_does_not_use_the_index() {
    let setup = table_setup(20);
    let mut plain = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    plain.query(&setup).unwrap();
    let mut indexed = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    indexed.query(&setup).unwrap();
    indexed.query(INDEX_A).unwrap();
    same(
        &mut indexed,
        &mut plain,
        "SELECT t.c FROM t, t u WHERE t.a = 7 AND u.a = 1",
    )
    .unwrap();
}

#[test]
fn an_index_on_two_columns_works() {
    let (mut indexed, mut plain) = pair("CREATE INDEX t_ab ON t(a, b);", 2000);
    for sql in [
        "SELECT c FROM t WHERE a = 7 ORDER BY c",
        "SELECT c FROM t WHERE a = 7 AND b = 'x2' ORDER BY c",
    ] {
        same(&mut indexed, &mut plain, sql).unwrap();
    }
}

#[test]
fn a_missing_row_is_corrupt() {
    let scratch = Scratch::new("missing");
    {
        let mut db = Database::open(&scratch.0).unwrap();
        db.query("CREATE TABLE t(a INTEGER, c); INSERT INTO t VALUES (1, 'p'), (7, 'q'), (9, 'r')")
            .unwrap();
        db.query(INDEX_A).unwrap();
    }
    // Remove the row with `a = 7` from the table but not from the index.
    let mut pager = Pager::open(&scratch.0).unwrap();
    pager.begin().unwrap();
    let schema = read_schema(&mut pager).unwrap();
    let table = Table::find(&schema, "t").unwrap();
    assert!(delete_row(&mut pager, table.root_page, 2).unwrap());
    pager.commit().unwrap();
    drop(pager);

    let mut db = Database::open(&scratch.0).unwrap();
    let err = db.query("SELECT c FROM t WHERE a = 7").unwrap_err();
    assert!(err.to_string().contains("has no row in the table"), "{err}");
}

/// The term `<qualifier>.a = 7`.
fn equals_seven(qualifier: &str) -> Expr {
    Expr::Compare(
        CompareOp::Eq,
        Box::new(Expr::Column {
            table: Some(qualifier.to_string()),
            name: "a".to_string(),
        }),
        Box::new(Expr::Literal(Value::Integer(7))),
    )
}

#[test]
fn a_qualifier_of_another_table_gives_no_index_rows() {
    let scratch = Scratch::new("qualifier");
    {
        let mut db = Database::open(&scratch.0).unwrap();
        db.query("CREATE TABLE t(a INTEGER, c); INSERT INTO t VALUES (1, 'p'), (7, 'q')")
            .unwrap();
        db.query(INDEX_A).unwrap();
    }
    let mut pager = Pager::open(&scratch.0).unwrap();
    let schema = read_schema(&mut pager).unwrap();
    let table = Table::find(&schema, "t").unwrap();
    // The qualifier of the table: the index finds the row with `a = 7`.
    let term = equals_seven("t");
    let found = index_rows(&mut pager, &table, Some(&term)).unwrap();
    assert_eq!(found.map(|rows| rows.len()), Some(1));
    // The qualifier of another table: the caller reads every row.
    let term = equals_seven("other");
    assert!(index_rows(&mut pager, &table, Some(&term))
        .unwrap()
        .is_none());
}
