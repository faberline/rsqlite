//! The limits of the depth of a statement, compared with the reference
//! program. Below the limits the two programs give the same rows. rsqlite
//! has smaller limits than the reference program (see "Known differences" in
//! the README): at its limit rsqlite gives the error of the reference
//! program, and the reference program gives it at a larger depth.

use crate::differential::rsqlite_rows;
use crate::reference;
use crate::write::Twins;

const SETUP: &str = "CREATE TABLE t(a, b); INSERT INTO t VALUES(1, 'x'), (2, 'y'), (3, NULL);";

/// Run `test` on a thread with a large stack: a debug build of rsqlite uses
/// much stack for each level of an expression.
fn on_a_large_stack(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

/// `open`, `count` times, then `middle`, then `close`, `count` times.
fn nest(open: &str, middle: &str, close: &str, count: usize) -> String {
    format!("{}{middle}{}", open.repeat(count), close.repeat(count))
}

/// The two programs give the same rows for `sql`.
fn same(twins: &Twins, sql: &str) {
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want, "{}", &sql[..sql.len().min(60)]);
}

/// rsqlite refuses `sql` with `message`. The reference program gives
/// `theirs`: the same message at a larger depth, or rows.
fn refused(twins: &Twins, sql: &str, message: &str, theirs: Option<&str>) {
    let got = rsqlite_rows(&twins.ours, sql).unwrap_err();
    assert_eq!(got, message, "{}", &sql[..sql.len().min(60)]);
    let want = reference::query(&twins.theirs, sql);
    match theirs {
        Some(theirs) => assert!(want.unwrap_err().contains(theirs)),
        None => assert!(want.is_ok(), "{want:?}"),
    }
}

#[test]
fn the_deepest_nesting_gives_the_rows_of_the_reference() {
    on_a_large_stack(|| {
        let twins = Twins::new("depth_nesting", SETUP);
        for sql in [
            format!("SELECT {} FROM t", nest("(", "a", ")", 99)),
            format!("SELECT {} FROM t", nest("abs(", "a - 5", ")", 99)),
            format!("SELECT {} FROM t", nest("a + (", "a", ")", 99)),
            format!("SELECT {} FROM t", nest("CAST(", "b", " AS TEXT)", 99)),
            format!(
                "SELECT {} FROM t",
                nest("CASE WHEN a THEN ", "b", " END", 99)
            ),
            format!("SELECT {} FROM t", nest("a IN (", "a", ")", 99)),
            format!("SELECT {} FROM t", nest("(SELECT ", "a", ")", 43)),
            format!(
                "SELECT a FROM t WHERE {} ORDER BY a",
                nest("(", "a > 1", ")", 99)
            ),
            format!(
                "SELECT * FROM {} ORDER BY 1",
                nest("(SELECT * FROM ", "t", ")", 98)
            ),
        ] {
            same(&twins, &sql);
        }
    });
}

#[test]
fn the_tallest_expression_gives_the_rows_of_the_reference() {
    on_a_large_stack(|| {
        let twins = Twins::new("depth_height", SETUP);
        for sql in [
            format!("SELECT {}a FROM t", "NOT ".repeat(499)),
            format!("SELECT {}a FROM t", "- ".repeat(499)),
            format!("SELECT {}a FROM t", "~".repeat(499)),
            format!("SELECT a{} FROM t", " + a".repeat(499)),
            format!("SELECT a{} FROM t", " * 1".repeat(499)),
            format!("SELECT b{} FROM t", " || 'z'".repeat(499)),
            format!("SELECT a{} FROM t", " AND a".repeat(499)),
            format!("SELECT a{} FROM t", " OR b".repeat(499)),
            format!("SELECT a{} FROM t", " = 1".repeat(499)),
            format!("SELECT a{} FROM t", " < 2".repeat(499)),
            format!("SELECT a{} FROM t", " | 4".repeat(499)),
            format!("SELECT b{} FROM t", " ISNULL".repeat(499)),
            format!(
                "SELECT a FROM t WHERE a{} > 400 ORDER BY a",
                " + 1".repeat(498)
            ),
        ] {
            same(&twins, &sql);
        }
    });
}

#[test]
fn a_statement_over_a_limit_gives_the_error_of_the_reference() {
    on_a_large_stack(|| {
        let twins = Twins::new("depth_refused", SETUP);
        let recursion = "Recursion limit";
        let too_large = "Expression tree is too large (maximum depth 500)";
        // The reference program accepts these.
        refused(
            &twins,
            &format!("SELECT {}", nest("(", "1", ")", 100)),
            recursion,
            None,
        );
        refused(
            &twins,
            &format!("SELECT 1{}", " + 1".repeat(500)),
            too_large,
            None,
        );
        refused(
            &twins,
            &format!("SELECT {}1", "NOT ".repeat(500)),
            too_large,
            None,
        );
        // The reference program refuses these too.
        let theirs = Some("Expression tree is too large (maximum depth 1000)");
        refused(
            &twins,
            &format!("SELECT 1{}", " + 1".repeat(1000)),
            too_large,
            theirs,
        );
        refused(
            &twins,
            &format!("SELECT {}1", "NOT ".repeat(1000)),
            too_large,
            theirs,
        );
        // The reference program counts more height for a subquery in an
        // expression: it refuses 44 levels, and rsqlite refuses 50.
        let subqueries = |count| format!("SELECT {}", nest("(SELECT ", "1", ")", count));
        assert!(reference::query(&twins.theirs, &subqueries(44)).is_err());
        assert!(rsqlite_rows(&twins.ours, &subqueries(49)).is_ok());
        refused(&twins, &subqueries(50), recursion, theirs);
        let deep = format!("SELECT {}", nest("(", "1", ")", 2494));
        refused(&twins, &deep, recursion, Some(recursion));
        // A statement that fails changes nothing, and the next one runs.
        let update = format!("UPDATE t SET a = {}", nest("(", "a + 1", ")", 100));
        assert_eq!(
            crate::write::run(&twins.ours, &update)
                .unwrap_err()
                .to_string(),
            recursion
        );
        assert!(twins.step(&format!("UPDATE t SET a = {}", nest("(", "a + 1", ")", 99))));
        twins.compare(&["t"]);
    });
}
