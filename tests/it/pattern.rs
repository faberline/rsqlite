//! `LIKE` and `GLOB`, compared with the reference program.

use crate::differential::{rsqlite_rows, same_all, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;

/// The values of the tests: each class of value, with its edge cases.
fn values() -> Vec<&'static str> {
    vec![
        "NULL", "''", "'abc'", "'ABC'", "'a%c'", "'a_c'", "'é'", "'É'", "'日本'", "12", "1.5",
        "x'6162'",
    ]
}

/// The patterns of the tests: the wildcards, the sets and the NULL pattern.
fn patterns() -> Vec<&'static str> {
    vec![
        "'a%'", "'%c'", "'a_c'", "'%'", "''", "'_'", "'[a-c]*'", "'[^a]*'", "'[a'", "'*'", "'?'",
        "NULL", "'é'", "'É'", "'__'", "'1%'", "'1.?'",
    ]
}

fn table() -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new("pattern");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    (dir, db)
}

#[test]
fn like_and_glob_match_the_reference() {
    let (_dir, db) = table();
    let mut queries = Vec::new();
    for op in ["LIKE", "NOT LIKE", "GLOB", "NOT GLOB"] {
        for value in values() {
            for pattern in patterns() {
                queries.push(format!("SELECT {value} {op} {pattern}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 12 * 17 * 4);
}

#[test]
fn like_with_escape_matches_the_reference() {
    let (_dir, db) = table();
    let pairs = [
        ("'a\\%c'", "'\\'"),
        ("'a\\_c'", "'\\'"),
        ("'a%c'", "'%'"),
        ("'a%%c'", "'%'"),
        ("'a_c'", "'_'"),
        ("'a__c'", "'_'"),
        ("'abc\\'", "'\\'"),
        ("'%'", "NULL"),
        ("'a%'", "'a'"),
        ("'é%'", "'é'"),
        ("'\\1'", "1"),
    ];
    let mut queries = Vec::new();
    for op in ["LIKE", "NOT LIKE"] {
        for value in values() {
            for (pattern, escape) in pairs {
                queries.push(format!("SELECT {value} {op} {pattern} ESCAPE {escape}"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 12 * 11 * 2);
}

#[test]
fn a_bad_escape_gives_the_error_of_the_reference() {
    let (_dir, db) = table();
    for sql in [
        "SELECT 'a' LIKE 'a' ESCAPE 'ab'",
        "SELECT 'a' LIKE 'a' ESCAPE ''",
        "SELECT NULL LIKE 'a' ESCAPE 'ab'",
        "SELECT 'a' LIKE 'a' ESCAPE 12",
        "SELECT 'a' LIKE 'a' ESCAPE 1.5",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn the_operators_in_a_query_match_the_reference() {
    let dir = TempDir::new("pattern-query");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b); \
         INSERT INTO t VALUES (1,'abc',10),(2,'ABC',20),(3,'a%c',NULL),\
         (4,NULL,40),(5,'é',50),(6,'日本',60),(7,'',70);",
    )
    .unwrap();
    let queries = [
        "SELECT id FROM t WHERE a LIKE 'a%' ORDER BY id",
        "SELECT id FROM t WHERE a NOT LIKE 'a%' ORDER BY id",
        "SELECT id FROM t WHERE a GLOB 'a*' ORDER BY id",
        "SELECT id FROM t WHERE a NOT GLOB 'a*' ORDER BY id",
        "SELECT id, a LIKE '_' FROM t ORDER BY id",
        "SELECT id FROM t WHERE b LIKE '2%' ORDER BY id",
        "SELECT id FROM t WHERE a LIKE a ORDER BY id",
        "SELECT id FROM t WHERE a LIKE 'A%' AND b > 10 ORDER BY id",
        "SELECT id FROM t WHERE NOT a LIKE 'a%' ORDER BY id",
        "SELECT id FROM t WHERE a || 'x' LIKE '%cx' ORDER BY id",
        "SELECT id FROM t WHERE a LIKE 'a' || '%' ORDER BY id",
        "SELECT id FROM t ORDER BY a LIKE 'a%', id",
        "SELECT max(a) LIKE 'a%' FROM t",
        "SELECT count(*) FROM t WHERE a LIKE '%'",
    ];
    let queries: Vec<String> = queries.iter().map(|q| q.to_string()).collect();
    assert_eq!(same_all(&db, &queries), 14);
}

#[test]
fn a_change_with_a_pattern_matches_the_reference() {
    let twins = Twins::new(
        "pattern-change",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT, b); \
         INSERT INTO t VALUES (1,'abc',10),(2,'ABC',20),(3,'a%c',NULL),\
         (4,NULL,40),(5,'é',50),(6,'日本',60),(7,'',70);",
    );
    assert!(twins.step("DELETE FROM t WHERE a LIKE 'a%'"));
    assert!(twins.step("UPDATE t SET b = 0 WHERE a GLOB '[A-Z]*'"));
    twins.compare(&["t"]);
}

#[test]
fn an_escape_can_come_from_a_subquery_or_a_trigger_row() {
    let setup = "CREATE TABLE t(a, e); CREATE TABLE log(x); \
        CREATE TRIGGER r AFTER INSERT ON t BEGIN \
        INSERT INTO log SELECT '50%' LIKE new.a ESCAPE new.e; END;";
    let twins = Twins::new("escape_source", setup);
    twins.step("INSERT INTO t VALUES('50!%', '!'), ('50%', NULL), ('5011', 1), ('50#%', '!')");
    twins.compare(&["t", "log"]);
    for escape in [
        "(SELECT '!')",
        "(SELECT NULL)",
        "(SELECT 1)",
        "+(SELECT '!')",
    ] {
        let sql = format!("SELECT a LIKE '50!!!%' ESCAPE {escape} FROM t");
        let want = reference::query(&twins.theirs, &sql).unwrap();
        assert_eq!(rsqlite_rows(&twins.ours, &sql).unwrap(), want, "{sql}");
    }
}
