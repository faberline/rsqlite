//! `RAISE` in the `WHEN` and the body of a trigger, compared with the
//! reference program. Each test has two files that get the same statements
//! (see `write::Twins`); `Twins::compare` also checks the file of rsqlite
//! with `PRAGMA integrity_check`.

use crate::differential::rsqlite_rows;
use crate::reference::{self, Sqlite3};
use crate::write::{run, Twins};
use rsqlite::{Database, Value};

/// A table with three rows and a log.
const SETUP: &str = "CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z'); \
    CREATE TABLE log(x);";

/// `sql` gives the same rows in the two programs (for `RETURNING`).
fn same_rows(twins: &Twins, sql: &str) {
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want, "{sql}");
}

/// Twins with `SETUP` and then `triggers`, made by the reference program.
fn twins(name: &str, triggers: &str) -> Twins {
    Twins::new(name, &format!("{SETUP} {triggers}"))
}

/// The statement fails in the two programs (each runs it once), the
/// message of rsqlite is exactly `message`, and the reference message
/// contains it.
fn refused(twins: &Twins, sql: &str, message: &str) {
    let want = reference::exec(&twins.theirs, sql).unwrap_err();
    let got = run(&twins.ours, sql).unwrap_err().to_string();
    assert_eq!(got, message, "{sql}");
    assert!(want.contains(message), "{sql}: reference `{want}`");
}

#[test]
fn ignore_in_before_insert_skips_the_row() {
    let twins = twins(
        "raise-ignore-before-insert",
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN INSERT INTO log VALUES ('b' || new.a); \
         SELECT CASE WHEN new.a = 5 THEN RAISE(IGNORE) END; \
         INSERT INTO log VALUES ('c' || new.a); END; \
         CREATE TRIGGER f BEFORE INSERT ON t BEGIN INSERT INTO log VALUES ('f' || new.a); END; \
         CREATE TRIGGER h AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('h' || new.a); END;",
    );
    same_rows(
        &twins,
        "INSERT INTO t VALUES (4, 'p'), (5, 'q'), (6, 'r') RETURNING a, b",
    );
    twins.compare(&["t", "log"]);
    assert!(twins.step("INSERT INTO t VALUES (5, 's'), (7, 't')"));
    twins.compare(&["t", "log"]);
}

#[test]
fn ignore_in_after_insert_keeps_the_row() {
    let twins = twins(
        "raise-ignore-after-insert",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('b' || new.a); \
         SELECT CASE WHEN new.a = 5 THEN RAISE(IGNORE) END; \
         INSERT INTO log VALUES ('c' || new.a); END; \
         CREATE TRIGGER h AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('h' || new.a); END; \
         CREATE TRIGGER k AFTER INSERT ON t BEGIN SELECT CASE WHEN new.a = 6 THEN RAISE(IGNORE) END; END;",
    );
    same_rows(
        &twins,
        "INSERT INTO t VALUES (4, 'p'), (5, 'q'), (6, 'r') RETURNING a",
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn ignore_in_update_and_delete() {
    let before = "CREATE TRIGGER g BEFORE UPDATE ON t BEGIN INSERT INTO log VALUES ('g' || old.a); \
        SELECT CASE WHEN old.a = 2 THEN RAISE(IGNORE) END; END; \
        CREATE TRIGGER h AFTER UPDATE ON t BEGIN INSERT INTO log VALUES ('h' || new.a); END; \
        CREATE TRIGGER d BEFORE DELETE ON t BEGIN SELECT CASE WHEN old.a = 3 THEN RAISE(IGNORE) END; \
        INSERT INTO log VALUES ('d' || old.a); END; \
        CREATE TRIGGER e AFTER DELETE ON t BEGIN INSERT INTO log VALUES ('e' || old.a); END;";
    let twins = twins("raise-ignore-before-change", before);
    same_rows(&twins, "UPDATE t SET b = 'w' RETURNING a, b");
    twins.compare(&["t", "log"]);
    same_rows(&twins, "DELETE FROM t RETURNING a");
    twins.compare(&["t", "log"]);
    let after = "CREATE TRIGGER g AFTER UPDATE ON t BEGIN SELECT CASE WHEN old.a = 2 THEN RAISE(IGNORE) END; \
        INSERT INTO log VALUES ('g' || old.a); END; \
        CREATE TRIGGER d AFTER DELETE ON t BEGIN SELECT CASE WHEN old.a = 3 THEN RAISE(IGNORE) END; \
        INSERT INTO log VALUES ('d' || old.a); END;";
    let twins = self::twins("raise-ignore-after-change", after);
    same_rows(&twins, "UPDATE t SET b = 'w' RETURNING a, b");
    twins.compare(&["t", "log"]);
    same_rows(&twins, "DELETE FROM t RETURNING a");
    twins.compare(&["t", "log"]);
}

#[test]
fn ignore_in_a_nested_trigger_ends_only_the_inner_row() {
    let twins = twins(
        "raise-ignore-nested",
        "CREATE TABLE u(c); \
         CREATE TRIGGER gu BEFORE INSERT ON u BEGIN SELECT CASE WHEN new.c > 10 THEN RAISE(IGNORE) END; END; \
         CREATE TRIGGER g BEFORE INSERT ON t BEGIN INSERT INTO u VALUES (new.a), (new.a + 10); \
         INSERT INTO log VALUES ('after-u' || new.a); END;",
    );
    assert!(twins.step("INSERT INTO t VALUES (4, 'p'), (5, 'q')"));
    twins.compare(&["t", "u", "log"]);
}

#[test]
fn ignore_in_when() {
    let twins = twins(
        "raise-ignore-when",
        "CREATE TRIGGER g BEFORE INSERT ON t WHEN RAISE(IGNORE) BEGIN SELECT 1; END;",
    );
    assert!(twins.step("INSERT INTO t VALUES (4, 'p')"));
    twins.compare(&["t"]);
}

#[test]
fn abort_fail_rollback_outside_a_transaction() {
    for action in ["ABORT", "FAIL", "ROLLBACK"] {
        let triggers = format!(
            "CREATE TRIGGER gi BEFORE INSERT ON t BEGIN \
             SELECT CASE WHEN new.a = 5 THEN RAISE({action}, 'i' || new.a) END; END; \
             CREATE TRIGGER gu AFTER UPDATE ON t BEGIN \
             SELECT CASE WHEN old.a = 2 THEN RAISE({action}, 'u' || old.a) END; END; \
             CREATE TRIGGER gd BEFORE DELETE ON t BEGIN \
             SELECT CASE WHEN old.a = 3 THEN RAISE({action}, 'd' || old.a) END; END; \
             CREATE TRIGGER ge AFTER DELETE ON log BEGIN \
             SELECT CASE WHEN old.x = 3 THEN RAISE({action}, 'e' || old.x) END; END;"
        );
        let twins = twins(&format!("raise-{action}"), &triggers);
        refused(
            &twins,
            "INSERT INTO t VALUES (4, 'p'), (5, 'q'), (6, 'r')",
            "i5",
        );
        twins.compare(&["t"]);
        refused(&twins, "UPDATE t SET b = 'w'", "u2");
        twins.compare(&["t"]);
        refused(&twins, "DELETE FROM t", "d3");
        twins.compare(&["t"]);
        assert!(twins.step("INSERT INTO log VALUES (1), (2), (3)"));
        refused(&twins, "DELETE FROM log", "e3");
        twins.compare(&["t", "log"]);
    }
}

/// The value of `SELECT group_concat(a) FROM t` in rsqlite, as text.
fn rows_of_t(db: &mut Database) -> String {
    match &db.query("SELECT group_concat(a) FROM t").unwrap().rows[0][0] {
        Value::Text(text) => text.clone(),
        Value::Null => String::new(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn abort_fail_rollback_in_a_transaction() {
    for action in ["ABORT", "FAIL", "ROLLBACK"] {
        let triggers = format!(
            "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
             SELECT CASE WHEN new.a = 6 THEN RAISE({action}, 'no ' || new.a) END; END;"
        );
        let twins = twins(&format!("raise-txn-{action}"), &triggers);
        let mut db = Database::open(&twins.ours).unwrap();
        let mut other = Sqlite3::open(&twins.theirs);
        db.query("BEGIN").unwrap();
        db.query("INSERT INTO t VALUES (4, 'p')").unwrap();
        let error = db
            .query("INSERT INTO t VALUES (5, 'q'), (6, 'r'), (7, 's')")
            .unwrap_err();
        assert_eq!(error.to_string(), "no 6", "{action}");
        let ours = rows_of_t(&mut db);
        let commit = db.query("COMMIT").map_err(|e| e.to_string());
        assert_eq!(other.run("BEGIN;"), "");
        assert_eq!(other.run("INSERT INTO t VALUES (4, 'p');"), "");
        let failed = other.run("INSERT INTO t VALUES (5, 'q'), (6, 'r'), (7, 's');");
        assert!(failed.contains("no 6"), "{action}: {failed}");
        let theirs = other.run("SELECT group_concat(a) FROM t;");
        assert_eq!(theirs.trim_end_matches('\n'), ours, "{action}");
        let their_commit = other.run("COMMIT;");
        match commit {
            Ok(_) => assert_eq!(their_commit, "", "{action}"),
            Err(message) => {
                assert!(their_commit.contains(&message), "{action}: {their_commit}");
            }
        }
        drop(other);
        drop(db);
        twins.compare(&["t"]);
    }
}

#[test]
fn the_message_is_an_expression() {
    let twins = twins("raise-message", "");
    for (message, want) in [
        ("5", "5"),
        ("2.5", "2.5"),
        ("NULL", ""),
        ("x'4142'", "AB"),
        ("(SELECT 'q')", "q"),
        ("'no ' || new.a", "no 4"),
    ] {
        let sql = format!(
            "CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, {message}); END"
        );
        assert!(twins.step(&sql), "{sql}");
        refused(&twins, "INSERT INTO t VALUES (4, 'p')", want);
        assert!(twins.step("DROP TRIGGER g"));
    }
    // An aggregate in the message.
    assert!(twins.step(
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
         SELECT RAISE(ABORT, 'n' || count(*)) FROM t; END"
    ));
    refused(&twins, "INSERT INTO t VALUES (4, 'p')", "n3");
    assert!(twins.step("DROP TRIGGER g"));
    // A position term of GROUP BY that names a RAISE with an aggregate.
    assert!(twins.step(
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
         SELECT RAISE(ABORT, 'n' || count(*)) FROM t GROUP BY 1; END"
    ));
    let group = "aggregate functions are not allowed in the GROUP BY clause";
    refused(&twins, "INSERT INTO t VALUES (4, 'p')", group);
    assert!(twins.step("DROP TRIGGER g"));
    assert!(twins.step("CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, a); END"));
    refused(&twins, "INSERT INTO t VALUES (4, 'p')", "no such column: a");
    twins.compare(&["t"]);
}

#[test]
fn raise_in_a_body_insert_value() {
    let twins = twins(
        "raise-body-value",
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
         INSERT INTO log VALUES (RAISE(ABORT, 'in ins')); END;",
    );
    refused(&twins, "INSERT INTO t VALUES (4, 'p')", "in ins");
    twins.compare(&["t", "log"]);
}

#[test]
fn the_or_clause_does_not_change_raise() {
    let twins = twins(
        "raise-or-clause",
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, 'nope'); END;",
    );
    refused(&twins, "INSERT OR IGNORE INTO t VALUES (4, 'p')", "nope");
    refused(&twins, "INSERT OR REPLACE INTO t VALUES (4, 'p')", "nope");
    refused(&twins, "REPLACE INTO t VALUES (4, 'p')", "nope");
    twins.compare(&["t"]);
}

#[test]
fn raise_outside_a_trigger_is_refused() {
    let twins = twins("raise-outside", "");
    let outside = "RAISE() may only be used within a trigger-program";
    refused(&twins, "SELECT RAISE(IGNORE)", outside);
    refused(&twins, "SELECT raise(abort, 'x')", outside);
    refused(&twins, "UPDATE t SET a = RAISE(ABORT, 'x')", outside);
    refused(&twins, "SELECT a FROM t WHERE RAISE(FAIL, 'x')", outside);
    let body =
        |raise: &str| format!("CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT {raise}; END");
    refused(&twins, &body("RAISE(ABORT)"), "near \")\": syntax error");
    refused(
        &twins,
        &body("RAISE(IGNORE, 'x')"),
        "near \",\": syntax error",
    );
    refused(
        &twins,
        &body("RAISE(FOO, 'x')"),
        "near \"FOO\": syntax error",
    );
    twins.compare(&["t"]);
}

#[test]
fn a_table_with_raise_is_writable() {
    let twins = twins(
        "raise-writable",
        "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
         SELECT CASE WHEN new.a < 0 THEN RAISE(ABORT, 'negative') END; END;",
    );
    assert!(twins.step("INSERT INTO t VALUES (4, 'p')"));
    refused(&twins, "INSERT INTO t VALUES (-1, 'n')", "negative");
    // rsqlite makes a trigger with RAISE, and the reference program fires it.
    run(
        &twins.ours,
        "CREATE TRIGGER h BEFORE DELETE ON t BEGIN SELECT RAISE(FAIL, 'kept'); END",
    )
    .unwrap();
    reference::exec(
        &twins.theirs,
        "CREATE TRIGGER h BEFORE DELETE ON t BEGIN SELECT RAISE(FAIL, 'kept'); END",
    )
    .unwrap();
    let error = reference::exec(&twins.ours, "DELETE FROM t").unwrap_err();
    assert!(error.contains("kept"), "{error}");
    twins.compare(&["t"]);
}
