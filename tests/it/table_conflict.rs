//! `ON CONFLICT <action>` in `CREATE TABLE` (`NOT NULL`, `UNIQUE`, `PRIMARY
//! KEY`), used when the statement has no `OR` clause, compared with the
//! reference program. The schema text that rsqlite keeps is compared too.

use crate::write::Twins;
use rsqlite::{Database, Value};

#[test]
fn not_null_actions() {
    let twins = Twins::new(
        "table_conflict_not_null",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT NOT NULL ON CONFLICT IGNORE, \
b TEXT NOT NULL ON CONFLICT REPLACE DEFAULT 'd', c TEXT NOT NULL ON CONFLICT FAIL, \
e TEXT NOT NULL ON CONFLICT REPLACE);",
    );
    // IGNORE skips the row.
    assert!(twins.step("INSERT INTO t VALUES (1, NULL, 'x', 'c', 'e')"));
    // REPLACE takes the column default.
    assert!(twins.step("INSERT INTO t VALUES (2, 'a', NULL, 'c', 'e')"));
    // REPLACE without a default is ABORT.
    assert!(!twins.step("INSERT INTO t VALUES (3, 'a', 'b', 'c', NULL)"));
    // FAIL keeps the row before the bad row.
    assert!(!twins.step("INSERT INTO t VALUES (4, 'a', 'b', 'c', 'e'), (5, 'a', 'b', NULL, 'e')"));
    // The OR clause of the statement wins.
    assert!(!twins.step("INSERT OR ABORT INTO t VALUES (6, NULL, 'b', 'c', 'e')"));
    assert!(twins.step("INSERT OR IGNORE INTO t VALUES (7, 'a', 'b', NULL, 'e')"));
    // The same actions for an UPDATE.
    assert!(twins.step("UPDATE t SET a = NULL WHERE id = 2"));
    assert!(!twins.step("UPDATE OR ABORT t SET a = NULL WHERE id = 2"));
    assert!(!twins.step("UPDATE t SET c = NULL WHERE id = 2"));
    twins.compare(&["t"]);
}

#[test]
fn not_null_rollback() {
    let twins = Twins::new(
        "table_conflict_not_null_rollback",
        "CREATE TABLE n(a INTEGER NOT NULL ON CONFLICT ROLLBACK); INSERT INTO n VALUES (1);",
    );
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("BEGIN").unwrap();
    db.query("INSERT INTO n VALUES (2)").unwrap();
    let error = db.query("INSERT INTO n VALUES (NULL)").unwrap_err();
    assert!(error
        .to_string()
        .contains("NOT NULL constraint failed: n.a"));
    // ROLLBACK from the constraint ends the transaction and keeps no row of it.
    assert_eq!(
        db.query("SELECT count(*) FROM n").unwrap().rows[0][0],
        Value::Integer(1)
    );
    db.query("BEGIN").unwrap();
    db.query("COMMIT").unwrap();
    drop(db);
    assert!(crate::reference::exec(
        &twins.theirs,
        "BEGIN; INSERT INTO n VALUES (2); INSERT INTO n VALUES (NULL);",
    )
    .is_err());
    twins.compare(&["n"]);
}

#[test]
fn unique_actions() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE ON CONFLICT REPLACE, \
b INT UNIQUE ON CONFLICT IGNORE, c INT, UNIQUE (c) ON CONFLICT FAIL); \
INSERT INTO t VALUES (1, 10, 20, 30), (2, 11, 21, 31), (3, 12, 22, 32);";
    // Each case is a fresh pair of files, so the cases stay independent.
    let cases: [(&str, bool); 4] = [
        // Row 1 takes the value 10 of row 1 (REPLACE on a): the row is replaced.
        ("INSERT INTO t VALUES (9, 10, 99, 99)", true),
        // IGNORE on b: skipped.
        ("INSERT INTO t VALUES (9, 99, 21, 99)", true),
        // REPLACE on a with row 1 and IGNORE on b with row 2: skipped, row 1 stays.
        ("INSERT INTO t VALUES (9, 10, 21, 99)", true),
        // FAIL on c: an error.
        ("INSERT INTO t VALUES (9, 99, 99, 32)", false),
    ];
    for (sql, accepted) in cases {
        let twins = Twins::new("table_conflict_unique", setup);
        assert_eq!(twins.step(sql), accepted, "{sql}");
        twins.compare(&["t"]);
    }
    // FAIL on c in the second row: an error, and the first row of the statement stays.
    let twins = Twins::new("table_conflict_unique_fail_keeps", setup);
    assert!(!twins.step("INSERT INTO t VALUES (9, 99, 99, 99), (10, 99, 99, 32)"));
    twins.compare(&["t"]);
    // A plain UPDATE takes the REPLACE of a: row 2 is replaced.
    let twins = Twins::new("table_conflict_unique_update_replace", setup);
    assert!(twins.step("UPDATE t SET a = 11 WHERE id = 1"));
    twins.compare(&["t"]);
    // A plain UPDATE takes the IGNORE of b: nothing changes.
    let twins = Twins::new("table_conflict_unique_update_ignore", setup);
    assert!(twins.step("UPDATE t SET b = 21 WHERE id = 1"));
    twins.compare(&["t"]);
    // The OR clause of the statement wins over the constraint actions.
    let twins = Twins::new("table_conflict_unique_or", setup);
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES (9, 99, 21, 99)"));
    assert!(!twins.step("INSERT OR ABORT INTO t VALUES (9, 10, 99, 99)"));
    assert!(!twins.step("UPDATE t SET c = 32 WHERE id = 1"));
    assert!(twins.step("UPDATE OR IGNORE t SET c = 32 WHERE id = 1"));
    twins.compare(&["t"]);
}

#[test]
fn table_level_keys() {
    let twins = Twins::new("table_conflict_table_keys", "");
    assert!(twins.step(
        "CREATE TABLE t(a INT, b INT, UNIQUE (a, b) ON CONFLICT REPLACE, \
PRIMARY KEY (b, a) ON CONFLICT IGNORE)"
    ));
    assert!(twins.step("INSERT INTO t VALUES (1, 2)"));
    assert!(twins.step("INSERT INTO t VALUES (1, 2)"));
    // Two clauses for the same key are refused by both programs.
    assert!(!twins.step(
        "CREATE TABLE u(a INT, UNIQUE (a) ON CONFLICT IGNORE, PRIMARY KEY (a) ON CONFLICT FAIL)"
    ));
    // A key with no clause next to one with a clause is accepted.
    assert!(twins.step("CREATE TABLE v(a INT UNIQUE, UNIQUE (a) ON CONFLICT IGNORE)"));
    assert!(twins.step("INSERT INTO v VALUES (1)"));
    assert!(twins.step("INSERT INTO v VALUES (1)"));
    // `compare` also checks the schema text that rsqlite keeps for each table.
    twins.compare(&["t", "v"]);
}

#[test]
fn rowid_actions() {
    let twins = Twins::new("table_conflict_rowid", "");
    assert!(twins.step("CREATE TABLE t(id INTEGER PRIMARY KEY ON CONFLICT REPLACE, v TEXT)"));
    assert!(twins.step("INSERT INTO t VALUES (1, 'a')"));
    assert!(twins.step("INSERT INTO t VALUES (1, 'b')"));
    assert!(twins.step("INSERT INTO t VALUES (2, 'c')"));
    assert!(twins.step("UPDATE t SET id = 1 WHERE id = 2"));
    assert!(twins.step("CREATE TABLE s(id INTEGER, v, PRIMARY KEY (id) ON CONFLICT IGNORE)"));
    assert!(twins.step("INSERT INTO s VALUES (1, 'a')"));
    assert!(twins.step("INSERT INTO s VALUES (1, 'b')"));
    assert!(
        twins.step("CREATE TABLE a(id INTEGER PRIMARY KEY ON CONFLICT REPLACE AUTOINCREMENT, v)")
    );
    assert!(twins.step("INSERT INTO a VALUES (1, 'x')"));
    assert!(twins.step("INSERT INTO a VALUES (1, 'y')"));
    // `compare` also checks the schema text that rsqlite keeps for each table.
    twins.compare(&["t", "s", "a", "sqlite_sequence"]);
}

#[test]
fn rowid_and_unique_in_one_statement() {
    let twins = Twins::new(
        "table_conflict_mixed",
        "CREATE TABLE m(id INTEGER PRIMARY KEY, a INT UNIQUE ON CONFLICT REPLACE); \
INSERT INTO m VALUES (1, 10), (2, 20);",
    );
    // The rowid conflict has no clause (ABORT), so the reference gives the rowid error
    // and deletes nothing, even though the unique conflict would replace.
    assert!(!twins.step("INSERT INTO m VALUES (1, 20)"));
    twins.compare(&["m"]);
}

#[test]
fn unique_check_order() {
    // SQLite checks the index made last first, so the first index whose
    // action is not REPLACE in that order decides the row.
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE ON CONFLICT FAIL, \
b INT UNIQUE ON CONFLICT IGNORE, c INT UNIQUE ON CONFLICT ROLLBACK); \
INSERT INTO t VALUES (1, 10, 20, 30);";
    let cases: [(&str, bool); 2] = [
        // b (IGNORE) is checked before a (FAIL): the row is skipped.
        ("INSERT INTO t VALUES (9, 10, 20, 99)", true),
        // c (ROLLBACK) is checked before a (FAIL): the error names t.c.
        ("INSERT INTO t VALUES (9, 10, 99, 30)", false),
    ];
    for (sql, accepted) in cases {
        let twins = Twins::new("table_conflict_order", setup);
        assert_eq!(twins.step(sql), accepted, "{sql}");
        twins.compare(&["t"]);
    }
    // A table-level key is made after the column keys: c (FAIL) decides before b (IGNORE).
    let twins = Twins::new(
        "table_conflict_order_table_key",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, b INT UNIQUE ON CONFLICT IGNORE, c INT, \
UNIQUE (c) ON CONFLICT FAIL); INSERT INTO t VALUES (1, 20, 30);",
    );
    assert!(!twins.step("INSERT INTO t VALUES (9, 20, 30)"));
    twins.compare(&["t"]);
    // An index made by CREATE UNIQUE INDEX comes after the keys of the table,
    // so its error comes first.
    let twins = Twins::new(
        "table_conflict_order_index",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE, b INT UNIQUE, c INT); \
CREATE UNIQUE INDEX ic ON t(c); INSERT INTO t VALUES (1, 1, 1, 1);",
    );
    assert!(!twins.step("INSERT INTO t VALUES (1, 1, 1, 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (2, 1, 1, 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (2, 1, 1, 2)"));
    assert!(twins.step("INSERT OR IGNORE INTO t VALUES (2, 1, 1, 2)"));
    twins.compare(&["t"]);
    // A rowid REPLACE does not stop the row, so an IGNORE key still skips it.
    let twins = Twins::new(
        "table_conflict_order_rowid_replace",
        "CREATE TABLE t(id INTEGER PRIMARY KEY ON CONFLICT REPLACE, \
a INT UNIQUE ON CONFLICT IGNORE); INSERT INTO t VALUES (1, 1), (2, 2);",
    );
    assert!(twins.step("INSERT INTO t VALUES (1, 2)"));
    twins.compare(&["t"]);
    // A rowid FAIL is checked before the keys.
    let twins = Twins::new(
        "table_conflict_order_rowid_fail",
        "CREATE TABLE t(id INTEGER PRIMARY KEY ON CONFLICT FAIL, \
a INT UNIQUE ON CONFLICT IGNORE); INSERT INTO t VALUES (1, 1), (2, 2);",
    );
    assert!(!twins.step("INSERT INTO t VALUES (1, 2)"));
    twins.compare(&["t"]);
}

#[test]
fn a_second_index_on_the_same_key() {
    // Each unique index has its own action, also when a later
    // CREATE UNIQUE INDEX (ABORT) has the same columns as a key with a clause.
    let cases: [(&str, &str, bool); 4] = [
        (
            "CREATE TABLE t(a INT UNIQUE ON CONFLICT IGNORE); CREATE UNIQUE INDEX i ON t(a); \
INSERT INTO t VALUES (1);",
            "INSERT INTO t VALUES (1)",
            false,
        ),
        (
            "CREATE TABLE t(a INT UNIQUE ON CONFLICT REPLACE, b); CREATE UNIQUE INDEX i ON t(a); \
INSERT INTO t VALUES (1, 1);",
            "INSERT INTO t VALUES (1, 2)",
            false,
        ),
        (
            "CREATE TABLE t(a INT, b INT, UNIQUE (a, b) ON CONFLICT IGNORE); \
CREATE UNIQUE INDEX i ON t(a, b); INSERT INTO t VALUES (1, 1);",
            "INSERT INTO t VALUES (1, 1)",
            false,
        ),
        (
            "CREATE TABLE t(a INT UNIQUE ON CONFLICT IGNORE); CREATE UNIQUE INDEX i ON t(a); \
INSERT INTO t VALUES (1), (2);",
            "UPDATE t SET a = 1 WHERE a = 2",
            false,
        ),
    ];
    for (setup, sql, accepted) in cases {
        let twins = Twins::new("table_conflict_same_key", setup);
        assert_eq!(twins.step(sql), accepted, "{sql}");
        twins.compare(&["t"]);
    }
}

#[test]
fn check_clause_in_a_table_constraint() {
    let twins = Twins::new("table_conflict_check", "");
    assert!(twins.step("CREATE TABLE c(a INT, CHECK (a > 0) ON CONFLICT IGNORE)"));
    // A CHECK has no action of its own: its clause is ignored.
    assert!(!twins.step("INSERT INTO c VALUES (-1)"));
    assert!(twins.step("INSERT OR IGNORE INTO c VALUES (-1)"));
    twins.compare(&["c"]);
}
