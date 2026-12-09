//! Triggers, compared with the reference program: `CREATE TRIGGER`,
//! `DROP TRIGGER`, and BEFORE and AFTER triggers that fire in rsqlite. See
//! `write::Twins`.

use crate::differential::rsqlite_rows;
use crate::reference::{self, Val};
use crate::write::{check, Twins};
use rsqlite::{Database, Value};

/// Two tables and a log. `t` has two rows.
const SETUP: &str = "CREATE TABLE t(a INTEGER, b TEXT); CREATE TABLE log(x); \
    INSERT INTO t VALUES (1, 'x'), (2, 'y');";

#[test]
fn create_trigger_matches_the_reference() {
    let twins = Twins::new("trigger-create", SETUP);
    assert!(
        twins.step("CREATE TRIGGER g1 AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END")
    );
    assert!(twins.step(
        "CREATE TRIGGER g2 BEFORE UPDATE OF a, b ON t FOR EACH ROW WHEN old.a > 1 \
         BEGIN UPDATE log SET x = 1; DELETE FROM log WHERE x = 2; SELECT 1; END"
    ));
    assert!(twins.step("CREATE TRIGGER g3 DELETE ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER IF NOT EXISTS g1 AFTER INSERT ON t BEGIN SELECT 1; END"));
    // The stored text of each trigger is the text of SQLite.
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_made_by_rsqlite_fires_in_the_reference() {
    let twins = Twins::new("trigger-fires", SETUP);
    assert!(twins
        .step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a * 10); END"));
    // The reference program runs the insert on the file that rsqlite made.
    reference::exec(&twins.ours, "INSERT INTO t VALUES (7, 'z')").unwrap();
    let rows = reference::query(&twins.ours, "SELECT x FROM log ORDER BY rowid").unwrap();
    assert_eq!(rows, vec![vec![Val::Int(70)]]);
    check(&twins.ours);
}

#[test]
fn a_trigger_made_by_the_reference_is_read_by_rsqlite() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); \
        CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); END;";
    let twins = Twins::new("trigger-read", setup);
    assert!(twins.step("DROP TRIGGER g"));
    twins.compare(&["t", "log"]);

    let twins = Twins::new("trigger-read-table", setup);
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["log"]);
}

#[test]
fn drop_trigger_matches_the_reference() {
    let twins = Twins::new("trigger-drop", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("DROP TRIGGER g"));
    assert!(!twins.step("DROP TRIGGER g"));
    assert!(twins.step("DROP TRIGGER IF EXISTS g"));
    twins.compare(&["t", "log"]);
}

#[test]
fn create_trigger_errors_match_the_reference() {
    let twins = Twins::new("trigger-errors", SETUP);
    assert!(twins.step("CREATE VIEW v AS SELECT a FROM t"));
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"));
    for sql in [
        "CREATE TRIGGER h AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER h AFTER INSERT ON v BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN INSERT INTO main.log VALUES (1); END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN SELECT 1 END",
        "CREATE TRIGGER h AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER g AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER IF NOT EXISTS g AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON nope BEGIN SELECT 1; END",
        "CREATE TRIGGER g AFTER INSERT ON v BEGIN SELECT 1; END",
        "CREATE TRIGGER sqlite_x AFTER INSERT ON sqlite_schema BEGIN SELECT 1; END",
        // A missing name that starts with `sqlite_` is `no such table`.
        "CREATE TRIGGER g AFTER INSERT ON sqlite_nope BEGIN SELECT 1; END",
        // The schema table is a system table.
        "CREATE TRIGGER g AFTER INSERT ON sqlite_master BEGIN SELECT 1; END",
    ] {
        assert!(!twins.step(sql), "{sql}");
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_on_a_temp_table_is_unsupported() {
    let twins = Twins::new("trigger-temp", SETUP);
    let mut db = Database::open(&twins.ours).unwrap();
    db.query("CREATE TEMP TABLE tt(a)").unwrap();
    let error = db
        .query("CREATE TRIGGER g AFTER INSERT ON tt BEGIN SELECT 1; END")
        .unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    // A temp table hides the main table of the same name.
    db.query("CREATE TEMP TABLE t(a)").unwrap();
    let error = db
        .query("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END")
        .unwrap_err();
    assert!(error.to_string().starts_with("unsupported"), "{error}");
    let rows = db
        .query("SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Integer(0)]]);
}

#[test]
fn a_table_name_keeps_its_spelling() {
    let twins = Twins::new("trigger-spelling", SETUP);
    assert!(twins.step("CREATE TRIGGER g AFTER INSERT ON T BEGIN SELECT 1; END"));
    twins.compare(&["t", "log"]);
    // The trigger goes with the table, whatever its spelling.
    assert!(twins.step("DROP TABLE t"));
    twins.compare(&["log"]);
}

#[test]
fn a_body_with_an_unknown_table_is_accepted() {
    let twins = Twins::new("trigger-unknown-table", SETUP);
    twins.step("CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO nowhere VALUES (1); END");
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_and_a_table_can_share_a_name() {
    let twins = Twins::new("trigger-names", SETUP);
    assert!(twins.step("CREATE TRIGGER t AFTER INSERT ON t BEGIN SELECT 1; END"));
    assert!(twins.step("CREATE TRIGGER log AFTER INSERT ON t BEGIN SELECT 1; END"));
    twins.compare(&["t", "log"]);
}

#[test]
fn several_statements_in_one_text() {
    let twins = Twins::new("trigger-several", SETUP);
    let sql = "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END; \
        DROP TRIGGER g; SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'";
    assert!(twins.step(sql));
    let count = reference::query(
        &twins.ours,
        "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'",
    )
    .unwrap();
    assert_eq!(count, vec![vec![Val::Int(0)]]);
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_in_a_transaction_rolls_back() {
    let twins = Twins::new("trigger-rollback", SETUP);
    assert!(twins.step("BEGIN; CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END; ROLLBACK"));
    let count = reference::query(
        &twins.ours,
        "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'",
    )
    .unwrap();
    assert_eq!(count, vec![vec![Val::Int(0)]]);
    twins.compare(&["t", "log"]);
}

#[test]
fn integrity_check_after_trigger_ddl() {
    let twins = Twins::new("trigger-integrity", SETUP);
    for n in 0..30 {
        assert!(twins.step(&format!(
            "CREATE TRIGGER g{n} AFTER INSERT ON t BEGIN SELECT {n}; END"
        )));
    }
    for n in 0..15 {
        assert!(twins.step(&format!("DROP TRIGGER g{n}")));
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_body_that_sqlite_refuses_is_not_stored() {
    // SQLite refuses RETURNING and DEFAULT VALUES in a trigger body. rsqlite
    // must refuse them too: a stored trigger that the reference cannot parse
    // makes the whole file unreadable for it.
    let twins = Twins::new("trigger-refused-body", SETUP);
    for sql in [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (1) RETURNING x; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO log VALUES (1) RETURNING x; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT a FROM t WHERE 1 RETURNING *; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE log SET x=1 RETURNING x; END",
        "CREATE TRIGGER g AFTER UPDATE ON t BEGIN delete from log returning *; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log DEFAULT VALUES; END",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN REPLACE INTO log DEFAULT VALUES; END",
    ] {
        assert!(!twins.step(sql), "{sql}");
    }
    assert!(twins.step("INSERT INTO t VALUES (3, 'z')"));
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_that_rsqlite_cannot_read_keeps_the_table_read_only() {
    let setup = "CREATE TABLE t(a); \
        CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT CURRENT_TIMESTAMP; END;";
    let twins = Twins::new("trigger-unreadable", setup);
    let message = rsqlite_rows(&twins.ours, "INSERT INTO t VALUES (1)").unwrap_err();
    assert!(message.starts_with("unsupported"), "{message}");
    assert!(
        message.contains("a trigger that rsqlite cannot read"),
        "{message}"
    );
}

/// Run each statement of `steps` on the two files; each one must succeed.
fn steps(twins: &Twins, steps: &[&str]) {
    for sql in steps {
        assert!(twins.step(sql), "{sql}");
    }
}

#[test]
fn after_insert_triggers_fire_newest_first() {
    let mut setup = String::from(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a INTEGER, b TEXT); CREATE TABLE log(x);",
    );
    for name in ["g1", "g0", "g2"] {
        setup.push_str(&format!(
            "CREATE TRIGGER {name} AFTER INSERT ON t BEGIN INSERT INTO log VALUES \
             ('{name} ' || new.id || ' ' || new.a || ' ' || NEW.B || ' ' || new.rowid); END;"
        ));
    }
    let twins = Twins::new("trigger-order", &setup);
    steps(
        &twins,
        &[
            "INSERT INTO t(a, b) VALUES ('1', 2), (3, 'x')",
            "INSERT INTO t VALUES (10, 4, 4)",
        ],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn after_update_and_update_of() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a, b, c); CREATE TABLE log(x); \
        INSERT INTO t VALUES (1, 1, 2, 3); \
        CREATE TRIGGER g AFTER UPDATE OF a, b ON t BEGIN \
          INSERT INTO log VALUES ('ab ' || old.a || '>' || new.a); END; \
        CREATE TRIGGER h AFTER UPDATE OF id ON t BEGIN \
          INSERT INTO log VALUES ('id ' || old.id || '>' || new.id); END; \
        CREATE TRIGGER k AFTER UPDATE OF zz ON t BEGIN INSERT INTO log VALUES ('zz'); END; \
        CREATE TRIGGER m AFTER UPDATE ON t BEGIN \
          INSERT INTO log VALUES ('all ' || old.c || '>' || new.c); END;";
    let twins = Twins::new("trigger-update-of", setup);
    steps(
        &twins,
        &[
            "UPDATE t SET c = 9",
            "UPDATE t SET b = b",
            "UPDATE t SET A = 5",
            "UPDATE t SET rowid = 7",
            "UPDATE t SET id = 8",
        ],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn after_delete_sees_old() {
    let setup = "CREATE TABLE t(a, b); CREATE TABLE log(x, y); \
        INSERT INTO t VALUES (1, 'p'), (2, 'q'), (3, 'r'); \
        CREATE TRIGGER g AFTER DELETE ON t BEGIN INSERT INTO log VALUES (old.a, old.rowid); END;";
    let twins = Twins::new("trigger-delete", setup);
    steps(&twins, &["DELETE FROM t WHERE a >= 2", "DELETE FROM t"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn when_skips_the_body() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); \
        CREATE TRIGGER g AFTER INSERT ON t WHEN new.a BEGIN INSERT INTO log VALUES (new.a); END; \
        CREATE TRIGGER h AFTER INSERT ON t WHEN (SELECT count(*) FROM log) < 2 BEGIN \
          INSERT INTO log VALUES ('h' || new.a); END;";
    let twins = Twins::new("trigger-when", setup);
    steps(
        &twins,
        &["INSERT INTO t VALUES (NULL), (0), (2), ('x'), (5)"],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn new_and_old_have_no_affinity() {
    let setup = "CREATE TABLE t(a INTEGER, b TEXT); CREATE TABLE u(c TEXT); \
        INSERT INTO u VALUES ('1'); CREATE TABLE log(p, q, r, s, v); \
        CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT typeof(new.a), \
          new.a = '1', new.b = 1, new.a IN ('1'), (SELECT count(*) FROM u WHERE c = new.a); END;";
    let twins = Twins::new("trigger-affinity", setup);
    steps(&twins, &["INSERT INTO t VALUES ('1', 1)"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn rows_are_read_again_after_a_trigger_changed_them() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); INSERT INTO t VALUES (1), (2), (3);";
    let twins = Twins::new(
        "trigger-per-row",
        &format!(
            "{setup} CREATE TRIGGER g AFTER UPDATE ON t BEGIN \
             INSERT INTO log SELECT group_concat(a) FROM t; END;"
        ),
    );
    steps(&twins, &["UPDATE t SET a = a * 10"]);
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-gone",
        &format!(
            "{setup} CREATE TRIGGER g AFTER DELETE ON t BEGIN \
             DELETE FROM t WHERE a = old.a + 1; INSERT INTO log VALUES (old.a); END;"
        ),
    );
    steps(&twins, &["DELETE FROM t"]);
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-changed",
        &format!(
            "{setup} CREATE TRIGGER g AFTER UPDATE ON t BEGIN \
             UPDATE t SET a = a + 100 WHERE rowid = old.rowid + 1; \
             INSERT INTO log VALUES (old.a || '>' || new.a); END;"
        ),
    );
    steps(&twins, &["UPDATE t SET a = a + 1"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_does_not_fire_while_it_runs() {
    let twins = Twins::new(
        "trigger-self",
        "CREATE TABLE t(a); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO t VALUES (new.a + 1); END;",
    );
    steps(&twins, &["INSERT INTO t VALUES (1)"]);
    twins.compare(&["t"]);

    let twins = Twins::new(
        "trigger-mutual",
        "CREATE TABLE t(a); CREATE TABLE u(b); \
         CREATE TRIGGER g1 AFTER INSERT ON t BEGIN INSERT INTO u VALUES (new.a + 1); END; \
         CREATE TRIGGER g2 AFTER INSERT ON u BEGIN INSERT INTO t VALUES (new.b + 1); END;",
    );
    steps(&twins, &["INSERT INTO t VALUES (1)"]);
    twins.compare(&["t", "u"]);
}

#[test]
fn the_outer_or_clause_wins() {
    let setup = "CREATE TABLE t(a); CREATE TABLE u(b UNIQUE); INSERT INTO u VALUES (1), (5);";
    let twins = Twins::new(
        "trigger-or-ignore",
        &format!(
            "{setup} CREATE TRIGGER g AFTER INSERT ON t BEGIN \
             INSERT OR IGNORE INTO u VALUES (5); END;"
        ),
    );
    assert!(!twins.step("INSERT OR ABORT INTO t VALUES (9)"));
    assert!(twins.step("INSERT INTO t VALUES (9)"));
    twins.compare(&["t", "u"]);

    let twins = Twins::new(
        "trigger-or-actions",
        &format!(
            "{setup} CREATE TRIGGER g AFTER INSERT ON t BEGIN \
             INSERT INTO u VALUES (new.a); INSERT INTO u VALUES (new.a + 100); END;"
        ),
    );
    assert!(twins.step("INSERT OR IGNORE INTO t VALUES (5), (1), (7)"));
    assert!(!twins.step("INSERT OR FAIL INTO t VALUES (8), (1), (6)"));
    assert!(!twins.step("INSERT INTO t VALUES (20), (1)"));
    assert!(twins.step("BEGIN"));
    assert!(twins.step("INSERT INTO t VALUES (30)"));
    assert!(!twins.step("INSERT OR ROLLBACK INTO t VALUES (1)"));
    assert!(!twins.step("COMMIT"));
    twins.compare(&["t", "u"]);

    let twins = Twins::new(
        "trigger-or-replace",
        &format!(
            "{setup} CREATE TRIGGER g AFTER INSERT ON t BEGIN \
             INSERT OR REPLACE INTO u VALUES (new.a); END;"
        ),
    );
    steps(&twins, &["INSERT INTO t VALUES (5)"]);
    twins.compare(&["t", "u"]);

    let twins = Twins::new(
        "trigger-outer-replace",
        &format!(
            "{setup} CREATE TABLE w(b UNIQUE, c); INSERT INTO w VALUES (1, 'old'); \
             CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO w VALUES (new.a, 'new'); END;"
        ),
    );
    steps(&twins, &["REPLACE INTO t VALUES (1)"]);
    twins.compare(&["t", "u", "w"]);
}

#[test]
fn name_errors_come_before_any_change() {
    let setup = "CREATE TABLE t(a); CREATE TABLE log(x); INSERT INTO t VALUES (1);";
    let cases = [
        (
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (old.a); END",
            "INSERT INTO t VALUES (2)",
        ),
        (
            "CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (NEW.zz); END",
            "INSERT INTO t VALUES (2)",
        ),
        (
            "CREATE TRIGGER g AFTER DELETE ON t WHEN new.a > 0 BEGIN SELECT 1; END",
            "DELETE FROM t WHERE 0",
        ),
        (
            "CREATE TRIGGER g AFTER DELETE ON t BEGIN UPDATE log SET x = OLD.zz; END",
            "DELETE FROM t WHERE 0",
        ),
        (
            "CREATE TRIGGER g AFTER UPDATE ON t BEGIN DELETE FROM log WHERE x = old.nope; END",
            "UPDATE t SET a = 1 WHERE 0",
        ),
    ];
    for (trigger, statement) in cases {
        let twins = Twins::new("trigger-name-error", setup);
        assert!(twins.step(trigger), "{trigger}");
        assert!(!twins.step(statement), "{statement}");
        twins.compare(&["t", "log"]);
    }
}

#[test]
fn names_in_the_body() {
    let twins = Twins::new(
        "trigger-from-new",
        "CREATE TABLE new(a); CREATE TABLE t(a); CREATE TABLE log(x); \
         INSERT INTO new VALUES (99); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT new.a FROM new; \
           INSERT INTO log SELECT old.a FROM t AS old WHERE old.a = new.a; END;",
    );
    steps(&twins, &["INSERT INTO t VALUES (3)"]);
    twins.compare(&["new", "t", "log"]);

    let twins = Twins::new(
        "trigger-rowid-column",
        "CREATE TABLE t(rowid, a); CREATE TABLE log(x); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.rowid); \
           INSERT INTO log VALUES (new.oid); END;",
    );
    steps(&twins, &["INSERT INTO t VALUES ('r', 3)"]);
    twins.compare(&["log"]);

    let twins = Twins::new(
        "trigger-plain-names",
        "CREATE TABLE t(a); CREATE TABLE u(a); CREATE TABLE log(x); INSERT INTO u VALUES (7); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN \
           INSERT INTO log SELECT a FROM u WHERE a <> new.a; UPDATE u SET a = new.a + a; END;",
    );
    steps(&twins, &["INSERT INTO t VALUES (1)"]);
    twins.compare(&["t", "u", "log"]);
}

#[test]
fn new_in_many_expression_forms() {
    let setup = "CREATE TABLE t(a, b); CREATE TABLE u(k, v); CREATE TABLE log(x); \
        INSERT INTO u VALUES (1, 'one'), (2, 'two'), (3, 'three'); \
        CREATE TRIGGER g AFTER INSERT ON t BEGIN \
          INSERT INTO log SELECT CASE WHEN new.a > 1 THEN -new.a ELSE ~new.a END; \
          INSERT INTO log SELECT v FROM u WHERE k IN (new.a, new.a + 1) \
            AND v LIKE '%' || substr(new.b, 1, 1) || '%' ORDER BY k; \
          INSERT INTO log SELECT count(*) FROM u JOIN u AS w ON w.k = u.k + new.a \
            GROUP BY u.k HAVING u.k < new.a + 2; \
          INSERT INTO log SELECT CAST(new.a AS TEXT) || x FROM (SELECT v AS x FROM u WHERE k = new.a); \
          INSERT INTO log SELECT k FROM u WHERE EXISTS (SELECT 1 FROM u AS z WHERE z.k = new.a) \
            AND k IN (SELECT k FROM u WHERE k <= new.a) UNION SELECT new.a * 100; \
          INSERT INTO log SELECT (SELECT max(k) FROM u WHERE k < new.a); \
          UPDATE u SET v = v || new.b WHERE k = new.a; \
          DELETE FROM u WHERE k = new.a + 10; \
          INSERT INTO log SELECT * FROM (WITH w AS (SELECT new.a + 1 UNION SELECT 7) SELECT * FROM w); \
          INSERT INTO log SELECT * FROM (WITH w AS (SELECT new.a * 2) SELECT * FROM w); \
          SELECT 1 UNION SELECT new.a ORDER BY 1; \
          INSERT INTO log SELECT new.a > 5 OR new.a < 0; END;";
    let twins = Twins::new("trigger-forms", setup);
    steps(
        &twins,
        &[
            "INSERT INTO t VALUES (1, 'o')",
            "INSERT INTO t VALUES (2, 'w')",
        ],
    );
    twins.compare(&["t", "u", "log"]);
}

#[test]
fn insert_select_and_replace() {
    let twins = Twins::new(
        "trigger-insert-select",
        "CREATE TABLE t(a); CREATE TABLE log(x); INSERT INTO t VALUES (1); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log SELECT count(*) FROM t; END;",
    );
    steps(
        &twins,
        &[
            "INSERT INTO t SELECT a + 1 FROM t",
            "INSERT INTO t SELECT a + 10 FROM t",
        ],
    );
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-replace",
        "CREATE TABLE t(a UNIQUE); CREATE TABLE log(x); INSERT INTO t VALUES (1); \
         CREATE TRIGGER d AFTER DELETE ON t BEGIN INSERT INTO log VALUES ('del' || old.a); END; \
         CREATE TRIGGER i AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('ins' || new.a); END;",
    );
    steps(
        &twins,
        &[
            "INSERT OR REPLACE INTO t VALUES (1)",
            "INSERT OR IGNORE INTO t VALUES (1)",
            "UPDATE OR REPLACE t SET a = 1 WHERE 0",
        ],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn a_trigger_made_by_the_reference_fires_in_rsqlite() {
    let twins = Twins::new(
        "trigger-reference-made",
        "CREATE TABLE t(a); CREATE TABLE log(x); \
         CREATE TRIGGER g AFTER UPDATE ON t BEGIN INSERT INTO log VALUES (old.a || '>' || new.a); END; \
         INSERT INTO t VALUES (1);",
    );
    steps(&twins, &["UPDATE t SET a = a + 1"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn after_triggers_with_returning() {
    let twins = Twins::new(
        "trigger-returning",
        "CREATE TABLE t(a); CREATE TABLE log(x); \
         CREATE TRIGGER g AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.a); \
           SELECT 'hidden'; END;",
    );
    let sql = "INSERT INTO t VALUES (3), (4) RETURNING a";
    let mut db = Database::open(&twins.ours).unwrap();
    let rows = db.query(sql).unwrap().rows;
    assert_eq!(rows, vec![vec![Value::Integer(3)], vec![Value::Integer(4)]]);
    drop(db);
    reference::exec(&twins.theirs, sql).unwrap();
    twins.compare(&["t", "log"]);
}

/// The rows of `sql` in rsqlite and in the reference program must be equal.
/// `twins.ours` runs the statement in rsqlite and `twins.theirs` in the
/// reference program, so both files change in the same way.
fn same_rows(twins: &Twins, sql: &str) -> Vec<Vec<Val>> {
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want, "{sql}");
    got
}

#[test]
fn before_insert_sees_new() {
    let twins = Twins::new(
        "trigger-before-new",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, b TEXT, c INT DEFAULT 7 NOT NULL); \
         CREATE TABLE log(x); \
         CREATE TRIGGER bi BEFORE INSERT ON t BEGIN INSERT INTO log VALUES ('bi ' || \
         quote(NEW.rowid) || ' ' || quote(NEW.id) || ' ' || quote(NEW.b) || ' ' || \
         quote(NEW.c) || ' ' || typeof(NEW.b)); END; \
         CREATE TRIGGER ai AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('ai ' || \
         NEW.rowid || ' ' || NEW.id); END;",
    );
    steps(
        &twins,
        &[
            "INSERT INTO t(b) VALUES (5)",
            "INSERT INTO t VALUES (10, 'x', 1)",
            "INSERT INTO t(rowid, b) VALUES (20, 'y')",
            "INSERT INTO t(id, b) VALUES ('30', 'y')",
            "INSERT INTO t(id, b) VALUES (NULL, 'z')",
            "INSERT OR IGNORE INTO t VALUES (10, 'dup', 1)",
            "INSERT OR IGNORE INTO t(b, c) VALUES ('nn', NULL)",
            "INSERT INTO t(b) VALUES ('m'), ('n')",
        ],
    );
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-before-rowid",
        "CREATE TABLE n(c NOT NULL); CREATE TABLE log(x); \
         CREATE TRIGGER bn BEFORE INSERT ON n BEGIN INSERT INTO log VALUES (quote(NEW.rowid)); END;",
    );
    steps(
        &twins,
        &["INSERT INTO n(rowid, c) VALUES (NULL, 1), (5.0, 1), ('7', 1)"],
    );
    twins.compare(&["n", "log"]);
}

#[test]
fn the_rowid_type_comes_before_not_null() {
    let twins = Twins::new(
        "trigger-before-mismatch",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, c NOT NULL); CREATE TABLE nn(x NOT NULL);",
    );
    assert!(!twins.step("INSERT INTO t VALUES ('abc', NULL)"));
    steps(&twins, &["INSERT INTO t VALUES (1, 1)"]);
    assert!(!twins.step("UPDATE t SET a = 'x', c = NULL"));
    steps(
        &twins,
        &["CREATE TRIGGER bi BEFORE INSERT ON t BEGIN INSERT INTO nn VALUES (NULL); END"],
    );
    assert!(!twins.step("INSERT INTO t VALUES ('abc', 1)"));
    assert!(!twins.step("INSERT INTO t VALUES (2, 1)"));
    twins.compare(&["t", "nn"]);
}

#[test]
fn before_and_after_fire_per_row() {
    let twins = Twins::new(
        "trigger-before-per-row",
        "CREATE TABLE t(a, b); CREATE INDEX ib ON t(b); CREATE TABLE log(x); \
         INSERT INTO t VALUES (1, 10), (2, 20); \
         CREATE TRIGGER bi1 BEFORE INSERT ON t BEGIN INSERT INTO log VALUES ('bi1 ' || NEW.a); END; \
         CREATE TRIGGER bi0 BEFORE INSERT ON t BEGIN INSERT INTO log VALUES ('bi0 ' || NEW.a); END; \
         CREATE TRIGGER ai AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('ai ' || NEW.a); END;",
    );
    steps(
        &twins,
        &[
            "INSERT INTO t VALUES (3, 30), (4, 40)",
            "CREATE TRIGGER bu BEFORE UPDATE OF a ON t BEGIN \
             UPDATE t SET b = b + 100 WHERE rowid = OLD.rowid; END",
            "UPDATE t SET a = a * 10 WHERE a < 3",
            "UPDATE t SET b = b + 1 WHERE a = 3",
            "CREATE TRIGGER bd BEFORE DELETE ON t WHEN OLD.a = 3 BEGIN \
             UPDATE t SET b = -1 WHERE rowid = OLD.rowid; END",
            "DELETE FROM t WHERE a = 3",
        ],
    );
    twins.compare(&["t", "log"]);
    // `compare` ran `PRAGMA integrity_check`, so the keys of `ib` are right.
    same_rows(&twins, "SELECT b FROM t WHERE b > 0 ORDER BY b");
}

#[test]
fn a_before_trigger_changes_the_table_first() {
    let twins = Twins::new(
        "trigger-before-self",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b); CREATE TABLE log(x); \
         CREATE TRIGGER bi BEFORE INSERT ON t BEGIN \
         INSERT INTO log VALUES ('bi ' || quote(NEW.a) || ' ' || NEW.b); END; \
         CREATE TRIGGER bi2 BEFORE INSERT ON t WHEN NEW.b = 'self' BEGIN \
         INSERT INTO t(b) VALUES ('inner'); END; \
         CREATE TRIGGER ai AFTER INSERT ON t BEGIN INSERT INTO log VALUES ('ai ' || NEW.a); END;",
    );
    steps(&twins, &["INSERT INTO t(b) VALUES ('self')"]);
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-before-conflict",
        "CREATE TABLE v(a INTEGER PRIMARY KEY, b UNIQUE); \
         CREATE TRIGGER bv BEFORE INSERT ON v BEGIN INSERT INTO v VALUES (NEW.a, NEW.b); END;",
    );
    assert!(!twins.step("INSERT INTO v VALUES (1, 'x')"));
    twins.compare(&["v"]);

    let twins = Twins::new(
        "trigger-before-mutual",
        "CREATE TABLE t(a); CREATE TABLE u(b); \
         CREATE TRIGGER g1 BEFORE INSERT ON t BEGIN INSERT INTO u VALUES (NEW.a + 1); END; \
         CREATE TRIGGER g2 BEFORE INSERT ON u BEGIN INSERT INTO t VALUES (NEW.b + 1); END;",
    );
    steps(&twins, &["INSERT INTO t VALUES (1)"]);
    twins.compare(&["t", "u"]);
}

#[test]
fn before_update_reads_the_row_again() {
    let twins = Twins::new(
        "trigger-before-update",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b, c); CREATE TABLE log(x); \
         INSERT INTO t VALUES (1, 'b1', 'c1'), (2, 'b2', 'c2'), (3, 'b3', 'c3'); \
         CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN INSERT INTO log VALUES ('bu old=' || \
         OLD.b || ',' || OLD.c || ' new=' || NEW.b || ',' || NEW.c); \
         UPDATE t SET c = 'trig' WHERE a = OLD.a; DELETE FROM t WHERE a = 3 AND OLD.a = 2; END; \
         CREATE TRIGGER au AFTER UPDATE ON t BEGIN INSERT INTO log VALUES ('au old=' || \
         OLD.b || ',' || OLD.c || ' new=' || NEW.b || ',' || NEW.c); END;",
    );
    steps(&twins, &["UPDATE t SET b = b || '!'"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn before_update_of_and_returning() {
    let twins = Twins::new(
        "trigger-before-update-of",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b INT, c TEXT); CREATE TABLE log(x); \
         INSERT INTO t VALUES (1, 1, 'a'); \
         CREATE TRIGGER bu BEFORE UPDATE OF c ON t BEGIN INSERT INTO log VALUES ('bu ' || \
         typeof(NEW.b) || ' ' || typeof(NEW.c) || ' ' || NEW.rowid); END; \
         CREATE TRIGGER bw BEFORE UPDATE ON t WHEN NEW.b > 3 BEGIN \
         INSERT INTO log VALUES ('bw ' || NEW.b); END;",
    );
    same_rows(
        &twins,
        "UPDATE t SET b = '5', c = 5, a = a + 100 RETURNING *",
    );
    steps(&twins, &["UPDATE t SET b = 0"]);
    twins.compare(&["t", "log"]);

    let twins = Twins::new(
        "trigger-before-update-returning",
        "CREATE TABLE r(a INTEGER PRIMARY KEY, b); INSERT INTO r VALUES (2, 'b'); \
         CREATE TRIGGER bu BEFORE UPDATE ON r BEGIN UPDATE r SET b = 'trig' WHERE a = OLD.a; END;",
    );
    same_rows(&twins, "UPDATE r SET a = a + 10 RETURNING *");
    twins.compare(&["r"]);
}

#[test]
fn before_delete_reads_the_row_again() {
    let twins = Twins::new(
        "trigger-before-delete",
        "CREATE TABLE r(a INTEGER PRIMARY KEY, b); INSERT INTO r VALUES (1, 'a'), (2, 'b'); \
         CREATE TRIGGER br BEFORE DELETE ON r BEGIN UPDATE r SET b = 'z' WHERE a = OLD.a; END;",
    );
    same_rows(&twins, "DELETE FROM r WHERE a = 1 RETURNING *");
    twins.compare(&["r"]);

    let twins = Twins::new(
        "trigger-before-delete-gone",
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b); CREATE TABLE log(x); \
         INSERT INTO t VALUES (1, 1), (2, 2), (3, 3); \
         CREATE TRIGGER bd BEFORE DELETE ON t WHEN OLD.a = 1 BEGIN DELETE FROM t WHERE a = 1; \
         UPDATE t SET b = 'changed' WHERE a = 2; END; \
         CREATE TRIGGER ad AFTER DELETE ON t BEGIN \
         INSERT INTO log VALUES ('ad ' || OLD.a || ' ' || OLD.b); END;",
    );
    same_rows(&twins, "DELETE FROM t RETURNING a, b");
    twins.compare(&["t", "log"]);
}

#[test]
fn the_outer_or_clause_wins_in_a_before_trigger() {
    let twins = Twins::new(
        "trigger-before-or",
        "CREATE TABLE t(a); CREATE TABLE u(b UNIQUE); INSERT INTO u VALUES (5); \
         CREATE TRIGGER g BEFORE INSERT ON t BEGIN INSERT INTO u VALUES (5); END;",
    );
    assert!(twins.step("INSERT OR IGNORE INTO t VALUES (1)"));
    assert!(!twins.step("INSERT INTO t VALUES (2)"));
    twins.compare(&["t", "u"]);
}
