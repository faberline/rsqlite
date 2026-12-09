//! `INSTEAD OF` triggers on views, compared with the reference program: an
//! `INSERT`, `UPDATE` or `DELETE` on a view runs them. See `write::Twins`.

use crate::differential::rsqlite_rows;
use crate::write::Twins;

/// A table, a log and a view of the table. `t` has three rows.
const SETUP: &str = "CREATE TABLE t(a INTEGER, b TEXT, c); CREATE TABLE log(e, o, n); \
    INSERT INTO t VALUES (1, 'x', 10), (2, 'y', 20), (3, 'z', 30); \
    CREATE VIEW v AS SELECT a, b, c + 0 AS d FROM t;";

/// Each statement must be accepted by both programs.
fn accept(twins: &Twins, statements: &[&str]) {
    for sql in statements {
        assert!(twins.step(sql), "{sql}");
    }
}

/// Each statement must be refused by both programs with the same message.
fn refuse(twins: &Twins, statements: &[&str]) {
    for sql in statements {
        assert!(!twins.step(sql), "{sql}");
    }
}

#[test]
fn create_instead_of_trigger_matches_the_reference() {
    let twins = Twins::new("instead-create", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN INSERT INTO log VALUES \
             ('i', NULL, quote(new.a) || quote(new.b) || quote(new.d)); END",
            "CREATE TRIGGER gu INSTEAD OF UPDATE OF b ON V FOR EACH ROW BEGIN SELECT 1; END",
            "CREATE TRIGGER gd INSTEAD OF DELETE ON v WHEN old.a > 1 BEGIN SELECT 1; END",
        ],
    );
    twins.compare(&["t", "log"]);
    accept(&twins, &["DROP TRIGGER gu"]);
    twins.compare(&["t", "log"]);
    // The triggers of the view go with it.
    accept(&twins, &["DROP VIEW v"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn create_instead_of_errors_match_the_reference() {
    let twins = Twins::new("instead-create-errors", SETUP);
    accept(
        &twins,
        &["CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"],
    );
    refuse(
        &twins,
        &[
            "CREATE TRIGGER h INSTEAD OF INSERT ON t BEGIN SELECT 1; END",
            "CREATE TRIGGER h INSTEAD OF INSERT ON T BEGIN SELECT 1; END",
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN SELECT 1; END",
            "CREATE TRIGGER h BEFORE INSERT ON v BEGIN SELECT 1; END",
            "CREATE TRIGGER h AFTER INSERT ON v BEGIN SELECT 1; END",
            "CREATE TRIGGER h INSTEAD OF DELETE ON nope BEGIN SELECT 1; END",
        ],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn insert_into_a_view_runs_its_trigger() {
    let twins = Twins::new("instead-insert", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN INSERT INTO log VALUES ('i', \
             quote(new.a) || ',' || quote(new.b) || ',' || quote(new.d), \
             typeof(new.a) || typeof(new.b) || typeof(new.d)); END",
            "INSERT INTO v VALUES ('1', 2, '3')",
            "INSERT INTO v(b) VALUES ('q')",
            "INSERT INTO v(rowid, a) VALUES (9, 2)",
            "INSERT INTO v DEFAULT VALUES",
            "INSERT INTO v SELECT a + 10, b, d FROM v",
            "INSERT INTO v VALUES (4, 'w', 40), (5, 'u', 50)",
        ],
    );
    refuse(
        &twins,
        &[
            "INSERT INTO v(zz) VALUES (1)",
            "INSERT INTO v VALUES (1)",
            "INSERT INTO v(a) VALUES (1, 2)",
            "INSERT INTO v VALUES (1, 2, 3) ON CONFLICT DO NOTHING",
        ],
    );
    twins.compare(&["t", "log"]);
}

#[test]
fn update_of_a_view_runs_its_trigger() {
    let twins = Twins::new("instead-update", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gu INSTEAD OF UPDATE ON v BEGIN INSERT INTO log VALUES ('u', \
             quote(old.a) || quote(old.b) || quote(old.d), \
             quote(new.a) || typeof(new.a) || quote(new.b) || quote(new.d) || typeof(new.d)); END",
            "UPDATE v SET a = '11', b = 12, d = '13' WHERE a = 1",
            "UPDATE v SET b = b || '!' WHERE a < 3",
            "UPDATE v SET rowid = 99 WHERE a = 3",
            "UPDATE v SET a = 0 WHERE 0",
            "UPDATE v SET a = 0 WHERE b = 'none'",
        ],
    );
    refuse(&twins, &["UPDATE v SET zz = 1", "UPDATE v SET a = zz"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn update_of_columns_that_no_trigger_names_is_an_error() {
    let twins = Twins::new("instead-update-of", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gu INSTEAD OF UPDATE OF b ON v BEGIN \
             INSERT INTO log VALUES ('u', old.a, new.b); END",
            "UPDATE v SET b = 'k' WHERE a = 2",
        ],
    );
    refuse(&twins, &["UPDATE v SET d = 0"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn delete_from_a_view_runs_its_trigger() {
    let twins = Twins::new("instead-delete", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gd INSTEAD OF DELETE ON v WHEN old.a > 1 BEGIN \
             DELETE FROM t WHERE a = old.a; INSERT INTO log VALUES ('d', old.a, old.d); END",
            "DELETE FROM v WHERE d < 25",
        ],
    );
    refuse(&twins, &["DELETE FROM v WHERE rowid > 0"]);
    accept(&twins, &["DELETE FROM v"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn a_view_without_a_trigger_cannot_change() {
    let twins = Twins::new("instead-none", SETUP);
    accept(
        &twins,
        &["CREATE TRIGGER gd INSTEAD OF DELETE ON v BEGIN SELECT 1; END"],
    );
    refuse(
        &twins,
        &[
            "INSERT INTO v VALUES (1, 2, 3)",
            "INSERT INTO v(zz) VALUES (1)",
            "UPDATE v SET a = 1",
            "INSERT INTO v VALUES (1, 2, 3) ON CONFLICT DO NOTHING",
        ],
    );
    twins.compare(&["t", "log"]);

    let twins = Twins::new("instead-none-delete", SETUP);
    accept(
        &twins,
        &["CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN SELECT 1; END"],
    );
    refuse(&twins, &["DELETE FROM v WHERE zz"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn raise_and_the_or_clause_in_an_instead_of_trigger() {
    // `RAISE(IGNORE)` ends the triggers of one row; the next row goes on.
    let twins = Twins::new("instead-ignore", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER h INSTEAD OF DELETE ON v BEGIN \
             INSERT INTO log VALUES ('h', old.a, NULL); \
             SELECT RAISE(IGNORE) WHERE old.a = 1; \
             INSERT INTO log VALUES ('h2', old.a, NULL); END",
            "CREATE TRIGGER h0 INSTEAD OF DELETE ON v BEGIN \
             INSERT INTO log VALUES ('h0', old.a, NULL); END",
            "DELETE FROM v",
        ],
    );
    twins.compare(&["t", "log"]);

    // `RAISE(ABORT)` undoes the statement.
    let twins = Twins::new("instead-abort", SETUP);
    accept(
        &twins,
        &["CREATE TRIGGER gu INSTEAD OF UPDATE ON v BEGIN \
           SELECT RAISE(ABORT, 'no') WHERE old.a = 2; \
           INSERT INTO log VALUES ('u', old.a, NULL); END"],
    );
    refuse(&twins, &["UPDATE v SET b = 1"]);
    twins.compare(&["t", "log"]);

    // The `OR` clause of the statement passes to the bodies.
    let setup = "CREATE TABLE t(a UNIQUE, b TEXT, c); CREATE TABLE log(e, o, n); \
        INSERT INTO t VALUES (1, 'x', 10); CREATE VIEW v AS SELECT a, b, c + 0 AS d FROM t;";
    let twins = Twins::new("instead-or", setup);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN \
             INSERT INTO t VALUES (new.a, new.b, new.d); END",
            "INSERT OR IGNORE INTO v VALUES (1, 'p', 1), (3, 'q', 3)",
        ],
    );
    refuse(&twins, &["INSERT INTO v VALUES (1, 'r', 1)"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn rowid_of_a_view_in_a_trigger_is_an_error() {
    let twins = Twins::new("instead-rowid", SETUP);
    accept(
        &twins,
        &["CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN SELECT new.rowid; END"],
    );
    refuse(&twins, &["INSERT INTO v VALUES (1, 2, 3)"]);
    twins.compare(&["t", "log"]);
}

#[test]
fn returning_on_a_view_is_unsupported() {
    let twins = Twins::new("instead-returning", SETUP);
    accept(
        &twins,
        &[
            "CREATE TRIGGER gi INSTEAD OF INSERT ON v BEGIN SELECT 1; END",
            "CREATE TRIGGER gu INSTEAD OF UPDATE ON v BEGIN SELECT 1; END",
            "CREATE TRIGGER gd INSTEAD OF DELETE ON v BEGIN SELECT 1; END",
        ],
    );
    for sql in [
        "INSERT INTO v VALUES (1, 2, 3) RETURNING *",
        "UPDATE v SET a = 1 RETURNING *",
        "DELETE FROM v RETURNING *",
    ] {
        let error = rsqlite_rows(&twins.ours, sql).unwrap_err();
        assert_eq!(error, "unsupported: RETURNING on a view", "{sql}");
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_view_over_a_join_runs_its_trigger() {
    let setup = "CREATE TABLE t(a INTEGER, b TEXT, c); CREATE TABLE log(e, o, n); \
        CREATE TABLE u(a INTEGER, w); \
        INSERT INTO t VALUES (1, 'x', 10), (2, 'y', 20), (3, 'z', 30); \
        INSERT INTO u VALUES (1, 'one'), (3, 'three'); \
        CREATE VIEW j AS SELECT t.a, t.b, u.w FROM t JOIN u ON u.a = t.a;";
    let twins = Twins::new("instead-join", setup);
    accept(
        &twins,
        &[
            "CREATE TRIGGER ju INSTEAD OF UPDATE OF w ON j BEGIN \
             UPDATE u SET w = new.w WHERE a = old.a; \
             INSERT INTO log VALUES ('u', old.w, new.w); END",
            "CREATE TRIGGER jd INSTEAD OF DELETE ON j BEGIN \
             DELETE FROM t WHERE a = old.a; INSERT INTO log VALUES ('d', old.a, old.b); END",
            "UPDATE j SET w = upper(w) WHERE w LIKE 't%'",
            "DELETE FROM j WHERE w = 'one'",
        ],
    );
    twins.compare(&["t", "u", "log"]);
}

#[test]
fn a_body_write_to_its_own_view_does_nothing() {
    // The running trigger counts as a matching trigger, but it does not
    // fire again: the nested write changes nothing and the body goes on.
    let cases = [
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN \
             INSERT INTO log VALUES ('i', new.a, NULL); \
             INSERT INTO v VALUES (new.a + 1, new.b, new.d); \
             INSERT INTO log VALUES ('after', new.a, NULL); END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF UPDATE ON v BEGIN UPDATE v SET b = 'z'; \
             INSERT INTO log VALUES ('u', old.a, NULL); END",
            "UPDATE v SET b = 'q' WHERE a = 1",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF DELETE ON v BEGIN DELETE FROM v; \
             INSERT INTO log VALUES ('d', old.a, NULL); END",
            "DELETE FROM v WHERE a = 1",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN \
             INSERT INTO v SELECT a, b, d FROM v; INSERT INTO log VALUES ('s', new.a, NULL); END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
    ];
    for (index, (trigger, sql)) in cases.iter().enumerate() {
        let twins = Twins::new(&format!("instead-self-{index}"), SETUP);
        accept(&twins, &[trigger, sql]);
        twins.compare(&["t", "log"]);
    }

    // The nested write still checks its statement, as in SQLite.
    let errors = [
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN INSERT INTO v VALUES (1); END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN INSERT INTO v(zz) VALUES (1); END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN \
             INSERT INTO v VALUES (1, 2, 3) ON CONFLICT DO NOTHING; END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF UPDATE ON v BEGIN UPDATE v SET zz = 1; END",
            "UPDATE v SET a = 1",
        ),
        (
            "CREATE TRIGGER g INSTEAD OF DELETE ON v BEGIN DELETE FROM v WHERE zz; END",
            "DELETE FROM v WHERE a = 1",
        ),
        // A write to the view for an event with no trigger at all.
        (
            "CREATE TRIGGER g INSTEAD OF INSERT ON v BEGIN UPDATE v SET a = 1; END",
            "INSERT INTO v VALUES (1, 2, 3)",
        ),
    ];
    for (index, (trigger, sql)) in errors.iter().enumerate() {
        let twins = Twins::new(&format!("instead-self-error-{index}"), SETUP);
        accept(&twins, &[trigger]);
        refuse(&twins, &[sql]);
        twins.compare(&["t", "log"]);
    }
}
