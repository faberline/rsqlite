//! `SELECT`: a full scan of one table, then a sort and a limit.

use super::aggregate::Accumulator;
use super::compare::{compare_values, truth};
use super::expr::{bind, bind_with, column_name, eval, AggregateSpec, Bound, Row};
use super::table::Table;
use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::schema::read_schema;
use crate::sql::{AggregateFunc, Expr, OrderTerm, ResultColumn, Select};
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

/// The result columns: their names and their expressions. An aggregate call
/// in them is added to `aggregates`.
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
            Ok(SortKey::Expr(bind(&term.expr, table)?))
        }
        expr => Ok(SortKey::Expr(bind_with(expr, table, aggregates)?)),
    }
}

/// `bound` with each aggregate replaced by its result. When `empty`, the
/// group has no row, so a column is NULL.
fn substitute(bound: &Bound, results: &[Value], empty: bool) -> Bound {
    let sub = |inner: &Bound| Box::new(substitute(inner, results, empty));
    match bound {
        Bound::Aggregate(index) => Bound::Literal(results[*index].clone()),
        Bound::Column(_) | Bound::Rowid if empty => Bound::Literal(Value::Null),
        Bound::Not(inner) => Bound::Not(sub(inner)),
        Bound::Compare(op, convert, left, right) => {
            Bound::Compare(*op, *convert, sub(left), sub(right))
        }
        Bound::And(left, right) => Bound::And(sub(left), sub(right)),
        Bound::Or(left, right) => Bound::Or(sub(left), sub(right)),
        Bound::Binary(op, left, right) => Bound::Binary(*op, sub(left), sub(right)),
        Bound::Negate(inner) => Bound::Negate(sub(inner)),
        Bound::Literal(_) | Bound::Column(_) | Bound::Rowid => bound.clone(),
    }
}

/// Run a `SELECT`.
pub(crate) fn run_select(pager: &mut Pager, select: &Select) -> Result<QueryResult> {
    let table = match &select.from {
        Some(from) if !from.joins.is_empty() => {
            return Err(Error::Unsupported("a join".into()));
        }
        Some(from) => {
            let mut table = Table::find(&read_schema(pager)?, &from.first.name)?;
            // The other name of the table is the qualifier of its columns.
            if let Some(alias) = &from.first.alias {
                table.name = alias.clone();
            }
            Some(table)
        }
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
    let aggregates = aggregates.unwrap_or_default();
    let is_aggregate = select
        .columns
        .iter()
        .any(|c| matches!(c, ResultColumn::Expr { expr, .. } if expr.has_aggregate()))
        || select.order_by.iter().any(|t| t.expr.has_aggregate());

    // The state of each aggregate call. With one `min` or `max`, the row
    // of the query is the row of the new extreme; otherwise the last kept row.
    let mut accumulators: Vec<Accumulator> = aggregates
        .iter()
        .map(|spec| Accumulator::new(spec.func))
        .collect();
    let single_extreme = matches!(
        aggregates.as_slice(),
        [spec] if matches!(spec.func, AggregateFunc::Min | AggregateFunc::Max)
    );
    let mut representative: Option<(i64, Vec<Value>)> = None;

    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut keep = |row: &Row| -> Result<()> {
        if filter
            .as_ref()
            .is_some_and(|f| truth(&eval(f, row)) != Some(true))
        {
            return Ok(());
        }
        if is_aggregate {
            let mut replaced = false;
            for (spec, acc) in aggregates.iter().zip(accumulators.iter_mut()) {
                let value = spec.arg.as_ref().map(|arg| eval(arg, row));
                replaced |= acc.add(value.as_ref())?;
            }
            if !single_extreme || replaced {
                representative = Some((row.rowid, row.values.to_vec()));
            }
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
    match table {
        Some(table) => {
            let encoding = pager.header().text_encoding;
            let mut cursor = TableCursor::new(table.root_page);
            while let Some((rowid, payload)) = cursor.next_row(pager)? {
                let values = table.row(rowid, decode_record(&payload, encoding)?)?;
                keep(&Row {
                    rowid,
                    values: &values,
                })?;
            }
        }
        None => keep(&Row {
            rowid: 0,
            values: &[],
        })?,
    }

    // An aggregate query gives one row, for the whole group.
    if is_aggregate {
        let results = accumulators
            .iter()
            .map(Accumulator::finish)
            .collect::<Result<Vec<Value>>>()?;
        let empty = representative.is_none();
        let (rowid, values) = representative.unwrap_or_default();
        let row = Row {
            rowid,
            values: &values,
        };
        let output = exprs
            .iter()
            .map(|expr| eval(&substitute(expr, &results, empty), &row))
            .collect();
        kept.push((Vec::new(), output));
    }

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
    use crate::exec::compare::Conversion;
    use crate::sql::{BinaryOp, CompareOp};
    use crate::value::Value;

    #[test]
    fn substitute_replaces_each_aggregate_and_the_columns_of_an_empty_group() {
        let agg = |i| Box::new(Bound::Aggregate(i));
        let tree = Bound::Binary(
            BinaryOp::Add,
            Box::new(Bound::And(
                Box::new(Bound::Compare(
                    CompareOp::Eq,
                    Conversion::None,
                    agg(0),
                    Box::new(Bound::Rowid),
                )),
                Box::new(Bound::Or(
                    Box::new(Bound::Literal(Value::Integer(1))),
                    Box::new(Bound::Not(Box::new(Bound::Column(0)))),
                )),
            )),
            Box::new(Bound::Negate(agg(1))),
        );
        let results = [Value::Integer(7), Value::Integer(3)];
        let seven = || Box::new(Bound::Literal(Value::Integer(7)));
        let one = || Box::new(Bound::Literal(Value::Integer(1)));
        let null = || Box::new(Bound::Literal(Value::Null));
        let group = substitute(&tree, &results, false);
        assert_eq!(
            group,
            Bound::Binary(
                BinaryOp::Add,
                Box::new(Bound::And(
                    Box::new(Bound::Compare(
                        CompareOp::Eq,
                        Conversion::None,
                        seven(),
                        Box::new(Bound::Rowid),
                    )),
                    Box::new(Bound::Or(
                        one(),
                        Box::new(Bound::Not(Box::new(Bound::Column(0)))),
                    )),
                )),
                Box::new(Bound::Negate(Box::new(Bound::Literal(Value::Integer(3))))),
            )
        );
        // With no row, the columns are NULL too.
        let empty = substitute(&tree, &results, true);
        assert_eq!(
            empty,
            Bound::Binary(
                BinaryOp::Add,
                Box::new(Bound::And(
                    Box::new(Bound::Compare(
                        CompareOp::Eq,
                        Conversion::None,
                        seven(),
                        null()
                    )),
                    Box::new(Bound::Or(one(), Box::new(Bound::Not(null())))),
                )),
                Box::new(Bound::Negate(Box::new(Bound::Literal(Value::Integer(3))))),
            )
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
