//! `SELECT`: a full scan of one table, then a sort and a limit. A `SELECT`
//! with an aggregate call gives one row for the whole table.

use super::aggregate::Accumulator;
use super::compare::{compare_values, truth};
use super::expr::{bind, bind_with, column_name, eval, AggregateSpec, Bound, Row};
use super::table::Table;
use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::schema::read_schema;
use crate::sql::{Expr, OrderTerm, ResultColumn, Select};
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

/// The result columns: their names and their expressions. The aggregate
/// calls of the list are added to `aggregates`.
fn result_columns(
    select: &Select,
    table: Option<&Table>,
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<(Vec<String>, Vec<Bound>)> {
    let mut names = Vec::new();
    let mut exprs = Vec::new();
    for column in &select.columns {
        match column {
            ResultColumn::Star => {
                let table = table.ok_or_else(|| Error::Sql("no tables specified".to_string()))?;
                names.extend(table.columns.iter().map(|column| column.name.clone()));
                exprs.extend((0..table.columns.len()).map(Bound::Column));
            }
            ResultColumn::Expr { expr, alias, text } => {
                let bound = bind_with(expr, table, aggregates)?;
                let name = alias.clone().or_else(|| column_name(&bound, table));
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
    table: Option<&Table>,
    count: usize,
    aggregates: &mut Option<Vec<AggregateSpec>>,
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
                    ResultColumn::Star => index += table.map_or(0, |table| table.columns.len()),
                }
            }
            Ok(SortKey::Expr(bind_with(&term.expr, table, aggregates)?))
        }
        expr => Ok(SortKey::Expr(bind_with(expr, table, aggregates)?)),
    }
}

/// Call `visit` for each row of the table. A `SELECT` without `FROM` has one
/// row with no columns.
fn scan(
    pager: &mut Pager,
    table: Option<&Table>,
    mut visit: impl FnMut(&Row) -> Result<()>,
) -> Result<()> {
    match table {
        Some(table) => {
            let encoding = pager.header().text_encoding;
            let mut cursor = TableCursor::new(table.root_page);
            while let Some((rowid, payload)) = cursor.next_row(pager)? {
                let values = table.row(rowid, decode_record(&payload, encoding)?)?;
                visit(&Row {
                    rowid,
                    values: &values,
                })?;
            }
            Ok(())
        }
        None => visit(&Row {
            rowid: 0,
            values: &[],
        }),
    }
}

/// A copy of `bound` where each aggregate call is its result. With no row
/// (`no_row`), the columns are NULL, as SQLite gives them for an empty group.
fn substitute(bound: &Bound, results: &[Value], no_row: bool) -> Bound {
    let sub = |inner: &Bound| Box::new(substitute(inner, results, no_row));
    match bound {
        Bound::Aggregate(index) => Bound::Literal(results[*index].clone()),
        Bound::Column(_) | Bound::Rowid if no_row => Bound::Literal(Value::Null),
        Bound::Not(inner) => Bound::Not(sub(inner)),
        Bound::Compare(op, convert, left, right) => {
            Bound::Compare(*op, *convert, sub(left), sub(right))
        }
        Bound::And(left, right) => Bound::And(sub(left), sub(right)),
        Bound::Or(left, right) => Bound::Or(sub(left), sub(right)),
        Bound::Binary(op, left, right) => Bound::Binary(*op, sub(left), sub(right)),
        Bound::Negate(inner) => Bound::Negate(sub(inner)),
        other => other.clone(),
    }
}

/// Run a `SELECT` whose result list or `ORDER BY` has an aggregate call.
/// It feeds each kept row to the accumulators, and gives one row.
fn run_aggregate(
    pager: &mut Pager,
    table: Option<&Table>,
    exprs: &[Bound],
    filter: Option<&Bound>,
    specs: &[AggregateSpec],
) -> Result<Vec<Vec<Value>>> {
    let mut accumulators: Vec<Accumulator> = specs
        .iter()
        .map(|spec| Accumulator::new(spec.func))
        .collect();
    // The row that a bare column takes its value from. With exactly one
    // `min` or `max`, it is the row of that extreme; otherwise the first row.
    let mut extremes = specs.iter().enumerate().filter(|(_, spec)| {
        matches!(
            spec.func,
            crate::sql::AggregateFunc::Min | crate::sql::AggregateFunc::Max
        )
    });
    let extreme = match (extremes.next(), extremes.next()) {
        (Some((index, _)), None) => Some(index),
        _ => None,
    };
    let mut representative: Option<(i64, Vec<Value>)> = None;
    scan(pager, table, |row| {
        if filter.is_some_and(|f| truth(&eval(f, row)) != Some(true)) {
            return Ok(());
        }
        let mut replaced = false;
        for (index, (spec, acc)) in specs.iter().zip(accumulators.iter_mut()).enumerate() {
            let value = spec.arg.as_ref().map(|arg| eval(arg, row));
            let changed = acc.add(value.as_ref())?;
            if Some(index) == extreme {
                replaced = changed;
            }
        }
        // Without `min` or `max`, the first row of the group is the one.
        let take = match extreme {
            Some(_) => replaced,
            None => representative.is_none(),
        };
        if take {
            representative = Some((row.rowid, row.values.to_vec()));
        }
        Ok(())
    })?;
    let results = accumulators
        .iter()
        .map(Accumulator::finish)
        .collect::<Result<Vec<Value>>>()?;
    let no_row = representative.is_none();
    let (rowid, values) = match &representative {
        Some((rowid, values)) => (*rowid, values.as_slice()),
        None => (0, &[][..]),
    };
    let row = Row { rowid, values };
    let output = exprs
        .iter()
        .map(|expr| eval(&substitute(expr, &results, no_row), &row))
        .collect();
    Ok(vec![output])
}

/// Run a `SELECT`.
pub(crate) fn run_select(pager: &mut Pager, select: &Select) -> Result<QueryResult> {
    let table = match &select.from {
        Some(name) => Some(Table::find(&read_schema(pager)?, name)?),
        None => None,
    };
    let table = table.as_ref();
    let mut aggregates = Some(Vec::new());
    let (columns, exprs) = result_columns(select, table, &mut aggregates)?;
    let filter = match &select.where_clause {
        Some(expr) => Some(bind(expr, table)?),
        None => None,
    };
    let mut keys = Vec::new();
    for (position, term) in select.order_by.iter().enumerate() {
        keys.push(sort_key(
            position,
            term,
            select,
            table,
            exprs.len(),
            &mut aggregates,
        )?);
    }
    let specs = aggregates.unwrap_or_default();

    let offset = usize::try_from(select.offset).unwrap_or(0);
    let limit = select.limit.and_then(|limit| usize::try_from(limit).ok());
    if !specs.is_empty() {
        let rows = run_aggregate(pager, table, &exprs, filter.as_ref(), &specs)?;
        let rows = rows.into_iter().skip(offset);
        return Ok(QueryResult {
            columns,
            rows: rows.take(limit.unwrap_or(usize::MAX)).collect(),
        });
    }

    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    scan(pager, table, |row| {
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
    })?;

    // The sort is stable: rows with equal keys stay in rowid order.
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
    let rows = kept.into_iter().map(|(_, output)| output).skip(offset);
    Ok(QueryResult {
        columns,
        rows: rows.take(limit.unwrap_or(usize::MAX)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every path of the aggregate executor, on a small table. The
    /// differential tests check the same kinds of query against the reference.
    #[test]
    fn aggregate_queries_on_each_path() {
        use crate::db::Database;
        use crate::storage::MemStorage;
        let storage = MemStorage::new(Vec::new());
        let mut db = Database::from_storage(Box::new(storage)).unwrap();
        db.query("CREATE TABLE t(a, b)").unwrap();
        db.query("INSERT INTO t VALUES (1, 30), (2, 10), (3, 20), (4, NULL)")
            .unwrap();
        let int = Value::Integer;
        let real = Value::Real;
        let cases: Vec<(&str, Vec<Vec<Value>>)> = vec![
            (
                "SELECT count(*), count(b), sum(b), total(b), avg(b), min(b), max(b) FROM t",
                vec![vec![
                    int(4),
                    int(3),
                    int(60),
                    real(60.0),
                    real(20.0),
                    int(10),
                    int(30),
                ]],
            ),
            ("SELECT a, min(b) FROM t", vec![vec![int(2), int(10)]]),
            ("SELECT a, max(b) FROM t", vec![vec![int(1), int(30)]]),
            (
                "SELECT a, min(b) FROM t WHERE a > 9",
                vec![vec![Value::Null, Value::Null]],
            ),
            (
                "SELECT b, count(*) FROM t WHERE a < 3",
                vec![vec![int(30), int(2)]],
            ),
            ("SELECT count(*) FROM t LIMIT 0", vec![]),
            ("SELECT count(*) FROM t LIMIT 1 OFFSET 1", vec![]),
            (
                "SELECT count(*) FROM t ORDER BY count(*) DESC",
                vec![vec![int(4)]],
            ),
            (
                "SELECT count(*) > 1 AND NOT count(*) = 0 OR 1 FROM t",
                vec![vec![int(1)]],
            ),
            (
                "SELECT -min(b), count(*) + 1, max(b) - min(b) FROM t",
                vec![vec![int(-10), int(5), int(20)]],
            ),
            (
                "SELECT count(*), sum(1), max(2) + 1",
                vec![vec![int(1), int(1), int(3)]],
            ),
            (
                "SELECT rowid, count(*) FROM t WHERE a > 9",
                vec![vec![Value::Null, int(0)]],
            ),
            ("SELECT count(*) FROM t WHERE a > 9", vec![vec![int(0)]]),
            ("SELECT sum(b) FROM t WHERE a > 9", vec![vec![Value::Null]]),
        ];
        for (sql, rows) in cases {
            assert_eq!(db.query(sql).unwrap().rows, rows, "{sql}");
        }
        // The plain paths of the executor: `*`, `WHERE`, `ORDER BY` by name,
        // alias and position, and their errors.
        for sql in [
            "SELECT * FROM t",
            "SELECT a FROM t WHERE a > 2 ORDER BY b DESC",
            "SELECT a AS x FROM t ORDER BY x",
            "SELECT a, b FROM t ORDER BY 2, a",
            "SELECT * FROM t ORDER BY a LIMIT 2 OFFSET 1",
            "SELECT a FROM t ORDER BY b + 1",
        ] {
            db.query(sql).unwrap();
        }
        assert!(db.query("SELECT a FROM t ORDER BY 5").is_err());
        assert!(db.query("SELECT *").is_err());
        // Two extremes: the bare column takes the first row.
        assert_eq!(
            db.query("SELECT a, min(b), max(b) FROM t")
                .unwrap()
                .rows
                .len(),
            1
        );
    }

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
}
