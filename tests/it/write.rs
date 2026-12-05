//! `CREATE TABLE` and `INSERT`, compared with the reference program.
//!
//! Each test has two database files. rsqlite changes one file and the
//! reference program changes the other file with the same statements. Then
//! the reference program examines the file of rsqlite, and the content of
//! the two files must be equal.

use crate::differential::same;
use crate::reference::{self, TempDir, Val};
use rsqlite::{Database, Error};
use std::path::{Path, PathBuf};

/// Run `sql` in rsqlite.
pub fn run(db: &Path, sql: &str) -> Result<(), Error> {
    Database::open(db)?.query(sql).map(|_| ())
}

/// The reference program must find no fault in the file.
pub fn check(db: &Path) {
    let result = reference::query(db, "PRAGMA integrity_check").unwrap();
    assert_eq!(result, [[Val::Text("ok".into())]]);
}

/// Two database files that get the same statements.
pub struct Twins {
    _dir: TempDir,
    pub ours: PathBuf,
    pub theirs: PathBuf,
}

impl Twins {
    /// The reference program runs `setup` on the two files.
    pub fn new(name: &str, setup: &str) -> Twins {
        let dir = TempDir::new(name);
        let (ours, theirs) = (dir.file("ours.db"), dir.file("theirs.db"));
        if !setup.is_empty() {
            reference::exec(&ours, setup).unwrap();
            reference::exec(&theirs, setup).unwrap();
        }
        Twins {
            _dir: dir,
            ours,
            theirs,
        }
    }

    /// rsqlite runs `sql` on its file and the reference program runs it on
    /// the other file. The two must accept it, or the two must refuse it
    /// with the same message. Returns `true` when they accept it.
    pub fn step(&self, sql: &str) -> bool {
        let want = reference::exec(&self.theirs, sql);
        let got = run(&self.ours, sql).map_err(|e| e.to_string());
        assert_eq!(got.is_ok(), want.is_ok(), "{sql}: {got:?}, {want:?}");
        if let (Err(got), Err(want)) = (&got, &want) {
            assert!(want.contains(got), "{sql}: `{got}`, reference `{want}`");
        }
        got.is_ok()
    }

    /// The file of rsqlite has no fault, and the two files have the same
    /// schema and the same rows in each table of `tables`. rsqlite reads its
    /// file as the reference program reads it.
    pub fn compare(&self, tables: &[&str]) {
        check(&self.ours);
        let mut queries =
            vec!["SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY name".to_string()];
        for table in tables {
            queries.push(format!("SELECT rowid, * FROM {table} ORDER BY rowid"));
        }
        for query in &queries {
            let ours = reference::query(&self.ours, query).unwrap();
            let theirs = reference::query(&self.theirs, query).unwrap();
            assert_eq!(ours, theirs, "{query}");
        }
        same(
            &self.ours,
            &queries.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    }
}

/// A text of `length` characters that is different for each `seed`.
pub fn text(seed: u64, length: usize) -> String {
    let letters = b"abcdefghijklmnopqrstuvwxyz";
    let letter = |i: usize| letters[(seed as usize + i * 7) % 26] as char;
    (0..length).map(letter).collect()
}

#[test]
fn a_new_file_gets_tables_and_rows_of_each_class() {
    let twins = Twins::new("write-new", "");
    let statements = [
        "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL, r REAL, x)",
        "CREATE TABLE IF NOT EXISTS u(a, b DEFAULT 7, c TEXT DEFAULT 'd', i INT, m NUMERIC)",
        "CREATE TABLE IF NOT EXISTS u(z)",
        "CREATE TABLE \"two words\"(\"a b\" INTEGER, [c] VARCHAR(10) NOT NULL DEFAULT 'x')",
        "INSERT INTO t VALUES (1, 'one', 1.5, x'00ff'), (NULL, 'two', 2, NULL)",
        "INSERT INTO t(n, id) VALUES ('five', 5)",
        "INSERT INTO t(n) VALUES (6)",
        "INSERT INTO t(n, id) VALUES ('text id', '40'), ('real id', 41.0)",
        "INSERT INTO t(rowid, n) VALUES (-3, 'negative')",
        "INSERT INTO t(n, r, x) VALUES ('', '2.50', 1 < 2), ('z', 'abc', NOT NULL)",
        "INSERT INTO u DEFAULT VALUES",
        "INSERT INTO u(rowid, a) VALUES (10, '3')",
        "INSERT INTO u(_rowid_, a) VALUES (NULL, 3.0)",
        "INSERT INTO u VALUES (1.0, 2.5, 3, '4', '5'), (x'61', NULL, 1e3, 4.0, '5.5')",
        "INSERT INTO u(i, m, c) VALUES ('abc', ' 12 ', 12.50), (9.5, '9.0', -0.0)",
        "INSERT INTO u(oid, b) VALUES (9223372036854775807, 'last')",
        "INSERT INTO \"two words\"(\"a b\") VALUES (1)",
    ];
    for statement in statements {
        assert!(twins.step(statement), "{statement}");
    }
    twins.compare(&["t", "u", "\"two words\""]);
    // The reference program can change the file that rsqlite made.
    reference::exec(&twins.ours, "INSERT INTO t(n) VALUES ('r'); DELETE FROM u").unwrap();
    check(&twins.ours);
}

#[test]
fn the_statements_that_the_reference_refuses_are_refused() {
    let setup = "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT NOT NULL, r REAL, x);
        CREATE TABLE u(a, b);
        CREATE TABLE w(a);
        CREATE INDEX i ON w(a);
        CREATE VIEW v AS SELECT a FROM u;
        CREATE TRIGGER fresh AFTER INSERT ON w BEGIN SELECT 1; END;
        INSERT INTO t VALUES (1, 'one', 1.0, NULL);
        INSERT INTO u(rowid, a) VALUES (10, 'ten');";
    let twins = Twins::new("write-errors", setup);
    let refused = [
        "INSERT INTO t VALUES (1, 'again', 0, 0)",
        "INSERT INTO u(rowid) VALUES (10)",
        "INSERT INTO t(id) VALUES (9)",
        "INSERT INTO t(id, n) VALUES (9, NULL)",
        "INSERT INTO t VALUES (1, 2)",
        "INSERT INTO t(id, n) VALUES (1)",
        "INSERT INTO t(nope) VALUES (1)",
        "INSERT INTO nope VALUES (1)",
        "INSERT INTO t VALUES ('x', 'a', 1, 1)",
        "INSERT INTO t(id, n) VALUES (x'31', 'a')",
        "INSERT INTO t(id, n) VALUES (1.5, 'a')",
        "INSERT INTO t(id, n) VALUES (20, 'a'), (1, 'b')",
        "INSERT INTO u VALUES (1, 2), (3)",
        "INSERT INTO u VALUES (a, 1)",
        "INSERT INTO sqlite_master VALUES (1, 2, 3, 4, 5)",
        "CREATE TABLE t(a)",
        "CREATE TABLE T(a)",
        "CREATE TABLE v(a)",
        "CREATE TABLE i(a)",
        "CREATE TABLE sqlite_x(a)",
        "CREATE TABLE d(a, b, A)",
    ];
    for statement in refused {
        assert!(!twins.step(statement), "{statement}");
    }
    assert!(twins.step("CREATE TABLE IF NOT EXISTS v(a)"));
    // A trigger and a table can have the same name.
    assert!(twins.step("CREATE TABLE fresh(a)"));
    // A statement before the statement with the error stays.
    assert!(!twins.step("INSERT INTO u VALUES (1, 2); INSERT INTO u(rowid) VALUES (10)"));
    twins.compare(&["t", "u"]);
}

#[test]
fn the_parts_that_rsqlite_cannot_keep_correct_are_unsupported() {
    let setup = "CREATE TABLE w(a);
        CREATE INDEX i ON w(a + 1);
        CREATE TABLE g(a);
        CREATE TRIGGER tr AFTER INSERT ON g BEGIN SELECT 1; END;
        CREATE TABLE k(a PRIMARY KEY DESC, b);
        CREATE TABLE full(id INTEGER PRIMARY KEY);
        INSERT INTO full VALUES (9223372036854775807);";
    let twins = Twins::new("write-unsupported", setup);
    let before = std::fs::read(&twins.ours).unwrap();
    let statements = [
        "INSERT INTO w VALUES (1)",
        "INSERT INTO g VALUES (1)",
        "INSERT INTO k VALUES (1, 2)",
        "INSERT INTO full VALUES (NULL)",
        "CREATE TABLE n(a UNIQUE ON CONFLICT IGNORE)",
        "CREATE TABLE n(a, b, PRIMARY KEY (a DESC, b))",
        "CREATE TABLE n(a DEFAULT CURRENT_TIMESTAMP)",
        "CREATE TABLE n(a PRIMARY KEY) WITHOUT ROWID",
        "DELETE FROM g",
        "UPDATE w SET a = 1",
    ];
    for statement in statements {
        let error = run(&twins.ours, statement).unwrap_err();
        assert!(
            matches!(error, Error::Unsupported(_)),
            "{statement}: {error}"
        );
    }
    assert_eq!(std::fs::read(&twins.ours).unwrap(), before);
    let error = run(&twins.ours, "INSERT INTO w VALUES (1)").unwrap_err();
    assert!(error
        .to_string()
        .contains("an index that rsqlite cannot change"));

    let dir = TempDir::new("write-utf16");
    let db = dir.file("utf16.db");
    reference::exec(&db, "PRAGMA encoding = 'UTF-16le'; CREATE TABLE t(a)").unwrap();
    let error = run(&db, "INSERT INTO t VALUES ('a')").unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
}

#[test]
fn a_write_to_an_auto_vacuum_database_is_unsupported() {
    let dir = TempDir::new("write-auto-vacuum");
    let db = dir.file("av.db");
    reference::exec(
        &db,
        "PRAGMA auto_vacuum = FULL; CREATE TABLE t(a); INSERT INTO t VALUES (1);",
    )
    .unwrap();
    let before = std::fs::read(&db).unwrap();
    for sql in [
        "INSERT INTO t VALUES (2)",
        "UPDATE t SET a = 3",
        "DELETE FROM t",
        "CREATE TABLE u(b)",
        "DROP TABLE t",
    ] {
        let error = run(&db, sql).unwrap_err();
        assert!(
            matches!(&error, Error::Unsupported(message) if message == "a change to a database with auto-vacuum"),
            "{sql}: {error:?}"
        );
        assert_eq!(std::fs::read(&db).unwrap(), before, "{sql}");
    }
    // A read still works.
    let result = Database::open(&db)
        .unwrap()
        .query("SELECT a FROM t")
        .unwrap();
    assert_eq!(result.rows.len(), 1);
}

#[test]
fn many_rows_make_a_tree_of_three_levels() {
    let setup = "PRAGMA page_size = 512;
        CREATE TABLE big(id INTEGER PRIMARY KEY, s TEXT, n);
        CREATE TABLE mixed(k INTEGER PRIMARY KEY, v);
        INSERT INTO mixed VALUES (0, 'from the reference'), (20000, x'00');";
    let twins = Twins::new("write-many", setup);
    // Rows in rowid order, 500 rows in each statement.
    for batch in 0..8u64 {
        let row = |i: u64| format!("(NULL, '{}', {})", text(i, (i % 60) as usize), i * 3);
        let rows: Vec<String> = (batch * 500..batch * 500 + 500).map(row).collect();
        assert!(twins.step(&format!("INSERT INTO big VALUES {}", rows.join(", "))));
    }
    // Rowids in an order that is not sorted. Some rows are larger than a
    // page: they use overflow pages.
    for batch in 0..6u64 {
        let row = |i: u64| {
            let length = if i.is_multiple_of(97) { 1800 } else { i % 40 };
            format!("({}, '{}')", i * 7919 % 10007, text(i, length as usize))
        };
        let rows: Vec<String> = (batch * 500 + 1..batch * 500 + 501).map(row).collect();
        assert!(twins.step(&format!("INSERT INTO mixed VALUES {}", rows.join(", "))));
    }
    twins.compare(&["big", "mixed"]);
    // The reference program can change the file that rsqlite made.
    let more = "INSERT INTO big(s) VALUES ('more'); DELETE FROM mixed WHERE k % 3 = 0;";
    reference::exec(&twins.ours, more).unwrap();
    reference::exec(&twins.theirs, more).unwrap();
    assert!(twins.step("INSERT INTO mixed VALUES (3, 'three'), (6, 'six')"));
    twins.compare(&["big", "mixed"]);
}

#[test]
fn the_schema_table_grows_past_page_1() {
    // The file has one page and no schema.
    let twins = Twins::new(
        "write-schema",
        "PRAGMA page_size = 512; PRAGMA user_version = 3;",
    );
    // The first row of the schema fits in a page and not in page 1.
    let columns: Vec<String> = (0..60).map(|i| format!("col{i}")).collect();
    assert!(twins.step(&format!("CREATE TABLE wide({})", columns.join(", "))));
    twins.compare(&["wide"]);
    for i in 0..70 {
        assert!(twins.step(&format!("CREATE TABLE t{i}(a, b TEXT)")));
    }
    // This statement is larger than a page.
    let columns: Vec<String> = (0..300).map(|i| format!("column_{i} INTEGER")).collect();
    assert!(twins.step(&format!("CREATE TABLE huge({})", columns.join(", "))));
    assert!(twins.step("INSERT INTO t3 VALUES (1, 'a'); INSERT INTO t69(b) VALUES ('z')"));
    assert!(twins.step("INSERT INTO huge(column_299) VALUES (299)"));
    twins.compare(&["wide", "t3", "t69", "huge"]);
}

#[test]
fn free_pages_of_the_reference_are_used_again() {
    let mut setup = String::from("PRAGMA page_size = 512;\nCREATE TABLE junk(a);\nBEGIN;\n");
    for i in 0..300 {
        setup += &format!("INSERT INTO junk VALUES ('{}');\n", text(i, 50));
    }
    setup += "COMMIT;\nCREATE TABLE t(a);\nDROP TABLE junk;\n";
    let twins = Twins::new("write-free", &setup);
    let pages = |db: &Path| std::fs::metadata(db).unwrap().len() / 512;
    let before = pages(&twins.ours);
    let rows: Vec<String> = (0..200).map(|i| format!("('{}')", text(i, 50))).collect();
    assert!(twins.step(&format!("INSERT INTO t VALUES {}", rows.join(", "))));
    assert!(twins.step("CREATE TABLE more(a)"));
    assert_eq!(pages(&twins.ours), before);
    twins.compare(&["t", "more"]);
}
