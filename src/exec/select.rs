//! `SELECT`: a full scan of one table, then a sort and a limit.

use super::compare::{compare_values, truth};
use super::expr::{bind, column_name, eval, Bound, Row};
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

/// The result columns: their names and their expressions.
fn result_columns(select: &Select, table: Option<&Table>) -> Result<(Vec<String>, Vec<Bound>)> {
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
                let bound = bind(expr, table)?;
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
        expr => Ok(SortKey::Expr(bind(expr, table)?)),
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
    let (columns, exprs) = result_columns(select, table)?;
    let filter = match &select.where_clause {
        Some(expr) => Some(bind(expr, table)?),
        None => None,
    };
    let mut keys = Vec::new();
    for (position, term) in select.order_by.iter().enumerate() {
        keys.push(sort_key(position, term, select, table, exprs.len())?);
    }

    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut keep = |row: &Row| {
        if filter
            .as_ref()
            .is_some_and(|f| truth(&eval(f, row)) != Some(true))
        {
            return;
        }
        let output: Vec<Value> = exprs.iter().map(|expr| eval(expr, row)).collect();
        let sort_values = keys.iter().map(|key| match key {
            SortKey::Output(index) => output[*index].clone(),
            SortKey::Expr(expr) => eval(expr, row),
        });
        kept.push((sort_values.collect(), output));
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
                });
            }
        }
        None => keep(&Row {
            rowid: 0,
            values: &[],
        }),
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
