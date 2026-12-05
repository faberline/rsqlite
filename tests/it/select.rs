//! `SELECT`, compared with the reference program.

use crate::differential::{rsqlite_rows, same, same_all, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use rsqlite::{display_value, Database, Error, Value};
use std::path::PathBuf;

/// The values of the table `kinds`: each storage class, and text that looks
/// like a number.
const VALUES: [&str; 16] = [
    "NULL",
    "5",
    "-1",
    "5.0",
    "1.5",
    "'5'",
    "'5.0'",
    "' 5 '",
    "'abc'",
    "''",
    "x'35'",
    "x''",
    "9007199254740993",
    "9007199254740992.0",
    "'1e1'",
    "0",
];

/// The columns of the table `kinds`: the rowid and one column of each
/// affinity.
const COLUMNS: [&str; 7] = ["id", "i", "r", "t", "b", "n", "x"];

/// A database with the table `kinds`. Each value is in each column, next to
/// different values in the other columns.
pub fn kinds_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("kinds.db");
    let mut script = String::from(
        "CREATE TABLE kinds(id INTEGER PRIMARY KEY, i INTEGER, r REAL, t TEXT, b BLOB, \
         n NUMERIC, x);\nCREATE TABLE empty(a, b);\nBEGIN;\n",
    );
    for step in [0, 1, 5] {
        for row in 0..VALUES.len() {
            let value = |column: usize| VALUES[(row + column * step) % VALUES.len()];
            let values: Vec<&str> = (0..6).map(value).collect();
            script += &format!(
                "INSERT INTO kinds(i, r, t, b, n, x) VALUES ({});\n",
                values.join(", ")
            );
        }
    }
    reference::exec(&db, &(script + "COMMIT;\n")).unwrap();
    db
}

#[test]
fn each_comparison_of_each_pair_of_classes_and_affinities() {
    let dir = TempDir::new("select-compare");
    let db = kinds_db(&dir);
    let operators = ["=", "==", "<>", "!=", "<", "<=", ">", ">=", "IS", "IS NOT"];
    let mut queries = Vec::new();
    for left in COLUMNS {
        for right in COLUMNS.iter().chain(&VALUES) {
            for operator in operators {
                queries.push(format!(
                    "SELECT id FROM kinds WHERE {left} {operator} {right}"
                ));
            }
        }
    }
    for left in VALUES {
        for right in COLUMNS {
            for operator in ["=", "<", "IS NOT"] {
                queries.push(format!(
                    "SELECT id FROM kinds WHERE {left} {operator} {right}"
                ));
            }
        }
        for right in VALUES {
            queries.push(format!("SELECT {left} = {right}, {left} < {right}"));
        }
    }
    assert_eq!(same_all(&db, &queries), 7 * 23 * 10 + 16 * 7 * 3 + 16 * 16);
}

#[test]
fn the_logic_operators_and_the_truth_of_each_class() {
    let dir = TempDir::new("select-logic");
    let db = kinds_db(&dir);
    let mut queries = Vec::new();
    for left in COLUMNS {
        queries.push(format!("SELECT id FROM kinds WHERE {left}"));
        queries.push(format!("SELECT id FROM kinds WHERE NOT {left}"));
        for right in COLUMNS {
            queries.push(format!(
                "SELECT id, {left} = {right}, NOT {left}, {left} AND {right}, {left} OR {right}, \
                 NOT ({left} > {right} OR {right} IS NULL) FROM kinds"
            ));
        }
    }
    for value in VALUES
        .iter()
        .chain(&["'1abc'", "' 0.5e'", "x'31'", "0.0", "'0x10'"])
    {
        queries.push(format!("SELECT 1 WHERE {value}"));
        queries.push(format!(
            "SELECT NOT {value}, {value} AND 1, {value} OR 0, {value} AND NULL, {value} OR NULL"
        ));
    }
    same_all(&db, &queries);
}

#[test]
fn order_by_and_limit() {
    let dir = TempDir::new("select-order");
    let db = kinds_db(&dir);
    let mut queries = Vec::new();
    for column in COLUMNS {
        queries.push(format!(
            "SELECT id, {column} FROM kinds ORDER BY {column}, id"
        ));
        queries.push(format!(
            "SELECT id, {column} FROM kinds ORDER BY {column} DESC, id DESC"
        ));
        queries.push(format!("SELECT {column}, id FROM kinds ORDER BY 1 DESC, 2"));
        queries.push(format!(
            "SELECT {column} AS k, id FROM kinds ORDER BY K, id"
        ));
        queries.push(format!(
            "SELECT id FROM kinds ORDER BY {column} = 5, NOT {column}, id DESC"
        ));
        queries.push(format!(
            "SELECT id FROM kinds WHERE {column} < 5 ORDER BY t, {column}, id"
        ));
    }
    // An alias has priority over a column with the same name.
    queries.push("SELECT i AS r, id FROM kinds ORDER BY r, id".into());
    queries.push("SELECT *, i AS z FROM kinds ORDER BY z, id".into());
    queries.push("SELECT i AS z, * FROM kinds ORDER BY z DESC, 2".into());
    queries.push("SELECT id, kinds.i FROM kinds ORDER BY kinds.i, rowid".into());
    queries.push("SELECT id FROM kinds ORDER BY 1.0, id".into());
    queries.push("SELECT id, i FROM kinds ORDER BY +2, id".into());
    queries.push("SELECT id FROM kinds ORDER BY 2147483648, id DESC".into());
    queries.push("SELECT id FROM kinds ORDER BY -2147483648, id DESC".into());
    queries.push("SELECT id FROM kinds ORDER BY 'x', id DESC".into());
    for limit in [
        "",
        "LIMIT 0",
        "LIMIT 1",
        "LIMIT 7",
        "LIMIT -1",
        "LIMIT 1000",
    ] {
        queries.push(format!("SELECT id FROM kinds ORDER BY id DESC {limit}"));
        if !limit.is_empty() {
            for offset in ["0", "3", "-4", "47", "48", "1000"] {
                queries.push(format!("SELECT id FROM kinds {limit} OFFSET {offset}"));
                queries.push(format!(
                    "SELECT id FROM kinds ORDER BY x, id {limit} OFFSET {offset}"
                ));
            }
            queries.push(format!("SELECT id FROM kinds WHERE i > 0 {limit}"));
        }
    }
    queries.push("SELECT id FROM kinds LIMIT 5, 3".into());
    same_all(&db, &queries);
}

#[test]
fn a_select_without_a_table_and_the_empty_table() {
    let dir = TempDir::new("select-plain");
    let db = kinds_db(&dir);
    let count = same(
        &db,
        &[
            "SELECT 1, 'a', NULL, x'00ff', 1.5, -0.0, -5, 1 = 1, 1 < 2 AND NULL",
            "SELECT 1 WHERE 0",
            "SELECT 1 WHERE NULL",
            "SELECT 5 LIMIT 0",
            "SELECT 5 LIMIT 1 OFFSET 1",
            "SELECT 3 ORDER BY 1",
            "SELECT 1e999, -1e999, 123456789012345678901234567890, 0.1, 1e-5, 1e17, 1e15",
            "SELECT 9223372036854775807, -9223372036854775808, 9223372036854775808",
            "SELECT * FROM empty",
            "SELECT a, b, rowid FROM empty WHERE a = 1 ORDER BY b LIMIT 3",
            "SELECT * FROM kinds",
            "SELECT *, * FROM kinds WHERE id < 3",
            "SELECT rowid, oid, _rowid_, id, kinds.id, KINDS.I FROM Kinds WHERE rowid >= 40",
        ],
    );
    assert_eq!(count, 13);
    assert_eq!(rsqlite_rows(&db, ""), Ok(vec![]));
    assert_eq!(
        rsqlite_rows(&db, "SELECT 1; SELECT 2"),
        Ok(vec![vec![Val::Int(2)]])
    );
}

#[test]
fn a_table_of_many_pages_and_a_row_with_overflow_pages() {
    let dir = TempDir::new("select-big");
    let db = dir.file("big.db");
    reference::exec(
        &db,
        "CREATE TABLE big(id INTEGER PRIMARY KEY, v TEXT, w);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO big SELECT i, 'row ' || i, i % 7 FROM n;
         INSERT INTO big VALUES (5000, printf('%.*c', 20000, 'x'), zeroblob(9000));",
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT * FROM big",
            "SELECT id, v FROM big WHERE w = 3 ORDER BY v DESC LIMIT 50 OFFSET 10",
            "SELECT id FROM big WHERE id > 2990 OR id <= 3 ORDER BY id",
            "SELECT v, w FROM big WHERE id = 5000",
            "SELECT id FROM big ORDER BY w DESC, id LIMIT 20",
        ],
    );
}

#[test]
fn the_schema_table_a_new_column_and_a_utf16_database() {
    let dir = TempDir::new("select-schema");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a, b TEXT);
         CREATE INDEX t_a ON t(a);
         INSERT INTO t VALUES (1, 'one'), (2, 'two');
         ALTER TABLE t ADD COLUMN c TEXT DEFAULT 7;
         ALTER TABLE t ADD COLUMN d REAL DEFAULT '2';
         ALTER TABLE t ADD COLUMN e DEFAULT NULL;
         INSERT INTO t(a) VALUES (3);",
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT * FROM sqlite_schema",
            "SELECT name, rootpage FROM sqlite_master WHERE type = 'index'",
            "SELECT sqlite_schema.name FROM sqlite_schema ORDER BY rowid DESC",
            "SELECT * FROM t",
            "SELECT a FROM t WHERE c = 7 AND d = 2 AND e IS NULL",
        ],
    );
    let wide = dir.file("wide.db");
    reference::exec(
        &wide,
        "PRAGMA encoding = 'UTF-16le';
         CREATE TABLE t(a TEXT, b);
         INSERT INTO t VALUES ('héllo', 5), ('日本', '5'), ('', 1.5);",
    )
    .unwrap();
    same(
        &wide,
        &[
            "SELECT * FROM t ORDER BY a",
            "SELECT a FROM t WHERE a > 'h' AND b = 5",
        ],
    );
}

#[test]
fn the_names_of_the_result_columns() {
    let dir = TempDir::new("select-names");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT * FROM kinds LIMIT 1",
        "SELECT ID, I AS \"my i\", kinds.t, rowid, oid FROM kinds LIMIT 1",
        "SELECT i  =  1, NOT i, 'a', -5, 1.50, x'41', NULL, i IS NOT NULL AND 1 FROM kinds LIMIT 1",
        "SELECT 1, 2 AS two, 'x' y",
        "SELECT rowid, _ROWID_, type FROM sqlite_schema LIMIT 1",
    ] {
        same_names(&db, sql);
    }
}

#[test]
fn a_table_can_have_another_name() {
    let dir = TempDir::new("select-alias");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT x.i FROM kinds AS x",
            "SELECT x.i, x.t FROM kinds x WHERE x.i > 1 ORDER BY x.i, x.id",
            "SELECT * FROM kinds AS x WHERE x.id < 4",
            "SELECT x.rowid, x.id FROM kinds x LIMIT 3",
            "SELECT rowid FROM kinds x",
        ],
    );
    // The qualifier must be the other name: the table name is not one.
    same_error(&db, "SELECT kinds.i FROM kinds AS x");
}

#[test]
fn the_errors_have_the_words_of_the_reference() {
    let dir = TempDir::new("select-errors");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT * FROM nope",
        "SELECT zz FROM kinds",
        "SELECT kinds.zz FROM kinds",
        "SELECT u.i FROM kinds",
        "SELECT zz FROM empty",
        "SELECT id FROM kinds WHERE zz = 1 LIMIT 0",
        "SELECT id FROM kinds ORDER BY zz",
        "SELECT i",
        "SELECT *",
        "SELECT id FROM kinds ORDER BY 0",
        "SELECT id FROM kinds ORDER BY -1",
        "SELECT id FROM kinds ORDER BY 2",
        "SELECT id, i FROM kinds ORDER BY 1, 3",
        "SELECT id FROM kinds ORDER BY id, i, 2147483647",
        "SELECT id FROM kinds ORDER BY -2147483647",
        "SELECT 1; SELECT * FROM nope",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn the_tables_and_statements_that_rsqlite_does_not_read() {
    let dir = TempDir::new("select-unsupported");
    let db = dir.file("u.db");
    reference::exec(
        &db,
        "CREATE TABLE plain(a);
         CREATE TABLE without(a PRIMARY KEY) WITHOUT ROWID;
         CREATE VIEW v AS SELECT a FROM plain;
         CREATE TABLE folded(a TEXT COLLATE NOCASE);
         CREATE TABLE made(a, b AS (a + 1));",
    )
    .unwrap();
    let mut database = Database::open(&db).unwrap();
    for sql in [
        "SELECT * FROM without",
        "SELECT * FROM folded",
        "SELECT * FROM made",
    ] {
        let error = database.query(sql).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)), "{sql}: {error}");
    }
    assert!(matches!(
        database.query("SELECT FROM"),
        Err(Error::Syntax(_))
    ));
}

#[test]
fn a_select_on_a_virtual_table_is_unsupported() {
    let dir = TempDir::new("select-virtual");
    let db = dir.file("v.db");
    reference::exec(
        &db,
        "CREATE TABLE plain(a);
         PRAGMA writable_schema = ON;
         INSERT INTO sqlite_schema(type, name, tbl_name, rootpage, sql)
           VALUES ('table', 'vt', 'vt', 0, 'CREATE VIRTUAL TABLE vt USING fts5(a)');
         PRAGMA writable_schema = OFF;",
    )
    .unwrap();
    let mut database = Database::open(&db).unwrap();
    let error = database.query("SELECT * FROM vt").unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
    assert_eq!(error.to_string(), "unsupported: a virtual table");
    assert!(database
        .query("SELECT * FROM plain")
        .unwrap()
        .rows
        .is_empty());
}

#[test]
fn a_missing_table_and_a_missing_column_give_the_error_of_the_reference_program() {
    let dir = TempDir::new("select-missing");
    let db = dir.file("m.db");
    reference::exec(
        &db,
        "CREATE TABLE plain(a);
         INSERT INTO plain VALUES (1);",
    )
    .unwrap();
    same_error(&db, "SELECT * FROM nope");
    same_error(&db, "SELECT nope FROM plain");
    same_error(&db, "SELECT plain.nope FROM plain");
    let mut database = Database::open(&db).unwrap();
    assert_eq!(
        database
            .query("SELECT * FROM nope")
            .unwrap_err()
            .to_string(),
        "no such table: nope"
    );
    assert_eq!(
        database
            .query("SELECT nope FROM plain")
            .unwrap_err()
            .to_string(),
        "no such column: nope"
    );
}

/// Reals for the conversion test: random bits, subnormal numbers, short
/// decimal numbers and whole numbers.
fn sample_reals() -> Vec<f64> {
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut reals = vec![
        0.0, 0.1, 0.3, 49.47, 1e15, 1e16, 1e17, 1e21, 1e22, 1e23, 5e-324,
    ];
    reals.extend([
        f64::MAX,
        f64::MIN_POSITIVE,
        1e-5,
        1e-4,
        4.35,
        0.07,
        1.0 / 3.0,
    ]);
    for _ in 0..12_000 {
        reals.push(f64::from_bits(next()));
        reals.push(f64::from_bits(next() >> 12));
        let digits = next() % 17 + 1;
        let mantissa = (next() % 10u64.pow(digits as u32)) as f64;
        reals.push(mantissa * 10f64.powi((next() % 60) as i32 - 30));
        reals.push((next() % 2_000_000) as f64 / 1000.0 - 1000.0);
        reals.push((next() as i64 / 64) as f64);
    }
    reals.retain(|real| real.is_finite());
    reals
}

#[test]
fn a_real_becomes_the_same_text_as_in_the_reference() {
    let dir = TempDir::new("select-reals");
    let db = dir.file("reals.db");
    let reals = sample_reals();
    assert!(reals.len() > 55_000);
    // The column `t` gets the text that the reference program makes from
    // the real. The column `s` keeps a long decimal text, and `p` gets the
    // real that the reference program reads from that text.
    let mut script = String::from(
        "CREATE TABLE reals(id INTEGER PRIMARY KEY, r REAL, t TEXT, s TEXT, p REAL);\nBEGIN;\n",
    );
    for (id, real) in reals.iter().enumerate() {
        let long = format!("{:.25e}", real * 1.000_000_1);
        script +=
            &format!("INSERT INTO reals VALUES ({id}, {real:e}, {real:e}, '{long}', '{long}');\n");
    }
    reference::exec(&db, &(script + "COMMIT;\n")).unwrap();

    let mut database = Database::open(&db).unwrap();
    let rows = database.query("SELECT r, t FROM reals").unwrap().rows;
    assert_eq!(rows.len(), reals.len());
    for (row, real) in rows.iter().zip(&reals) {
        assert_eq!(row[0], Value::Real(*real));
        assert_eq!(Value::Text(display_value(&row[0])), row[1], "{real:e}");
    }
    // Text to a real: each row must be equal in both directions.
    for sql in [
        "SELECT id FROM reals WHERE p = s",
        "SELECT id FROM reals WHERE r = t",
    ] {
        assert_eq!(
            database.query(sql).unwrap().rows.len(),
            reals.len(),
            "{sql}"
        );
    }
    same(
        &db,
        &["SELECT id FROM reals WHERE p <> s OR r <> t OR t <> r"],
    );
}
