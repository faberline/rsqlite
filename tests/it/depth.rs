//! The limits of the depth of a statement, compared with the reference
//! program. Below the limits the two programs give the same rows. rsqlite
//! has smaller limits than the reference program (see "Known differences" in
//! the README): at its limit rsqlite gives the error of the reference
//! program, and the reference program gives it at a larger depth.

use crate::differential::rsqlite_rows;
use crate::reference::{self, Val};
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

// The chains of views, common tables and triggers. The parser cannot see
// them, because each view and each trigger is a text of its own: the
// executor counts the levels. The values are `MAX_LEVELS` and
// `MAX_TRIGGER_LEVELS` of the executor. The reference program accepts 999
// levels of views and 1000 levels of triggers (see "Known differences" in
// the README), so below the limits the two programs give the same rows, and
// over them only rsqlite gives an error.

const LEVELS: usize = 100;
const TRIGGER_LEVELS: usize = 100;
const TOO_DEEP: &str = "VIEWs and/or subqueries nested too deep";
const TRIGGERS_TOO_DEEP: &str = "triggers nested too deep";
const TOO_LARGE: &str = "Expression tree is too large (maximum depth 500)";

/// Run `test` on a thread with the stack of 8 MiB, the stack of the main
/// thread of a program: a chain at the limit must fit in it, also in a debug
/// build.
fn on_the_stack_of_a_program(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

const TABLE: &str = "CREATE TABLE t(a); INSERT INTO t VALUES(1);\n";

/// `count` views, each one reads the one before it, and a query of the last.
fn views(count: usize) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        setup += &format!("CREATE VIEW v{i} AS SELECT a FROM v{};\n", i - 1);
    }
    (setup, format!("SELECT a FROM v{}", count - 1))
}

/// The same with a join in each view.
fn joined_views(count: usize) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        let from = format!("v{} JOIN t ON 1", i - 1);
        setup += &format!("CREATE VIEW v{i} AS SELECT v{}.a FROM {from};\n", i - 1);
    }
    (setup, format!("SELECT a FROM v{}", count - 1))
}

/// Each view reads the one before it in a subquery of an expression.
fn scalar_views(count: usize) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        let from = format!("(SELECT a FROM v{})", i - 1);
        setup += &format!("CREATE VIEW v{i} AS SELECT {from} AS a;\n");
    }
    (setup, format!("SELECT a FROM v{}", count - 1))
}

/// A view that has a subquery in `FROM`, a join, `GROUP BY`, `ORDER BY`,
/// `UNION` and a subquery in `WHERE` for each level, where `pad` is the
/// text that makes the expression with that subquery taller. Each view is
/// four levels.
fn mixed_views(count: usize, pad: &str) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        let inner = "SELECT x.a AS a FROM t AS x JOIN t AS y ON 1";
        let before = format!("v{}", i - 1);
        setup += &format!(
            "CREATE VIEW v{i} AS SELECT a FROM ({inner} WHERE x.a = (SELECT a FROM {before}){pad} \
             GROUP BY x.a ORDER BY x.a) UNION SELECT a FROM t;\n"
        );
    }
    (setup, format!("SELECT a FROM v{}", count - 1))
}

/// `count` common tables, each one reads the one before it.
fn common_tables(count: usize) -> (String, String) {
    let mut parts = vec!["c0 AS (SELECT 1 AS a)".to_string()];
    for i in 1..count {
        parts.push(format!("c{i} AS (SELECT a FROM c{})", i - 1));
    }
    let sql = format!("WITH {} SELECT a FROM c{}", parts.join(", "), count - 1);
    (String::new(), sql)
}

/// The same, with a compound `SELECT` in each common table.
fn compound_tables(count: usize) -> (String, String) {
    let mut parts = vec!["c0 AS (SELECT 1 AS a)".to_string()];
    for i in 1..count {
        let query = format!("SELECT a FROM c{} UNION ALL SELECT 1 WHERE 0", i - 1);
        parts.push(format!("c{i} AS ({query})"));
    }
    let sql = format!("WITH {} SELECT a FROM c{}", parts.join(", "), count - 1);
    (String::new(), sql)
}

/// The query of a chain of `count` levels gives its rows as the reference
/// program does, and the query of `count + 1` levels gives the error. The
/// reference program refuses neither.
fn at_the_limit(name: &str, chain: fn(usize) -> (String, String), limit: usize) {
    let (setup, sql) = chain(limit);
    let twins = Twins::new(name, &setup);
    same(&twins, &sql);
    // The same database file has the longer chain too: the views are
    // created, and only the query is refused.
    let (more_setup, more_sql) = chain(limit + 1);
    let twins = Twins::new(&format!("{name}_over"), &more_setup);
    refused(&twins, &more_sql, TOO_DEEP, None);
}

#[test]
fn a_chain_of_views_has_a_limit() {
    on_the_stack_of_a_program(|| {
        at_the_limit("depth_views", views, LEVELS);
        // The reference program has at most 64 tables in a join, so a chain
        // of 100 joins is for rsqlite only. A shorter chain is the same.
        let (setup, sql) = joined_views(60);
        same(&Twins::new("depth_joined", &setup), &sql);
        for (count, name) in [
            (LEVELS, "depth_joined_limit"),
            (LEVELS + 1, "depth_joined_over"),
        ] {
            let (setup, sql) = joined_views(count);
            let twins = Twins::new(name, "");
            let mut db = rsqlite::Database::open(&twins.ours).unwrap();
            db.query(&setup).unwrap();
            match count {
                LEVELS => assert_eq!(db.query(&sql).unwrap().rows.len(), 1),
                _ => assert_eq!(db.query(&sql).unwrap_err().to_string(), TOO_DEEP),
            }
        }
    });
}

#[test]
fn a_chain_of_views_in_subqueries_has_a_limit() {
    on_the_stack_of_a_program(|| {
        // Each view is two levels: its query and its subquery.
        at_the_limit("depth_scalar", scalar_views, LEVELS / 2);
    });
}

#[test]
fn a_chain_of_common_tables_has_a_limit() {
    on_the_stack_of_a_program(|| {
        at_the_limit("depth_ctes", common_tables, LEVELS);
        at_the_limit("depth_compound_ctes", compound_tables, LEVELS);
    });
}

#[test]
fn views_with_every_kind_of_query_have_a_limit() {
    on_the_stack_of_a_program(|| {
        // Each view is 3 levels: the view, its subquery in `FROM` and its
        // subquery in `WHERE`. The compound is no level. The first view
        // has one level.
        at_the_limit("depth_mixed", |n| mixed_views(n, ""), LEVELS / 3 + 1);
    });
}

#[test]
fn a_chain_of_5000_gives_the_error_and_no_overflow() {
    on_the_stack_of_a_program(|| {
        for (name, chain) in [
            ("views", views as fn(usize) -> (String, String)),
            ("joined", joined_views),
            ("scalar", scalar_views),
            ("ctes", common_tables),
            ("compound", compound_tables),
        ] {
            let (setup, sql) = chain(5000);
            let twins = Twins::new(&format!("depth_5000_{name}"), &setup);
            refused(&twins, &sql, TOO_DEEP, Some("nested too deep"));
        }
    });
}

/// The query of `views` with the text `pad` in the expression of each view
/// that has a subquery: each level makes the way to the subquery
/// `pad_height` nodes longer.
fn tall_views(count: usize, pad_height: usize) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..=count {
        let pad = " + 0".repeat(pad_height - 1);
        let from = format!("(SELECT a FROM v{})", i - 1);
        setup += &format!("CREATE VIEW v{i} AS SELECT {from}{pad} AS a;\n");
    }
    (setup, format!("SELECT a FROM v{count}"))
}

#[test]
fn the_heights_of_the_expressions_of_the_levels_add_up() {
    on_the_stack_of_a_program(|| {
        // 25 views whose way to the subquery is 20 nodes: the sum is 500.
        let (setup, sql) = tall_views(25, 20);
        let twins = Twins::new("depth_sum", &setup);
        same(&twins, &sql);
        // One node more in each level, or one level more: over 500.
        let (setup, sql) = tall_views(25, 21);
        let twins = Twins::new("depth_sum_over", &setup);
        refused(&twins, &sql, TOO_LARGE, None);
        let (setup, sql) = tall_views(26, 20);
        let twins = Twins::new("depth_sum_levels", &setup);
        refused(&twins, &sql, TOO_LARGE, None);
        // The tallest expression of the parser is the same limit for one
        // level, and a view is parsed alone.
        let (setup, sql) = tall_views(1, 499);
        let twins = Twins::new("depth_sum_one", &setup);
        same(&twins, &sql);
        let (setup, sql) = tall_views(1, 500);
        let twins = Twins::new("depth_sum_one_over", &setup);
        refused(&twins, &sql, TOO_LARGE, None);
    });
}

#[test]
fn views_with_every_kind_of_query_and_tall_expressions_fit_in_the_stack() {
    on_the_stack_of_a_program(|| {
        // 25 views of four levels, each with a way of 19 nodes to its
        // subquery (the sum 475), and the expression of 450 nodes at the
        // bottom.
        let pad = " + 0".repeat(17);
        let (mut setup, sql) = mixed_views(25, &pad);
        let bottom = format!("a{}", " + 0".repeat(450));
        setup = setup.replace(
            "CREATE VIEW v0 AS SELECT a FROM t;",
            &format!("CREATE VIEW v0 AS SELECT {bottom} AS a FROM t;"),
        );
        let twins = Twins::new("depth_mixed_tall", &setup);
        same(&twins, &sql);
    });
}

#[test]
fn a_correlated_subquery_in_a_chain_has_the_same_limits() {
    on_the_stack_of_a_program(|| {
        // The subquery reads a column of the row of its query, so it runs
        // again for each row. A short chain only: each level runs twice.
        let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
        for i in 1..12 {
            setup += &format!(
                "CREATE VIEW v{i} AS SELECT (SELECT a FROM v{} WHERE v{}.a = t.a) AS a FROM t;\n",
                i - 1,
                i - 1
            );
        }
        let twins = Twins::new("depth_correlated", &setup);
        same(&twins, "SELECT a FROM v11");
    });
}

/// `count` tables and `count` triggers: an `INSERT` into a table gives an
/// `INSERT` into the next one. `event` is `INSERT`, `UPDATE` or `DELETE`,
/// `time` is `BEFORE` or `AFTER`. The table with the number `count` has the
/// last program: `last`.
fn trigger_chain(count: usize, event: &str, time: &str, last: &str) -> String {
    let mut setup = String::new();
    for i in 0..=count {
        setup += &format!("CREATE TABLE t{i}(a);\nINSERT INTO t{i} VALUES(1);\n");
    }
    for table in 0..count {
        let body = match event {
            "INSERT" => format!("INSERT INTO t{} VALUES(new.a)", table + 1),
            "UPDATE" => format!("UPDATE t{} SET a = new.a + 1", table + 1),
            _ => format!("DELETE FROM t{}", table + 1),
        };
        setup +=
            &format!("CREATE TRIGGER g{table} {time} {event} ON t{table} BEGIN {body}; END;\n");
    }
    if !last.is_empty() {
        let table = count;
        setup += &format!("CREATE TRIGGER gl {time} {event} ON t{table} BEGIN {last}; END;\n");
    }
    setup
}

/// The statement that starts a chain, and a query of its last table.
fn start(event: &str, count: usize) -> (String, String) {
    let (change, rows) = match event {
        "INSERT" => (
            "INSERT INTO t0 VALUES(1)",
            format!("SELECT count(*) FROM t{count}"),
        ),
        "UPDATE" => ("UPDATE t0 SET a = 5", format!("SELECT a FROM t{count}")),
        _ => ("DELETE FROM t0", format!("SELECT count(*) FROM t{count}")),
    };
    (change.to_string(), rows)
}

/// The files of a chain of `levels` triggers, with a row in each table.
fn trigger_chain_twins(name: &str, event: &str, time: &str, levels: usize) -> Twins {
    Twins::new(name, &trigger_chain(levels, event, time, ""))
}

#[test]
fn a_chain_of_triggers_has_a_limit() {
    on_the_stack_of_a_program(|| {
        for (event, time) in [
            ("INSERT", "AFTER"),
            ("INSERT", "BEFORE"),
            ("UPDATE", "AFTER"),
            ("DELETE", "AFTER"),
        ] {
            let name = format!("depth_triggers_{event}_{time}").to_lowercase();
            let twins = trigger_chain_twins(&name, event, time, TRIGGER_LEVELS);
            let (change, rows) = start(event, TRIGGER_LEVELS);
            assert!(twins.step(&change), "{event} {time}");
            twins.compare(&[&format!("t{TRIGGER_LEVELS}")]);
            assert_eq!(
                rsqlite_rows(&twins.ours, &rows).unwrap(),
                reference::query(&twins.theirs, &rows).unwrap()
            );
            // One trigger more: the reference program accepts it.
            let over = TRIGGER_LEVELS + 1;
            let name = format!("{name}_over");
            let twins = trigger_chain_twins(&name, event, time, over);
            let (change, _) = start(event, over);
            let got = crate::write::run(&twins.ours, &change).unwrap_err();
            assert_eq!(got.to_string(), TRIGGERS_TOO_DEEP, "{event} {time}");
            assert!(reference::exec(&twins.theirs, &change).is_ok());
        }
    });
}

#[test]
fn a_chain_of_5000_triggers_gives_the_error_and_no_overflow() {
    on_the_stack_of_a_program(|| {
        let twins = trigger_chain_twins("depth_5000_triggers", "INSERT", "AFTER", 5000);
        let (change, _) = start("INSERT", 5000);
        let got = crate::write::run(&twins.ours, &change).unwrap_err();
        assert_eq!(got.to_string(), TRIGGERS_TOO_DEEP);
        let want = reference::exec(&twins.theirs, &change).unwrap_err();
        assert!(want.contains(TRIGGERS_TOO_DEEP), "{want}");
    });
}

#[test]
fn the_last_trigger_of_a_chain_reads_the_deepest_views() {
    on_the_stack_of_a_program(|| {
        // All trigger levels but one, and the last program reads 25 views
        // of four levels each, with the tallest expressions of all.
        let pad = " + 0".repeat(17);
        let (views, query) = mixed_views(25, &pad);
        let bottom = format!("a{}", " + 0".repeat(450));
        let views = views.replace(
            "CREATE VIEW v0 AS SELECT a FROM t;",
            &format!("CREATE VIEW v0 AS SELECT {bottom} AS a FROM t;"),
        );
        let last = format!("INSERT INTO sink {query}");
        let setup = trigger_chain(TRIGGER_LEVELS - 1, "INSERT", "AFTER", &last);
        let full = format!("CREATE TABLE sink(a);\n{setup}{views}");
        let twins = Twins::new("depth_trigger_views", &full);
        assert!(twins.step("INSERT INTO t0 VALUES(1)"));
        twins.compare(&["sink"]);
        assert_eq!(
            rsqlite_rows(&twins.ours, "SELECT a FROM sink").unwrap(),
            reference::query(&twins.theirs, "SELECT a FROM sink").unwrap()
        );
    });
}

#[test]
fn views_with_instead_of_triggers_have_the_limit_of_triggers() {
    on_the_stack_of_a_program(|| {
        let chain = |count: usize| {
            let mut setup = "CREATE TABLE sink(a);\n".to_string();
            for i in 0..count {
                setup += &format!("CREATE VIEW w{i} AS SELECT a FROM sink;\n");
                let to = if i + 1 == count {
                    "sink".to_string()
                } else {
                    format!("w{}", i + 1)
                };
                setup += &format!(
                    "CREATE TRIGGER g{i} INSTEAD OF INSERT ON w{i} BEGIN INSERT INTO {to} VALUES(new.a); END;\n"
                );
            }
            setup
        };
        let twins = Twins::new("depth_instead", &chain(TRIGGER_LEVELS));
        assert!(twins.step("INSERT INTO w0 VALUES(7)"));
        twins.compare(&["sink"]);
        let twins = Twins::new("depth_instead_over", &chain(TRIGGER_LEVELS + 1));
        let got = crate::write::run(&twins.ours, "INSERT INTO w0 VALUES(7)").unwrap_err();
        assert_eq!(got.to_string(), TRIGGERS_TOO_DEEP);
        assert!(reference::exec(&twins.theirs, "INSERT INTO w0 VALUES(7)").is_ok());
    });
}

#[test]
fn create_view_and_drop_view_work_at_and_over_the_limit() {
    on_the_stack_of_a_program(|| {
        let (setup, _) = views(LEVELS + 20);
        let twins = Twins::new("depth_create_drop", &setup);
        // A view over a chain that is too deep is stored, as in the
        // reference program, and only a query that reads it is refused.
        let top = format!("v{}", LEVELS + 19);
        assert!(twins.step(&format!("CREATE VIEW over AS SELECT a FROM {top}")));
        assert!(twins.step(&format!("DROP VIEW {top}")));
        assert!(twins.step("DROP VIEW v0"));
        assert!(twins.step("DROP VIEW over"));
        assert!(twins.step("CREATE VIEW v0 AS SELECT a FROM t"));
        twins.compare(&["t"]);
        let got = rsqlite_rows(&twins.ours, &format!("SELECT a FROM v{}", LEVELS + 18));
        assert_eq!(got.unwrap_err(), TOO_DEEP);
    });
}

/// The bytes of a file.
fn bytes(file: &std::path::Path) -> Vec<u8> {
    std::fs::read(file).unwrap()
}

#[test]
fn a_statement_over_a_limit_changes_no_data() {
    on_the_stack_of_a_program(|| {
        // A trigger chain with a row in each table, then an `INSERT` of
        // many rows where only the last one makes the chain too deep.
        let count = TRIGGER_LEVELS + 5;
        let mut setup = String::new();
        for i in 0..=count {
            setup += &format!("CREATE TABLE t{i}(a);\n");
        }
        setup += "CREATE TABLE other(a);\n";
        for i in 0..count {
            let when = if i == 0 { "" } else { "WHEN new.a = 3 " };
            setup += &format!(
                "CREATE TRIGGER g{i} AFTER INSERT ON t{i} {when}BEGIN INSERT INTO t{} VALUES(new.a); END;\n",
                i + 1
            );
        }
        let twins = Twins::new("depth_nothing", &setup);
        let file = &twins.ours;
        let before = bytes(file);
        let sql = "INSERT INTO t0 VALUES(1), (2), (3)";
        let got = crate::write::run(file, sql).unwrap_err();
        assert_eq!(got.to_string(), TRIGGERS_TOO_DEEP);
        assert_eq!(bytes(file), before, "outside a transaction");
        // Inside a transaction only the statement is undone.
        let mut db = rsqlite::Database::open(file).unwrap();
        db.query("BEGIN").unwrap();
        db.query("INSERT INTO other VALUES(1)").unwrap();
        assert_eq!(db.query(sql).unwrap_err().to_string(), TRIGGERS_TOO_DEEP);
        db.query("INSERT INTO other VALUES(2)").unwrap();
        db.query("COMMIT").unwrap();
        drop(db);
        for (table, want) in [("t0", 0), ("t1", 0), ("other", 2)] {
            let rows = rsqlite_rows(file, &format!("SELECT count(*) FROM {table}")).unwrap();
            assert_eq!(rows, [[Val::Int(want)]], "{table}");
        }
        crate::write::check(file);
        // The same for each kind of statement that can fire a chain.
        for sql in [
            "INSERT OR FAIL INTO t0 VALUES(1), (2), (3)",
            "INSERT OR REPLACE INTO t0 VALUES(1), (2), (3)",
            "INSERT INTO t0 SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3",
        ] {
            let before = bytes(file);
            let got = crate::write::run(file, sql).unwrap_err();
            assert_eq!(got.to_string(), TRIGGERS_TOO_DEEP, "{sql}");
            assert_eq!(bytes(file), before, "{sql}");
        }
    });
}

#[test]
fn a_query_over_a_limit_changes_no_data() {
    on_the_stack_of_a_program(|| {
        let (setup, _) = views(LEVELS + 1);
        let twins = Twins::new("depth_query_nothing", &setup);
        let file = &twins.ours;
        let before = bytes(file);
        let sql = format!("INSERT INTO t SELECT a FROM v{LEVELS}");
        let got = crate::write::run(file, &sql).unwrap_err();
        assert_eq!(got.to_string(), TOO_DEEP);
        assert_eq!(bytes(file), before);
        let mut db = rsqlite::Database::open(file).unwrap();
        db.query("BEGIN").unwrap();
        db.query("INSERT INTO t VALUES(2)").unwrap();
        assert_eq!(db.query(&sql).unwrap_err().to_string(), TOO_DEEP);
        db.query("COMMIT").unwrap();
        drop(db);
        let rows = rsqlite_rows(file, "SELECT a FROM t ORDER BY a").unwrap();
        assert_eq!(rows, [[Val::Int(1)], [Val::Int(2)]]);
    });
}

/// A stack of 2 MiB, the least that a program can have. A join must not use
/// one frame for each source.
fn on_a_small_stack(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

/// A query of `count` sources, each one joined as `join` says.
fn many_sources(count: usize, join: &str) -> String {
    let mut from = "(SELECT 1 x) a0".to_string();
    for i in 1..count {
        from += &match join {
            "," => format!(", (SELECT 1 x) a{i}"),
            _ => format!(" {join} (SELECT 1 x) a{i} ON a{i}.x = a0.x"),
        };
    }
    format!("SELECT count(*) FROM {from}")
}

#[test]
fn a_join_of_5000_sources_uses_no_stack() {
    on_a_small_stack(|| {
        let twins = Twins::new("depth_sources", "CREATE TABLE t(a);");
        for join in [",", "JOIN", "LEFT JOIN"] {
            let rows = rsqlite_rows(&twins.ours, &many_sources(5000, join)).unwrap();
            assert_eq!(rows, [[Val::Int(1)]], "{join}");
        }
        // A right or a full join has to remember the rows that matched.
        for join in ["RIGHT JOIN", "FULL JOIN"] {
            let rows = rsqlite_rows(&twins.ours, &many_sources(1000, join)).unwrap();
            assert_eq!(rows, [[Val::Int(1)]], "{join}");
        }
    });
}

#[test]
fn a_join_of_64_sources_gives_the_rows_of_the_reference() {
    on_a_small_stack(|| {
        let twins = Twins::new("depth_64_sources", "CREATE TABLE t(a);");
        for join in [",", "JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN"] {
            same(&twins, &many_sources(64, join));
        }
    });
}

/// A chain of `count` views. Each view joins `sources` sources. Each view
/// number `every` reads the view before it in a correlated subquery: in the `WHERE`, in the
/// last `ON` or in the result column. The other views read it as the first
/// source. (A correlated subquery runs the view before it for each row, and
/// a longer run of them takes a time that doubles for each one.)
fn joined_correlated_views(count: usize, every: usize, sources: usize) -> String {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        let read = format!("(SELECT a FROM v{} WHERE a = x0.a)", i - 1);
        let (first, column, last, filter) = if i % every == 0 {
            match i / every % 3 {
                0 => (
                    "t".to_string(),
                    "x0.a".to_string(),
                    "1".to_string(),
                    format!("x0.a = {read}"),
                ),
                1 => (
                    "t".to_string(),
                    "x0.a".to_string(),
                    format!("x{}.a = {read}", sources - 1),
                    "1".to_string(),
                ),
                _ => ("t".to_string(), read, "1".to_string(), "1".to_string()),
            }
        } else {
            (
                format!("v{}", i - 1),
                "x0.a".to_string(),
                "1".to_string(),
                "1".to_string(),
            )
        };
        let mut from = format!("{first} x0");
        for source in 1..sources {
            let on = if source == sources - 1 { &last } else { "1" };
            from += &format!(" JOIN t x{source} ON {on}");
        }
        setup += &format!("CREATE VIEW v{i} AS SELECT {column} AS a FROM {from} WHERE {filter};\n");
    }
    setup
}

#[test]
fn joins_with_correlated_subqueries_fit_in_the_stack_at_the_limit() {
    on_the_stack_of_a_program(|| {
        // 90 views and 8 correlated subqueries: 98 levels with the query.
        let twins = Twins::new(
            "depth_joined_correlated",
            &joined_correlated_views(91, 10, 64),
        );
        let rows = rsqlite_rows(&twins.ours, "SELECT a FROM v90").unwrap();
        assert_eq!(rows, [[Val::Int(1)]]);
        let over = Twins::new(
            "depth_joined_correlated_over",
            &joined_correlated_views(101, 10, 64),
        );
        let result = rsqlite_rows(&over.ours, "SELECT a FROM v100");
        assert_eq!(result.unwrap_err(), TOO_DEEP);
        // A short chain gives the rows of the reference program too. It
        // has less than 200 sources: the reference has that limit.
        for every in [1, 2] {
            let setup = joined_correlated_views(4, every, 20);
            let short = Twins::new("depth_joined_correlated_short", &setup);
            same(&short, "SELECT a FROM v3");
        }
    });
}

/// `depth` subqueries, one in the other, around `inner`. Each one has `pad`
/// more nodes on the way down.
fn nested_subqueries(depth: usize, pad: usize, inner: &str) -> String {
    let mut text = inner.to_string();
    for _ in 0..depth {
        text = format!("({}{})", format_args!("SELECT {text}"), " + 0".repeat(pad));
    }
    text
}

/// Run the trigger `SELECT` `terms` for one `INSERT`. Only rsqlite runs it:
/// the reference program refuses the height of so many subqueries.
/// Gives the number of rows of the table after the `INSERT`, or the error.
fn run_trigger_select(name: &str, terms: &[String]) -> Result<i64, String> {
    let twins = Twins::new(name, "");
    let mut db = rsqlite::Database::open(&twins.ours).unwrap();
    let setup = format!(
        "CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT {}; END;",
        terms.join(" + ")
    );
    db.query(&setup).unwrap();
    db.query("INSERT INTO t VALUES(1)")
        .map_err(|e| e.to_string())?;
    let rows = db.query("SELECT count(*) FROM t").unwrap().rows;
    match rows[0][0] {
        rsqlite::Value::Integer(count) => Ok(count),
        _ => unreachable!(),
    }
}

#[test]
fn the_levels_go_back_after_a_subquery_that_raises() {
    on_the_stack_of_a_program(|| {
        // A `RAISE` in a subquery gives an error that the query that reads
        // it keeps for later. 12 of them with 10 levels each, and then one
        // query with 10 levels: if each error kept its levels, the last
        // query would be over the limit of 100.
        let raise = nested_subqueries(10, 0, "RAISE(IGNORE)");
        let mut terms = vec![raise; 12];
        terms.push(nested_subqueries(10, 0, "1"));
        // `IGNORE` ends the trigger and the row: no row, and no error.
        assert_eq!(run_trigger_select("depth_levels_back", &terms), Ok(0));
    });
}

#[test]
fn the_height_goes_back_after_a_subquery_that_raises() {
    on_the_stack_of_a_program(|| {
        // Each way down has 460 nodes. The sum of two would be over 500.
        let raise = nested_subqueries(10, 45, "RAISE(IGNORE)");
        let one = nested_subqueries(10, 45, "1");
        let terms = vec![raise, one];
        assert_eq!(run_trigger_select("depth_height_back", &terms), Ok(0));
    });
}

/// A chain of `count` views. Each one has a subquery that reads the view
/// before it, in the place that `clause` gives (`{read}` is the subquery
/// with `pad_height` nodes on the way down to it). `rows` is the setup of
/// the table `t`, and `correlated` makes the subquery read a column of `t`.
fn clause_views(
    count: usize,
    pad_height: usize,
    clause: &str,
    correlated: bool,
    rows: &str,
) -> (String, String) {
    let mut setup = format!("CREATE TABLE t(a); {rows}\nCREATE VIEW v0 AS SELECT a FROM t;\n");
    let pad = " + 0".repeat(pad_height - 1);
    for i in 1..=count {
        let filter = if correlated { " WHERE a = t.a" } else { "" };
        let read = format!("(SELECT a FROM v{}{filter}){pad}", i - 1);
        let query = clause.replace("{read}", &read);
        setup += &format!("CREATE VIEW v{i} AS {query};\n");
    }
    (setup, format!("SELECT a FROM v{count}"))
}

const CLAUSES: [&str; 5] = [
    "SELECT a FROM t WHERE {read}",
    "SELECT a FROM t GROUP BY a, {read}",
    "SELECT a FROM t GROUP BY a HAVING {read}",
    "SELECT a FROM t ORDER BY {read}",
    "SELECT t.a AS a FROM t JOIN t AS u ON {read}",
];

#[test]
fn the_heights_in_each_clause_add_up() {
    on_the_stack_of_a_program(|| {
        let row = "INSERT INTO t VALUES(1);";
        for (number, clause) in CLAUSES.iter().enumerate() {
            // The sum is 500: 25 views with 20 nodes on the way down, or
            // 5 views with 100 nodes. A correlated subquery that has a row
            // runs again for each row, so its chain is short.
            for (kind, correlated, rows, views, pad) in [
                ("plain", false, row, 25, 20),
                ("correlated", true, row, 5, 100),
                // The probe sees no row: the sum is the same.
                ("empty", true, "", 25, 20),
            ] {
                let name = format!("depth_clause_{number}_{kind}");
                let (setup, sql) = clause_views(views, pad, clause, correlated, rows);
                same(&Twins::new(&name, &setup), &sql);
                let (setup, sql) = clause_views(views + 1, pad, clause, correlated, rows);
                let twins = Twins::new(&format!("{name}_over"), &setup);
                refused(&twins, &sql, TOO_LARGE, None);
                let (setup, sql) = clause_views(views, pad + 1, clause, correlated, rows);
                let twins = Twins::new(&format!("{name}_taller"), &setup);
                refused(&twins, &sql, TOO_LARGE, None);
            }
        }
    });
}

/// `count` views. The query of each one is `body` with `{}` for the name of
/// the view before it.
fn view_chain(count: usize, body: &str) -> (String, String) {
    let mut setup = format!("{TABLE}CREATE VIEW v0 AS SELECT a FROM t;\n");
    for i in 1..count {
        let query = body.replace("{}", &format!("v{}", i - 1));
        setup += &format!("CREATE VIEW v{i} AS {query};\n");
    }
    (setup, format!("SELECT a FROM v{}", count - 1))
}

fn compound_views(count: usize) -> (String, String) {
    view_chain(count, "SELECT a FROM {} UNION ALL SELECT a FROM t WHERE 0")
}

fn recursive_views(count: usize) -> (String, String) {
    let body =
        "WITH RECURSIVE c(a) AS (SELECT a FROM {} UNION ALL SELECT a + 1 FROM c WHERE a < 0) \
                SELECT a FROM c";
    view_chain(count, body)
}

fn views_with_a_common_table(count: usize) -> (String, String) {
    view_chain(count, "WITH c AS (SELECT a FROM {}) SELECT a FROM c")
}

fn views_with_a_compound_in_from(count: usize) -> (String, String) {
    view_chain(
        count,
        "SELECT a FROM (SELECT a FROM {} UNION SELECT a FROM t)",
    )
}

#[test]
fn a_view_with_a_compound_is_one_level() {
    on_the_stack_of_a_program(|| {
        // The parts of a compound are no levels of their own.
        at_the_limit("depth_compound_views", compound_views, LEVELS);
    });
}

/// Views whose common table has the name that the parser gives to the table
/// of a compound.
fn views_with_the_name_of_the_parser(count: usize) -> (String, String) {
    view_chain(
        count,
        "WITH \"(subquery)\" AS (SELECT a FROM {}) SELECT a FROM \"(subquery)\"",
    )
}

#[test]
fn a_table_with_the_name_of_the_parser_is_a_level() {
    on_the_stack_of_a_program(|| {
        // SQL text can write the name in quotes. A level that does not count
        // would let a file go past the limit and use all of the stack.
        at_the_limit(
            "depth_parser_name",
            views_with_the_name_of_the_parser,
            LEVELS / 2,
        );
    });
}

#[test]
fn a_step_with_a_view_and_a_common_table_or_subquery_is_two_levels() {
    on_the_stack_of_a_program(|| {
        // The view and the common table (or the subquery in `FROM`) that it
        // reads are two levels, also when the query is a compound or
        // recursive. So these chains have 50 views.
        at_the_limit("depth_recursive_views", recursive_views, LEVELS / 2);
        at_the_limit("depth_with_views", views_with_a_common_table, LEVELS / 2);
        at_the_limit(
            "depth_from_compound_views",
            views_with_a_compound_in_from,
            LEVELS / 2,
        );
    });
}
