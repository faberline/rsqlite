//! The sign `+` has no affinity: `+x` gives the value of `x`, but it is not
//! compared as a column. Compared with the reference program.

use crate::differential::{same, same_all, same_names};
use crate::reference::{self, TempDir};
use std::path::PathBuf;

/// The table of the issue; the same table with indexes; one table for each
/// column affinity; a view, and a table to join.
fn db(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(name);
    let db = dir.file("a.db");
    let rows = "(1, '1'), (2, '10'), (3, NULL), (NULL, '3'), (2, '2'), (10, '10')";
    reference::exec(
        &db,
        &format!(
            "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES {rows}; \
             CREATE TABLE ix(a INTEGER, b TEXT, c); INSERT INTO ix VALUES \
             (1, '1', 1), (2, '10', '2'), (3, NULL, 2.5), (NULL, '3', NULL), (2, '2', '10'); \
             CREATE INDEX ix_a ON ix(a); CREATE INDEX ix_b ON ix(b); CREATE INDEX ix_c ON ix(c); \
             CREATE TABLE ti(a INTEGER); CREATE TABLE tt(a TEXT); CREATE TABLE tr(a REAL); \
             CREATE TABLE tn(a NUMERIC); CREATE TABLE tb(a); \
             CREATE VIEW v AS SELECT a, b, +a AS pa, +b AS pb FROM t;"
        ),
    )
    .unwrap();
    for table in ["ti", "tt", "tr", "tn", "tb"] {
        let rows = "(NULL), (0), (2), (10), (1.5), ('2'), ('10'), (' 2'), ('abc'), (x'32')";
        reference::exec(&db, &format!("INSERT INTO {table}(a) VALUES {rows}")).unwrap();
    }
    (dir, db)
}

#[test]
fn the_rows_of_the_issue() {
    let (_dir, db) = db("plus_issue");
    same(
        &db,
        &[
            "SELECT a FROM t WHERE +b = 10",
            "SELECT a FROM t WHERE +a = '2'",
            "SELECT a FROM t WHERE (+a) = '2'",
            "SELECT a FROM t WHERE +(a) = '2'",
            "SELECT a FROM t WHERE +b IN (10)",
            "SELECT a FROM t WHERE +CAST(a AS TEXT) = 2",
            "SELECT a FROM t WHERE b = 10",
            "SELECT a FROM t WHERE a = '2'",
            "SELECT a FROM t WHERE CAST(a AS TEXT) = 2",
            "SELECT typeof(+a), typeof(+b), typeof(+(a)), typeof(+rowid) FROM t",
            "SELECT +a, +b, +(a), (+b), + +a, -+a FROM t",
        ],
    );
}

#[test]
fn a_comparison_of_a_signed_column_with_each_value() {
    let (_dir, db) = db("plus_compare");
    let mut queries = Vec::new();
    let values = [
        "NULL", "2", "'2'", "2.0", "'2.0'", "10", "'10'", "' 2'", "x'32'", "1.5",
    ];
    for table in ["ti", "tt", "tr", "tn", "tb"] {
        for value in values {
            for op in ["=", "<>", "<", "<=", ">", ">=", "IS", "IS NOT"] {
                for column in ["a", "+a", "(+a)", "+(a)", "+ +a"] {
                    queries.push(format!(
                        "SELECT rowid FROM {table} WHERE {column} {op} {value}"
                    ));
                    queries.push(format!(
                        "SELECT rowid FROM {table} WHERE {value} {op} {column}"
                    ));
                }
            }
            for column in ["a", "+a"] {
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {column} IN ({value})"
                ));
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {column} NOT IN ({value}, 5)"
                ));
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {column} BETWEEN {value} AND 10"
                ));
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {column} NOT BETWEEN 1 AND {value}"
                ));
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {value} BETWEEN {column} AND {column}"
                ));
                queries.push(format!(
                    "SELECT rowid, CASE {column} WHEN {value} THEN 'y' ELSE 'n' END FROM {table}"
                ));
                queries.push(format!(
                    "SELECT rowid, CASE {value} WHEN {column} THEN 'y' ELSE 'n' END FROM {table}"
                ));
                queries.push(format!(
                    "SELECT rowid FROM {table} WHERE {column} IN (SELECT {value})"
                ));
            }
        }
        queries.push(format!(
            "SELECT rowid FROM {table} WHERE +a IN (SELECT a FROM {table}) \
             OR a IN (SELECT +a FROM {table})"
        ));
        queries.push(format!("SELECT rowid, +a, typeof(+a) FROM {table}"));
        queries.push(format!(
            "SELECT x.rowid, y.rowid FROM {table} x JOIN {table} y ON +x.a = y.a ORDER BY 1, 2"
        ));
        queries.push(format!(
            "SELECT x.rowid, y.rowid FROM {table} x JOIN {table} y ON x.a = +y.a ORDER BY 1, 2"
        ));
    }
    same_all(&db, &queries);
}

#[test]
fn the_column_of_a_subquery_or_a_view_has_no_affinity() {
    let (_dir, db) = db("plus_derived");
    same(
        &db,
        &[
            "SELECT a FROM (SELECT +a AS x, a FROM t) WHERE x = '2'",
            "SELECT a FROM (SELECT a AS x, a FROM t) WHERE x = '2'",
            "SELECT 10 IN (SELECT +b FROM t)",
            "SELECT 10 IN (SELECT b FROM t)",
            "SELECT '10' IN (SELECT +b FROM t)",
            "SELECT 2 IN (SELECT +a FROM t), '2' IN (SELECT +a FROM t), '2' IN (SELECT a FROM t)",
            "SELECT a FROM t WHERE (SELECT +a FROM t WHERE a = 2) = '2'",
            "SELECT a FROM t WHERE (SELECT a FROM t WHERE a = 2) = '2'",
            "SELECT a FROM t WHERE +(SELECT a FROM t WHERE a = 2) = '2'",
            "SELECT a FROM t WHERE '2' = (SELECT +a FROM t WHERE a = 2)",
            "SELECT a FROM v WHERE pa = '2'",
            "SELECT a FROM v WHERE a = '2'",
            "SELECT a FROM v WHERE pb = 10",
            "SELECT a FROM v WHERE b = 10",
            "SELECT a FROM v WHERE +a = '2'",
            "SELECT a FROM v WHERE +pa = 2",
            "SELECT typeof(pa), typeof(pb), pa, pb FROM v",
            "SELECT x FROM (SELECT +a AS x FROM t) WHERE x IN ('2')",
            "WITH c(x) AS (SELECT +a FROM t) SELECT x FROM c WHERE x = '2'",
            "WITH c(x) AS (SELECT a FROM t) SELECT x FROM c WHERE x = '2'",
            "WITH c AS (SELECT a, +a AS p FROM t) SELECT a FROM c WHERE p = '2' OR +a = '2'",
            "WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE +a = '2'",
            "WITH c AS (SELECT a FROM t) SELECT a FROM c WHERE a = '2'",
            "SELECT a FROM t UNION SELECT +a FROM t ORDER BY 1",
            "SELECT +a FROM t UNION SELECT a FROM t ORDER BY 1",
            "SELECT x FROM (SELECT +a AS x FROM t UNION SELECT a FROM t) WHERE x = '2' ORDER BY 1",
            "SELECT x FROM (SELECT a AS x FROM t UNION SELECT +a FROM t) WHERE x = '2' ORDER BY 1",
            "SELECT x FROM (SELECT +a AS x FROM t UNION SELECT '2') WHERE x = 2 ORDER BY 1",
        ],
    );
}

#[test]
fn a_sign_before_an_indexed_column_or_the_rowid() {
    let (_dir, db) = db("plus_index");
    let mut queries = Vec::new();
    for value in ["2", "'2'", "2.0", "NULL", "'10'", "10", "x'32'"] {
        for column in ["a", "b", "c", "rowid", "ix.a", "ix.rowid"] {
            for (open, close) in [("", ""), ("+", ""), ("(+", ")"), ("+(", ")")] {
                queries.push(format!(
                    "SELECT rowid FROM ix WHERE {open}{column}{close} = {value}"
                ));
                queries.push(format!(
                    "SELECT rowid FROM ix WHERE {value} = {open}{column}{close}"
                ));
                queries.push(format!(
                    "SELECT rowid FROM ix WHERE {open}{column}{close} = {value} AND a IS NOT NULL"
                ));
                queries.push(format!(
                    "SELECT rowid FROM ix WHERE {open}{column}{close} IN ({value}, 1)"
                ));
            }
        }
    }
    queries.push("SELECT rowid FROM ix WHERE +a = 2 AND +b = '10'".to_string());
    queries.push("SELECT rowid FROM ix WHERE a = 2 AND +b = 10".to_string());
    queries.push("SELECT rowid FROM ix WHERE a = 2 AND b = 10".to_string());
    same_all(&db, &queries);
}

#[test]
fn a_sign_in_the_join_condition_and_other_clauses() {
    let (_dir, db) = db("plus_join");
    same(
        &db,
        &[
            "SELECT x.a, y.b FROM t x JOIN t y ON +x.a = y.b ORDER BY 1, 2",
            "SELECT x.a, y.b FROM t x JOIN t y ON x.a = y.b ORDER BY 1, 2",
            "SELECT x.a, y.b FROM t x JOIN t y ON x.a = +y.b ORDER BY 1, 2",
            "SELECT x.a, y.b FROM t x JOIN t y ON +x.a = +y.b ORDER BY 1, 2",
            "SELECT x.a, y.b FROM t x LEFT JOIN t y ON +x.a = y.b ORDER BY 1, 2",
            "SELECT x.a, y.a FROM t x JOIN t y ON +x.b = y.a ORDER BY 1, 2",
            "SELECT x.a, y.a FROM t x JOIN t y ON x.b = y.a ORDER BY 1, 2",
            "SELECT x.a, y.a FROM t x JOIN t y WHERE +x.b = y.a ORDER BY 1, 2",
            "SELECT a FROM t WHERE +a < '2'",
            "SELECT a FROM t WHERE a < '2'",
            "SELECT a FROM t WHERE a < +'2'",
            "SELECT a FROM t WHERE '2' > +a",
            "SELECT a FROM t WHERE a BETWEEN '1' AND '2'",
            "SELECT a FROM t WHERE +a BETWEEN '1' AND '2'",
            "SELECT a FROM t WHERE a BETWEEN +'1' AND 2",
            "SELECT CASE +a WHEN '2' THEN 'y' ELSE 'n' END FROM t",
            "SELECT CASE a WHEN '2' THEN 'y' ELSE 'n' END FROM t",
            "SELECT CASE WHEN +a = '2' THEN 'y' ELSE 'n' END FROM t",
            "SELECT CASE '2' WHEN +a THEN 'y' ELSE 'n' END FROM t",
            "SELECT a FROM t WHERE +b = '10'",
            "SELECT a FROM t WHERE +b = 10",
            "SELECT a FROM t WHERE +a",
            "SELECT a FROM t WHERE -+a = -2 AND ~+a = -3 OR +a + 0 = 2",
            "SELECT a FROM t WHERE a || +b = '110'",
            "SELECT a FROM t WHERE +a IS '2'",
            "SELECT a FROM t WHERE a IS '2'",
            "SELECT a FROM t WHERE +a IN ('2')",
            "SELECT a FROM t WHERE a IN ('2')",
            "SELECT +'1' = 1, +1 = '1', 1 = +'1', +'1' < 1",
            "SELECT a FROM t WHERE +a LIKE '2%' OR a LIKE '1%'",
            "SELECT a FROM t WHERE +rowid = '1'",
            "SELECT a FROM t WHERE rowid = '1'",
            "SELECT a FROM t WHERE +t.rowid = '2'",
            "SELECT a FROM t WHERE +rowid = 1",
            "SELECT +a, count(*) FROM t GROUP BY +a",
            "SELECT a, count(*) FROM t GROUP BY a HAVING +a = '2'",
            "SELECT a, count(*) FROM t GROUP BY a HAVING +a = 2",
            "SELECT max(+a), min(+b), sum(+a), count(+a) FROM t",
            "SELECT group_concat(+a), group_concat(+b, '-') FROM t",
        ],
    );
}

#[test]
fn a_sign_before_a_name_in_order_by_and_group_by() {
    let (_dir, db) = db("plus_order");
    same(
        &db,
        &[
            "SELECT a FROM t ORDER BY +a",
            "SELECT a FROM t ORDER BY +a DESC, b",
            "SELECT a FROM t ORDER BY +t.a",
            "SELECT a FROM t ORDER BY +rowid DESC",
            "SELECT a FROM t ORDER BY -+a",
            "SELECT a FROM t ORDER BY +1",
            "SELECT a, b FROM t ORDER BY +2, 1",
            "SELECT b AS q FROM t ORDER BY +q",
            "SELECT b AS q FROM t ORDER BY +q DESC",
            "SELECT b AS q FROM t ORDER BY (+q)",
            "SELECT b AS q FROM t ORDER BY +(q)",
            "SELECT a AS b, b AS a FROM t ORDER BY +a, +b",
            "SELECT a FROM t ORDER BY +(SELECT 1), a",
            "SELECT a FROM t GROUP BY +a",
            "SELECT a FROM t GROUP BY +t.a",
            "SELECT a FROM t GROUP BY +1",
            "SELECT a AS q FROM t GROUP BY +q",
            "SELECT a AS q, count(*) FROM t GROUP BY +q",
            "SELECT a AS q, count(*) FROM t GROUP BY q HAVING +q > 1",
            "SELECT a AS q, count(*) FROM t GROUP BY a HAVING +q > 1",
            "SELECT +a FROM t UNION SELECT +b FROM t ORDER BY +a",
            "SELECT +a FROM t UNION SELECT +b FROM t ORDER BY (+a)",
            "SELECT +a FROM t UNION SELECT +b FROM t ORDER BY +t.a",
            "SELECT +a FROM t UNION SELECT +b FROM t ORDER BY +b",
            "SELECT a FROM t UNION SELECT b FROM t ORDER BY (a)",
            "SELECT a FROM t UNION SELECT b FROM t ORDER BY +1",
            "SELECT a FROM t WHERE EXISTS (SELECT 1 FROM t ORDER BY +a)",
            "SELECT a FROM t WHERE EXISTS (SELECT a AS q FROM t ORDER BY +q)",
            "SELECT a FROM t WHERE EXISTS (SELECT a AS q FROM t GROUP BY +q)",
        ],
    );
    for sql in [
        "SELECT a FROM t UNION SELECT b FROM t ORDER BY +a",
        "SELECT a AS z FROM t UNION SELECT b FROM t ORDER BY +z",
        "SELECT * FROM t UNION SELECT * FROM t ORDER BY +a",
        "SELECT +a FROM t UNION SELECT +b FROM t ORDER BY +(a + 1)",
        "SELECT +CAST(a AS INT) FROM t UNION SELECT b FROM t ORDER BY +a",
        "SELECT a FROM t UNION SELECT b FROM t ORDER BY +CAST(a AS INT)",
    ] {
        crate::differential::same_error(&db, sql);
    }
}

#[test]
fn the_name_of_a_signed_column() {
    let (_dir, db) = db("plus_names");
    for sql in [
        "SELECT +a, +b, +t.a, (+a), +(a), +rowid, a, t.a, (a), -a, +1, +'x' FROM t",
        "SELECT * FROM (SELECT +a FROM t)",
        "SELECT +a AS q, a AS r FROM t",
        "SELECT pa, pb FROM v",
        "SELECT + a, +   b FROM t",
    ] {
        same_names(&db, sql);
    }
}

/// A result column with no affinity is not a column with the affinity BLOB:
/// it compares as text with a text column.
#[test]
fn a_result_column_keeps_its_missing_affinity() {
    let (_dir, db) = db("plus_result");
    let mut queries = Vec::new();
    for value in [
        "a",
        "+a",
        "a + 0",
        "a || ''",
        "CAST(a AS TEXT)",
        "(SELECT a)",
    ] {
        for from in ["ti", "tt", "tb"] {
            for (with, part) in [
                ("", format!("(SELECT {value} AS p FROM {from}) AS s")),
                (
                    &*format!("WITH s(p) AS (SELECT {value} FROM {from}) "),
                    "s".to_string(),
                ),
            ] {
                for other in ["ti", "tt", "tr", "tn", "tb"] {
                    queries.push(format!(
                        "{with}SELECT p, typeof(p), o.a FROM {part} JOIN {other} AS o \
                         ON p = o.a ORDER BY 1, 2, 3"
                    ));
                    queries.push(format!(
                        "{with}SELECT p FROM {part} WHERE p IN (SELECT a FROM {other}) ORDER BY 1"
                    ));
                    queries.push(format!(
                        "{with}SELECT p, (SELECT count(*) FROM {other} AS o WHERE o.a = p), \
                         (SELECT count(*) FROM {other} AS o WHERE o.a BETWEEN p AND p) \
                         FROM {part} ORDER BY 1"
                    ));
                }
            }
        }
    }
    same_all(&db, &queries);
}
