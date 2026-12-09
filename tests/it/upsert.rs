//! `INSERT ... ON CONFLICT ... DO NOTHING` (upsert), compared with the
//! reference program. Each test has two files that get the same statements
//! (see `write::Twins`).

use crate::differential::rsqlite_rows;
use crate::reference::{self, Val};
use crate::write::Twins;

/// A table with a rowid key, a `UNIQUE` column and a `UNIQUE` pair.
const SETUP: &str = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE, b INT, c INT, \
    UNIQUE(b,c)); INSERT INTO t VALUES(1,10,1,1),(2,20,2,2);";

const NO_MATCH: &str = "ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint";

/// The statement fails in both programs with the same message, which
/// contains `message`.
fn refused(twins: &Twins, sql: &str, message: &str) {
    assert!(!twins.step(sql), "{sql}");
    let got = crate::write::run(&twins.ours, sql).unwrap_err().to_string();
    assert!(got.contains(message), "{sql}: {got}");
}

#[test]
fn do_nothing_on_the_target_and_without_a_target() {
    let twins = Twins::new("upsert-target", SETUP);
    assert!(twins.step("INSERT INTO t VALUES(3,10,5,5) ON CONFLICT(a) DO NOTHING"));
    assert!(twins.step("INSERT INTO t VALUES(3,10,5,5) ON CONFLICT DO NOTHING"));
    assert!(twins.step("INSERT INTO t VALUES(1,99,5,5) ON CONFLICT DO NOTHING"));
    assert!(twins.step("INSERT INTO t VALUES(3,30,3,3) ON CONFLICT DO NOTHING"));
    twins.compare(&["t"]);
}

#[test]
fn the_target_is_checked_first() {
    let twins = Twins::new("upsert-first", SETUP);
    refused(
        &twins,
        "INSERT INTO t VALUES(1,99,5,5) ON CONFLICT(a) DO NOTHING",
        "UNIQUE constraint failed: t.id",
    );
    assert!(twins.step("INSERT INTO t VALUES(1,20,5,5) ON CONFLICT(a) DO NOTHING"));
    assert!(twins.step("INSERT INTO t VALUES(3,20,1,1) ON CONFLICT(a) DO NOTHING"));
    refused(
        &twins,
        "INSERT INTO t VALUES(3,11,1,1) ON CONFLICT(a) DO NOTHING",
        "UNIQUE constraint failed: t.b, t.c",
    );
    twins.compare(&["t"]);
}

#[test]
fn target_column_order_case_and_terms() {
    let twins = Twins::new("upsert-terms", SETUP);
    assert!(twins.step("INSERT INTO t VALUES(3,99,1,1) ON CONFLICT(c,b) DO NOTHING"));
    for term in ["A", "\"a\"", "T.a", "a ASC", "a DESC"] {
        let sql = format!("INSERT INTO t VALUES(3,10,7,7) ON CONFLICT({term}) DO NOTHING");
        assert!(twins.step(&sql), "{sql}");
    }
    for term in ["id", "rowid", "_rowid_", "oid"] {
        let sql = format!("INSERT INTO t VALUES(1,99,7,7) ON CONFLICT({term}) DO NOTHING");
        assert!(twins.step(&sql), "{sql}");
    }
    refused(
        &twins,
        "INSERT INTO t VALUES(4,10,7,7) ON CONFLICT(oid) DO NOTHING",
        "UNIQUE constraint failed: t.a",
    );
    assert!(twins.step("INSERT INTO main.t VALUES(3,10,7,7) ON CONFLICT(a) DO NOTHING"));
    // A term with the schema name: `main` for a table of the main schema.
    assert!(twins.step("INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(main.t.a) DO NOTHING"));
    assert!(twins.step("INSERT INTO main.t VALUES(3,10,7,7) ON CONFLICT(MAIN.T.a DESC) DO NOTHING"));
    twins.compare(&["t"]);
}

#[test]
fn targets_that_do_not_match() {
    let twins = Twins::new("upsert-no-match", SETUP);
    // Also for a row that conflicts with nothing.
    refused(
        &twins,
        "INSERT INTO t VALUES(9,99,9,9) ON CONFLICT(b) DO NOTHING",
        NO_MATCH,
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(9,99,9,9) ON CONFLICT(a,a) DO NOTHING",
        NO_MATCH,
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(9,99,9,9) ON CONFLICT(id,a) DO NOTHING",
        NO_MATCH,
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(zz) DO NOTHING",
        "no such column: zz",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(x.a) DO NOTHING",
        "no such column: x.a",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(temp.t.a) DO NOTHING",
        "no such column: temp.t.a",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(main.x.a) DO NOTHING",
        "no such column: main.x.a",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT() DO NOTHING",
        "near \")\": syntax error",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(a) DO SOMETHING",
        "near \"SOMETHING\": syntax error",
    );
    refused(
        &twins,
        "INSERT INTO t DEFAULT VALUES ON CONFLICT DO NOTHING",
        "near \"ON\": syntax error",
    );
    twins.compare(&["t"]);
}

#[test]
fn two_clauses() {
    let twins = Twins::new("upsert-two", SETUP);
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT DO NOTHING ON CONFLICT(a) DO NOTHING",
        "near \"ON\": syntax error",
    );
    assert!(twins.step(
        "INSERT INTO t VALUES(3,10,1,1) ON CONFLICT(a) DO NOTHING ON CONFLICT(b,c) DO NOTHING"
    ));
    assert!(twins.step(
        "INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(a) DO NOTHING ON CONFLICT(a) DO NOTHING"
    ));
    assert!(twins
        .step("INSERT INTO t VALUES(3,99,1,1) ON CONFLICT(a) DO NOTHING ON CONFLICT DO NOTHING"));
    twins.compare(&["t"]);
}

#[test]
fn target_where_on_a_full_index() {
    let twins = Twins::new("upsert-where", SETUP);
    assert!(twins.step("INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(a) WHERE a>0 DO NOTHING"));
    refused(
        &twins,
        "INSERT INTO t VALUES(1,99,7,7) ON CONFLICT(a) WHERE a>0 DO NOTHING",
        "UNIQUE constraint failed: t.id",
    );
    assert!(twins
        .step("INSERT INTO t VALUES(3,10,7,7) ON CONFLICT(a) WHERE t.a>0 AND rowid>0 DO NOTHING"));
    // The names of the target `WHERE` must be columns of the table, also
    // when no row conflicts: nothing is written.
    refused(
        &twins,
        "INSERT INTO t VALUES(3,30,7,7) ON CONFLICT(a) WHERE zz>0 DO NOTHING",
        "no such column: zz",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,30,7,7) ON CONFLICT(a) WHERE s.x>0 DO NOTHING",
        "no such column: s.x",
    );
    // The target names come first, then the `WHERE` names, then the match.
    refused(
        &twins,
        "INSERT INTO t VALUES(3,30,7,7) ON CONFLICT(zz) WHERE qq>0 DO NOTHING",
        "no such column: zz",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,30,7,7) ON CONFLICT(b) WHERE qq>0 DO NOTHING",
        "no such column: qq",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,30,7,7) ON CONFLICT(a) WHERE qq>0 DO UPDATE SET b=1",
        "no such column: qq",
    );
    twins.compare(&["t"]);
}

#[test]
fn rows_of_the_same_statement_conflict() {
    let twins = Twins::new("upsert-same-statement", SETUP);
    let sql = "INSERT INTO t VALUES(3,10,7,7),(4,40,8,8),(5,40,9,9) \
        ON CONFLICT DO NOTHING RETURNING id";
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want);
    assert_eq!(got, [[Val::Int(4)]]);
    let sql = "INSERT INTO t VALUES(6,10,7,7) ON CONFLICT(a) DO NOTHING RETURNING *";
    let want = reference::query(&twins.theirs, sql).unwrap();
    let got = rsqlite_rows(&twins.ours, sql).unwrap();
    assert_eq!(got, want);
    assert!(got.is_empty());
    twins.compare(&["t"]);
}

#[test]
fn or_clause_and_upsert() {
    let twins = Twins::new("upsert-or", SETUP);
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES(3,10,1,1) ON CONFLICT(a) DO NOTHING"));
    assert!(twins.step("INSERT OR FAIL INTO t VALUES(3,10,1,1) ON CONFLICT(b,c) DO NOTHING"));
    assert!(twins.step("REPLACE INTO t VALUES(3,10,7,7) ON CONFLICT(a) DO NOTHING"));
    // No conflict on the target: `OR REPLACE` replaces the row 1.
    assert!(twins.step("INSERT OR REPLACE INTO t VALUES(3,99,1,1) ON CONFLICT(a) DO NOTHING"));
    twins.compare(&["t"]);
}

#[test]
fn key_on_conflict_replace_and_upsert() {
    let setup =
        "CREATE TABLE u(x UNIQUE ON CONFLICT REPLACE, y UNIQUE); INSERT INTO u VALUES(1,1);";
    let twins = Twins::new("upsert-key-replace", setup);
    assert!(twins.step("INSERT INTO u VALUES(1,2) ON CONFLICT(x) DO NOTHING"));
    assert!(twins.step("INSERT INTO u VALUES(1,2) ON CONFLICT(y) DO NOTHING"));
    twins.compare(&["u"]);
}

#[test]
fn not_null_and_check_are_not_caught() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a INT UNIQUE, b INT NOT NULL, \
        c INT CHECK(c<100)); INSERT INTO t VALUES(1,10,1,1),(2,20,2,2);";
    let twins = Twins::new("upsert-not-null", setup);
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,NULL,7) ON CONFLICT(a) DO NOTHING",
        "NOT NULL constraint failed: t.b",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES(3,10,5,700) ON CONFLICT(a) DO NOTHING",
        "CHECK constraint failed: c<100",
    );
    refused(
        &twins,
        "INSERT OR REPLACE INTO t VALUES(3,10,NULL,7) ON CONFLICT(a) DO NOTHING",
        "NOT NULL constraint failed: t.b",
    );
    refused(
        &twins,
        "INSERT INTO t VALUES('x',10,7,7) ON CONFLICT(a) DO NOTHING",
        "datatype mismatch",
    );
    twins.compare(&["t"]);
}

#[test]
fn insert_select_and_the_from_rule() {
    let setup = format!(
        "{SETUP} CREATE TABLE s(x,y,z,w); INSERT INTO s VALUES(5,10,1,1),(6,60,6,6); \
        CREATE TABLE r(x); INSERT INTO r VALUES(5),(6);"
    );
    let twins = Twins::new("upsert-select", &setup);
    refused(
        &twins,
        "INSERT INTO t SELECT * FROM s ON CONFLICT(a) DO NOTHING",
        "near \"DO\": syntax error",
    );
    refused(
        &twins,
        "INSERT INTO t SELECT 1,2,3,4 UNION SELECT * FROM s ON CONFLICT(a) DO NOTHING",
        "near \"DO\": syntax error",
    );
    // A join without `ON` takes the `ON` as its condition.
    refused(
        &twins,
        "INSERT INTO t SELECT s.x,s.y,s.z,s.w FROM s JOIN r ON CONFLICT DO NOTHING",
        "near \"DO\": syntax error",
    );
    // After a join with its `ON` condition, `ON CONFLICT` is the upsert.
    assert!(twins.step(
        "INSERT INTO t SELECT s.x,s.y,s.z,s.w FROM s JOIN r ON s.x=r.x ON CONFLICT DO NOTHING"
    ));
    assert!(twins.step(
        "INSERT INTO t SELECT s.x+40,s.y+3,s.z+40,s.w FROM s LEFT JOIN r ON s.x=r.x \
         ON CONFLICT(a) DO NOTHING"
    ));
    assert!(twins.step(
        "INSERT INTO t SELECT 1,2,3,4 UNION SELECT s.x+50,s.y+4,s.z+50,s.w FROM s JOIN r \
         ON s.x=r.x ON CONFLICT DO NOTHING"
    ));
    assert!(twins.step("INSERT INTO t SELECT * FROM s WHERE true ON CONFLICT(a) DO NOTHING"));
    assert!(twins.step("INSERT INTO t SELECT x+10,y,z,w FROM s GROUP BY x ON CONFLICT DO NOTHING"));
    assert!(
        twins.step("INSERT INTO t SELECT x+20,y+1,z,w FROM s ORDER BY 1 ON CONFLICT DO NOTHING")
    );
    assert!(twins.step("INSERT INTO t SELECT x+30,y+2,z,w FROM s LIMIT 5 ON CONFLICT DO NOTHING"));
    assert!(twins
        .step("INSERT INTO t SELECT 3,10,7,7 UNION ALL SELECT 4,40,8,8 ON CONFLICT DO NOTHING"));
    twins.compare(&["t", "s", "r"]);
}

#[test]
fn a_unique_index_and_a_composite_primary_key() {
    let setup = "CREATE TABLE u(x, y, PRIMARY KEY(x,y)); INSERT INTO u VALUES(1,2); \
        CREATE TABLE v(x); CREATE UNIQUE INDEX vx ON v(x); INSERT INTO v VALUES(1); \
        CREATE TABLE w(x); CREATE INDEX wx ON w(x);";
    let twins = Twins::new("upsert-keys", setup);
    assert!(twins.step("INSERT INTO u VALUES(1,2) ON CONFLICT(y,x) DO NOTHING"));
    refused(
        &twins,
        "INSERT INTO u VALUES(1,2) ON CONFLICT(rowid) DO NOTHING",
        "UNIQUE constraint failed: u.x, u.y",
    );
    assert!(twins.step("INSERT INTO u(rowid,x,y) VALUES(1,3,3) ON CONFLICT(rowid) DO NOTHING"));
    assert!(twins.step("INSERT INTO v VALUES(1) ON CONFLICT(x) DO NOTHING"));
    refused(
        &twins,
        "INSERT INTO w VALUES(1) ON CONFLICT(x) DO NOTHING",
        NO_MATCH,
    );
    twins.compare(&["u", "v", "w"]);
}

#[test]
fn a_column_named_rowid() {
    let twins = Twins::new("upsert-rowid-column", "CREATE TABLE r(rowid, x UNIQUE);");
    refused(
        &twins,
        "INSERT INTO r VALUES(1,2) ON CONFLICT(rowid) DO NOTHING",
        NO_MATCH,
    );
    twins.compare(&["r"]);
}

#[test]
fn triggers_and_do_nothing() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, a UNIQUE); CREATE TABLE log(x); \
        CREATE TRIGGER b BEFORE INSERT ON t BEGIN INSERT INTO log VALUES('b'||new.a); END; \
        CREATE TRIGGER f AFTER INSERT ON t BEGIN INSERT INTO log VALUES('a'||new.a); END;";
    let twins = Twins::new("upsert-triggers", setup);
    assert!(twins.step("INSERT INTO t VALUES(1,10)"));
    assert!(twins.step("INSERT INTO t VALUES(2,10),(3,30) ON CONFLICT DO NOTHING"));
    twins.compare(&["t", "log"]);
}

#[test]
fn upsert_in_a_trigger_body() {
    let setup = format!(
        "{SETUP} CREATE TABLE log2(x); CREATE TRIGGER g AFTER INSERT ON log2 BEGIN \
        INSERT INTO t VALUES (NEW.x, 10, 0, 0) ON CONFLICT DO NOTHING; END;"
    );
    let twins = Twins::new("upsert-trigger-body", &setup);
    assert!(twins.step("INSERT INTO log2 VALUES (7)"));
    twins.compare(&["t", "log2"]);
}

#[test]
fn a_failing_statement_changes_nothing() {
    let twins = Twins::new("upsert-fail", SETUP);
    refused(
        &twins,
        "INSERT INTO t VALUES (3, 30, 3, 3), (4, 10, 4, 4), (5, 50, 1, 1) \
        ON CONFLICT(a) DO NOTHING",
        "UNIQUE constraint failed: t.b, t.c",
    );
    twins.compare(&["t"]);
}

#[test]
fn many_upserts_keep_the_file_correct() {
    let twins = Twins::new("upsert-many", SETUP);
    for i in 3..203 {
        let sql = format!(
            "INSERT INTO t VALUES ({i}, {}, {i}, {}) ON CONFLICT(a) DO NOTHING",
            i % 37,
            i % 5
        );
        twins.step(&sql);
    }
    twins.compare(&["t"]);
}
