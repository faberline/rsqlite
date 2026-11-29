//! The aggregate functions in a `SELECT` of one table, compared with the
//! reference program.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir};
use crate::select::kinds_db;

#[test]
fn each_function_on_each_class() {
    let dir = TempDir::new("aggregate-classes");
    let db = kinds_db(&dir);
    let mut queries = vec!["SELECT count(*) FROM kinds".to_string()];
    for function in ["count", "sum", "total", "avg", "min", "max"] {
        for column in ["i", "r", "t", "b", "n", "x"] {
            queries.push(format!("SELECT {function}({column}) FROM kinds"));
            queries.push(format!(
                "SELECT {function}({column}) FROM kinds WHERE id > 3"
            ));
        }
    }
    same_all(&db, &queries);
}

#[test]
fn an_empty_table_has_one_row() {
    let dir = TempDir::new("aggregate-empty");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*), count(a), sum(a), total(a), avg(a), min(a), max(a) FROM empty",
            "SELECT count(*), sum(i), total(i), avg(i), min(i), max(i) FROM kinds WHERE id < 0",
            "SELECT a, b, count(*) FROM empty",
            "SELECT a, b, count(*) FROM empty LIMIT 0",
        ],
    );
}

#[test]
fn an_expression_of_aggregates() {
    let dir = TempDir::new("aggregate-expression");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) + 1, sum(i) * 2, -min(i), NOT count(*), count(*) = 48 AND max(i) > 0 FROM kinds",
            "SELECT count(*) = 0 OR sum(i) > 0, ~count(*), total(r) - avg(r) FROM kinds",
            "SELECT count(*), sum(i) FROM kinds ORDER BY 1",
            "SELECT count(*) FROM kinds ORDER BY max(i) DESC",
        ],
    );
}

#[test]
fn a_bare_column_next_to_min_or_max() {
    let dir = TempDir::new("aggregate-bare");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT id, min(i) FROM kinds",
            "SELECT id, max(t) FROM kinds",
            "SELECT i, max(r) FROM kinds",
            "SELECT id, min(i) FROM kinds WHERE id > 3",
        ],
    );
}

#[test]
fn limit_and_offset_apply_to_the_one_row() {
    let dir = TempDir::new("aggregate-limit");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) FROM kinds LIMIT 0",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 1",
            "SELECT count(*) FROM kinds LIMIT 1 OFFSET 0",
        ],
    );
}

#[test]
fn the_names_of_the_aggregate_columns() {
    let dir = TempDir::new("aggregate-names");
    let db = kinds_db(&dir);
    same_names(&db, "SELECT count(*) FROM kinds");
    same_names(&db, "SELECT sum(i) FROM kinds");
    same_names(&db, "SELECT max( i ) AS m FROM kinds");
}

#[test]
fn sum_of_reals_is_compensated() {
    let dir = TempDir::new("aggregate-compensated");
    let db = dir.file("tenths.db");
    let mut script = String::from("CREATE TABLE tenths(r REAL);\nBEGIN;\n");
    for _ in 0..10 {
        script += "INSERT INTO tenths VALUES (0.1);\n";
    }
    reference::exec(&db, &(script + "COMMIT;\n")).unwrap();
    same(&db, &["SELECT sum(r), avg(r), total(r) FROM tenths"]);
}

#[test]
fn integer_overflow() {
    let dir = TempDir::new("aggregate-overflow");
    let db = dir.file("big.db");
    reference::exec(
        &db,
        "CREATE TABLE big(a);\nINSERT INTO big VALUES (9223372036854775807), (9223372036854775807);",
    )
    .unwrap();
    same_error(&db, "SELECT sum(a) FROM big");
    same(&db, &["SELECT total(a), avg(a) FROM big"]);
}

#[test]
fn the_errors_have_the_words_of_the_reference() {
    let dir = TempDir::new("aggregate-errors");
    let db = kinds_db(&dir);
    same_error(&db, "SELECT a FROM kinds WHERE count(*) > 1");
    same_error(&db, "SELECT count(count(*)) FROM kinds");
    same_error(&db, "SELECT sum(*) FROM kinds");
    same_error(&db, "SELECT sum() FROM kinds");
}
