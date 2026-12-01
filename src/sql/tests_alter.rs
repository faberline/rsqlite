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
    assert_eq!(
        parse("ALTER TABLE main.t RENAME TO u").unwrap(),
        rename("t", "u")
    );
}

#[test]
fn other_forms_of_alter_table_are_unsupported() {
    for sql in [
        "ALTER TABLE t ADD COLUMN c",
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
