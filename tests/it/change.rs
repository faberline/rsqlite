//! `DELETE`, `UPDATE` and the transaction statements, compared with the
//! reference program.

use crate::reference::{self, TempDir, Val};
use crate::write::{check, text, Twins};
use rsqlite::{Database, Error, Value};

#[test]
fn rows_change_and_go_away_as_in_the_reference() {
    let twins = Twins::new("change-rows", "");
    let statements = [
        "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL, r REAL, x)",
        "CREATE TABLE u(a, b DEFAULT 7, c TEXT)",
        "INSERT INTO t VALUES (1, 'one', 1.5, x'00ff'), (2, 'two', 2, NULL), (3, 'three', 3, 3)",
        "INSERT INTO t VALUES (4, 'four', NULL, 'x'), (5, 'five', 5.5, 5)",
        "INSERT INTO u VALUES (1, 2, 'c'), (NULL, 4, 'd'), ('5', 6.5, 7), (8, NULL, NULL)",
        "UPDATE t SET n = 'changed' WHERE id = 2",
        "UPDATE t SET r = '2.50', x = n WHERE id >= 2 AND id < 5",
        "UPDATE t SET id = 100 WHERE id = 1",
        "UPDATE t SET rowid = 7, n = n WHERE id = 100",
        "UPDATE t SET id = '8' WHERE id = 7",
        "UPDATE t SET _rowid_ = 9.0 WHERE id = 8",
        "UPDATE t SET id = id",
        "UPDATE t SET n = 12 WHERE x = 'three'",
        "UPDATE t SET n = 'none' WHERE id = 999",
        "UPDATE u SET a = b, b = a",
        "UPDATE u SET oid = 50 WHERE rowid = 1",
        "UPDATE u SET c = 5, c = 6 WHERE rowid = 2",
        "UPDATE u SET b = NULL, a = x'6162' WHERE rowid = 3",
        "UPDATE u SET c = c WHERE c IS NULL",
        "DELETE FROM t WHERE n = 'changed'",
        "DELETE FROM u WHERE a > 5 OR b IS NULL",
        "DELETE FROM u WHERE rowid = 12345",
        "INSERT INTO t(n) VALUES ('after')",
        "INSERT INTO u DEFAULT VALUES",
    ];
    for (index, statement) in statements.iter().enumerate() {
        assert!(twins.step(statement), "{statement}");
        // The first statement makes only the first table.
        if index > 0 {
            twins.compare(&["t", "u"]);
        }
    }
    assert!(twins.step("DELETE FROM t; DELETE FROM u"));
    twins.compare(&["t", "u"]);
    assert!(twins.step("INSERT INTO t(n) VALUES ('first again')"));
    twins.compare(&["t", "u"]);
}

#[test]
fn the_changes_that_the_reference_refuses_are_refused() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL, r REAL);
        CREATE TABLE u(a, b);
        INSERT INTO t VALUES (2, 'two', 2.0), (3, 'three', 3.0), (4, 'four', 4.0);
        INSERT INTO u(rowid, a) VALUES (2, 'two'), (3, 'three');";
    let twins = Twins::new("change-errors", setup);
    let refused = [
        "UPDATE t SET n = NULL WHERE id = 2",
        "UPDATE t SET r = 1, n = NULL",
        "UPDATE t SET id = 2 WHERE id = 3",
        "UPDATE u SET rowid = 2 WHERE rowid = 3",
        "UPDATE t SET id = NULL WHERE id = 2",
        "UPDATE t SET id = 'x' WHERE id = 2",
        "UPDATE t SET id = 1.5 WHERE id = 2",
        "UPDATE t SET nope = 1",
        "UPDATE t SET n = nope",
        "UPDATE t SET n = 1 WHERE nope",
        "UPDATE nope SET a = 1",
        "DELETE FROM nope",
        "DELETE FROM t WHERE nope = 1",
        "DELETE FROM sqlite_master",
        "UPDATE sqlite_master SET name = 'x'",
        // The first row gets the rowid 9. The second row cannot get it, and
        // the statement changes no row.
        "UPDATE t SET id = 9",
        "COMMIT",
        "END TRANSACTION",
        "ROLLBACK",
        "BEGIN; BEGIN",
        "BEGIN; DELETE FROM u; COMMIT; COMMIT",
    ];
    for statement in refused {
        assert!(!twins.step(statement), "{statement}");
    }
    assert!(twins.step("UPDATE t SET n = NULL WHERE id = 99"));
    // The transaction of the last refused script is complete: `u` is empty.
    assert!(twins.step("INSERT INTO u VALUES (1, 1)"));
    twins.compare(&["t", "u"]);
}

#[test]
fn many_rows_change_in_a_tree_of_three_levels() {
    let setup = "PRAGMA page_size = 512;
        CREATE TABLE big(id INTEGER PRIMARY KEY, k INT, s TEXT);";
    let twins = Twins::new("change-many", setup);
    for batch in 0..6u64 {
        let row = |i: u64| {
            let length = if i.is_multiple_of(89) { 1700 } else { i % 50 };
            format!("({}, {}, '{}')", i + 1, i % 6, text(i, length as usize))
        };
        let rows: Vec<String> = (batch * 500..batch * 500 + 500).map(row).collect();
        assert!(twins.step(&format!("INSERT INTO big VALUES {}", rows.join(", "))));
    }
    let long = text(5, 2000);
    let statements = [
        // Each second row.
        "DELETE FROM big WHERE k = 1 OR k = 3 OR k = 5".to_string(),
        "DELETE FROM big WHERE id > 400 AND id <= 1400".to_string(),
        // Rows that get overflow pages, and rows that lose them.
        format!("UPDATE big SET s = '{long}' WHERE k = 2 AND id < 400"),
        "UPDATE big SET s = 'short' WHERE k = 4".to_string(),
        "UPDATE big SET id = 50000 WHERE id = 13".to_string(),
        "DELETE FROM big WHERE id >= 2000".to_string(),
        "BEGIN; DELETE FROM big WHERE k = 0; UPDATE big SET k = 9 WHERE k = 2; COMMIT".to_string(),
        "BEGIN; DELETE FROM big; ROLLBACK".to_string(),
        "BEGIN; CREATE TABLE extra(a); INSERT INTO extra VALUES (1); ROLLBACK".to_string(),
        "BEGIN; UPDATE big SET s = 'gone'; INSERT INTO big(k) VALUES (1); ROLLBACK".to_string(),
    ];
    for statement in &statements {
        assert!(twins.step(statement), "{}", &statement[..40]);
        twins.compare(&["big"]);
    }
    // The reference program can change the file that rsqlite changed.
    let more = "INSERT INTO big(k, s) VALUES (1, 'more'); DELETE FROM big WHERE id % 5 = 0;
        UPDATE big SET s = s || s WHERE k = 4;";
    reference::exec(&twins.ours, more).unwrap();
    reference::exec(&twins.theirs, more).unwrap();
    twins.compare(&["big"]);

    // A table without rows gives its pages back, and new rows use them.
    let pages = |twins: &Twins| std::fs::metadata(&twins.ours).unwrap().len() / 512;
    let before = pages(&twins);
    assert!(twins.step("DELETE FROM big"));
    twins.compare(&["big"]);
    let free = reference::query(&twins.ours, "PRAGMA freelist_count").unwrap();
    assert_eq!(free, [[Val::Int(before as i64 - 2)]]);
    let rows: Vec<String> = (0..300)
        .map(|i| format!("(NULL, 1, '{}')", text(i, 40)))
        .collect();
    assert!(twins.step(&format!("INSERT INTO big VALUES {}", rows.join(", "))));
    assert_eq!(pages(&twins), before);
    twins.compare(&["big"]);
}

fn rows(db: &mut Database, sql: &str) -> Vec<Vec<Value>> {
    db.query(sql).unwrap().rows
}

#[test]
fn a_transaction_is_in_the_file_only_after_the_commit() {
    let dir = TempDir::new("change-transaction");
    let path = dir.file("t.db");
    let mut db = Database::open(&path).unwrap();
    db.query("CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL)")
        .unwrap();
    let all = "SELECT id, n FROM t ORDER BY id";
    let row = |id: i64, n: &str| vec![Value::Integer(id), Value::Text(n.to_string())];

    // A transaction without a change, and the other word for COMMIT.
    db.query("BEGIN; SELECT id FROM t; END").unwrap();
    db.query("BEGIN DEFERRED TRANSACTION; COMMIT TRANSACTION")
        .unwrap();

    db.query("BEGIN; INSERT INTO t VALUES (1, 'a'); INSERT INTO t VALUES (2, 'b')")
        .unwrap();
    // The connection sees its changes. Another connection does not.
    assert_eq!(rows(&mut db, all), [row(1, "a"), row(2, "b")]);
    let mut other = Database::open(&path).unwrap();
    assert_eq!(rows(&mut other, all), Vec::<Vec<Value>>::new());

    // A statement that gives an error changes nothing. The transaction
    // stays open with its earlier changes.
    let error = db
        .query("INSERT INTO t VALUES (3, 'c'), (1, 'again')")
        .unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.id");
    let error = db.query("UPDATE t SET id = 5").unwrap_err();
    assert_eq!(error.to_string(), "UNIQUE constraint failed: t.id");
    assert!(matches!(db.query("BEGIN"), Err(Error::Sql(_))));
    assert_eq!(rows(&mut db, all), [row(1, "a"), row(2, "b")]);

    db.query("UPDATE t SET n = 'B' WHERE id = 2; DELETE FROM t WHERE id = 1; COMMIT")
        .unwrap();
    assert_eq!(rows(&mut other, all), [row(2, "B")]);
    check(&path);
    let want = [[Val::Int(2), Val::Text("B".into())]];
    assert_eq!(reference::query(&path, all).unwrap(), want);

    db.query("BEGIN; DELETE FROM t; INSERT INTO t VALUES (9, 'z'); ROLLBACK")
        .unwrap();
    assert_eq!(rows(&mut db, all), [row(2, "B")]);
    // A rollback also removes a new table.
    db.query("BEGIN; CREATE TABLE fresh(a); INSERT INTO fresh VALUES (1)")
        .unwrap();
    assert_eq!(rows(&mut db, "SELECT a FROM fresh"), [[Value::Integer(1)]]);
    db.query("UPDATE t SET n = 'q'; ROLLBACK").unwrap();
    let error = db.query("SELECT a FROM fresh").unwrap_err();
    assert_eq!(error.to_string(), "no such table: fresh");
    assert_eq!(rows(&mut db, all), [row(2, "B")]);
    assert!(matches!(db.query("ROLLBACK"), Err(Error::Sql(_))));

    // A connection that goes away in a transaction drops the transaction.
    db.query("BEGIN; DELETE FROM t").unwrap();
    assert_eq!(rows(&mut db, all), Vec::<Vec<Value>>::new());
    drop(db);
    assert_eq!(reference::query(&path, all).unwrap(), want);
    assert!(!dir.file("t.db-journal").exists());
    check(&path);
}
