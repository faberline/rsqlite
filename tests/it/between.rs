//! `BETWEEN`, compared with the reference program: its value runs one time,
//! a condition stops at the first bound that decides, and a chain of
//! `BETWEEN` does not make the statement larger than its text.

use crate::differential::rsqlite_rows;
use crate::reference;
use crate::write::Twins;

const SETUP: &str = "CREATE TABLE t(a INTEGER, b TEXT, c); \
    INSERT INTO t VALUES(1, '1', 1), (2, '10', '2'), (3, NULL, NULL), (NULL, '3', 2.5);";

/// The two programs give the same rows, or both refuse `sql`.
fn same(twins: &Twins, sql: &str) {
    let want = reference::query(&twins.theirs, sql);
    let got = rsqlite_rows(&twins.ours, sql);
    match want {
        Ok(want) => assert_eq!(got.unwrap(), want, "{sql}"),
        Err(want) => {
            let got = got.expect_err(sql);
            assert!(want.contains(&got), "{sql}: {got} / {want}");
        }
    }
}

#[test]
fn the_rows_are_the_rows_of_the_reference() {
    let twins = Twins::new("between_rows", SETUP);
    let bounds = ["NULL", "1", "2", "'2'", "'10'", "2.5", "a", "b", "c"];
    for value in ["a", "b", "c", "2", "'2'", "a + 0", "CAST(a AS TEXT)"] {
        for low in bounds {
            for high in ["NULL", "2", "'3'", "a", "b"] {
                let (is, not) = (
                    format!("{value} BETWEEN {low} AND {high}"),
                    format!("{value} NOT BETWEEN {low} AND {high}"),
                );
                same(&twins, &format!("SELECT {is}, {not}, NOT {is} FROM t"));
                same(&twins, &format!("SELECT rowid FROM t WHERE {is}"));
                same(&twins, &format!("SELECT rowid FROM t WHERE {not}"));
                same(&twins, &format!("SELECT rowid FROM t WHERE NOT ({not})"));
            }
        }
    }
}

#[test]
fn a_condition_stops_at_the_first_bound_that_decides() {
    let twins = Twins::new("between_stops", SETUP);
    // `abs` of the smallest integer is an error: only the row with a = 1 has
    // it.
    let fails = "abs(-9223372036854775807 - a)";
    for range in [
        format!("a BETWEEN 2 AND {fails}"),
        format!("a BETWEEN 1 AND {fails}"),
        format!("a BETWEEN NULL AND {fails}"),
        format!("a NOT BETWEEN 2 AND {fails}"),
        format!("a NOT BETWEEN 1 AND {fails}"),
        format!("a NOT BETWEEN NULL AND {fails}"),
        format!("a BETWEEN {fails} AND 0"),
        format!("{fails} BETWEEN 2 AND 1"),
    ] {
        same(&twins, &format!("SELECT rowid FROM t WHERE {range}"));
        same(&twins, &format!("SELECT rowid FROM t WHERE NOT ({range})"));
        same(
            &twins,
            &format!("SELECT CASE WHEN {range} THEN 1 ELSE 2 END FROM t"),
        );
        same(
            &twins,
            &format!("SELECT rowid FROM t WHERE a = 1 OR {range}"),
        );
    }
}

#[test]
fn each_part_can_hold_a_subquery_an_alias_or_an_aggregate() {
    let twins = Twins::new("between_parts", SETUP);
    for sql in [
        "SELECT (SELECT max(a) FROM t) BETWEEN 1 AND 3",
        "SELECT a BETWEEN (SELECT min(a) FROM t) AND (SELECT 2) FROM t",
        "SELECT a FROM t WHERE a BETWEEN (SELECT x.a FROM t AS x WHERE x.a = t.a) AND 2",
        "SELECT (SELECT 1, 2) BETWEEN 1 AND 3",
        "SELECT a + 1 AS n, count(*) FROM t GROUP BY n HAVING n BETWEEN 2 AND 3",
        "SELECT sum(a) BETWEEN min(a) AND max(a) * 9 FROM t",
        "SELECT 1 BETWEEN sum(a) AND 9, 1 BETWEEN 0 AND count(*) FROM t",
        "SELECT b FROM t GROUP BY b HAVING max(a) BETWEEN 1 AND 2 ORDER BY b",
        "SELECT count(*) FROM t GROUP BY sum(a) BETWEEN 1 AND 2",
        "SELECT sum(a) BETWEEN 1 AND 2 FROM t GROUP BY 1",
        "SELECT 1 BETWEEN sum(a) AND 2 FROM t GROUP BY 1",
        "SELECT 1 BETWEEN 1 AND sum(a) FROM t GROUP BY 1",
        "SELECT a BETWEEN 1 AND 2, count(*) FROM t GROUP BY 1",
        "SELECT count(*) FROM t WHERE 1 BETWEEN 2 AND 3",
    ] {
        same(&twins, sql);
    }
}

#[test]
fn a_trigger_reads_its_rows_in_each_part() {
    let setup = "CREATE TABLE t(a, b); CREATE TABLE log(x); \
        CREATE TRIGGER r AFTER INSERT ON t WHEN new.a BETWEEN 1 AND new.b BEGIN \
        INSERT INTO log VALUES(new.a), (5 BETWEEN new.a AND new.b); END;";
    let twins = Twins::new("between_trigger", setup);
    twins.step("INSERT INTO t VALUES(1, 9), (2, 1), (0, 5), (3, 3), (NULL, 4)");
    twins.compare(&["t", "log"]);
}

#[test]
fn a_long_chain_gives_its_rows() {
    let twins = Twins::new("between_chain", SETUP);
    for count in [2, 3, 30, 99] {
        let (is, not) = (" BETWEEN 0 AND 2", " NOT BETWEEN 1 AND b");
        for link in [is, not] {
            same(&twins, &format!("SELECT a{} FROM t", link.repeat(count)));
            same(
                &twins,
                &format!("SELECT a FROM t WHERE a{}", link.repeat(count)),
            );
        }
        let (open, close) = ("(".repeat(count - 1), format!("{is})").repeat(count - 1));
        same(&twins, &format!("SELECT {open}a{close}{is} FROM t"));
    }
}
