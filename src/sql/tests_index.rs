//! Tests of the parser of `CREATE INDEX` and `DROP INDEX`.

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

#[test]
fn create_index_is_parsed() {
    let got = parse("CREATE UNIQUE INDEX IF NOT EXISTS i ON t(a, b ASC);").unwrap();
    let want = Statement::CreateIndex(CreateIndex {
        schema: SchemaName::Unspecified,
        name: "i".into(),
        table: "t".into(),
        unique: true,
        if_not_exists: true,
        columns: vec!["a".into(), "b".into()],
        sql: "CREATE UNIQUE INDEX i ON t(a, b ASC)".into(),
    });
    assert_eq!(got, vec![want]);
    let got = parse("CREATE INDEX \"x y\" ON t(a)").unwrap();
    let want = Statement::CreateIndex(CreateIndex {
        schema: SchemaName::Unspecified,
        name: "x y".into(),
        table: "t".into(),
        unique: false,
        if_not_exists: false,
        columns: vec!["a".into()],
        sql: "CREATE INDEX \"x y\" ON t(a)".into(),
    });
    assert_eq!(got, vec![want]);
}

#[test]
fn drop_index_is_parsed() {
    let want = |if_exists| {
        vec![Statement::DropIndex(DropIndex {
            name: "i".into(),
            if_exists,
        })]
    };
    assert_eq!(parse("DROP INDEX i").unwrap(), want(false));
    assert_eq!(parse("DROP INDEX IF EXISTS i;").unwrap(), want(true));
}

#[test]
fn create_index_with_main_before_the_name_is_parsed() {
    let got = parse("CREATE INDEX main.i ON t(a)").unwrap();
    let want = Statement::CreateIndex(CreateIndex {
        schema: SchemaName::Main,
        name: "i".into(),
        table: "t".into(),
        unique: false,
        if_not_exists: false,
        columns: vec!["a".into()],
        sql: "CREATE INDEX i ON t(a)".into(),
    });
    assert_eq!(got, vec![want]);

    let got = parse("CREATE UNIQUE INDEX IF NOT EXISTS MAIN.\"x y\" ON t(a, b)").unwrap();
    let want = Statement::CreateIndex(CreateIndex {
        schema: SchemaName::Main,
        name: "x y".into(),
        table: "t".into(),
        unique: true,
        if_not_exists: true,
        columns: vec!["a".into(), "b".into()],
        sql: "CREATE UNIQUE INDEX \"x y\" ON t(a, b)".into(),
    });
    assert_eq!(got, vec![want]);

    let got = parse("CREATE INDEX \"main\".i ON t(a)").unwrap();
    let want = Statement::CreateIndex(CreateIndex {
        schema: SchemaName::Main,
        name: "i".into(),
        table: "t".into(),
        unique: false,
        if_not_exists: false,
        columns: vec!["a".into()],
        sql: "CREATE INDEX i ON t(a)".into(),
    });
    assert_eq!(got, vec![want]);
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
        unsupported("CREATE INDEX temp.i ON t(a)"),
        "a schema name before an index name"
    );
    assert_eq!(
        unsupported("DROP INDEX main.i"),
        "a schema name before an index name"
    );
}

#[test]
fn an_expression_in_an_index_is_unsupported() {
    for sql in [
        "CREATE INDEX i ON t(a+1)",
        "CREATE INDEX i ON t(a, b+1)",
        "CREATE INDEX i ON t(lower(a))",
        "CREATE INDEX i ON t((a))",
    ] {
        assert_eq!(unsupported(sql), "an expression in an index", "{sql}");
    }
    assert!(parse("CREATE INDEX i ON t(a, b ASC)").is_ok());
    assert_eq!(
        unsupported("CREATE INDEX i ON t(a DESC)"),
        "a descending index column"
    );
}

#[test]
fn index_syntax_errors() {
    assert_eq!(syntax("CREATE INDEX i ON t()"), "near \")\": syntax error");
    assert_eq!(syntax("CREATE INDEX i t(a)"), "near \"t\": syntax error");
    assert_eq!(syntax("DROP INDEX"), "incomplete input");
}

#[test]
fn drop_table_is_parsed() {
    let want = |name: &str, if_exists| {
        vec![Statement::DropTable(DropTable {
            schema: SchemaName::Unspecified,
            name: name.into(),
            if_exists,
        })]
    };
    assert_eq!(parse("DROP TABLE t").unwrap(), want("t", false));
    assert_eq!(
        parse("drop table if exists \"T x\";").unwrap(),
        want("T x", true)
    );
}

#[test]
fn drop_table_errors() {
    assert_eq!(syntax("DROP TABLE"), "incomplete input");
    assert!(syntax("DROP TABLE IF t").starts_with("near \"t\""));
    assert_eq!(
        unsupported("DROP TRIGGER main.g"),
        "a schema name before a trigger name"
    );
}
