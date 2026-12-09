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
fn check_clause_in_a_table_constraint() {
    let twins = Twins::new("table_conflict_check", "");
    assert!(twins.step("CREATE TABLE c(a INT, CHECK (a > 0) ON CONFLICT IGNORE)"));
    // A CHECK has no action of its own: its clause is ignored.
    assert!(!twins.step("INSERT INTO c VALUES (-1)"));
    assert!(twins.step("INSERT OR IGNORE INTO c VALUES (-1)"));
    twins.compare(&["c"]);
}
