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

/// Each case is the setup (run by the reference program on the two files),
/// a statement that the two programs run, and the tables to compare after
/// it. The statement fails in the two programs or in neither. The cases
/// show which operands of `AND`, `OR`, `NOT`, `CASE`, `iif`, `coalesce` and
/// `ifnull` run, and that a term without a column of the rows runs once
/// before the rows, as in sqlite3 3.54.1.
fn same_effect(tag: &str, cases: &[(&str, &str, &[&str])]) {
    for (index, (setup, sql, tables)) in cases.iter().enumerate() {
        let twins = Twins::new(&format!("raise-{tag}-{index}"), setup);
        twins.step(sql);
        twins.compare(tables);
    }
}

#[test]
fn conditions_in_a_body() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE p(id); INSERT INTO p VALUES(1); CREATE TABLE c(pid); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT coalesce((SELECT id FROM p WHERE id=new.pid), RAISE(ABORT,'no parent')); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["p", "c"],
        ),
        (
            r#"CREATE TABLE p(id); INSERT INTO p VALUES(1); CREATE TABLE c(pid); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT coalesce((SELECT id FROM p WHERE id=new.pid), RAISE(ABORT,'no parent')); END;"#,
            r#"INSERT INTO c VALUES(2)"#,
            &["p", "c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT ifnull(new.x, RAISE(ABORT,'n')); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT iif(new.x > 0, 1, RAISE(ABORT,'neg')); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(a); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE new.a=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE new.x > 0 OR RAISE(ABORT,'o'); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(a); INSERT INTO c VALUES(1),(2); CREATE TRIGGER g BEFORE DELETE ON c BEGIN SELECT (SELECT RAISE(IGNORE)) WHERE old.a=1; END;"#,
            r#"DELETE FROM c"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT new.x < 0 AND RAISE(ABORT,'a'); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c WHEN new.x=2 AND RAISE(IGNORE) BEGIN SELECT 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c WHEN new.x<>2 OR RAISE(IGNORE) BEGIN SELECT 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT CASE WHEN new.x=2 AND RAISE(IGNORE) THEN 1 END; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT iif(new.x=2 AND RAISE(IGNORE), 1, 0); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE NOT (new.x<>2 OR RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE NULL AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE (new.x=2 OR NULL) AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE NOT (NULL AND RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT coalesce(NULL, new.x, RAISE(ABORT,'c')); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT iif(new.x=2, RAISE(IGNORE), 0); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT nullif(new.x, RAISE(ABORT,'n')); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM (SELECT 1) a JOIN (SELECT 2) b ON new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE log(v); CREATE TRIGGER g BEFORE INSERT ON c BEGIN UPDATE log SET v=1 WHERE new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "log"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE log(v); CREATE TRIGGER g BEFORE INSERT ON c BEGIN DELETE FROM log WHERE new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "log"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE e.v=1 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE RAISE(IGNORE) AND new.x=2; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE (new.x=2 AND RAISE(IGNORE)) OR e.v; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(5); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE e.v=1 AND new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); CREATE TABLE f(w); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e JOIN f ON new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e", "f"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); CREATE TABLE f(w); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e LEFT JOIN f ON new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e", "f"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1); CREATE TABLE f(w); INSERT INTO f VALUES(1); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e LEFT JOIN f ON new.x=2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e", "f"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE e.v = (SELECT RAISE(IGNORE) WHERE new.x=2); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT (SELECT RAISE(ABORT, 'm' || e.v) FROM e AS i WHERE i.v = e.v + 5) FROM e WHERE 0; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT (SELECT RAISE(ABORT, 'm' || e.v)) FROM e WHERE e.v = new.x; END;"#,
            r#"INSERT INTO c VALUES(3),(2)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE EXISTS (SELECT RAISE(IGNORE) WHERE new.x=2) OR 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE new.x IN (SELECT RAISE(IGNORE) WHERE new.x=2); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT (SELECT 1, RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c WHEN count(*) BEGIN SELECT 1; END;"#,
            r#"INSERT INTO c VALUES(1)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c WHEN (SELECT RAISE(IGNORE) WHERE new.x = 2) IS NULL BEGIN SELECT 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT count(*) FROM e GROUP BY v HAVING v=new.x AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT CASE WHEN e.v=new.x THEN RAISE(IGNORE) END FROM e; END;"#,
            r#"INSERT INTO c VALUES(1),(5),(3)"#,
            &["c", "e"],
        ),
    ];
    same_effect("c1", cases);
}

#[test]
fn more_conditions_in_a_body() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE EXISTS (SELECT RAISE(IGNORE) WHERE new.x=2); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 FROM e WHERE e.v OR RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT EXISTS (SELECT RAISE(IGNORE) WHERE new.x=2); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT EXISTS (SELECT RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
    ];
    same_effect("c2", cases);
}

#[test]
fn subqueries_exists_and_folding() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT RAISE(IGNORE) AND new.x=5; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE RAISE(IGNORE) OR new.x; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE RAISE(IGNORE) AND 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE RAISE(IGNORE) AND 'a'; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE RAISE(IGNORE) AND (1-1); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE RAISE(IGNORE) AND false; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE 1 OR RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c"],
        ),
    ];
    same_effect("c3", cases);
}

#[test]
fn terms_without_a_column_run_before_the_rows() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE e(v); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e WHERE e.v=1 AND abs(-9223372036854775808)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e WHERE e.v=1 AND abs(-9223372036854775808)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); CREATE TABLE f(w); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e JOIN f ON abs(-9223372036854775808) WHERE zeroblob(1000000000000)"#,
            &["e", "f", "r"],
        ),
        (
            r#"CREATE TABLE e(v); CREATE TABLE f(w); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e JOIN f ON f.w AND abs(-9223372036854775808)"#,
            &["e", "f", "r"],
        ),
        (
            r#"CREATE TABLE e(v); CREATE TABLE f(w); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e LEFT JOIN f ON abs(-9223372036854775808)"#,
            &["e", "f", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(1); CREATE TABLE f(w); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e LEFT JOIN f ON abs(-9223372036854775808)"#,
            &["e", "f", "r"],
        ),
        (
            r#"CREATE TABLE e(v);"#,
            r#"DELETE FROM e WHERE v=1 AND abs(-9223372036854775808)"#,
            &["e"],
        ),
        (
            r#"CREATE TABLE e(v);"#,
            r#"UPDATE e SET v=2 WHERE v=1 AND abs(-9223372036854775808)"#,
            &["e"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT count(*) FROM e WHERE 0"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT v FROM e WHERE v IN (SELECT v FROM e AS i WHERE e.v = 2 AND 1)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT (SELECT count(*) FROM e AS i WHERE o.v = 2) FROM e AS o"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES(1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT v FROM e WHERE EXISTS (SELECT nosuch FROM e)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v PRIMARY KEY); INSERT INTO e VALUES(1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT v FROM e WHERE v=1 AND abs(-9223372036854775808)"#,
            &["e", "r"],
        ),
    ];
    same_effect("c4", cases);
}

#[test]
fn coalesce_join_and_the_message() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT coalesce(NULLIF(new.a, 2), RAISE(IGNORE)); END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT ifnull(NULLIF(new.a, 2), RAISE(IGNORE)); END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT 1 FROM t WHERE t.a = 7 AND new.a = 2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT 1 WHERE EXISTS (SELECT RAISE(IGNORE)) AND new.a = 2 AND RAISE(IGNORE); END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(FAIL, x'4142') WHERE new.a = 2; END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, 'n' || count(*)) FROM t; END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
        (
            r#"CREATE TABLE t(a); CREATE TRIGGER g BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, 'n' || count(*)) FROM t GROUP BY 1; END;"#,
            r#"INSERT INTO t VALUES (1), (2), (3)"#,
            &["t"],
        ),
    ];
    same_effect("c5", cases);
}

/// SQLite drops the `ORDER BY` of a `SELECT` whose rows nobody reads: a
/// `SELECT` in a body (before it is resolved) and the `SELECT` of `EXISTS`
/// (after it is resolved). Its terms never run. `IN`, a scalar subquery and
/// `INSERT ... SELECT` keep it.
#[test]
fn an_order_by_that_nobody_reads() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END LIMIT 1; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 ORDER BY RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY abs(-9223372036854775808); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY 5; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY nosuch; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e ORDER BY (SELECT RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e UNION ALL SELECT 3 ORDER BY RAISE(IGNORE); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT v FROM e UNION ALL SELECT 3 ORDER BY 7; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY 5); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY 0); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY nosuch); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY abs(-9223372036854775808)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY (SELECT RAISE(IGNORE))); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT count(*) FROM e ORDER BY RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT DISTINCT v FROM e ORDER BY RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e ORDER BY count(*)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v AS w FROM e ORDER BY w); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v, RAISE(IGNORE) AS r FROM e ORDER BY r DESC LIMIT 1); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v, RAISE(IGNORE) FROM e ORDER BY 2); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v, RAISE(IGNORE) FROM e ORDER BY 3); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT RAISE(IGNORE) FROM e ORDER BY nosuch); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e UNION ALL SELECT 3 ORDER BY RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE EXISTS (SELECT v FROM e WHERE v = new.x ORDER BY RAISE(IGNORE)); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE NOT EXISTS (SELECT v FROM e ORDER BY RAISE(IGNORE) LIMIT 1 OFFSET 1); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT 1 WHERE new.x IN (SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN SELECT (SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END); END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TRIGGER g BEFORE INSERT ON c BEGIN INSERT INTO e SELECT v + 10 FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(IGNORE) END; END;"#,
            r#"INSERT INTO c VALUES(1),(2),(3)"#,
            &["c", "e"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT EXISTS (SELECT abs(-9223372036854775808), v AS w FROM e ORDER BY w)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT EXISTS (SELECT v FROM e ORDER BY abs(-9223372036854775808) LIMIT 1 OFFSET 1)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT EXISTS (SELECT nosuch FROM e)"#,
            &["e", "r"],
        ),
        (
            r#"CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); CREATE TABLE r(n);"#,
            r#"INSERT INTO r SELECT EXISTS (SELECT v FROM e ORDER BY count(*))"#,
            &["e", "r"],
        ),
    ];
    same_effect("order", cases);
}

/// A body `SELECT` with `EXISTS (<select>)`, or with `<from>` as its `FROM`,
/// for `CREATE TABLE c(x)` and `e(v)` with the rows 1 and 2.
fn body(statement: &str) -> String {
    format!(
        "CREATE TABLE c(x); CREATE TABLE e(v); INSERT INTO e VALUES (1),(2); \
         CREATE TRIGGER g BEFORE INSERT ON c BEGIN {statement}; END;"
    )
}

/// `CASE WHEN new.x = 2 THEN RAISE(IGNORE) END`: it skips the row 2 when it
/// runs.
const SKIP_2: &str = "CASE WHEN new.x = 2 THEN RAISE(IGNORE) END";

#[test]
fn the_result_columns_of_exists_never_run() {
    let exists = |select: String| body(&format!("SELECT 1 WHERE EXISTS ({select})"));
    let setups = [
        exists(format!("SELECT DISTINCT {SKIP_2} FROM e")),
        exists(format!("SELECT {SKIP_2}, count(*) FROM e")),
        exists(format!("SELECT max(v), {SKIP_2} FROM e GROUP BY v")),
        exists(
            "SELECT CASE WHEN new.x = 2 THEN RAISE(ABORT, 'boom') END FROM e GROUP BY v HAVING 1"
                .to_string(),
        ),
        exists(format!("SELECT DISTINCT {SKIP_2} FROM e WHERE v = new.x")),
        exists(format!("SELECT {SKIP_2} FROM e LIMIT 1 OFFSET 1")),
        exists(format!("SELECT {SKIP_2} AS v FROM e GROUP BY v")),
        exists(format!("SELECT *, {SKIP_2} FROM e GROUP BY 1")),
        // These run the expression of the column, as in SQLite.
        exists(format!(
            "SELECT {SKIP_2} AS r FROM e GROUP BY v HAVING r IS NULL"
        )),
        exists(format!("SELECT count({SKIP_2}) FROM e")),
        exists(format!("SELECT {SKIP_2} FROM e GROUP BY 1")),
        exists(format!("SELECT {SKIP_2} AS r FROM e GROUP BY r")),
        exists(format!("SELECT *, {SKIP_2} FROM e GROUP BY 2")),
    ];
    let cases: Vec<(&str, &str, &[&str])> = setups
        .iter()
        .map(|setup| {
            (
                setup.as_str(),
                "INSERT INTO c VALUES(1),(2),(3)",
                &["c", "e"][..],
            )
        })
        .collect();
    same_effect("exists-columns", &cases);
}

#[test]
fn the_order_by_of_a_from_subquery_that_sqlite_keeps() {
    let setups = [
        body(&format!(
            "SELECT count(*) FROM (SELECT v FROM e ORDER BY {SKIP_2})"
        )),
        body(&format!(
            "SELECT v FROM (SELECT v FROM e ORDER BY {SKIP_2}) GROUP BY v"
        )),
        body(&format!(
            "SELECT * FROM (SELECT DISTINCT v FROM e ORDER BY {SKIP_2})"
        )),
        body(&format!(
            "SELECT * FROM (SELECT v, count(*) FROM e GROUP BY v ORDER BY {SKIP_2})"
        )),
        body(&format!(
            "SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2} LIMIT 1 OFFSET 1)"
        )),
        body(&format!(
            "INSERT INTO e SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2})"
        )),
        body(&format!(
            "SELECT 1 UNION ALL SELECT count(*) FROM (SELECT v FROM e ORDER BY {SKIP_2})"
        )),
    ];
    let cases: Vec<(&str, &str, &[&str])> = setups
        .iter()
        .map(|setup| {
            (
                setup.as_str(),
                "INSERT INTO c VALUES(1),(2),(3)",
                &["c", "e"][..],
            )
        })
        .collect();
    same_effect("from-order-kept", &cases);
}

/// SQLite flattens these subqueries and drops their `ORDER BY`, so the
/// `RAISE` never runs; `rsqlite` refuses it (README, "Known differences").
#[test]
fn a_raise_in_the_order_by_of_a_flattened_from_subquery_is_refused() {
    let statements = [
        format!("SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2})"),
        format!("SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2} LIMIT 5)"),
        format!("SELECT v FROM (SELECT v FROM e ORDER BY {SKIP_2}) WHERE v > 0"),
        format!("SELECT 1 WHERE EXISTS (SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2}))"),
        "SELECT * FROM (SELECT v FROM e ORDER BY CASE WHEN new.x = 2 THEN RAISE(ABORT, 'boom') END)"
            .to_string(),
        format!("SELECT * FROM e AS f, (SELECT v FROM e ORDER BY {SKIP_2})"),
        format!("SELECT * FROM (SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2}))"),
        // SQLite drops the whole term, also a subquery in it.
        format!("SELECT * FROM (SELECT v FROM e ORDER BY (SELECT {SKIP_2}))"),
        format!(
            "SELECT 1 WHERE EXISTS (SELECT * FROM (SELECT v FROM e ORDER BY (SELECT {SKIP_2})))"
        ),
        format!("SELECT * FROM (SELECT v FROM e ORDER BY 1 IN (SELECT {SKIP_2}))"),
        // Nobody reads the rows of a compound `SELECT` either.
        format!("SELECT 1 UNION ALL SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2})"),
        format!("SELECT 0 UNION SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2})"),
        format!("SELECT * FROM (SELECT v FROM e ORDER BY {SKIP_2}) EXCEPT SELECT 5"),
    ];
    let sql = "INSERT INTO c VALUES(1),(2),(3)";
    let want = "unsupported: RAISE in the ORDER BY of a subquery in FROM whose rows nobody reads";
    for (index, statement) in statements.iter().enumerate() {
        let twins = Twins::new(&format!("raise-from-order-{index}"), &body(statement));
        reference::exec(&twins.theirs, sql).unwrap();
        let rows = reference::query(&twins.theirs, "SELECT x FROM c").unwrap();
        let all: Vec<_> = (1..=3).map(|x| vec![reference::Val::Int(x)]).collect();
        assert_eq!(rows, all, "{statement}");
        let got = run(&twins.ours, sql).unwrap_err().to_string();
        assert_eq!(got, want, "{statement}");
        assert!(rsqlite_rows(&twins.ours, "SELECT x FROM c")
            .unwrap()
            .is_empty());
    }
}
