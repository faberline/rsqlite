//! Tests of the tables that a statement names.

use super::*;

/// The tables of one parsed statement, in the order of the collector.
fn names(sql: &str) -> Vec<TableName> {
    let mut out = Vec::new();
    match parse(sql).unwrap().remove(0) {
        Statement::Select(select) => select_tables(&select, &mut out),
        Statement::Compound(compound) => compound_tables(&compound, &mut out),
        Statement::Insert(insert) => insert_tables(&insert, &mut out),
        Statement::Update(update) => update_tables(&update, &mut out),
        Statement::Delete(delete) => delete_tables(&delete, &mut out),
        other => panic!("not a statement with tables: {other:?}"),
    }
    out
}

fn name(schema: SchemaName, table: &str) -> TableName {
    (schema, table.to_string())
}

#[test]
fn a_select_lists_from_join_and_subquery_tables() {
    assert_eq!(
        names(
            "SELECT (SELECT max(a) FROM temp.u) FROM t JOIN main.v ON EXISTS (SELECT 1 FROM w) \
             WHERE a = (SELECT 1 FROM x) ORDER BY (SELECT 1 FROM y)"
        ),
        vec![
            name(SchemaName::Unspecified, "t"),
            name(SchemaName::Main, "v"),
            name(SchemaName::Unspecified, "w"),
            name(SchemaName::Temp, "u"),
            name(SchemaName::Unspecified, "x"),
            name(SchemaName::Unspecified, "y"),
        ]
    );
}

#[test]
fn a_from_subquery_and_in_select_list_their_tables() {
    assert_eq!(
        names("SELECT * FROM (SELECT * FROM temp.s) WHERE a IN (SELECT a FROM main.r)"),
        vec![name(SchemaName::Temp, "s"), name(SchemaName::Main, "r")]
    );
}

#[test]
fn an_expression_walker_reaches_each_kind_of_expression() {
    let got = names(
        "SELECT CAST((SELECT 1 FROM a1) AS TEXT), -(SELECT 1 FROM a2), ~(SELECT 1 FROM a3), \
         (SELECT 1 FROM a4) LIKE (SELECT 'x' FROM a5) ESCAPE (SELECT 'y' FROM a6), \
         sum((SELECT 1 FROM a7)), (SELECT 1 FROM a8) IN (1, (SELECT 1 FROM a9)), \
         CASE (SELECT 1 FROM b1) WHEN (SELECT 1 FROM b2) THEN (SELECT 1 FROM b3) \
         ELSE (SELECT 1 FROM b4) END, abs((SELECT 1 FROM b5)), \
         group_concat((SELECT 'x' FROM b6), (SELECT ',' FROM b7)), \
         +(SELECT 1 FROM d1), (SELECT 1 FROM d2) IS NOT TRUE FROM c1 \
         GROUP BY (SELECT 1 FROM b8) \
         HAVING (SELECT 1 FROM b9) > 0 AND NOT EXISTS (SELECT 1 FROM c2) OR (SELECT 1 FROM c3) = 1 \
         OR (SELECT 1 FROM c4) BETWEEN (SELECT 1 FROM c5) AND (SELECT 1 FROM c6)",
    );
    let mut want = vec![name(SchemaName::Unspecified, "c1")];
    for i in 1..=9 {
        want.push(name(SchemaName::Unspecified, &format!("a{i}")));
    }
    for i in 1..=7 {
        want.push(name(SchemaName::Unspecified, &format!("b{i}")));
    }
    for i in 1..=2 {
        want.push(name(SchemaName::Unspecified, &format!("d{i}")));
    }
    for i in 8..=9 {
        want.push(name(SchemaName::Unspecified, &format!("b{i}")));
    }
    for i in 2..=6 {
        want.push(name(SchemaName::Unspecified, &format!("c{i}")));
    }
    assert_eq!(got, want);
}

#[test]
fn a_compound_lists_the_tables_of_each_select() {
    assert_eq!(
        names("SELECT a FROM t UNION SELECT a FROM temp.u"),
        vec![
            name(SchemaName::Unspecified, "t"),
            name(SchemaName::Temp, "u"),
        ]
    );
}

#[test]
fn insert_update_delete_list_the_tables_of_their_subqueries() {
    assert_eq!(
        names("INSERT INTO m SELECT a FROM temp.t"),
        vec![name(SchemaName::Temp, "t")]
    );
    assert_eq!(
        names("INSERT INTO m VALUES ((SELECT a FROM temp.t))"),
        vec![name(SchemaName::Temp, "t")]
    );
    assert_eq!(
        names("UPDATE m SET a = (SELECT a FROM temp.t) WHERE EXISTS (SELECT 1 FROM x)"),
        vec![
            name(SchemaName::Temp, "t"),
            name(SchemaName::Unspecified, "x"),
        ]
    );
    assert_eq!(
        names("DELETE FROM m WHERE EXISTS (SELECT 1 FROM temp.t)"),
        vec![name(SchemaName::Temp, "t")]
    );
    assert!(names("DELETE FROM m").is_empty());
    assert!(names("INSERT INTO m DEFAULT VALUES").is_empty());
}

#[test]
#[should_panic(expected = "not a statement with tables")]
fn a_statement_without_tables_is_refused_by_the_helper() {
    names("CREATE TABLE t(a)");
}

/// The tables of the first body statement of the trigger `sql`, when that
/// statement is a `SELECT`; else no table.
fn first_select_tables(sql: &str) -> Vec<TableName> {
    let mut out = Vec::new();
    if let Statement::CreateTrigger(create) = parse(sql).unwrap().remove(0) {
        if let Statement::Select(select) = &create.body[0] {
            select_tables(select, &mut out);
        }
    }
    out
}

#[test]
fn the_message_of_raise_lists_its_tables() {
    let sql = "CREATE TRIGGER g BEFORE INSERT ON t BEGIN \
        SELECT RAISE(ABORT, (SELECT max(a) FROM u)), RAISE(IGNORE) FROM v; END";
    // The helper gives no table for another statement or body.
    assert!(first_select_tables("SELECT 1 FROM v").is_empty());
    let delete = "CREATE TRIGGER g BEFORE INSERT ON t BEGIN DELETE FROM v; END";
    assert!(first_select_tables(delete).is_empty());
    assert_eq!(
        first_select_tables(sql),
        vec![
            name(SchemaName::Unspecified, "v"),
            name(SchemaName::Unspecified, "u"),
        ]
    );
}
