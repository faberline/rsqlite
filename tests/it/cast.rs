//! CAST, compared with the reference program.

use crate::differential::{same, same_all, same_error};
use crate::reference::{self, TempDir};

/// The operands of the tests: each class of value, with its edge cases.
fn operands() -> Vec<&'static str> {
    vec![
        "NULL",
        "0",
        "-1",
        "1.9",
        "-1.9",
        "1e300",
        "-1e300",
        "9223372036854775807",
        "9223372036854775808",
        "'12abc'",
        "' 3 '",
        "'1e3'",
        "'0x10'",
        "''",
        "'abc'",
        "'1.5'",
        "x'31'",
        "x'ff'",
    ]
}

#[test]
fn cast_matches_the_reference() {
    let dir = TempDir::new("cast-operands");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for ty in ["TEXT", "BLOB", "INTEGER", "REAL", "NUMERIC"] {
        for operand in operands() {
            // The reference program's output is not UTF-8 for a blob of 0xff
            // cast to TEXT, so the harness cannot read it. This is the one pair
            // left out; the other pairs of the blob are kept.
            if ty == "TEXT" && operand == "x'ff'" {
                continue;
            }
            queries.push(format!("SELECT CAST({operand} AS {ty})"));
        }
    }
    assert_eq!(same_all(&db, &queries), 18 * 5 - 1);
}

#[test]
fn cast_type_names_match_the_reference() {
    let dir = TempDir::new("cast-names");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    same(
        &db,
        &[
            "SELECT CAST(1.5 AS varchar(10))",
            "SELECT CAST('7' AS DOUBLE PRECISION)",
            "SELECT CAST('7' AS NUMERIC(10, 2))",
            "SELECT CAST(7 AS foo)",
            "SELECT CAST('7.5' AS UNSIGNED BIG INT)",
            "SELECT cast(x'41' as text)",
        ],
    );
}

#[test]
fn cast_of_a_column_and_in_a_comparison() {
    let dir = TempDir::new("cast-column");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE c(a, b TEXT)").unwrap();
    reference::exec(&db, "INSERT INTO c VALUES (1, '10')").unwrap();
    reference::exec(&db, "INSERT INTO c VALUES (2.5, '9')").unwrap();
    reference::exec(&db, "INSERT INTO c VALUES ('x', NULL)").unwrap();
    same(
        &db,
        &[
            "SELECT CAST(a AS TEXT), CAST(b AS INTEGER) FROM c ORDER BY rowid",
            "SELECT a FROM c WHERE CAST(b AS INTEGER) > 9",
            "SELECT CAST(a AS TEXT) = '1' FROM c ORDER BY rowid",
            "SELECT sum(CAST(b AS INTEGER)) FROM c",
        ],
    );
}

#[test]
fn cast_syntax_errors_match_the_reference() {
    let dir = TempDir::new("cast-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    same_error(&db, "SELECT CAST(1)");
    // The reference accepts an empty type name, so this is a value, not an error.
    same(&db, &["SELECT CAST(1 AS )"]);
}
