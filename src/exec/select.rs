//! `SELECT`: nested loops over the tables of `FROM` (a full scan of each),
//! then a sort and a limit.

use super::compare::{compare_values, truth};
use super::expr::{bind, column_name, eval, Bound, Row};
use super::table::Table;
use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::schema::read_schema;
use crate::sql::{Expr, JoinKind, OrderTerm, ResultColumn, Select};
use crate::storage::Pager;
use crate::value::Value;

/// The rows that a query gives.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryResult {
    /// The name of each result column.
    pub columns: Vec<String>,
    /// The rows. Each row has one value for each result column.
    pub rows: Vec<Vec<Value>>,
}

/// The value that a row is sorted by.
enum SortKey {
    /// The result column with this index.
    Output(usize),
    Expr(Bound),
}

/// The rows of one table: the rowid and the values of each row.
type Rows = Vec<(i64, Vec<Value>)>;

/// `1st`, `2nd`, `3rd`, `4th`, as SQLite writes a position.
fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n / 10 % 10) {
        (1, tens) if tens != 1 => "st",
        (2, tens) if tens != 1 => "nd",
        (3, tens) if tens != 1 => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The result columns: their names and their expressions.
fn result_columns(select: &Select, tables: &[Table]) -> Result<(Vec<String>, Vec<Bound>)> {
    let mut names = Vec::new();
    let mut exprs = Vec::new();
    for column in &select.columns {
        match column {
            ResultColumn::Star => {
                if tables.is_empty() {
                    return Err(Error::Sql("no tables specified".to_string()));
                }
                let columns = tables.iter().flat_map(|table| table.columns.iter());
                names.extend(columns.clone().map(|column| column.name.clone()));
                exprs.extend((0..columns.count()).map(Bound::Column));
            }
            ResultColumn::Expr { expr, alias, text } => {
                let bound = bind(expr, tables)?;
                let name = alias.clone().or_else(|| column_name(&bound, tables));
                names.push(name.unwrap_or_else(|| text.clone()));
                exprs.push(bound);
            }
        }
    }
    Ok((names, exprs))
}

/// The sort key of one term of `ORDER BY`. An integer is the position of a
/// result column, and a name can be the alias of a result column.
fn sort_key(
    position: usize,
    term: &OrderTerm,
    select: &Select,
    tables: &[Table],
    count: usize,
) -> Result<SortKey> {
    match &term.expr {
        // Only an integer whose digits fit in 32 bits is a position. A larger
        // integer is an ordinary constant.
        Expr::Literal(Value::Integer(k)) if k.unsigned_abs() <= i32::MAX as u64 => {
            match usize::try_from(*k) {
                Ok(k) if (1..=count).contains(&k) => Ok(SortKey::Output(k - 1)),
                _ => Err(Error::Sql(format!(
                    "{} ORDER BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            }
        }
        Expr::Column { table: None, name } => {
            // With `*` in the list, the index of an item is not the index of
            // its result column, so count the columns before the item.
            let mut index = 0;
            for column in &select.columns {
                match column {
                    ResultColumn::Expr {
                        alias: Some(alias), ..
                    } if alias.eq_ignore_ascii_case(name) => {
                        return Ok(SortKey::Output(index));
                    }
                    ResultColumn::Expr { .. } => index += 1,
                    ResultColumn::Star => {
                        index += tables
                            .iter()
                            .map(|table| table.columns.len())
                            .sum::<usize>();
                    }
                }
            }
            Ok(SortKey::Expr(bind(&term.expr, tables)?))
        }
        expr => Ok(SortKey::Expr(bind(expr, tables)?)),
    }
}

/// Read all the rows of a table, once.
fn read_rows(pager: &mut Pager, table: &Table) -> Result<Rows> {
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(table.root_page);
    let mut rows = Vec::new();
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let values = table.row(rowid, decode_record(&payload, encoding)?)?;
        rows.push((rowid, values));
    }
    Ok(rows)
}

/// Call `keep` with each combination of one row of each source. The first
/// source is the outer loop. With no source, `keep` is called once.
fn for_each_combination(sources: &[Rows], keep: &mut dyn FnMut(&Row) -> Result<()>) -> Result<()> {
    combine(sources, &mut Vec::new(), &mut Vec::new(), keep)
}

fn combine(
    sources: &[Rows],
    rowids: &mut Vec<i64>,
    values: &mut Vec<Value>,
    keep: &mut dyn FnMut(&Row) -> Result<()>,
) -> Result<()> {
    let Some((first, rest)) = sources.split_first() else {
        return keep(&Row { rowids, values });
    };
    for (rowid, row) in first {
        rowids.push(*rowid);
        let width = values.len();
        values.extend(row.iter().cloned());
        combine(rest, rowids, values, keep)?;
        values.truncate(width);
        rowids.pop();
    }
    Ok(())
}

/// Run a `SELECT`.
pub(crate) fn run_select(pager: &mut Pager, select: &Select) -> Result<QueryResult> {
    let mut tables = Vec::new();
    if let Some(from) = &select.from {
        if from.joins.iter().any(|join| join.kind == JoinKind::Left) {
            return Err(Error::Unsupported("LEFT JOIN".into()));
        }
        let schema = read_schema(pager)?;
        let refs = std::iter::once(&from.first).chain(from.joins.iter().map(|join| &join.table));
        for table_ref in refs {
            let mut table = Table::find(&schema, &table_ref.name)?;
            // The other name of the table is the qualifier of its columns.
            if let Some(alias) = &table_ref.alias {
                table.name = alias.clone();
            }
            tables.push(table);
        }
    }
    let tables = tables.as_slice();
    let (columns, exprs) = result_columns(select, tables)?;
    // The condition of each `ON`, then `WHERE`: all of them must hold.
    let mut conditions = Vec::new();
    if let Some(from) = &select.from {
        for join in &from.joins {
            if let Some(on) = &join.on {
                conditions.push(bind(on, tables)?);
            }
        }
    }
    if let Some(expr) = &select.where_clause {
        conditions.push(bind(expr, tables)?);
    }
    let filter = conditions
        .into_iter()
        .reduce(|left, right| Bound::And(Box::new(left), Box::new(right)));
    let mut keys = Vec::new();
    for (position, term) in select.order_by.iter().enumerate() {
        keys.push(sort_key(position, term, select, tables, exprs.len())?);
    }

    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut keep = |row: &Row| -> Result<()> {
        if filter
            .as_ref()
            .is_some_and(|f| truth(&eval(f, row)) != Some(true))
        {
            return Ok(());
        }
        let output: Vec<Value> = exprs.iter().map(|expr| eval(expr, row)).collect();
        let sort_values = keys.iter().map(|key| match key {
            SortKey::Output(index) => output[*index].clone(),
            SortKey::Expr(expr) => eval(expr, row),
        });
        kept.push((sort_values.collect(), output));
        Ok(())
    };
    let sources: Vec<Rows> = tables
        .iter()
        .map(|table| read_rows(pager, table))
        .collect::<Result<_>>()?;
    for_each_combination(&sources, &mut keep)?;

    // The sort is stable: rows with equal keys stay in loop order.
    kept.sort_by(|(left, _), (right, _)| {
        let terms = left.iter().zip(right).zip(&select.order_by);
        terms
            .map(|((left, right), term)| match term.descending {
                true => compare_values(right, left),
                false => compare_values(left, right),
            })
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let offset = usize::try_from(select.offset).unwrap_or(0);
    let limit = select.limit.and_then(|limit| usize::try_from(limit).ok());
    let rows = kept.into_iter().map(|(_, output)| output).skip(offset);
    Ok(QueryResult {
        columns,
        rows: rows.take(limit.unwrap_or(usize::MAX)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, Error, MemStorage};

    #[test]
    fn the_position_words() {
        let words: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 101, 111]
            .iter()
            .map(|n| ordinal(*n))
            .collect();
        assert_eq!(
            words.join(" "),
            "1st 2nd 3rd 4th 11th 12th 13th 21st 22nd 23rd 101st 111th"
        );
    }

    /// An empty database with the statements of `setup` run on it.
    fn database(setup: &str) -> Database {
        let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
        db.query(setup).unwrap();
        db
    }

    fn rows(db: &mut Database, sql: &str) -> Vec<Vec<Value>> {
        db.query(sql).unwrap().rows
    }

    fn joined_db() -> Database {
        database(
            "CREATE TABLE a(id, n); CREATE TABLE b(aid, v); CREATE TABLE e(z);
             INSERT INTO a VALUES (1, 10), (2, 20), (3, NULL);
             INSERT INTO b VALUES (1, 'p'), (3, 'q'), (NULL, 'r'), (1, 's');",
        )
    }

    fn pair(left: Value, right: Value) -> Vec<Value> {
        vec![left, right]
    }

    #[test]
    fn a_join_gives_the_rows_of_nested_loops() {
        let mut db = joined_db();
        let text = |s: &str| Value::Text(s.into());
        let int = Value::Integer;
        // The first table is the outer loop, and each table is in rowid order.
        let cross = rows(&mut db, "SELECT a.id, b.v FROM a, b");
        assert_eq!(cross.len(), 12);
        assert_eq!(cross[0], pair(int(1), text("p")));
        assert_eq!(cross[3], pair(int(1), text("s")));
        assert_eq!(cross[4], pair(int(2), text("p")));
        let want = vec![
            pair(int(1), text("p")),
            pair(int(1), text("s")),
            pair(int(3), text("q")),
        ];
        assert_eq!(
            rows(&mut db, "SELECT a.id, b.v FROM a JOIN b ON a.id = b.aid"),
            want
        );
        assert_eq!(
            rows(&mut db, "SELECT a.id, b.v FROM a, b WHERE a.id = b.aid"),
            want
        );
        let inner = rows(
            &mut db,
            "SELECT a.id, b.v FROM a JOIN b ON a.id = b.aid AND b.v <> 'p' WHERE a.id > 0",
        );
        assert_eq!(
            inner,
            vec![pair(int(1), text("s")), pair(int(3), text("q"))]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT x.id, y.id FROM a x JOIN a y ON x.id < y.id"
            ),
            vec![
                pair(int(1), int(2)),
                pair(int(1), int(3)),
                pair(int(2), int(3))
            ]
        );
        assert_eq!(
            rows(&mut db, "SELECT * FROM a, e"),
            Vec::<Vec<Value>>::new()
        );
        assert_eq!(
            rows(&mut db, "SELECT * FROM e, a"),
            Vec::<Vec<Value>>::new()
        );
    }

    #[test]
    fn join_results_names_and_errors() {
        let mut db = joined_db();
        let int = Value::Integer;
        let text = |s: &str| Value::Text(s.into());
        let ordered = rows(
            &mut db,
            "SELECT a.id, b.v FROM a, b ORDER BY b.v DESC, a.id LIMIT 3",
        );
        assert_eq!(
            ordered,
            vec![
                pair(int(1), text("s")),
                pair(int(2), text("s")),
                pair(int(3), text("s"))
            ]
        );
        // A rowid of each table, and a column name that is in one table only.
        assert_eq!(
            rows(&mut db, "SELECT b.rowid, a.id FROM a, b WHERE a.id = b.aid"),
            vec![
                pair(int(1), int(1)),
                pair(int(4), int(1)),
                pair(int(2), int(3))
            ]
        );
        // The star lists the columns of every table; an alias after it is at its own index.
        assert_eq!(
            rows(&mut db, "SELECT *, n AS m FROM a ORDER BY m"),
            vec![
                vec![int(3), Value::Null, Value::Null],
                vec![int(1), int(10), int(10)],
                vec![int(2), int(20), int(20)],
            ]
        );
        let names = db.query("SELECT * FROM a, b").unwrap().columns;
        assert_eq!(names, vec!["id", "n", "aid", "v"]);
        let names = db
            .query("SELECT a.id, x.id FROM a, a AS x")
            .unwrap()
            .columns;
        assert_eq!(names, vec!["id", "id"]);
        let mut sql = |text: &str| db.query(text).unwrap_err();
        assert_eq!(
            sql("SELECT id FROM a, a AS x"),
            Error::Sql("ambiguous column name: id".into())
        );
        assert_eq!(
            sql("SELECT rowid FROM a, b"),
            Error::Sql("ambiguous column name: rowid".into())
        );
        assert_eq!(
            sql("SELECT z.id FROM a, b"),
            Error::Sql("no such column: z.id".into())
        );
        assert_eq!(
            sql("SELECT a.v FROM a, b"),
            Error::Sql("no such column: a.v".into())
        );
        assert_eq!(
            sql("SELECT * FROM a JOIN nope ON 1"),
            Error::Sql("no such table: nope".into())
        );
        assert_eq!(
            sql("SELECT * FROM a LEFT JOIN b ON a.id = b.aid"),
            Error::Unsupported("LEFT JOIN".into())
        );
    }
}
