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
        default: ColumnDefault::Value(Value::Null),
    }
}

#[test]
fn a_plain_table() {
    let got = create("create table if not exists  T1 (id INTEGER PRIMARY KEY, name text not null, \"a b\", n DOUBLE PRECISION, v VARCHAR(10), d DECIMAL(10, 2)) ; ");
    let mut name = column("name", "text");
    name.not_null = true;
    let want = CreateTable {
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
    assert_eq!(table.columns[0].default, ColumnDefault::Expression);
    assert_eq!(table.columns[1].default, ColumnDefault::Expression);
    assert_eq!(
        table.write_limits,
        vec!["a default value that is an expression"; 2]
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
    // These keys have an index, so they are not the rowid.
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER PRIMARY KEY DESC)"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INT PRIMARY KEY)"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a TEXT PRIMARY KEY)"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER, b, PRIMARY KEY(a, b))"),
        (None, not_rowid())
    );
    assert_eq!(
        alias("CREATE TABLE t(a INT, PRIMARY KEY(a))"),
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
    assert_eq!(
        alias("CREATE TABLE t(a INTEGER PRIMARY KEY ON CONFLICT REPLACE AUTOINCREMENT)"),
        (
            Some(0),
            vec![
                "an ON CONFLICT clause".to_string(),
                "AUTOINCREMENT".to_string()
            ]
        )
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
            PRIMARY KEY (a) ON CONFLICT ABORT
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
    assert_eq!(
        table.write_limits,
        [
            "an ON CONFLICT clause",
            "a UNIQUE constraint",
            "a CHECK constraint",
            "an ON CONFLICT clause",
            "an ON CONFLICT clause",
            "an ON CONFLICT clause",
            "a UNIQUE constraint",
            "a CHECK constraint",
            "an ON CONFLICT clause",
            "a PRIMARY KEY that is not the rowid"
        ]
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
    assert_eq!(table.write_limits, ["a UNIQUE constraint"]);
}
