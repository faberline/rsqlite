//! Unit tests of `CREATE VIEW`, `DROP VIEW` and the rows of a view.

use super::view::view_rows;
use super::with::Context;
use crate::error::Error;
use crate::schema::{ObjectKind, SchemaEntry};
use crate::storage::Pager;
use crate::{Database, MemStorage};

fn database(setup: &str) -> Database {
    let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    db.query(setup).unwrap();
    db
}

fn sql_error(db: &mut Database, sql: &str) -> String {
    db.query(sql).unwrap_err().to_string()
}

fn view_entry(sql: Option<&str>) -> SchemaEntry {
    SchemaEntry {
        rowid: 1,
        kind: ObjectKind::View,
        name: "v".into(),
        table_name: "v".into(),
        root_page: 0,
        sql: sql.map(str::to_string),
    }
}

#[test]
fn create_view_refuses_a_reserved_name_and_a_clash() {
    let mut db = database("CREATE TABLE t(a); CREATE INDEX ix ON t(a); CREATE VIEW v AS SELECT 1;");
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW sqlite_x AS SELECT 1"),
        "object name reserved for internal use: sqlite_x"
    );
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW t AS SELECT 1"),
        "table t already exists"
    );
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW IF NOT EXISTS ix AS SELECT 1"),
        "there is already an index named ix"
    );
    // `IF NOT EXISTS` accepts a table and a view of the same name.
    db.query("CREATE VIEW IF NOT EXISTS t AS SELECT 1; CREATE VIEW IF NOT EXISTS v AS SELECT 2")
        .unwrap();
}

#[test]
fn drop_view_of_a_table_is_refused() {
    let mut db = database("CREATE TABLE t(a);");
    assert_eq!(
        sql_error(&mut db, "DROP VIEW t"),
        "use DROP TABLE to delete table t"
    );
}

#[test]
fn a_view_reads_a_missing_table_by_its_schema_name() {
    let mut db = database(
        "CREATE TABLE t(a); CREATE VIEW m AS SELECT * FROM nosuch; CREATE VIEW f AS SELECT zz FROM t;",
    );
    assert_eq!(
        sql_error(&mut db, "SELECT * FROM m"),
        "no such table: main.nosuch"
    );
    // Another error of the query keeps its own message.
    assert!(sql_error(&mut db, "SELECT * FROM f").contains("zz"));
}

#[test]
fn a_view_row_without_a_create_view_statement_is_corrupt() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    for sql in [None, Some("CREATE TABLE v(a)")] {
        let error = view_rows(&mut pager, &view_entry(sql), &mut Context::default()).unwrap_err();
        assert!(
            matches!(error, Error::Corrupt(ref m) if m == "the view v has no CREATE VIEW statement")
        );
    }
}

#[test]
fn a_view_that_names_itself_is_circular_in_the_rows() {
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
    let mut cx = Context::default();
    cx.views.push("V".to_string());
    let entry = view_entry(Some("CREATE VIEW v AS SELECT 1"));
    let error = view_rows(&mut pager, &entry, &mut cx).unwrap_err();
    assert_eq!(error.to_string(), "view v is circularly defined");
}

#[test]
fn drop_view_removes_the_row_and_its_absence_is_handled() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT a FROM t;");
    db.query("DROP VIEW v").unwrap();
    db.query("DROP VIEW IF EXISTS v").unwrap();
    assert_eq!(sql_error(&mut db, "DROP VIEW v"), "no such view: v");
}

#[test]
fn a_view_with_a_column_list_names_and_reads_its_rows() {
    let mut db = database("CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (2, 'y');");
    db.query("CREATE VIEW k(first, second) AS SELECT a, b FROM t")
        .unwrap();
    let result = db
        .query("SELECT second, first FROM k ORDER BY first")
        .unwrap();
    assert_eq!(result.columns, ["second", "first"]);
    assert_eq!(result.rows.len(), 2);
    assert_eq!(
        sql_error(
            &mut db,
            "CREATE VIEW bad(a) AS SELECT a, b FROM t; SELECT * FROM bad"
        ),
        "expected 1 columns for 'bad' but got 2"
    );
}

#[test]
fn a_view_without_a_column_list_takes_the_names_of_its_select() {
    let mut db = database("CREATE TABLE t(a); CREATE VIEW v AS SELECT a AS x FROM t;");
    assert_eq!(
        sql_error(&mut db, "CREATE VIEW v AS SELECT 1"),
        "view v already exists"
    );
    assert_eq!(db.query("SELECT x FROM v").unwrap().columns, ["x"]);
}

/// Run `test` on a thread with the stack of 8 MiB: a chain at the limit
/// must fit in the stack of a program, also in a build with no
/// optimization.
fn on_the_stack_of_a_program(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

#[test]
fn a_chain_of_views_has_a_limit() {
    use super::depth::MAX_LEVELS;
    on_the_stack_of_a_program(|| {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        db.query("CREATE VIEW v0 AS SELECT a FROM t").unwrap();
        for i in 1..MAX_LEVELS + 2 {
            let sql = format!("CREATE VIEW v{i} AS SELECT a FROM v{}", i - 1);
            db.query(&sql).unwrap();
        }
        let rows = db.query(&format!("SELECT a FROM v{}", MAX_LEVELS - 1));
        assert_eq!(rows.unwrap().rows, [[crate::Value::Integer(1)]]);
        let error = sql_error(&mut db, &format!("SELECT a FROM v{MAX_LEVELS}"));
        assert_eq!(error, "VIEWs and/or subqueries nested too deep");
        // The error leaves nothing behind: the next query runs.
        assert!(db.query("SELECT a FROM v1").is_ok());
        // A subquery in an expression is a level, as a view is.
        let sql = format!("SELECT (SELECT a FROM v{})", MAX_LEVELS - 1);
        assert_eq!(sql_error(&mut db, &sql), error);
    });
}

#[test]
fn a_chain_of_views_with_tall_expressions_has_a_limit() {
    on_the_stack_of_a_program(|| {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        db.query("CREATE VIEW v0 AS SELECT a FROM t").unwrap();
        let pad = " + 0".repeat(19);
        for i in 1..27 {
            let sql = format!(
                "CREATE VIEW v{i} AS SELECT (SELECT a FROM v{}){pad} AS a",
                i - 1
            );
            db.query(&sql).unwrap();
        }
        // 25 views with a way of 20 nodes to the subquery: the sum is 500.
        assert!(db.query("SELECT a FROM v25").is_ok());
        let error = sql_error(&mut db, "SELECT a FROM v26");
        assert_eq!(error, "Expression tree is too large (maximum depth 500)");
        assert!(db.query("SELECT a FROM v25").is_ok());
        // The same with a subquery that reads a column of its query, which
        // runs for each row.
        db.query("CREATE VIEW c0 AS SELECT a FROM t").unwrap();
        for i in 1..27 {
            let sql = format!(
                "CREATE VIEW c{i} AS SELECT (SELECT a FROM c{} WHERE c{}.a = t.a){pad} AS a FROM t",
                i - 1,
                i - 1
            );
            db.query(&sql).unwrap();
        }
        assert_eq!(sql_error(&mut db, "SELECT a FROM c26"), error);
    });
}

#[test]
fn a_join_of_many_sources_uses_no_stack() {
    // A thread of 2 MiB: one frame for each source would not fit.
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread
        .spawn(|| {
            let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
            let many = |kind: &str, on: &str| {
                let join = format!(" {kind} t AS x{{}} {on}");
                let mut from = "t AS x0".to_string();
                for i in 1..3000 {
                    from += &join.replace("{}", &i.to_string());
                }
                format!("SELECT count(*) FROM {from}")
            };
            let one = [[crate::Value::Integer(1)]];
            assert_eq!(db.query(&many("JOIN", "ON 1")).unwrap().rows, one);
            assert_eq!(db.query(&many("LEFT JOIN", "ON 1")).unwrap().rows, one);
            assert_eq!(db.query(&many("RIGHT JOIN", "ON 1")).unwrap().rows, one);
            assert_eq!(db.query(&many("FULL JOIN", "ON 1")).unwrap().rows, one);
            // The last source has no match: the row of the left join has
            // NULLs, and the row of the right join comes after the others.
            let last = many("LEFT JOIN", "ON x0.a = 2");
            assert_eq!(db.query(&last).unwrap().rows, one);
            let all = db.query(&many(",", "")).unwrap();
            assert_eq!(all.rows, one);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_join_gives_its_rows_in_the_order_of_the_sources() {
    let mut db = database(
        "CREATE TABLE a(x); INSERT INTO a VALUES (1), (2), (NULL);\
         CREATE TABLE b(y); INSERT INTO b VALUES (2), (3);\
         CREATE TABLE e(z);",
    );
    let rows = |db: &mut Database, sql: &str| {
        let result = db.query(sql).unwrap();
        let text = |value: &crate::Value| match value {
            crate::Value::Integer(n) => n.to_string(),
            _ => "N".to_string(),
        };
        let line = |row: &Vec<crate::Value>| row.iter().map(text).collect::<String>();
        result.rows.iter().map(line).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(rows(&mut db, "SELECT x, y FROM a, b"), "12 13 22 23 N2 N3");
    assert_eq!(
        rows(&mut db, "SELECT x, y FROM a LEFT JOIN b ON x = y"),
        "1N 22 NN"
    );
    assert_eq!(
        rows(&mut db, "SELECT x, y FROM a RIGHT JOIN b ON x = y"),
        "22 N3"
    );
    assert_eq!(
        rows(&mut db, "SELECT x, y FROM a FULL JOIN b ON x = y"),
        "1N 22 NN N3"
    );
    assert_eq!(rows(&mut db, "SELECT x, z FROM a, e"), "");
    assert_eq!(
        rows(&mut db, "SELECT x, z FROM a LEFT JOIN e ON 1"),
        "1N 2N NN"
    );
    assert_eq!(
        rows(
            &mut db,
            "SELECT x, z, y FROM a LEFT JOIN e ON 1 JOIN b ON y = 3"
        ),
        "1N3 2N3 NN3"
    );
    assert_eq!(
        rows(&mut db, "SELECT z, y FROM e RIGHT JOIN b ON 1"),
        "N2 N3"
    );
}
