//! Tests of the parser of `ALTER TABLE ... RENAME TO`.

use super::*;
use crate::error::Error;

fn unsupported(sql: &str) -> String {
    let error = parse(sql).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{sql}: {error:?}");
    error.to_string().replacen("unsupported: ", "", 1)
}

fn syntax(sql: &str) -> String {
    let error = parse(sql).unwrap_err();
    assert!(matches!(error, Error::Syntax(_)), "{sql}: {error:?}");
    error.to_string()
}

fn rename(table: &str, new_name: &str) -> Vec<Statement> {
    vec![Statement::AlterTable(AlterTable {
        schema: SchemaName::Unspecified,
        table: table.into(),
        action: AlterAction::RenameTo(new_name.into()),
    })]
}

#[test]
fn alter_table_rename_is_parsed() {
    assert_eq!(
        parse("ALTER TABLE t RENAME TO u").unwrap(),
        rename("t", "u")
    );
    assert_eq!(
        parse("ALTER TABLE \"a b\" RENAME TO \"c d\"").unwrap(),
        rename("a b", "c d")
    );
    assert_eq!(
        parse("alter table t rename to u;").unwrap(),
        rename("t", "u")
    );
    // The schema name `main` is kept in the syntax tree.
    assert_eq!(
        parse("ALTER TABLE main.t RENAME TO u").unwrap(),
        vec![Statement::AlterTable(AlterTable {
            schema: SchemaName::Main,
            table: "t".into(),
            action: AlterAction::RenameTo("u".into()),
        })]
    );
}

#[test]
fn other_forms_of_alter_table_are_unsupported() {
    for sql in [
        "ALTER TABLE t RENAME COLUMN a TO b",
        "ALTER TABLE t DROP COLUMN a",
        "ALTER TABLE t RENAME TO main.u",
    ] {
        assert_eq!(
            unsupported(sql),
            if sql.contains("main.") {
                "a schema name before a table name".to_string()
            } else {
                "this form of ALTER TABLE".to_string()
            },
            "{sql}"
        );
    }
}

fn add_column(
    table: &str,
    column: ColumnDef,
    text: &str,
    primary_key: bool,
    unique: bool,
) -> Vec<Statement> {
    vec![Statement::AlterTable(AlterTable {
        schema: SchemaName::Unspecified,
        table: table.into(),
        action: AlterAction::AddColumn(AddColumn {
            column,
            text: text.into(),
            primary_key,
            unique,
        }),
    })]
}

fn column(name: &str, type_name: &str, default: ColumnDefault) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        type_name: type_name.into(),
        not_null: false,
        default,
    }
}

#[test]
fn alter_table_add_column_is_parsed() {
    assert_eq!(
        parse("ALTER TABLE t ADD COLUMN c INTEGER DEFAULT 5").unwrap(),
        add_column(
            "t",
            column(
                "c",
                "INTEGER",
                ColumnDefault::Value(crate::value::Value::Integer(5))
            ),
            "c INTEGER DEFAULT 5",
            false,
            false,
        )
    );
    // The word COLUMN is optional, and a column has no type.
    assert_eq!(
        parse("alter table t add d;").unwrap(),
        add_column(
            "t",
            column("d", "", ColumnDefault::Value(crate::value::Value::Null)),
            "d",
            false,
            false,
        )
    );
    assert_eq!(
        parse("ALTER TABLE t ADD c PRIMARY KEY").unwrap(),
        add_column(
            "t",
            column("c", "", ColumnDefault::Value(crate::value::Value::Null)),
            "c PRIMARY KEY",
            true,
            false,
        )
    );
    assert_eq!(
        parse("ALTER TABLE t ADD c UNIQUE").unwrap(),
        add_column(
            "t",
            column("c", "", ColumnDefault::Value(crate::value::Value::Null)),
            "c UNIQUE",
            false,
            true,
        )
    );
    // The text keeps the spaces and the quote marks of the statement.
    assert_eq!(
        parse("ALTER TABLE t ADD \"q q\"  TEXT").unwrap(),
        add_column(
            "t",
            column(
                "q q",
                "TEXT",
                ColumnDefault::Value(crate::value::Value::Null)
            ),
            "\"q q\"  TEXT",
            false,
            false,
        )
    );
}

#[test]
fn alter_table_add_column_with_a_check_is_unsupported() {
    assert_eq!(
        unsupported("ALTER TABLE t ADD c CHECK (c > 0)"),
        "a CHECK constraint on an added column"
    );
}

#[test]
fn alter_table_add_column_with_a_collation_is_unsupported() {
    assert_eq!(
        unsupported("ALTER TABLE t ADD c COLLATE NOCASE"),
        "the collation NOCASE"
    );
}

#[test]
fn alter_table_add_column_with_missing_words_is_a_syntax_error() {
    for sql in [
        "ALTER TABLE t ADD",
        "ALTER TABLE t ADD COLUMN",
        "ALTER TABLE t ADD c, d",
    ] {
        syntax(sql);
    }
}

#[test]
fn alter_table_with_missing_words_is_a_syntax_error() {
    for sql in [
        "ALTER",
        "ALTER TABLE",
        "ALTER TABLE t",
        "ALTER TABLE t RENAME",
        "ALTER TABLE t RENAME TO",
        "ALTER TABLE t RENAME TO u extra",
    ] {
        syntax(sql);
    }
}

#[test]
fn rename_table_in_sql_renames_the_name_of_the_table() {
    let rename = |sql: &str, old: &str, new: &str| rename_table_in_sql(sql, old, new).unwrap();
    assert_eq!(
        rename("CREATE TABLE Foo(a INTEGER PRIMARY KEY, b)", "Foo", "Bar"),
        "CREATE TABLE \"Bar\"(a INTEGER PRIMARY KEY, b)"
    );
    assert_eq!(
        rename("CREATE INDEX i ON Foo (b)", "Foo", "Bar"),
        "CREATE INDEX i ON \"Bar\" (b)"
    );
    assert_eq!(
        rename("CREATE UNIQUE INDEX i ON t(a)", "t", "u"),
        "CREATE UNIQUE INDEX i ON \"u\"(a)"
    );
    assert_eq!(
        rename("CREATE TABLE \"a b\"(x)", "a b", "c\"d"),
        "CREATE TABLE \"c\"\"d\"(x)"
    );
    assert_eq!(
        rename("CREATE TABLE IF NOT EXISTS t(x)", "t", "u"),
        "CREATE TABLE IF NOT EXISTS \"u\"(x)"
    );
}

#[test]
fn rename_table_in_sql_renames_the_references_to_the_table() {
    let rename = |sql: &str, old: &str, new: &str| rename_table_in_sql(sql, old, new).unwrap();
    assert_eq!(
        rename("CREATE TABLE Foo(a, b, CHECK (Foo.a > 0))", "Foo", "Bar"),
        "CREATE TABLE \"Bar\"(a, b, CHECK (\"Bar\".a > 0))"
    );
    assert_eq!(
        rename("CREATE INDEX i ON Foo(b) WHERE Foo.b > 0", "Foo", "Bar"),
        "CREATE INDEX i ON \"Bar\"(b) WHERE \"Bar\".b > 0"
    );
    assert_eq!(
        rename(
            "CREATE TABLE Foo(a INTEGER PRIMARY KEY, p REFERENCES Foo(a))",
            "Foo",
            "Bar"
        ),
        "CREATE TABLE \"Bar\"(a INTEGER PRIMARY KEY, p REFERENCES \"Bar\"(a))"
    );
    // A column with the name of the table is a column, not a reference.
    assert_eq!(
        rename("CREATE TABLE Foo(Foo, b)", "Foo", "Bar"),
        "CREATE TABLE \"Bar\"(Foo, b)"
    );
    // The ASCII case is ignored, as in the other names.
    assert_eq!(
        rename("CREATE TABLE foo(a, CHECK (FOO.a > 0))", "Foo", "Bar"),
        "CREATE TABLE \"Bar\"(a, CHECK (\"Bar\".a > 0))"
    );
}

#[test]
fn rename_table_in_sql_without_a_table_name_is_corrupt() {
    for sql in ["SELECT 1", "CREATE TABLE", "CREATE TABLE (a)"] {
        let error = rename_table_in_sql(sql, "t", "u").unwrap_err();
        assert!(matches!(error, Error::Corrupt(_)), "{sql}: {error:?}");
    }
}
