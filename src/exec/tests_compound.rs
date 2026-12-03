//! Unit tests of the compound `SELECT`: the rows, their order and the errors,
//! on a database in memory. The expected rows are worked out by hand; the
//! differential tests in `tests/it/compound.rs` check them against SQLite.

use crate::value::Value;
use crate::{display_value, Database, MemStorage};

const SETUP: &str = "CREATE TABLE a(x INTEGER, y TEXT); \
     CREATE TABLE b(x INTEGER, y TEXT); \
     CREATE TABLE c(z); \
     INSERT INTO a VALUES (1,'p'),(2,'q'),(2,'q'),(3,NULL),(NULL,'n'),(NULL,'n'); \
     INSERT INTO b VALUES (2,'q'),(3,NULL),(4,'r'),(NULL,'n'),(1,'x'); \
     INSERT INTO c VALUES (1),(2),(2),(5);";

fn database() -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(SETUP).unwrap();
    db
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        other => display_value(other),
    }
}

/// The rows of `sql`, one string per row: the cells joined by `|`.
fn show(db: &mut Database, sql: &str) -> Vec<String> {
    db.query(sql)
        .unwrap()
        .rows
        .iter()
        .map(|row| row.iter().map(cell).collect::<Vec<_>>().join("|"))
        .collect()
}

fn error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

#[test]
fn union_removes_duplicates_with_null_equal_to_null() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1, 2"
        ),
        ["NULL|n", "1|p", "1|x", "2|q", "3|NULL", "4|r"]
    );
}

#[test]
fn union_all_keeps_duplicates_and_puts_the_right_rows_after_the_left() {
    let mut db = database();
    assert_eq!(
        show(&mut db, "SELECT z FROM c UNION ALL SELECT x FROM b"),
        ["1", "2", "2", "5", "2", "3", "4", "NULL", "1"]
    );
}

#[test]
fn intersect_keeps_the_common_rows_once() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x, y FROM a INTERSECT SELECT x, y FROM b ORDER BY 1, 2"
        ),
        ["NULL|n", "2|q", "3|NULL"]
    );
}

#[test]
fn except_keeps_the_left_rows_without_a_match() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x, y FROM a EXCEPT SELECT x, y FROM b ORDER BY 1, 2"
        ),
        ["1|p"]
    );
}

#[test]
fn a_chain_of_parts_goes_left_to_right() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x FROM a UNION SELECT x FROM b EXCEPT SELECT z FROM c ORDER BY 1"
        ),
        ["NULL", "3", "4"]
    );
}

#[test]
fn order_by_and_limit_apply_to_the_whole_result() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1 DESC, 2 LIMIT 3"
        ),
        ["4|r", "3|NULL", "2|q"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT x, y FROM a UNION SELECT x, y FROM b ORDER BY 1, 2 LIMIT 2 OFFSET 2"
        ),
        ["1|x", "2|q"]
    );
}

#[test]
fn a_negative_limit_means_no_limit() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT z FROM c UNION ALL SELECT z FROM c LIMIT -1"
        )
        .len(),
        8
    );
}

#[test]
fn order_by_a_result_alias_of_the_first_part() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY k DESC"
        ),
        ["5", "3", "2", "1", "NULL"]
    );
}

#[test]
fn order_by_a_name_of_a_later_part_or_a_column_expression() {
    let mut db = database();
    // The name `z` is a result name of the second part only.
    assert_eq!(
        show(
            &mut db,
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY z"
        ),
        ["NULL", "1", "2", "3", "5"]
    );
    // `x` is a plain column of the first part, under the alias `k`.
    assert_eq!(
        show(
            &mut db,
            "SELECT x AS k FROM a UNION SELECT z FROM c ORDER BY x DESC"
        ),
        ["5", "3", "2", "1", "NULL"]
    );
    // An expression in the first part is not a column, so `z` goes to the second.
    assert_eq!(
        show(
            &mut db,
            "SELECT x+1 AS k FROM a UNION SELECT z FROM c ORDER BY z"
        ),
        ["NULL", "1", "2", "3", "4", "5"]
    );
}

#[test]
fn order_by_a_qualified_name_of_a_table_of_a_part() {
    let mut db = database();
    assert_eq!(
        show(
            &mut db,
            "SELECT x FROM a UNION SELECT z FROM c ORDER BY a.x"
        ),
        ["NULL", "1", "2", "3", "5"]
    );
    // A qualified column of the first part: its table is the qualifier.
    assert_eq!(
        show(
            &mut db,
            "SELECT a.x FROM a UNION SELECT z FROM c ORDER BY a.x"
        ),
        ["NULL", "1", "2", "3", "5"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT x FROM a AS q UNION SELECT z FROM c ORDER BY q.x"
        ),
        ["NULL", "1", "2", "3", "5"]
    );
    assert_eq!(
        show(
            &mut db,
            "SELECT a.x FROM a JOIN c ON a.x = c.z UNION SELECT z FROM c ORDER BY c.z"
        ),
        ["1", "2", "5"]
    );
    assert_eq!(
        show(&mut db, "SELECT * FROM c UNION SELECT x FROM a ORDER BY z"),
        ["NULL", "1", "2", "3", "5"]
    );
    // The first part has `*`, which has no column `x`: the second part decides.
    assert_eq!(
        show(&mut db, "SELECT * FROM c UNION SELECT x FROM a ORDER BY x"),
        ["NULL", "1", "2", "3", "5"]
    );
}

#[test]
fn the_names_of_the_result_are_the_names_of_the_first_select() {
    let mut db = database();
    let result = db
        .query("SELECT x AS first_name, y FROM a UNION SELECT x, y FROM b ORDER BY 1")
        .unwrap();
    assert_eq!(result.columns, ["first_name", "y"]);
}

#[test]
fn a_different_column_count_names_the_operator() {
    let mut db = database();
    for (op, text) in [
        ("UNION", "SELECT x, y FROM a UNION SELECT x FROM b"),
        ("UNION ALL", "SELECT x, y FROM a UNION ALL SELECT x FROM b"),
        ("INTERSECT", "SELECT x, y FROM a INTERSECT SELECT x FROM b"),
        ("EXCEPT", "SELECT x, y FROM a EXCEPT SELECT x FROM b"),
    ] {
        assert_eq!(
            error(&mut db, text),
            format!(
                "SELECTs to the left and right of {op} do not have the same number of result columns"
            )
        );
    }
}

#[test]
fn an_order_by_term_that_names_no_column_is_an_error() {
    let mut db = database();
    assert_eq!(
        error(&mut db, "SELECT x FROM a UNION SELECT z FROM c ORDER BY 2"),
        "1st ORDER BY term out of range - should be between 1 and 1"
    );
    assert_eq!(
        error(
            &mut db,
            "SELECT x FROM a UNION SELECT z FROM c ORDER BY nosuch"
        ),
        "1st ORDER BY term does not match any column in the result set"
    );
    assert_eq!(
        error(
            &mut db,
            "SELECT x FROM a UNION SELECT z FROM c ORDER BY x+0"
        ),
        "1st ORDER BY term does not match any column in the result set"
    );
}
