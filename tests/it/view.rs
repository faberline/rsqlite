//! `CREATE VIEW`, `DROP VIEW` and a `SELECT` from a view, compared with the
//! reference program. Each test has two files (see `write::Twins`).

use crate::differential::{same, same_error, same_names};
use crate::reference::{self, TempDir};
use crate::write::Twins;

/// The base tables, with a NULL and a repeated value.
const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER, s TEXT); \
    INSERT INTO t(n, s) VALUES (10, 'x'), (20, 'y'), (20, 'z'), (NULL, 'w'), (5, 'v'); \
    CREATE TABLE u(tid INTEGER, w TEXT); \
    INSERT INTO u VALUES (1, 'p'), (1, 'q'), (3, 'r'), (NULL, 's');";

#[test]
fn a_view_made_by_rsqlite_is_read_by_both() {
    let twins = Twins::new("view-make", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT id, n, s FROM t WHERE n > 5"));
    // The view exists, so `IF NOT EXISTS` accepts it and changes nothing.
    assert!(twins.step("CREATE VIEW IF NOT EXISTS v AS SELECT 1"));
    // The row of the view in `sqlite_schema` is the row of the reference.
    twins.compare(&["t", "u"]);
    same(
        &twins.ours,
        &[
            "SELECT * FROM v ORDER BY id",
            "SELECT id, s FROM v WHERE n = 20 ORDER BY id",
            "SELECT count(*) FROM v",
            "SELECT v.s FROM v ORDER BY v.id DESC LIMIT 2",
        ],
    );
}

#[test]
fn a_view_made_by_the_reference_is_read_by_rsqlite() {
    let dir = TempDir::new("view-ref");
    let db = dir.file("ref.db");
    reference::exec(
        &db,
        &format!(
            "{SETUP} CREATE VIEW v AS SELECT id, n FROM t; \
             CREATE VIEW names(a, b) AS SELECT s, n FROM t WHERE s <> 'w';"
        ),
    )
    .unwrap();
    same(
        &db,
        &[
            "SELECT * FROM v ORDER BY id",
            "SELECT a, b FROM names ORDER BY a",
            "SELECT * FROM names ORDER BY b, a",
        ],
    );
    same_names(&db, "SELECT * FROM names");
}

#[test]
fn a_view_has_the_names_of_its_column_list() {
    let twins = Twins::new("view-names", SETUP);
    assert!(twins.step("CREATE VIEW k(first, second) AS SELECT n, s FROM t"));
    same_names(&twins.ours, "SELECT * FROM k");
    same(
        &twins.ours,
        &["SELECT second, first FROM k ORDER BY first, second"],
    );
}

#[test]
fn a_view_over_a_view() {
    let twins = Twins::new("view-chain", SETUP);
    assert!(twins.step("CREATE VIEW v1 AS SELECT id, n, s FROM t WHERE n IS NOT NULL"));
    assert!(twins.step("CREATE VIEW v2 AS SELECT s, n * 2 AS dbl FROM v1 WHERE n >= 10"));
    same(
        &twins.ours,
        &[
            "SELECT * FROM v2 ORDER BY s",
            "SELECT dbl FROM v2 ORDER BY dbl DESC",
        ],
    );
}

#[test]
fn a_view_in_a_join_and_with_an_alias() {
    let twins = Twins::new("view-join", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT id, n, s FROM t WHERE n > 5"));
    same(
        &twins.ours,
        &[
            "SELECT v.s, u.w FROM v JOIN u ON u.tid = v.id ORDER BY v.s, u.w",
            "SELECT a.s FROM v AS a, v AS b WHERE a.id = b.id ORDER BY a.s",
            "SELECT t.s, v.n FROM t LEFT JOIN v ON t.id = v.id ORDER BY t.id",
        ],
    );
}

#[test]
fn a_view_with_distinct_and_an_aggregate() {
    let twins = Twins::new("view-distinct", SETUP);
    assert!(twins.step("CREATE VIEW d AS SELECT DISTINCT n FROM t"));
    assert!(twins.step("CREATE VIEW cnt AS SELECT count(*) AS c, max(n) AS m FROM t"));
    same(
        &twins.ours,
        &["SELECT * FROM d ORDER BY n", "SELECT * FROM cnt"],
    );
}

#[test]
fn drop_view() {
    let twins = Twins::new("view-drop", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT 1"));
    assert!(twins.step("DROP VIEW v"));
    assert!(!twins.step("DROP VIEW v"), "no such view");
    assert!(twins.step("DROP VIEW IF EXISTS v"));
    assert!(!twins.step("DROP VIEW t"), "a table is not a view");
    assert!(twins.step("CREATE VIEW v AS SELECT 1"));
    assert!(!twins.step("DROP TABLE v"), "a view is not a table");
    same_error(&twins.ours, "SELECT * FROM nosuch");
    twins.compare(&["t", "u"]);
}

#[test]
fn a_dropped_view_is_gone() {
    let twins = Twins::new("view-gone", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT 1; DROP VIEW v"));
    same_error(&twins.ours, "SELECT * FROM v");
    twins.compare(&["t", "u"]);
}

#[test]
fn a_name_that_is_both_a_table_and_a_view_is_refused() {
    let twins = Twins::new("view-clash", SETUP);
    assert!(!twins.step("CREATE VIEW t AS SELECT 1"));
    assert!(twins.step("CREATE VIEW v AS SELECT 1"));
    assert!(!twins.step("CREATE TABLE v(a)"));
    assert!(!twins.step("CREATE VIEW v AS SELECT 2"));
    assert!(twins.step("CREATE INDEX ix ON t(n)"));
    assert!(!twins.step("CREATE VIEW ix AS SELECT 1"));
    twins.compare(&["t", "u"]);
}

#[test]
fn a_change_of_a_view_is_refused() {
    let twins = Twins::new("view-change", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT id, n FROM t"));
    assert!(!twins.step("INSERT INTO v VALUES (9, 9)"));
    assert!(!twins.step("UPDATE v SET n = 1"));
    assert!(!twins.step("DELETE FROM v"));
    twins.compare(&["t", "u"]);
}

#[test]
fn a_view_with_a_wrong_column_count_is_an_error_when_it_is_read() {
    let twins = Twins::new("view-columns", SETUP);
    assert!(twins.step("CREATE VIEW bad(a) AS SELECT n, s FROM t"));
    same_error(&twins.ours, "SELECT * FROM bad");
}

#[test]
fn a_view_of_a_missing_table_is_an_error_when_it_is_read() {
    let twins = Twins::new("view-missing", SETUP);
    assert!(twins.step("CREATE VIEW m AS SELECT * FROM nosuch"));
    same_error(&twins.ours, "SELECT * FROM m");
}

#[test]
fn a_view_that_names_itself_is_circular() {
    let twins = Twins::new("view-circular", SETUP);
    assert!(twins.step("CREATE VIEW c AS SELECT * FROM c"));
    same_error(&twins.ours, "SELECT * FROM c");
    assert!(twins.step("CREATE VIEW c1 AS SELECT * FROM c2"));
    assert!(twins.step("CREATE VIEW c2 AS SELECT * FROM c1"));
    same_error(&twins.ours, "SELECT * FROM c1");
}

#[test]
fn a_view_reads_the_table_when_it_is_queried() {
    let twins = Twins::new("view-live", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT id, n, s FROM t"));
    assert!(twins.step("INSERT INTO t(n, s) VALUES (99, 'new')"));
    same(&twins.ours, &["SELECT * FROM v ORDER BY id"]);
    twins.compare(&["t", "u"]);
}
