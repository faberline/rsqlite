//! Parser tests of `WITH`: a CTE use becomes a subquery table, the scope of
//! a CTE ends with its statement, and the forms that are not supported.

use super::ast::SUBQUERY_NAME;
use super::*;
use crate::error::Error;

fn statements(sql: &str) -> Vec<Statement> {
    parse(sql).unwrap()
}

fn select_of(sql: &str) -> Select {
    match statements(sql).into_iter().next().unwrap() {
        Statement::Select(select) => select,
        other => panic!("not a SELECT: {other:?}"),
    }
}

/// The table of `FROM` of a statement that has one `SELECT` with `FROM`.
fn first_table(sql: &str) -> TableRef {
    select_of(sql).from.unwrap().first
}

fn unsupported(sql: &str) -> String {
    match parse(sql).unwrap_err() {
        Error::Unsupported(feature) => feature,
        other => panic!("{sql}: not unsupported: {other:?}"),
    }
}

#[test]
fn a_cte_use_becomes_a_subquery_table() {
    let table = first_table("WITH x AS (SELECT 1) SELECT * FROM x");
    assert_eq!(table.name, SUBQUERY_NAME);
    assert_eq!(table.alias.as_deref(), Some("x"));
    assert!(table.subquery.is_some());
}

#[test]
fn a_cte_name_is_found_without_case_and_the_alias_wins() {
    let table = first_table("WITH X AS (SELECT 1) SELECT * FROM x AS y");
    assert_eq!(table.alias.as_deref(), Some("y"));
    assert!(table.subquery.is_some());
}

#[test]
fn a_qualified_name_is_not_a_cte() {
    let table = first_table("WITH x AS (SELECT 1) SELECT * FROM main.x");
    assert!(table.subquery.is_none());
    assert_eq!(table.name, "x");
}

#[test]
fn a_cte_in_a_join_is_a_subquery_table() {
    let from = select_of("WITH x AS (SELECT 1) SELECT * FROM t JOIN x ON 1").from;
    let join = &from.unwrap().joins[0].table;
    assert_eq!(join.alias.as_deref(), Some("x"));
    assert!(join.subquery.is_some());
}

#[test]
fn the_scope_ends_with_the_statement() {
    let all = statements("WITH x AS (SELECT 1) SELECT * FROM x; SELECT * FROM x");
    assert_eq!(all.len(), 2);
    let Statement::Select(second) = &all[1] else {
        panic!("not a SELECT");
    };
    let table = &second.from.as_ref().unwrap().first;
    assert!(table.subquery.is_none());
    assert_eq!(table.name, "x");
}

#[test]
fn an_inner_cte_hides_an_outer_one() {
    let outer = select_of("WITH x AS (SELECT 1) SELECT (WITH x AS (SELECT 2) SELECT * FROM x)");
    let ResultColumn::Expr {
        expr: Expr::Subquery(inner),
        ..
    } = &outer.columns[0]
    else {
        panic!("not a subquery column");
    };
    let body = inner
        .from
        .as_ref()
        .unwrap()
        .first
        .subquery
        .as_ref()
        .unwrap();
    assert_eq!(format!("{body:?}"), format!("{:?}", select_of("SELECT 2")));
}

#[test]
fn a_cte_after_an_inner_scope_is_the_outer_one_again() {
    let outer =
        select_of("WITH x AS (SELECT 1) SELECT (WITH x AS (SELECT 2) SELECT * FROM x), * FROM x");
    let table = outer.from.unwrap().first;
    let body = table.subquery.unwrap();
    assert_eq!(format!("{body:?}"), format!("{:?}", select_of("SELECT 1")));
}

#[test]
fn a_column_list_sets_the_aliases() {
    let table = first_table("WITH x(p, q) AS (SELECT 1, 2) SELECT * FROM x");
    let body = table.subquery.unwrap();
    let aliases: Vec<Option<&str>> = body
        .columns
        .iter()
        .map(|c| match c {
            ResultColumn::Expr { alias, .. } => alias.as_deref(),
            ResultColumn::Star => panic!("a star"),
        })
        .collect();
    assert_eq!(aliases, [Some("p"), Some("q")]);
}

#[test]
fn a_cte_list_can_have_more_than_one_cte() {
    let table = first_table("WITH a AS (SELECT 1), b AS (SELECT 2) SELECT * FROM b");
    assert_eq!(table.alias.as_deref(), Some("b"));
    let body = table.subquery.unwrap();
    assert_eq!(format!("{body:?}"), format!("{:?}", select_of("SELECT 2")));
}

#[test]
fn a_later_cte_sees_an_earlier_one() {
    let table = first_table("WITH a AS (SELECT 1 AS n), b AS (SELECT n FROM a) SELECT * FROM b");
    let body = table.subquery.unwrap();
    assert_eq!(body.from.unwrap().first.alias.as_deref(), Some("a"));
}

#[test]
fn a_cte_does_not_see_itself() {
    let error = |sql: &str| parse(sql).unwrap_err().to_string();
    assert_eq!(
        error("WITH x AS (SELECT * FROM x) SELECT * FROM x"),
        "circular reference: x"
    );
    assert_eq!(
        error("WITH x AS (SELECT 1 WHERE 1 IN (SELECT 1 FROM X)) SELECT 1"),
        "circular reference: X"
    );
    let table = first_table("WITH x AS (SELECT 1) SELECT * FROM t, x");
    assert!(table.subquery.is_none());
}

#[test]
fn with_before_a_write_statement_parses() {
    assert!(matches!(
        statements("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x")[0],
        Statement::Insert(_)
    ));
    assert!(matches!(
        statements("WITH x AS (SELECT 1) UPDATE t SET a = 1")[0],
        Statement::Update(_)
    ));
    assert!(matches!(
        statements("WITH x AS (SELECT 1) DELETE FROM t")[0],
        Statement::Delete(_)
    ));
}

#[test]
fn with_in_a_subquery_of_an_expression_parses() {
    let select = select_of("SELECT a FROM t WHERE a IN (WITH x AS (SELECT 1) SELECT * FROM x)");
    let Some(Expr::InSelect { select, .. }) = select.where_clause else {
        panic!("not IN a subquery");
    };
    assert!(select.from.unwrap().first.subquery.is_some());
    let select = select_of("SELECT (WITH x AS (SELECT 1) SELECT * FROM x)");
    assert!(matches!(
        select.columns[0],
        ResultColumn::Expr {
            expr: Expr::Subquery(_),
            ..
        }
    ));
    let select = select_of("SELECT 1 WHERE EXISTS (WITH x AS (SELECT 1) SELECT * FROM x)");
    assert!(matches!(select.where_clause, Some(Expr::Exists(_))));
}

#[test]
fn with_in_the_parentheses_of_from_parses() {
    let table = first_table("SELECT * FROM (WITH x AS (SELECT 1) SELECT * FROM x) AS s");
    assert_eq!(table.alias.as_deref(), Some("s"));
    assert!(table.subquery.is_some());
}

#[test]
fn the_errors_of_a_column_list_and_a_name() {
    let error = |sql: &str| parse(sql).unwrap_err().to_string();
    assert_eq!(
        error("WITH x(p) AS (SELECT 1, 2) SELECT * FROM x"),
        "table x has 2 values for 1 columns"
    );
    assert_eq!(
        error("WITH x AS (SELECT 1), X AS (SELECT 2) SELECT * FROM x"),
        "duplicate WITH table name: X"
    );
}

#[test]
fn the_unsupported_forms_of_with() {
    assert_eq!(
        unsupported("WITH RECURSIVE x(n) AS (SELECT 1) SELECT n FROM x"),
        "WITH RECURSIVE"
    );
    assert_eq!(
        unsupported("WITH x AS MATERIALIZED (SELECT 1) SELECT * FROM x"),
        "a MATERIALIZED hint"
    );
    assert_eq!(
        unsupported("WITH x AS NOT MATERIALIZED (SELECT 1) SELECT * FROM x"),
        "a MATERIALIZED hint"
    );
    assert_eq!(
        unsupported("WITH x AS (SELECT 1 UNION SELECT 2) SELECT * FROM x"),
        "a compound SELECT"
    );
    assert_eq!(
        unsupported("WITH x AS (VALUES (1)) SELECT * FROM x"),
        "a subquery"
    );
    assert_eq!(
        unsupported("WITH x(p) AS (SELECT * FROM t) SELECT * FROM x"),
        "a column list on a CTE with *"
    );
    assert_eq!(
        unsupported("INSERT INTO u WITH x AS (SELECT 1) SELECT 1, 1, 'z'"),
        "INSERT with a WITH clause"
    );
}

#[test]
fn a_with_clause_needs_a_statement_after_it() {
    for sql in [
        "WITH x AS (SELECT 1) CREATE TABLE z(a)",
        "WITH x AS (SELECT 1) ",
        "WITH x AS (SELECT 1)",
        "WITH x AS (SELECT 1) VALUES (1)",
    ] {
        assert!(matches!(parse(sql), Err(Error::Syntax(_))), "{sql}");
    }
}

#[test]
fn a_with_clause_in_brackets_needs_a_select_after_it() {
    for sql in [
        "SELECT (WITH x AS (SELECT 1) VALUES (1))",
        "SELECT 1 WHERE 1 IN (WITH x AS (SELECT 1) VALUES (1))",
        "SELECT 1 WHERE EXISTS (WITH x AS (SELECT 1) VALUES (1))",
        "SELECT * FROM (WITH x AS (SELECT 1) VALUES (1))",
    ] {
        assert!(matches!(parse(sql), Err(Error::Syntax(_))), "{sql}");
    }
}

#[test]
fn a_bracket_with_a_values_or_an_empty_clause_is_unsupported() {
    assert_eq!(
        unsupported("SELECT 1 WHERE 1 IN (VALUES (1))"),
        "a subquery"
    );
    assert_eq!(unsupported("SELECT (VALUES (1))"), "a subquery");
    assert_eq!(
        unsupported("SELECT 1 WHERE EXISTS (VALUES (1))"),
        "a subquery"
    );
}
