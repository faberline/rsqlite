//! Tests of the parser of `CREATE TABLE`.

use super::*;
use crate::value::Value;

fn create(sql: &str) -> CreateTable {
    let mut tables = parse(sql).unwrap().into_iter().filter_map(|s| match s {
        Statement::CreateTable(table) => Some(table),
        _ => None,
    });
    tables.next().unwrap()
}

fn column(name: &str, type_name: &str) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        type_name: type_name.into(),
        not_null: false,
        not_null_conflict: None,
        default: ColumnDefault::Value(Value::Null),
    }
}

#[test]
fn a_plain_table() {
    let got = create("create table if not exists  T1 (id INTEGER PRIMARY KEY, name text not null, \"a b\", n DOUBLE PRECISION, v VARCHAR(10), d DECIMAL(10, 2)) ; ");
    let mut name = column("name", "text");
    name.not_null = true;
    let want = CreateTable {
        schema: SchemaName::Unspecified,
        name: "T1".into(),
        if_not_exists: true,
        columns: vec![
            column("id", "INTEGER"),
            name,
            column("a b", ""),
            column("n", "DOUBLE PRECISION"),
            column("v", "VARCHAR"),
            column("d", "DECIMAL"),
        ],
        rowid_alias: Some(0),
        autoincrement: false,
        unique_keys: Vec::new(),
        unique_conflicts: Vec::new(),
        rowid_conflict: None,
        checks: Vec::new(),
        read_limits: Vec::new(),
        write_limits: Vec::new(),
        sql: "CREATE TABLE T1 (id INTEGER PRIMARY KEY, name text not null, \"a b\", n DOUBLE PRECISION, v VARCHAR(10), d DECIMAL(10, 2))".into(),
    };
    assert_eq!(got, want);
    let got = create("BEGIN; CREATE TABLE t(a)");
    assert_eq!(
        (got.if_not_exists, got.rowid_alias, got.sql.as_str()),
        (false, None, "CREATE TABLE t(a)")
    );
}

#[test]
fn default_values() {
    let table = create(
        "CREATE TABLE t(a DEFAULT 1, b DEFAULT -2.5, c DEFAULT 'x', d DEFAULT NULL, \
         e DEFAULT x'00', f DEFAULT TRUE, g DEFAULT word, h DEFAULT +3 NOT NULL, i)",
    );
    let defaults: Vec<ColumnDefault> = table.columns.iter().map(|c| c.default.clone()).collect();
    let want = [
        Value::Integer(1),
        Value::Real(-2.5),
        Value::Text("x".into()),
        Value::Null,
        Value::Blob(vec![0]),
        Value::Integer(1),
        Value::Text("word".into()),
        Value::Integer(3),
        Value::Null,
    ];
    assert_eq!(defaults, want.map(ColumnDefault::Value));
    assert!(table.columns[7].not_null);
    assert_eq!(table.write_limits, Vec::<String>::new());

    let table = create("CREATE TABLE t(a DEFAULT (1 + (2)), b DEFAULT CURRENT_TIMESTAMP, c)");
    assert!(matches!(
        table.columns[0].default,
        ColumnDefault::Computed(_)
    ));
    assert_eq!(table.columns[1].default, ColumnDefault::Expression);
    assert_eq!(
        table.write_limits,
        vec!["a default value that is an expression"]
    );
}

#[test]
fn the_rowid_alias() {
    let alias = |sql: &str| {
        let table = create(sql);
        (table.rowid_alias, table.write_limits)
    };
    let not_rowid = || vec!["a PRIMARY KEY that is not the rowid".to_string()];
    assert_eq!(
        alias("CREATE TABLE t(a, b integer primary key asc)"),
        (Some(1), Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(a, b INTEGER, PRIMARY KEY(b))"),
        (Some(1), Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(a, b INTEGER, PRIMARY KEY(\"B\" DESC))"),
        (Some(1), Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(b INTEGER, CONSTRAINT pk PRIMARY KEY(b ASC))"),
        (Some(0), Vec::new())
    );
    // A descending key and a key that rsqlite cannot index keep their limit.
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER PRIMARY KEY DESC)"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER, PRIMARY KEY(a COLLATE))"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER, PRIMARY KEY(1))"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER, PRIMARY KEY())"),
        (None, not_rowid())
    );
    // A key that is not the rowid makes an automatic index, not a limit.
    assert_eq!(
        alias("CREATE TABLE t(a INT PRIMARY KEY)"),
        (None, Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(a TEXT PRIMARY KEY)"),
        (None, Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER, b, PRIMARY KEY(a, b))"),
        (None, Vec::new())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INT, PRIMARY KEY(a))"),
        (None, Vec::new())
    );
    // The clause of the rowid key is kept, and the table stays writable.
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER PRIMARY KEY ON CONFLICT REPLACE AUTOINCREMENT)"),
        (Some(0), Vec::new())
    );
    let table = create("CREATE TABLE t(a INTEGER PRIMARY KEY ON CONFLICT REPLACE AUTOINCREMENT)");
    assert_eq!(table.rowid_conflict, Some(ConflictAction::Replace));
}

#[test]
fn a_conflict_clause_of_a_key_is_kept_for_the_key() {
    // Two keys with the same columns must not give two actions.
    let error =
        parse("CREATE TABLE t(a INT UNIQUE ON CONFLICT IGNORE, UNIQUE (a) ON CONFLICT FAIL)")
            .unwrap_err();
    assert_eq!(
        error.to_string(),
        "conflicting ON CONFLICT clauses specified"
    );
    // A key that repeats the columns of an earlier key keeps the first action when the second has none.
    let table = create("CREATE TABLE t(a INT UNIQUE, UNIQUE (a) ON CONFLICT IGNORE)");
    assert_eq!(table.unique_keys, [vec![0]]);
    assert_eq!(table.unique_conflicts, [Some(ConflictAction::Ignore)]);
    // A NOT NULL clause is kept, and a CHECK after a table has its clause read and ignored.
    let table =
        create("CREATE TABLE t(a NOT NULL ON CONFLICT IGNORE, CHECK (a > 0) ON CONFLICT FAIL)");
    assert_eq!(
        table.columns[0].not_null_conflict,
        Some(ConflictAction::Ignore)
    );
    assert_eq!(table.checks.len(), 1);
    assert!(table.write_limits.is_empty());
}

#[test]
fn autoincrement_on_an_integer_primary_key() {
    let table = create("CREATE TABLE t(a INTEGER PRIMARY KEY AUTOINCREMENT, b)");
    assert!(table.autoincrement);
    assert_eq!(table.rowid_alias, Some(0));
    assert_eq!(table.write_limits, Vec::<String>::new());
    assert!(!create("CREATE TABLE t(a INTEGER PRIMARY KEY, b)").autoincrement);
}

#[test]
fn autoincrement_needs_an_integer_primary_key() {
    for sql in [
        "CREATE TABLE t(a INT PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE t(a TEXT PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE t(a INTEGER PRIMARY KEY DESC AUTOINCREMENT)",
    ] {
        let err = parse(sql).err().unwrap();
        assert_eq!(
            err,
            crate::error::Error::Sql(
                "AUTOINCREMENT is only allowed on an INTEGER PRIMARY KEY".into()
            ),
            "{sql}"
        );
    }
}

#[test]
fn unique_keys_of_the_constraints() {
    let table = create("CREATE TABLE t(a UNIQUE, b INT PRIMARY KEY, c, UNIQUE(c, a))");
    assert_eq!(table.unique_keys, [vec![0], vec![1], vec![2, 0]]);
    assert_eq!(table.write_limits, Vec::<String>::new());
}

#[test]
fn a_primary_key_on_text_is_a_key() {
    assert_eq!(
        create("CREATE TABLE t(a TEXT PRIMARY KEY)").unique_keys,
        [vec![0]]
    );
    let table = create("CREATE TABLE t(a, b, PRIMARY KEY(b, a))");
    assert_eq!(table.unique_keys, [vec![1, 0]]);
    assert_eq!(table.write_limits, Vec::<String>::new());
}

#[test]
fn the_rowid_alias_is_not_a_key() {
    let table = create("CREATE TABLE t(a INTEGER PRIMARY KEY)");
    assert_eq!(table.rowid_alias, Some(0));
    assert_eq!(table.unique_keys, Vec::<Vec<usize>>::new());
}

#[test]
fn a_repeated_key_is_dropped() {
    let table = create("CREATE TABLE t(a UNIQUE, UNIQUE(a), b, UNIQUE(a, b), UNIQUE(b, a))");
    assert_eq!(table.unique_keys, [vec![0], vec![0, 1], vec![1, 0]]);
}

#[test]
fn a_key_that_rsqlite_cannot_index_keeps_its_limit() {
    let table = create("CREATE TABLE t(a, UNIQUE(a DESC))");
    assert_eq!(table.unique_keys, Vec::<Vec<usize>>::new());
    assert_eq!(table.write_limits, ["a UNIQUE constraint"]);
    let table = create("CREATE TABLE t(a PRIMARY KEY DESC)");
    assert_eq!(table.unique_keys, Vec::<Vec<usize>>::new());
    assert_eq!(table.write_limits, ["a PRIMARY KEY that is not the rowid"]);
    let table = create("CREATE TABLE t(a, PRIMARY KEY(a COLLATE nocase))");
    assert_eq!(table.unique_keys, Vec::<Vec<usize>>::new());
    assert_eq!(table.write_limits, ["a PRIMARY KEY that is not the rowid"]);
}

#[test]
fn a_key_names_a_missing_column() {
    assert_eq!(
        parse("CREATE TABLE t(a, UNIQUE(x))").unwrap_err(),
        crate::error::Error::Sql("no such column: x".into())
    );
}

#[test]
fn check_constraints_are_kept() {
    let table = create(
        "CREATE TABLE t(a CHECK (a > 0), b CONSTRAINT bpos CHECK(b >= 0), c, CHECK ( a < c ), CONSTRAINT both CHECK (a <> b))",
    );
    assert_eq!(table.checks.len(), 4);
    let names: Vec<Option<&str>> = table.checks.iter().map(|c| c.name.as_deref()).collect();
    assert_eq!(names, [None, Some("bpos"), None, Some("both")]);
    let texts: Vec<&str> = table.checks.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["a > 0", "b >= 0", "a < c", "a <> b"]);
    assert_eq!(table.write_limits, Vec::<String>::new());
}

#[test]
fn a_check_that_does_not_parse_stays_a_limit() {
    let table = create("CREATE TABLE t(a CHECK (a MATCH 1))");
    assert_eq!(table.checks, Vec::new());
    assert_eq!(table.write_limits, ["a CHECK constraint"]);
}

#[test]
fn a_default_expression_that_does_not_parse_stays_a_limit() {
    let table = create("CREATE TABLE t(a DEFAULT (1 MATCH 2), b DEFAULT (?))");
    assert_eq!(table.columns[0].default, ColumnDefault::Expression);
    assert_eq!(table.columns[1].default, ColumnDefault::Expression);
    assert_eq!(
        table.write_limits,
        vec!["a default value that is an expression"; 2]
    );
}

#[test]
fn constraints_that_limit_the_table() {
    let table = create(
        "CREATE TABLE t(
            a INT CONSTRAINT u UNIQUE ON CONFLICT IGNORE,
            b TEXT COLLATE nocase CHECK (b <> '(' AND length(b) > (1)),
            c COLLATE BINARY NULL ON CONFLICT FAIL NOT NULL ON CONFLICT ABORT,
            d GENERATED ALWAYS AS (a) STORED,
            e AS (a) VIRTUAL,
            f INT AS (a),
            UNIQUE (a, b) ON CONFLICT ROLLBACK,
            CHECK (a > 0),
            PRIMARY KEY (a) ON CONFLICT IGNORE
        ) WITHOUT ROWID, STRICT",
    );
    assert_eq!(table.columns.len(), 6);
    assert_eq!(table.columns[5].type_name, "INT");
    assert!(table.columns[2].not_null);
    assert_eq!(
        table.read_limits,
        [
            "the collation nocase",
            "a generated column",
            "a generated column",
            "a generated column",
            "a WITHOUT ROWID table",
            "a STRICT table"
        ]
    );
    assert_eq!(table.checks.len(), 2);
    // The clauses are stored, so none of them limits a write.
    assert!(table.write_limits.is_empty());
    assert_eq!(table.unique_keys, [vec![0], vec![0, 1]]);
    assert_eq!(
        table.unique_conflicts,
        [Some(ConflictAction::Ignore), Some(ConflictAction::Rollback)]
    );
    assert_eq!(
        table.columns[2].not_null_conflict,
        Some(ConflictAction::Abort)
    );
    assert!(table.sql.ends_with(") WITHOUT ROWID, STRICT"));
    assert_eq!(
        create("CREATE TABLE t(a) strict").read_limits,
        ["a STRICT table"]
    );
}

#[test]
fn foreign_keys_are_read_and_not_enforced() {
    let table = create(
        "CREATE TABLE t(
            a REFERENCES p,
            b INT REFERENCES p(x) ON DELETE SET NULL ON UPDATE CASCADE NOT NULL,
            c REFERENCES p ON DELETE SET DEFAULT ON UPDATE NO ACTION MATCH FULL DEFAULT 5,
            d REFERENCES p NOT DEFERRABLE INITIALLY IMMEDIATE,
            e REFERENCES p ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED UNIQUE,
            FOREIGN KEY (a, b) REFERENCES p(x, y) ON DELETE CASCADE,
            CONSTRAINT fk FOREIGN KEY (c) REFERENCES p
        )",
    );
    assert_eq!(table.columns.len(), 5);
    assert!(table.columns[1].not_null);
    assert_eq!(
        table.columns[2].default,
        ColumnDefault::Value(Value::Integer(5))
    );
    assert_eq!(table.read_limits, Vec::<String>::new());
    assert_eq!(table.write_limits, Vec::<String>::new());
    assert_eq!(table.unique_keys, [[4]]);
}
