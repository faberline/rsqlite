//! Tests of the parser of `CREATE INDEX` and `DROP INDEX`.

use super::*;
use crate::error::Error;

fn index(sql: &str) -> CreateIndex {
    let mut indexes = parse(sql).unwrap().into_iter().filter_map(|s| match s {
        Statement::CreateIndex(index) => Some(index),
        _ => None,
    });
    indexes.next().unwrap()
}

fn drop_index(sql: &str) -> DropIndex {
    match parse(sql).unwrap().as_slice() {
        [Statement::DropIndex(drop)] => drop.clone(),
        other => panic!("{sql}: {other:?}"),
    }
}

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

#[test]
fn create_index_is_parsed() {
    let got = index("CREATE UNIQUE INDEX IF NOT EXISTS i ON t(a, b ASC);");
    let want = CreateIndex {
        name: "i".into(),
        table: "t".into(),
        unique: true,
        if_not_exists: true,
        columns: vec!["a".into(), "b".into()],
        sql: "CREATE UNIQUE INDEX i ON t(a, b ASC)".into(),
    };
    assert_eq!(got, want);
    let got = index("CREATE INDEX \"x y\" ON t(a)");
    assert_eq!(got.name, "x y");
    assert!(!got.unique && !got.if_not_exists);
    assert_eq!(got.sql, "CREATE INDEX \"x y\" ON t(a)");
}

#[test]
fn drop_index_is_parsed() {
    assert_eq!(
        drop_index("DROP INDEX i"),
        DropIndex {
            name: "i".into(),
            if_exists: false
        }
    );
    assert_eq!(
        drop_index("DROP INDEX IF EXISTS i;"),
        DropIndex {
            name: "i".into(),
            if_exists: true
        }
    );
}

#[test]
fn index_limits_are_unsupported() {
    assert_eq!(
        unsupported("CREATE INDEX i ON t(a DESC)"),
        "a descending index column"
    );
    assert_eq!(
        unsupported("CREATE INDEX i ON t(a COLLATE NOCASE)"),
        "COLLATE in an index"
    );
    assert_eq!(
        unsupported("CREATE INDEX i ON t(a) WHERE a > 1"),
        "a partial index"
    );
    assert_eq!(
        unsupported("CREATE INDEX main.i ON t(a)"),
        "a schema name before an index name"
    );
    assert_eq!(
        unsupported("DROP INDEX main.i"),
        "a schema name before an index name"
    );
}

#[test]
fn index_syntax_errors() {
    assert_eq!(
        syntax("CREATE INDEX i ON t(a+1)"),
        "near \"+\": syntax error"
    );
    assert_eq!(syntax("CREATE INDEX i ON t()"), "near \")\": syntax error");
    assert_eq!(syntax("CREATE INDEX i t(a)"), "near \"t\": syntax error");
    assert_eq!(syntax("DROP INDEX"), "incomplete input");
}

#[test]
fn drop_table_is_still_unsupported() {
    assert_eq!(unsupported("DROP TABLE t"), "the statement DROP");
}
