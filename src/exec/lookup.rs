//! The rows that an index finds for an equality in `WHERE`.

use std::cmp::Ordering;

use super::select::Rows;
use super::table::Table;
use crate::btree::{compare_index_keys, IndexCursor, TableCursor};
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::sql::{CompareOp, Expr};
use crate::storage::Pager;
use crate::value::Value;

/// The rows that an index of `table` finds for an equality `column = literal`
/// of `where_clause`, where `column` is the first column of the index. `None`
/// when no such equality exists, and the caller reads every row.
///
/// The other terms of `WHERE` stay in the filter of the query, which runs on
/// each row returned here. So the rows returned must hold every row that can
/// pass the whole `WHERE`; the ones that fail the other terms are dropped later.
pub(super) fn index_rows(
    pager: &mut Pager,
    table: &Table,
    where_clause: Option<&Expr>,
) -> Result<Option<Rows>> {
    let Some(expr) = where_clause else {
        return Ok(None);
    };
    let mut terms = Vec::new();
    terms_of(expr, &mut terms);
    let found = terms.iter().find_map(|term| {
        let (position, literal) = key_term(term, table)?;
        let index = table
            .indexes
            .iter()
            .find(|index| index.columns.first() == Some(&position))?;
        Some((index.root_page, position, literal))
    });
    let Some((root, position, literal)) = found else {
        return Ok(None);
    };

    let affinities = [table.columns[position].affinity];
    let probe = [literal];
    let mut cursor = IndexCursor::new(root);
    cursor.seek(pager, &probe, &affinities)?;
    let mut rowids = Vec::new();
    while let Some((key, rowid)) = cursor.next_entry(pager)? {
        if compare_index_keys(&key, &probe, &affinities) != Ordering::Equal {
            break;
        }
        rowids.push(rowid);
    }

    let encoding = pager.header().text_encoding;
    let mut rows = Vec::with_capacity(rowids.len());
    for rowid in rowids {
        let mut cursor = TableCursor::new(table.root_page);
        cursor.seek(pager, rowid)?;
        let payload = match cursor.next_row(pager)? {
            Some((found, payload)) if found == rowid => payload,
            _ => {
                return Err(Error::Corrupt(format!(
                    "index entry for row {rowid} has no row in the table"
                )))
            }
        };
        let values = table.row(rowid, decode_record(&payload, encoding)?)?;
        rows.push((rowid, values));
    }
    Ok(Some(rows))
}

/// The terms of an `AND` chain, in the order of the SQL text.
fn terms_of<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::And(left, right) => {
            terms_of(left, out);
            terms_of(right, out);
        }
        other => out.push(other),
    }
}

/// The value of a literal. A value of a trigger row or of a subquery has a
/// `+` before it: see `pseudo` and `subquery`.
fn constant(expr: &Expr) -> Option<&Value> {
    let inner = match expr {
        Expr::Plus(inner) => inner.as_ref(),
        other => other,
    };
    match inner {
        Expr::Literal(value) => Some(value),
        _ => None,
    }
}

/// The position of the column and the value of a term `column = literal`
/// (either order) of `table`. `None` for any other term, for a `NULL` value,
/// and for a column of another table.
fn key_term(term: &Expr, table: &Table) -> Option<(usize, Value)> {
    let Expr::Compare(CompareOp::Eq, left, right) = term else {
        return None;
    };
    let (qualifier, name, literal) = match (left.as_ref(), right.as_ref()) {
        (Expr::Column { table, name }, other) | (other, Expr::Column { table, name }) => {
            (table, name, constant(other)?)
        }
        _ => return None,
    };
    if matches!(literal, Value::Null) {
        return None;
    }
    if let Some(qualifier) = qualifier {
        if !qualifier.eq_ignore_ascii_case(&table.name) {
            return None;
        }
    }
    let position = table.column_index(name)?;
    Some((position, literal.clone()))
}
