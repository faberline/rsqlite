//! The triggers of `INSERT ... ON CONFLICT ... DO UPDATE` and `DO NOTHING`,
//! compared with the reference program: a row that `DO UPDATE` changes fires
//! the `UPDATE` triggers of the table. Each test has two files that get the
//! same statements (see `write::Twins`).

use crate::differential::rsqlite_rows;
use crate::reference::{self, Val};
use crate::write::Twins;

/// A table with a rowid key and a `UNIQUE` column, two rows, and a log.
const SETUP: &str = "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); \
    CREATE TABLE log(x); \
    INSERT INTO t VALUES(1,'x','c1','d1'),(2,'y','c2','d2');";

/// A trigger for each time and each change. Each one writes its name, OLD
/// and NEW to the log.
const LOGGERS: &str = "\
    CREATE TRIGGER bi BEFORE INSERT ON t BEGIN \
        INSERT INTO log VALUES('bi '||new.a||','||new.b||','||new.c||','||new.d); END; \
    CREATE TRIGGER ai AFTER INSERT ON t BEGIN \
        INSERT INTO log VALUES('ai '||new.a||','||new.b||','||new.c||','||new.d); END; \
    CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN \
        INSERT INTO log VALUES('bu '||old.a||','||old.b||','||old.c||','||old.d\
            ||' > '||new.a||','||new.b||','||new.c||','||new.d); END; \
    CREATE TRIGGER au AFTER UPDATE ON t BEGIN \
        INSERT INTO log VALUES('au '||old.a||','||old.b||','||old.c||','||old.d\
            ||' > '||new.a||','||new.b||','||new.c||','||new.d); END;";

/// `sql` gives the same rows in both programs.
fn same_rows(twins: &Twins, sql: &str) -> Vec<Vec<Val>> {
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want, "{sql}");
    got
}

/// The log of rsqlite, which `compare` proved equal to the log of the
/// reference program.
fn log(twins: &Twins) -> Vec<String> {
    twins.compare(&["t", "log"]);
    let rows = same_rows(twins, "SELECT x FROM log ORDER BY rowid");
    rows.into_iter()
        .map(|row| match &row[0] {
            Val::Text(text) => text.clone(),
            other => format!("{other}"),
        })
        .collect()
}

#[test]
fn each_kind_of_row_fires_its_triggers() {
    let twins = Twins::new("upsert-trigger-kinds", SETUP);
    assert!(twins.step(LOGGERS));
    // The first row has a conflict, the second row has none.
    assert!(twins.step(
        "INSERT INTO t VALUES(5,'x','n','nd'),(6,'q','m','md') \
         ON CONFLICT(b) DO UPDATE SET c=excluded.c"
    ));
    assert_eq!(
        log(&twins),
        [
            "bi 5,x,n,nd",
            "bu 1,x,c1,d1 > 1,x,n,d1",
            "au 1,x,c1,d1 > 1,x,n,d1",
            "bi 6,q,m,md",
            "ai 6,q,m,md",
        ]
    );
    assert!(twins.step("DELETE FROM log"));
    // `DO NOTHING`, and a `WHERE` that is false or NULL: no UPDATE trigger.
    assert!(twins.step("INSERT INTO t VALUES(7,'x','n','nd') ON CONFLICT(b) DO NOTHING"));
    assert!(
        twins.step("INSERT INTO t VALUES(8,'y','n','nd') ON CONFLICT(b) DO UPDATE SET c=1 WHERE 0")
    );
    assert!(twins
        .step("INSERT INTO t VALUES(9,'y','n','nd') ON CONFLICT(b) DO UPDATE SET c=1 WHERE NULL"));
    assert_eq!(log(&twins), ["bi 7,x,n,nd", "bi 8,y,n,nd", "bi 9,y,n,nd"]);
}

#[test]
fn new_has_the_rowid_of_the_statement_and_of_set() {
    let twins = Twins::new("upsert-trigger-rowid", SETUP);
    assert!(twins.step(LOGGERS));
    // The statement gives no rowid: -1 in the BEFORE INSERT trigger. `SET`
    // moves the row.
    assert!(twins.step(
        "INSERT INTO t(b,c,d) VALUES('x','n','nd') \
         ON CONFLICT(b) DO UPDATE SET c=excluded.c, a=10"
    ));
    assert_eq!(
        log(&twins),
        [
            "bi -1,x,n,nd",
            "bu 1,x,c1,d1 > 10,x,n,d1",
            "au 1,x,c1,d1 > 10,x,n,d1",
        ]
    );
}

#[test]
fn update_of_looks_at_the_set_list_of_its_clause() {
    let twins = Twins::new("upsert-trigger-of", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER bc BEFORE UPDATE OF c ON t BEGIN INSERT INTO log VALUES('bc'); END; \
         CREATE TRIGGER ac AFTER UPDATE OF C ON t BEGIN INSERT INTO log VALUES('ac'); END; \
         CREATE TRIGGER bd BEFORE UPDATE OF d ON t BEGIN INSERT INTO log VALUES('bd'); END; \
         CREATE TRIGGER ad AFTER UPDATE OF d, c ON t BEGIN INSERT INTO log VALUES('ad'); END; \
         CREATE TRIGGER aa AFTER UPDATE OF a ON t BEGIN INSERT INTO log VALUES('aa'); END;"
    ));
    assert!(twins.step("INSERT INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) DO UPDATE SET c=1"));
    assert_eq!(log(&twins), ["bc", "ad", "ac"]);
    assert!(twins.step("DELETE FROM log"));
    // Two clauses: the second one takes the row, with its own `SET` list.
    let two = "ON CONFLICT(b) DO UPDATE SET c=2 ON CONFLICT(a) DO UPDATE SET d=3";
    assert!(twins.step(&format!("INSERT INTO t VALUES(1,'zz','n','nd') {two}")));
    assert_eq!(log(&twins), ["bd", "ad"]);
    assert!(twins.step("DELETE FROM log"));
    assert!(twins.step(&format!("INSERT INTO t VALUES(7,'y','n','nd') {two}")));
    assert_eq!(log(&twins), ["bc", "ad", "ac"]);
    assert!(twins.step("DELETE FROM log"));
    // `UPDATE OF a` compares names: `rowid` is not `a`.
    assert!(
        twins.step("INSERT INTO t VALUES(7,'y','n','nd') ON CONFLICT(b) DO UPDATE SET rowid=40")
    );
    assert_eq!(log(&twins), Vec::<String>::new());
    assert!(twins.step("INSERT INTO t VALUES(7,'y','n','nd') ON CONFLICT(b) DO UPDATE SET a=41"));
    assert_eq!(log(&twins), ["aa"]);
}

#[test]
fn when_reads_new_and_old() {
    let twins = Twins::new("upsert-trigger-when", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER bu BEFORE UPDATE ON t WHEN new.c <> old.c BEGIN \
            INSERT INTO log VALUES('bu '||old.c||'>'||new.c); END; \
         CREATE TRIGGER au AFTER UPDATE ON t WHEN old.a = 2 BEGIN \
            INSERT INTO log VALUES('au '||new.c); END;"
    ));
    assert!(twins.step(
        "INSERT INTO t VALUES(5,'x','c1','e'),(6,'x','n','e'),(7,'y','m','e') \
         ON CONFLICT(b) DO UPDATE SET c=excluded.c"
    ));
    assert_eq!(log(&twins), ["bu c1>n", "bu c2>m", "au m"]);
}

#[test]
fn a_before_trigger_changes_or_deletes_the_target() {
    let twins = Twins::new("upsert-trigger-before-change", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN \
            UPDATE t SET d='trg', c='trgc' WHERE a=old.a; END; \
         CREATE TRIGGER au AFTER UPDATE ON t BEGIN \
            INSERT INTO log VALUES(old.c||','||old.d||' > '||new.c||','||new.d); END;"
    ));
    // `c` is in `SET`: it keeps the value from before the trigger. `d` is
    // not: it takes the value of the trigger.
    let rows = same_rows(
        &twins,
        "INSERT INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) \
         DO UPDATE SET c=excluded.c||c RETURNING *",
    );
    let text = |text: &str| Val::Text(text.to_string());
    assert_eq!(rows, [[Val::Int(1), text("x"), text("nc1"), text("trg")]]);
    // The UPDATE of the body fires the AFTER trigger too.
    assert_eq!(log(&twins), ["c1,d1 > trgc,trg", "c1,d1 > nc1,trg"]);

    let twins = Twins::new("upsert-trigger-before-delete", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN DELETE FROM t WHERE a=old.a; END; \
         CREATE TRIGGER au AFTER UPDATE ON t BEGIN INSERT INTO log VALUES('au'); END;"
    ));
    let rows = same_rows(
        &twins,
        "INSERT INTO t VALUES(5,'x','n','nd'),(6,'z','k','kd') ON CONFLICT(b) \
         DO UPDATE SET c=excluded.c RETURNING a",
    );
    assert_eq!(rows, [[Val::Int(6)]]);
    assert_eq!(log(&twins), Vec::<String>::new());
}

#[test]
fn raise_ignore_in_before_and_in_after() {
    let twins = Twins::new("upsert-trigger-ignore-before", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN \
            INSERT INTO log VALUES('bu'); SELECT RAISE(IGNORE); END; \
         CREATE TRIGGER au AFTER UPDATE ON t BEGIN INSERT INTO log VALUES('au'); END;"
    ));
    let sql = "INSERT INTO t VALUES(5,'x','n','nd'),(6,'z','k','kd') ON CONFLICT(b) \
         DO UPDATE SET c=excluded.c RETURNING a, c";
    // The row keeps its values, and the statement goes on.
    assert_eq!(
        same_rows(&twins, sql),
        [[Val::Int(6), Val::Text("k".into())]]
    );
    assert_eq!(log(&twins), ["bu"]);

    let twins = Twins::new("upsert-trigger-ignore-after", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER au AFTER UPDATE ON t BEGIN \
            INSERT INTO log VALUES('au'); SELECT RAISE(IGNORE); END;"
    ));
    // The row stays changed, and it is in `RETURNING`.
    assert_eq!(same_rows(&twins, sql).len(), 2);
    assert_eq!(log(&twins), ["au"]);
}

#[test]
fn raise_with_a_message() {
    let upsert = "INSERT INTO t VALUES(6,'z','k','kd'),(5,'x','n','nd') \
        ON CONFLICT(b) DO UPDATE SET c=excluded.c";
    for time in ["BEFORE", "AFTER"] {
        for action in ["ABORT", "FAIL", "ROLLBACK"] {
            let name = format!("upsert-trigger-raise-{time}-{action}");
            let twins = Twins::new(&name, SETUP);
            assert!(twins.step(&format!(
                "CREATE TRIGGER g {time} UPDATE ON t BEGIN \
                    INSERT INTO log VALUES('g'); SELECT RAISE({action}, 'no more'); END;"
            )));
            // `step` compares the message with the message of the reference.
            assert!(!twins.step(upsert), "{name}");
            twins.compare(&["t", "log"]);
            // In a transaction, ROLLBACK also undoes the first statement.
            let script = format!("BEGIN; INSERT INTO t VALUES(9,'w','k','kd'); {upsert}");
            assert!(!twins.step(&script), "{name}");
            twins.compare(&["t", "log"]);
        }
    }
}

#[test]
fn the_bodies_run_with_abort() {
    let setup =
        format!("{SETUP} CREATE TABLE u(k UNIQUE, v); INSERT INTO u VALUES(1,'old'),(2,'two');");
    let bodies = [
        "INSERT OR IGNORE INTO u VALUES(1,'new')",
        "INSERT OR REPLACE INTO u VALUES(1,'new')",
        "UPDATE OR IGNORE u SET k=1 WHERE k=2",
        "INSERT INTO u VALUES(1,'new')",
    ];
    let mut count = 0;
    for body in bodies {
        for time in ["BEFORE", "AFTER"] {
            for or in ["", "OR IGNORE", "OR REPLACE", "OR FAIL"] {
                count += 1;
                let twins = Twins::new(&format!("upsert-trigger-abort-{count}"), &setup);
                assert!(twins.step(&format!(
                    "CREATE TRIGGER g {time} UPDATE ON t BEGIN {body}; END"
                )));
                let sql = format!(
                    "INSERT {or} INTO t VALUES(6,'z','k','kd'),(5,'x','n','nd') \
                     ON CONFLICT(b) DO UPDATE SET c=excluded.c"
                );
                assert!(!twins.step(&sql), "{sql} with {body}");
                let got = crate::write::run(&twins.ours, &sql).unwrap_err();
                let message = got.to_string();
                assert!(
                    message.contains("UNIQUE constraint failed: u.k"),
                    "{message}"
                );
                twins.compare(&["t", "u"]);
            }
        }
    }
    // The INSERT triggers of the same statement keep its `OR` clause.
    let twins = Twins::new("upsert-trigger-abort-insert", &setup);
    assert!(
        twins.step("CREATE TRIGGER g BEFORE INSERT ON t BEGIN INSERT INTO u VALUES(1,'new'); END")
    );
    assert!(twins.step(
        "INSERT OR IGNORE INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) DO UPDATE SET c=excluded.c"
    ));
    twins.compare(&["t", "u"]);
}

#[test]
fn the_names_of_a_trigger_are_checked_before_the_first_row() {
    let bad = "BEGIN INSERT INTO log VALUES(new.nosuch); END";
    let message = "no such column: new.nosuch";
    let refused = |twins: &Twins, sql: &str| {
        assert!(!twins.step(sql), "{sql}");
        let got = crate::write::run(&twins.ours, sql).unwrap_err().to_string();
        assert!(got.contains(message), "{sql}: {got}");
        twins.compare(&["t", "log"]);
    };
    for time in ["BEFORE", "AFTER"] {
        let twins = Twins::new(&format!("upsert-trigger-names-{time}"), SETUP);
        assert!(twins.step(&format!("CREATE TRIGGER g {time} UPDATE OF d ON t {bad}")));
        // No row has a conflict.
        refused(
            &twins,
            "INSERT INTO t VALUES(6,'z','k','kd') ON CONFLICT(b) DO UPDATE SET d=1",
        );
        // The first clause takes the row; the trigger is of the second clause.
        refused(
            &twins,
            "INSERT INTO t VALUES(6,'x','k','kd') \
             ON CONFLICT(b) DO UPDATE SET c=1 ON CONFLICT(a) DO UPDATE SET d=1",
        );
        // The trigger does not fire for this `SET` list, and `DO NOTHING`
        // fires no UPDATE trigger.
        assert!(twins.step("INSERT INTO t VALUES(6,'x','k','kd') ON CONFLICT(b) DO UPDATE SET c=1"));
        assert!(twins.step("INSERT INTO t VALUES(6,'x','k','kd') ON CONFLICT(b) DO NOTHING"));
        assert!(twins.step(
            "INSERT INTO t VALUES(6,'x','k','kd') \
             ON CONFLICT(b) DO NOTHING ON CONFLICT(a) DO UPDATE SET c=1"
        ));
        twins.compare(&["t", "log"]);
    }
}

#[test]
fn an_error_of_the_change_comes_after_the_before_triggers() {
    let twins = Twins::new("upsert-trigger-error", SETUP);
    assert!(twins.step(LOGGERS));
    assert!(!twins.step("INSERT INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) DO UPDATE SET b='y'"));
    assert!(!twins.step("INSERT INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) DO UPDATE SET a='q'"));
    assert_eq!(log(&twins), Vec::<String>::new());
}

#[test]
fn do_update_in_a_trigger_body() {
    // The trigger of the same table does not fire again.
    let twins = Twins::new("upsert-trigger-recursion", SETUP);
    assert!(twins.step(
        "CREATE TRIGGER au AFTER UPDATE ON t BEGIN \
            INSERT INTO log VALUES('au '||new.a); \
            INSERT INTO t VALUES(8,'y','r','rd') ON CONFLICT(b) DO UPDATE SET c='rec'; END;"
    ));
    assert!(twins
        .step("INSERT INTO t VALUES(5,'x','n','nd') ON CONFLICT(b) DO UPDATE SET c=excluded.c"));
    assert_eq!(log(&twins), ["au 1"]);

    // A `DO UPDATE` of a body fires the UPDATE triggers of its table.
    let setup = format!("{SETUP} CREATE TABLE src(v);");
    let twins = Twins::new("upsert-trigger-nested", &setup);
    assert!(twins.step(LOGGERS));
    assert!(twins.step(
        "CREATE TRIGGER s AFTER INSERT ON src BEGIN \
            INSERT INTO t VALUES(9,'y',new.v,0) ON CONFLICT(b) DO UPDATE SET d=excluded.c; END;"
    ));
    assert!(twins.step("INSERT INTO src VALUES('one'),('two')"));
    assert_eq!(log(&twins).len(), 6);
    twins.compare(&["src"]);
}

#[test]
fn many_upserts_with_triggers_keep_the_file_correct() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE, b INT, c INT); \
        CREATE INDEX tb ON t(b); CREATE TABLE log(x, y); CREATE INDEX lx ON log(x); \
        CREATE TRIGGER bu BEFORE UPDATE ON t BEGIN \
            INSERT INTO log VALUES(old.b, new.b); END; \
        CREATE TRIGGER au AFTER UPDATE OF b ON t WHEN new.b % 3 = 0 BEGIN \
            UPDATE t SET c = c + 1 WHERE id = new.id; \
            DELETE FROM log WHERE x < new.b - 500; END; \
        CREATE TRIGGER ai AFTER INSERT ON t BEGIN INSERT INTO log VALUES(NULL, new.a); END;";
    let twins = Twins::new("upsert-trigger-many", setup);
    for i in 0..200 {
        let sql = format!(
            "INSERT INTO t VALUES(NULL, {}, {i}, {}) ON CONFLICT(a) \
            DO UPDATE SET b=b+excluded.b, c=excluded.c",
            i % 17,
            i + 1000
        );
        assert!(twins.step(&sql), "{sql}");
    }
    twins.compare(&["t", "log"]);
}

#[test]
fn a_clause_that_cannot_take_a_row_is_not_checked() {
    let bad =
        "CREATE TRIGGER g AFTER UPDATE OF d ON t BEGIN INSERT INTO log VALUES(new.nosuch); END";
    let message = "no such column: new.nosuch";
    // (the table, the statement, whether the name check runs)
    let key_b = "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d)";
    let key_b_d = "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d UNIQUE)";
    let no_key = "CREATE TABLE t(a INTEGER PRIMARY KEY, c, d)";
    let no_alias = "CREATE TABLE t(b UNIQUE, c, d)";
    let cases = [
        // The statement gives no rowid: the rowid has no conflict.
        (key_b, "INSERT INTO t(b) VALUES(98) ON CONFLICT(a) DO UPDATE SET d=1", false),
        (key_b, "INSERT INTO t(b) SELECT 5 WHERE true ON CONFLICT(a) DO UPDATE SET d=1", false),
        (key_b, "INSERT INTO t(a,b) VALUES(NULL,98) ON CONFLICT(a) DO UPDATE SET d=1", true),
        (key_b, "INSERT INTO t VALUES(NULL,98,1,1) ON CONFLICT(a) DO UPDATE SET d=1", true),
        (key_b, "INSERT INTO t(rowid,b) VALUES(7,98) ON CONFLICT(a) DO UPDATE SET d=1", true),
        (no_alias, "INSERT INTO t VALUES(98,1,1) ON CONFLICT(rowid) DO UPDATE SET d=1", false),
        (no_alias, "INSERT INTO t(rowid,b) VALUES(5,1) ON CONFLICT(rowid) DO UPDATE SET d=1", true),
        // A clause without a target takes the keys that are left.
        (key_b, "INSERT INTO t(b) VALUES(98) ON CONFLICT DO UPDATE SET d=1", true),
        (no_key, "INSERT INTO t(d) VALUES(98) ON CONFLICT DO UPDATE SET d=1", false),
        (no_key, "INSERT INTO t(a,d) VALUES(1,2) ON CONFLICT DO UPDATE SET d=1", true),
        (
            key_b,
            "INSERT INTO t(b) VALUES(98) ON CONFLICT(b) DO UPDATE SET b=1 ON CONFLICT DO UPDATE SET d=1",
            false,
        ),
        (
            key_b,
            "INSERT INTO t(b) VALUES(98) ON CONFLICT(b) DO NOTHING ON CONFLICT DO UPDATE SET d=1",
            false,
        ),
        (
            key_b_d,
            "INSERT INTO t(b) VALUES(98) ON CONFLICT(b) DO UPDATE SET b=1 ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        (
            no_key,
            "INSERT INTO t(a,d) VALUES(1,2) ON CONFLICT(a) DO UPDATE SET c=1 ON CONFLICT DO UPDATE SET d=1",
            false,
        ),
        (
            key_b,
            "INSERT INTO t(a,b) VALUES(1,2) ON CONFLICT(b) DO UPDATE SET b=1 ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        // A target names one index: a second index with the same columns
        // stays for the clause without a target.
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(b)",
            "INSERT INTO t(c) VALUES(2) ON CONFLICT(b) DO NOTHING ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b, c, d, UNIQUE(b,c)); CREATE UNIQUE INDEX i2 ON t(b,c)",
            "INSERT INTO t(b,c) SELECT 1,2 WHERE false ON CONFLICT(c,b) DO UPDATE SET c=1 ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        // Each clause with the same target names the same index: the second
        // one takes no row, and the other index stays.
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(b)",
            "INSERT INTO t(b,c) VALUES(1,2) ON CONFLICT(b) DO NOTHING ON CONFLICT(b) DO UPDATE SET d=1",
            false,
        ),
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(b)",
            "INSERT INTO t(b,c) VALUES(1,2) ON CONFLICT(b) DO NOTHING ON CONFLICT(b) DO NOTHING \
             ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(b); \
             CREATE UNIQUE INDEX i3 ON t(b)",
            "INSERT INTO t(b,c) VALUES(1,2) ON CONFLICT(b) DO NOTHING ON CONFLICT(b) DO NOTHING \
             ON CONFLICT(b) DO UPDATE SET d=1",
            false,
        ),
        (
            "CREATE TABLE t(a INTEGER PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(b)",
            "INSERT INTO t(a,b) VALUES(1,2) ON CONFLICT(a) DO NOTHING ON CONFLICT(b) DO NOTHING \
             ON CONFLICT(b) DO NOTHING ON CONFLICT(a) DO NOTHING ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        (
            "CREATE TABLE t(a TEXT PRIMARY KEY, b UNIQUE, c, d); CREATE UNIQUE INDEX i2 ON t(a)",
            "INSERT INTO t(a,b) VALUES('x',2) ON CONFLICT(a) DO NOTHING ON CONFLICT(b) DO NOTHING \
             ON CONFLICT(a) DO NOTHING ON CONFLICT DO UPDATE SET d=1",
            true,
        ),
        // An earlier clause has the same key.
        (
            key_b,
            "INSERT INTO t(a,b) VALUES(1,2) ON CONFLICT(b) DO UPDATE SET b=1 ON CONFLICT(b) DO UPDATE SET d=1",
            false,
        ),
    ];
    for (index, (table, sql, checked)) in cases.into_iter().enumerate() {
        let setup = format!("{table}; CREATE TABLE log(x);");
        let twins = Twins::new(&format!("upsert-trigger-reach-{index}"), &setup);
        assert!(twins.step(bad));
        assert_eq!(twins.step(sql), !checked, "{sql}");
        if checked {
            let got = crate::write::run(&twins.ours, sql).unwrap_err().to_string();
            assert!(got.contains(message), "{sql}: {got}");
        }
        twins.compare(&["t", "log"]);
    }
}

#[test]
fn a_trigger_that_inserts_gets_the_rowids_after_the_row() {
    let setup = "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b UNIQUE, c); \
        INSERT INTO t VALUES(1,10,'x'),(2,20,'y');";
    for time in ["BEFORE", "AFTER"] {
        let twins = Twins::new(&format!("upsert-trigger-sequence-{time}"), setup);
        assert!(twins.step(&format!(
            "CREATE TRIGGER g {time} UPDATE ON t BEGIN \
                INSERT INTO t(b) VALUES(old.b*100); INSERT INTO t(b) VALUES(old.b*1000); END"
        )));
        assert!(
            twins.step("INSERT INTO t(b,c) VALUES(10,1) ON CONFLICT(b) DO UPDATE SET c=excluded.c")
        );
        twins.compare(&["t", "sqlite_sequence"]);
        // The sequence did not go back: no rowid is used again.
        assert!(twins.step("DELETE FROM t WHERE a > 2"));
        assert!(twins.step("INSERT INTO t(b) VALUES(99)"));
        twins.compare(&["t", "sqlite_sequence"]);
        // A rowid of the statement counts too, and so do several rows.
        assert!(twins.step(
            "INSERT INTO t(a,b,c) VALUES(50,20,1),(NULL,99,2),(NULL,7,3) \
             ON CONFLICT(b) DO UPDATE SET c=excluded.c"
        ));
        twins.compare(&["t", "sqlite_sequence"]);
    }
}

#[test]
fn a_row_that_fails_gives_the_sequence_back() {
    // The sequence has a row: the next rowid comes after the rows that stay.
    let twins = Twins::new(
        "upsert-trigger-sequence-fail",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b UNIQUE, c); \
         INSERT INTO t(b) VALUES('a');",
    );
    assert!(!twins.step("INSERT OR FAIL INTO t(a,b) VALUES(5,'x'),(100,'a')"));
    assert!(twins.step("INSERT INTO t(b) VALUES('n')"));
    twins.compare(&["t", "sqlite_sequence"]);
    assert!(!twins.step("INSERT OR FAIL INTO t(b) VALUES('p'),('q'),('a'),('r')"));
    assert!(twins.step("INSERT INTO t(b) VALUES('s')"));
    twins.compare(&["t", "sqlite_sequence"]);

    // The sequence has no row: none is left.
    let twins = Twins::new(
        "upsert-trigger-sequence-fail-first",
        "CREATE TABLE u(a INTEGER PRIMARY KEY AUTOINCREMENT, b NOT NULL);",
    );
    assert!(!twins.step("INSERT OR FAIL INTO u(a,b) VALUES(5,NULL)"));
    twins.compare(&["u", "sqlite_sequence"]);
    assert!(twins.step("INSERT INTO u(b) VALUES(1)"));
    twins.compare(&["u", "sqlite_sequence"]);

    // An `UPDATE` trigger inserts a row and then fails: the row stays, and
    // the sequence is the one from before the source row.
    let twins = Twins::new(
        "upsert-trigger-sequence-raise",
        "CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b UNIQUE, c); \
         INSERT INTO t VALUES(1,10,'x'),(2,20,'y'); \
         CREATE TRIGGER g AFTER UPDATE ON t BEGIN \
            INSERT INTO t(b) VALUES(old.b*100); SELECT RAISE(FAIL,'f'); END;",
    );
    assert!(
        !twins.step("INSERT INTO t(b,c) VALUES(10,1) ON CONFLICT(b) DO UPDATE SET c=excluded.c")
    );
    twins.compare(&["t", "sqlite_sequence"]);
    assert!(twins.step("INSERT INTO t(b) VALUES(7)"));
    twins.compare(&["t", "sqlite_sequence"]);
}
