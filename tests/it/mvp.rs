//! The differential suite of the MVP.
//!
//! Each case is one SQL text. rsqlite runs it on its file and the reference
//! program runs it on a twin file. The two must give the same rows, or the
//! two must refuse the text with the same message. After each group the
//! reference program examines the file of rsqlite and the content of the
//! two files must be equal.
//!
//! The suite writes the number of cases and the number of passes to the
//! standard error output, so that the log of ci shows them.

use crate::differential::rsqlite_rows;
use crate::reference;
use crate::write::Twins;
use std::io::Write;

/// A group of cases on one pair of files.
struct Group {
    name: &'static str,
    /// The reference program runs this on the two files before the cases.
    setup: &'static str,
    /// The tables that must be equal after the cases.
    tables: &'static [&'static str],
    cases: &'static [&'static str],
}

const SETUP: &str =
    "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT NOT NULL, age INT, score REAL, note);
    INSERT INTO users VALUES (1, 'Ann', 31, 4.5, NULL), (2, 'Bo', NULL, 3.0, 'x'),
        (3, 'cy', 18, NULL, x'0102'), (4, 'Dee', 18, -1.25, 7), (5, '', 0, 1e10, 'long text'),
        (10, 'Eve', -5, 0.0, 2.5), (11, 'ann', 31, 4.5, '31');
    CREATE TABLE plain(a, b, c);
    INSERT INTO plain VALUES (1, 'one', 1.0), ('1', 1, NULL), (NULL, NULL, NULL), (2.5, x'61', 'A'),
        ('a', 'B', 'b'), (-9223372036854775808, 9223372036854775807, 1.5e-7);";

const GROUPS: &[Group] = &[
    Group {
        name: "read",
        setup: SETUP,
        tables: &["users", "plain"],
        cases: &[
            "SELECT * FROM users",
            "SELECT id, name, age, score, note FROM users",
            "SELECT name, name, id FROM users",
            "SELECT rowid, _rowid_, oid, a FROM plain",
            "SELECT 1, 'text', NULL, 2.5, x'6162', -7",
            "SELECT * FROM users WHERE id = 3",
            "SELECT * FROM users WHERE id > 3",
            "SELECT * FROM users WHERE id >= 3 AND id < 11",
            "SELECT name FROM users WHERE age = 18",
            "SELECT name FROM users WHERE age <> 18",
            "SELECT name FROM users WHERE age != 18 OR age IS NULL",
            "SELECT name FROM users WHERE age IS NULL",
            "SELECT name FROM users WHERE age IS NOT NULL",
            "SELECT name FROM users WHERE NOT age = 18",
            "SELECT name FROM users WHERE age < 18 OR score > 4",
            "SELECT name FROM users WHERE (age = 18 OR age = 31) AND score >= 4.5",
            "SELECT name FROM users WHERE name = 'ann'",
            "SELECT name FROM users WHERE name > 'B'",
            "SELECT name FROM users WHERE name <= 'Dee'",
            "SELECT name FROM users WHERE age = '31'",
            "SELECT name FROM users WHERE note = 31",
            "SELECT name FROM users WHERE note = '31'",
            "SELECT name FROM users WHERE score = 3",
            "SELECT name FROM users WHERE age IS 18",
            "SELECT name FROM users WHERE age IS NOT 18",
            "SELECT name FROM users WHERE age",
            "SELECT name FROM users WHERE NULL",
            "SELECT name FROM users WHERE 1",
            "SELECT name FROM users WHERE 0",
            "SELECT a FROM plain WHERE a = 1",
            "SELECT a FROM plain WHERE a = '1'",
            "SELECT a, b FROM plain WHERE a < b",
            "SELECT a, b FROM plain WHERE b = c",
            "SELECT a FROM plain WHERE a > 2",
            "SELECT a FROM plain WHERE a < 'a'",
            "SELECT b FROM plain WHERE b > x'60'",
            "SELECT name FROM users ORDER BY name",
            "SELECT name FROM users ORDER BY name DESC",
            "SELECT name, age FROM users ORDER BY age, name",
            "SELECT name, age FROM users ORDER BY age DESC, name ASC",
            "SELECT name, score FROM users ORDER BY score, id DESC",
            "SELECT id FROM users ORDER BY id DESC",
            "SELECT a FROM plain ORDER BY a",
            "SELECT a FROM plain ORDER BY a DESC",
            "SELECT b, rowid FROM plain ORDER BY b, rowid",
            "SELECT c, rowid FROM plain ORDER BY c DESC, rowid",
            "SELECT name FROM users ORDER BY 1",
            "SELECT name FROM users LIMIT 3",
            "SELECT name FROM users LIMIT 0",
            "SELECT name FROM users LIMIT 100",
            "SELECT name FROM users ORDER BY name LIMIT 2",
            "SELECT name FROM users WHERE age = 18 ORDER BY name DESC LIMIT 1",
            "SELECT name FROM users WHERE id > 100",
            "SELECT name FROM users ORDER BY id LIMIT 2 OFFSET 3",
            "SELECT name FROM users ORDER BY id LIMIT 3, 2",
            "SELECT name FROM users ORDER BY id LIMIT 2 OFFSET 100",
            "SELECT name AS n, age years FROM users WHERE id = 1",
            "SELECT ALL name FROM users WHERE id = 1",
            "SELECT type, name, tbl_name FROM sqlite_schema ORDER BY name",
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
            "select NAME from USERS where ID = 1",
            "SELECT \"name\", [age] FROM \"users\" WHERE `id` = 2",
            "SELECT nope FROM users",
            "SELECT * FROM nope",
            "SELECT name FROM users WHERE nope = 1",
            "SELECT name FROM users ORDER BY nope",
            "SELECT FROM users",
            "SELECT name users",
            "SELEC 1",
        ],
    },
    Group {
        name: "write",
        setup: "",
        tables: &["t", "u", "w"],
        cases: &[
            "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL, r REAL, x)",
            "CREATE TABLE u(a, b DEFAULT 7, c TEXT DEFAULT 'd', i INT, m NUMERIC)",
            "CREATE TABLE t(z)",
            "CREATE TABLE IF NOT EXISTS t(z)",
            "CREATE TABLE sqlite_x(a)",
            "CREATE TABLE v(a, a)",
            "CREATE TABLE w(a REFERENCES t, b VARCHAR(10) NOT NULL DEFAULT 'x')",
            "INSERT INTO w(a) VALUES (99)",
            "INSERT INTO w(a, b) VALUES (1, NULL)",
            "DELETE FROM w LIMIT 1",
            "INSERT INTO t VALUES (1, 'one', 1.5, x'00ff'), (NULL, 'two', 2, NULL)",
            "INSERT INTO t(n, id) VALUES ('five', 5)",
            "INSERT INTO t(n) VALUES (6)",
            "INSERT INTO t(n, id) VALUES ('text id', '40'), ('real id', 41.0)",
            "INSERT INTO t(rowid, n) VALUES (-3, 'negative')",
            "INSERT INTO t(n, r) VALUES ('', '2.50'), ('z', 'abc')",
            "SELECT * FROM t ORDER BY id",
            "INSERT INTO t(id, n) VALUES (1, 'again')",
            "INSERT INTO t(id) VALUES (100)",
            "INSERT INTO t(n, id) VALUES ('bad', 'abc')",
            "INSERT INTO t VALUES (1, 2)",
            "INSERT INTO t(nope) VALUES (1)",
            "INSERT INTO nope VALUES (1)",
            "INSERT INTO u DEFAULT VALUES",
            "INSERT INTO u(rowid, a) VALUES (10, '3')",
            "INSERT INTO u VALUES (1.0, 2.5, 3, '4', '5'), (x'61', NULL, 1e3, 4.0, '5.5')",
            "INSERT INTO u(i, m, c) VALUES ('abc', ' 12 ', 12.50), (9.5, '9.0', -0.0)",
            "SELECT rowid, * FROM u ORDER BY rowid",
            "SELECT rowid, i, m FROM u WHERE i > 3 ORDER BY m DESC",
            "UPDATE t SET n = 'ONE' WHERE id = 1",
            "UPDATE t SET r = 9, x = n WHERE id > 5",
            "UPDATE t SET id = 50 WHERE id = 5",
            "UPDATE t SET id = 1 WHERE id = 2",
            "UPDATE t SET n = NULL WHERE id = 1",
            "UPDATE t SET nope = 1",
            "UPDATE nope SET a = 1",
            "UPDATE u SET b = 'all'",
            "UPDATE u SET i = '77', m = 'seven' WHERE rowid = 10",
            "SELECT * FROM t ORDER BY id",
            "SELECT rowid, * FROM u ORDER BY rowid",
            "DELETE FROM t WHERE id = 40",
            "DELETE FROM t WHERE r IS NULL AND id > 1",
            "DELETE FROM t WHERE id = 12345",
            "DELETE FROM nope",
            "DELETE FROM t WHERE nope = 1",
            "SELECT id, n FROM t ORDER BY id DESC",
            "BEGIN; INSERT INTO t(n) VALUES ('kept'); UPDATE u SET a = 'in'; COMMIT",
            "BEGIN; DELETE FROM t; DELETE FROM u; ROLLBACK",
            "BEGIN TRANSACTION; INSERT INTO t(n) VALUES ('end'); END",
            "BEGIN; INSERT INTO t(id, n) VALUES (700, 'a'); INSERT INTO t(id, n) VALUES (700, 'b'); COMMIT",
            "COMMIT",
            "ROLLBACK",
            "BEGIN; BEGIN",
            "SELECT * FROM t ORDER BY id",
            "SELECT rowid, * FROM u ORDER BY rowid",
            "DELETE FROM u",
            "SELECT * FROM u",
            "INSERT INTO u(a) VALUES ('after')",
            "SELECT rowid, a, b, c FROM u",
        ],
    },
];

/// Run one case. Gives the difference when the two programs do not agree.
fn case(twins: &Twins, sql: &str) -> Result<(), String> {
    let want = reference::query(&twins.theirs, sql);
    let got = rsqlite_rows(&twins.ours, sql);
    match (&got, &want) {
        (Ok(got), Ok(want)) if got == want => Ok(()),
        (Err(got), Err(want)) if want.contains(got.as_str()) => Ok(()),
        _ => Err(format!(
            "{sql}\n  rsqlite:   {got:?}\n  reference: {want:?}"
        )),
    }
}

#[test]
fn the_mvp_differential_suite() {
    let (mut cases, mut differences) = (0, Vec::new());
    for group in GROUPS {
        let twins = Twins::new(&format!("mvp-{}", group.name), group.setup);
        for sql in group.cases {
            cases += 1;
            differences.extend(case(&twins, sql).err());
        }
        // The file check: integrity, schema and rows of each table.
        cases += 1;
        twins.compare(group.tables);
    }
    let passes = cases - differences.len();
    // A direct write: the test program does not capture it.
    let line = format!(
        "mvp differential suite, reference SQLite {}: {cases} cases, {passes} pass\n",
        reference::reference_version()
    );
    std::io::stderr().write_all(line.as_bytes()).unwrap();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

/// Each line of "Not supported" in `README.md`: the statement gives the
/// error "unsupported", and it changes nothing.
#[test]
fn each_unsupported_statement_says_so() {
    let twins = Twins::new("mvp-unsupported", SETUP);
    let statements = [
        "SELECT * FROM users RIGHT JOIN plain ON 1",
        "CREATE TABLE n(a DEFAULT ?)",
        "CREATE TABLE n AS SELECT 1",
        "CREATE TABLE n(a) WITHOUT ROWID",
        "CREATE TABLE n(a) STRICT",
        "CREATE TABLE n(a UNIQUE ON CONFLICT IGNORE)",
        "CREATE TABLE n(a PRIMARY KEY DESC)",
        "CREATE TABLE n(a COLLATE NOCASE)",
        "INSERT OR REPLACE INTO plain VALUES (1, 2, 3)",
        "REPLACE INTO plain VALUES (1, 2, 3)",
        "UPDATE OR IGNORE plain SET a = 1",
        "SAVEPOINT s",
        "PRAGMA journal_mode = MEMORY",
        "PRAGMA user_version",
        "VACUUM INTO 'x.db'",
        "ATTACH 'x.db' AS x",
        "EXPLAIN SELECT 1",
        "WITH RECURSIVE w(n) AS (SELECT 1) SELECT n FROM w",
        "SELECT name FROM users ORDER BY age NULLS LAST",
        "CREATE TRIGGER g AFTER INSERT ON plain BEGIN SELECT 1; END",
        "CREATE VIRTUAL TABLE n USING fts5(a)",
        "SELECT * FROM users FULL JOIN plain ON 1",
        "SELECT * FROM users NATURAL JOIN plain",
        "SELECT * FROM users JOIN plain USING (id)",
        "VACUUM main",
        "SELECT name FROM users ORDER BY age NULLS FIRST",
        "CREATE INDEX i ON plain(a DESC)",
        "CREATE INDEX i ON plain(a COLLATE NOCASE)",
        "CREATE INDEX i ON plain(a+1)",
        "CREATE INDEX i ON plain(a) WHERE b IS NOT NULL",
    ];
    let mut wrong = Vec::new();
    for sql in statements {
        match rsqlite_rows(&twins.ours, sql) {
            Err(message) if message.starts_with("unsupported") => {}
            other => wrong.push(format!("{sql}: {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // A known difference: `RETURNING` gives a syntax error.
    let returning = rsqlite_rows(
        &twins.ours,
        "INSERT INTO plain VALUES (1, 2, 3) RETURNING a",
    );
    assert_eq!(returning.unwrap_err(), "near \"RETURNING\": syntax error");
    twins.compare(&["users", "plain"]);
}

fn not_supported_section(readme: &str) -> &str {
    let start = readme
        .find("\n## Not supported\n")
        .expect("README.md has the heading \"## Not supported\"")
        + 1;
    let rest = &readme[start + 1..];
    let end = rest.find("\n## ").map_or(readme.len(), |i| start + 1 + i);
    &readme[start..end]
}

/// The "Not supported" list in `README.md` is true: each feature it names gives the error "unsupported".
#[test]
fn not_supported_list_matches_the_code() {
    let readme = include_str!("../../README.md");
    let agents = include_str!("../../AGENTS.md");
    assert_eq!(readme.matches("\n## Not supported\n").count(), 1);
    assert!(
        !readme.contains("Not there yet"),
        "README.md uses an old list name"
    );
    assert!(
        agents.contains("\"Not supported\" list"),
        "AGENTS.md must name the list \"Not supported\""
    );
    assert!(!agents.contains("Not there yet"));
    let twins = Twins::new("mvp-not-supported-list", SETUP);
    let section = not_supported_section(readme);
    let features: [(&str, &str); 24] = [
        ("WITHOUT ROWID", "CREATE TABLE n(a) WITHOUT ROWID"),
        ("STRICT", "CREATE TABLE n(a) STRICT"),
        ("COLLATE", "CREATE TABLE n(a COLLATE NOCASE)"),
        ("CREATE TABLE ... AS SELECT", "CREATE TABLE n AS SELECT 1"),
        (
            "WITH RECURSIVE",
            "WITH RECURSIVE w(n) AS (SELECT 1) SELECT n FROM w",
        ),
        (
            "INSERT OR ...",
            "INSERT OR REPLACE INTO plain VALUES (1, 2, 3)",
        ),
        ("REPLACE", "REPLACE INTO plain VALUES (1, 2, 3)"),
        ("UPDATE OR ...", "UPDATE OR IGNORE plain SET a = 1"),
        ("SAVEPOINT", "SAVEPOINT s"),
        ("ATTACH", "ATTACH 'x.db' AS x"),
        ("EXPLAIN", "EXPLAIN SELECT 1"),
        (
            "NULLS FIRST",
            "SELECT name FROM users ORDER BY age NULLS FIRST",
        ),
        (
            "CREATE TRIGGER",
            "CREATE TRIGGER g AFTER INSERT ON plain BEGIN SELECT 1; END",
        ),
        (
            "CREATE VIRTUAL TABLE",
            "CREATE VIRTUAL TABLE n USING fts5(a)",
        ),
        ("RIGHT JOIN", "SELECT * FROM users RIGHT JOIN plain ON 1"),
        ("VACUUM INTO", "VACUUM INTO 'x.db'"),
        ("PRAGMA", "PRAGMA user_version"),
        ("FULL JOIN", "SELECT * FROM users FULL JOIN plain ON 1"),
        ("NATURAL", "SELECT * FROM users NATURAL JOIN plain"),
        (
            "JOIN ... USING",
            "SELECT * FROM users JOIN plain USING (id)",
        ),
        ("VACUUM", "VACUUM main"),
        (
            "a descending index column",
            "CREATE INDEX i ON plain(a DESC)",
        ),
        ("expressions in an index", "CREATE INDEX i ON plain(a+1)"),
        (
            "a partial index",
            "CREATE INDEX i ON plain(a) WHERE b IS NOT NULL",
        ),
    ];
    let mut wrong = Vec::new();
    for (phrase, sql) in features {
        assert!(section.contains(phrase), "README.md does not name {phrase}");
        match rsqlite_rows(&twins.ours, sql) {
            Err(message) if message.starts_with("unsupported") => {}
            other => wrong.push(format!("{sql}: {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    twins.compare(&["users", "plain"]);
}
