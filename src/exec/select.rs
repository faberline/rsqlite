//! `SELECT`: nested loops over the tables of `FROM` (a full scan of each),
//! then a sort and a limit.

use super::aggregate::Accumulator;
use super::compare::{compare_values, truth};
use super::expr::{bind, bind_with, column_name, eval, AggregateSpec, Bound, Row};
use super::table::Table;
use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::schema::read_schema;
use crate::sql::{AggregateFunc, Expr, JoinKind, OrderTerm, ResultColumn, Select};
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
fn result_columns(
    select: &Select,
    tables: &[Table],
    aggregates: &mut Option<Vec<AggregateSpec>>,
) -> Result<(Vec<String>, Vec<Bound>)> {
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
                let bound = bind_with(expr, tables, aggregates)?;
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
                    ResultColumn::Star => {
                        index += tables
                            .iter()
                            .map(|table| table.columns.len())
                            .sum::<usize>();
                    }
                }
            }
            Ok(SortKey::Expr(bind_with(&term.expr, tables, aggregates)?))
        }
        expr => Ok(SortKey::Expr(bind_with(expr, tables, aggregates)?)),
    }
}

/// True when a column of one of `tables` has the name.
fn is_table_column(tables: &[Table], name: &str) -> bool {
    tables.iter().any(|table| {
        table
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(name))
    })
}

/// The index of the result column whose alias is `name`. A `*` counts as all
/// its columns, as in `sort_key`.
fn alias_index(select: &Select, tables: &[Table], name: &str) -> Option<usize> {
    let mut index = 0;
    for column in &select.columns {
        match column {
            ResultColumn::Expr {
                alias: Some(alias), ..
            } if alias.eq_ignore_ascii_case(name) => return Some(index),
            ResultColumn::Expr { .. } => index += 1,
            ResultColumn::Star => {
                index += tables
                    .iter()
                    .map(|table| table.columns.len())
                    .sum::<usize>();
            }
        }
    }
    None
}

/// The expression of each result column: `None` for a column that a `*`
/// gives, since it has no expression of its own.
fn result_exprs<'a>(select: &'a Select, tables: &[Table]) -> Vec<Option<&'a Expr>> {
    let mut exprs = Vec::new();
    for column in &select.columns {
        match column {
            ResultColumn::Expr { expr, .. } => exprs.push(Some(expr)),
            ResultColumn::Star => {
                let width = tables
                    .iter()
                    .map(|table| table.columns.len())
                    .sum::<usize>();
                exprs.extend((0..width).map(|_| None));
            }
        }
    }
    exprs
}

/// True when the expression holds an aggregate call.
fn has_aggregate(expr: &Expr) -> bool {
    match expr {
        Expr::Aggregate { .. } => true,
        Expr::Literal(_) | Expr::Column { .. } => false,
        Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) => has_aggregate(inner),
        Expr::Compare(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Binary(_, left, right) => has_aggregate(left) || has_aggregate(right),
        Expr::Pattern {
            value,
            pattern,
            escape,
            ..
        } => {
            has_aggregate(value)
                || has_aggregate(pattern)
                || escape.as_deref().is_some_and(has_aggregate)
        }
        Expr::InList { value, list, .. } => has_aggregate(value) || list.iter().any(has_aggregate),
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            base.as_deref().is_some_and(has_aggregate)
                || branches
                    .iter()
                    .any(|(when, then)| has_aggregate(when) || has_aggregate(then))
                || otherwise.as_deref().is_some_and(has_aggregate)
        }
    }
}

/// The value that one term of `GROUP BY` groups by. An integer is the
/// position of a result column. A name is the alias of a result column when
/// the alias comes first; any other term is an expression of each row.
fn group_key(
    position: usize,
    term: &Expr,
    select: &Select,
    tables: &[Table],
    results: &[Bound],
) -> Result<Bound> {
    let count = results.len();
    let aggregate_error =
        || Error::Sql("aggregate functions are not allowed in the GROUP BY clause".to_string());
    match term {
        // Only an integer whose digits fit in 32 bits is a position, as in
        // `sort_key`.
        Expr::Literal(Value::Integer(k)) if k.unsigned_abs() <= i32::MAX as u64 => {
            match usize::try_from(*k) {
                Ok(k) if (1..=count).contains(&k) => {
                    if result_exprs(select, tables)
                        .get(k - 1)
                        .copied()
                        .flatten()
                        .is_some_and(has_aggregate)
                    {
                        return Err(aggregate_error());
                    }
                    Ok(results[k - 1].clone())
                }
                _ => Err(Error::Sql(format!(
                    "{} GROUP BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            }
        }
        // A column of `FROM` wins over an alias, as the reference does.
        Expr::Column { table: None, name } if !is_table_column(tables, name) => {
            match alias_index(select, tables, name) {
                Some(index) => {
                    if result_exprs(select, tables)
                        .get(index)
                        .copied()
                        .flatten()
                        .is_some_and(has_aggregate)
                    {
                        return Err(aggregate_error());
                    }
                    Ok(results[index].clone())
                }
                None => bind_with(term, tables, &mut None),
            }
        }
        expr if has_aggregate(expr) => Err(aggregate_error()),
        expr => bind_with(expr, tables, &mut None),
    }
}

/// Compare two group keys term by term. NULL is one group, as `compare_values`
/// gives.
fn cmp_keys(left: &[Value], right: &[Value]) -> std::cmp::Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| compare_values(a, b))
        .find(|order| order.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
}

/// The condition of `HAVING` with each result alias replaced by the
/// expression of its result column. A name that a column of `FROM` has keeps
/// its column.
fn expand_aliases(expr: &Expr, select: &Select, tables: &[Table]) -> Expr {
    let expand = |inner: &Expr| Box::new(expand_aliases(inner, select, tables));
    match expr {
        Expr::Column { table: None, name }
            if !tables.iter().any(|table| {
                table
                    .columns
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(name))
            }) =>
        {
            alias_index(select, tables, name)
                .and_then(|index| result_exprs(select, tables).get(index).copied().flatten())
                .cloned()
                .unwrap_or_else(|| expr.clone())
        }
        Expr::Literal(_) | Expr::Column { .. } => expr.clone(),
        Expr::Not(inner) => Expr::Not(expand(inner)),
        Expr::Negate(inner) => Expr::Negate(expand(inner)),
        Expr::BitNot(inner) => Expr::BitNot(expand(inner)),
        Expr::Compare(op, left, right) => Expr::Compare(*op, expand(left), expand(right)),
        Expr::And(left, right) => Expr::And(expand(left), expand(right)),
        Expr::Or(left, right) => Expr::Or(expand(left), expand(right)),
        Expr::Binary(op, left, right) => Expr::Binary(*op, expand(left), expand(right)),
        Expr::Pattern {
            op,
            negated,
            value,
            pattern,
            escape,
        } => Expr::Pattern {
            op: *op,
            negated: *negated,
            value: expand(value),
            pattern: expand(pattern),
            escape: escape
                .as_deref()
                .map(|e| Box::new(expand_aliases(e, select, tables))),
        },
        Expr::Aggregate {
            func,
            arg,
            distinct,
            separator,
        } => Expr::Aggregate {
            func: *func,
            arg: arg
                .as_deref()
                .map(|a| Box::new(expand_aliases(a, select, tables))),
            distinct: *distinct,
            separator: separator
                .as_deref()
                .map(|s| Box::new(expand_aliases(s, select, tables))),
        },
        Expr::InList {
            negated,
            value,
            list,
        } => Expr::InList {
            negated: *negated,
            value: expand(value),
            list: list
                .iter()
                .map(|item| expand_aliases(item, select, tables))
                .collect(),
        },
        Expr::Case {
            base,
            branches,
            otherwise,
        } => Expr::Case {
            base: base
                .as_deref()
                .map(|b| Box::new(expand_aliases(b, select, tables))),
            branches: branches
                .iter()
                .map(|(when, then)| {
                    (
                        expand_aliases(when, select, tables),
                        expand_aliases(then, select, tables),
                    )
                })
                .collect(),
            otherwise: otherwise
                .as_deref()
                .map(|o| Box::new(expand_aliases(o, select, tables))),
        },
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

/// The state of an aggregate query while its rows are read: one accumulator
/// for each aggregate call, and the row that the bare columns read.
struct Group {
    accumulators: Vec<Accumulator>,
    /// The only `min` or `max` call, when the query has exactly one: a bare
    /// column then reads the row of its extreme value.
    extreme: Option<usize>,
    /// True when the query has two or more `min` or `max` calls: a bare column
    /// then reads the last row, as the reference does.
    last_row: bool,
    /// The rowids and the values of that row. The first row when no `min` or
    /// `max` call decides it.
    row: Option<(Vec<i64>, Vec<Value>)>,
}

impl Group {
    fn new(specs: &[AggregateSpec]) -> Group {
        let extremes: Vec<usize> = specs
            .iter()
            .enumerate()
            .filter(|(_, spec)| matches!(spec.func, AggregateFunc::Min | AggregateFunc::Max))
            .map(|(index, _)| index)
            .collect();
        Group {
            accumulators: specs
                .iter()
                .map(|spec| Accumulator::new(spec.func, spec.distinct))
                .collect(),
            extreme: (extremes.len() == 1).then(|| extremes[0]),
            last_row: extremes.len() >= 2,
            row: None,
        }
    }

    /// Add one row that the query keeps.
    fn add(&mut self, specs: &[AggregateSpec], row: &Row) -> Result<()> {
        let mut extreme_moved = false;
        for (index, (accumulator, spec)) in self.accumulators.iter_mut().zip(specs).enumerate() {
            let value = spec.arg.as_ref().map(|arg| eval(arg, row)).transpose()?;
            let separator = spec
                .separator
                .as_ref()
                .map(|sep| eval(sep, row))
                .transpose()?;
            let moved = accumulator.add(value.as_ref(), separator.as_ref())?;
            if Some(index) == self.extreme {
                extreme_moved = moved;
            }
        }
        // The row of a bare column: the row of the extreme value of the only
        // `min` or `max`; the last row with two or more; else the first row.
        let take = match self.extreme {
            Some(_) => extreme_moved || self.row.is_none(),
            None => self.last_row || self.row.is_none(),
        };
        if take {
            self.row = Some((row.rowids.to_vec(), row.values.to_vec()));
        }
        Ok(())
    }

    /// The output row of the group, with its sort values, or `None` when
    /// `HAVING` drops the group. Each result expression is evaluated after its
    /// aggregate calls are replaced by their results.
    fn finish(
        self,
        exprs: &[Bound],
        having: Option<&Bound>,
        keys: &[SortKey],
    ) -> Result<Option<(Vec<Value>, Vec<Value>)>> {
        let results = self
            .accumulators
            .iter()
            .map(Accumulator::finish)
            .collect::<Result<Vec<Value>>>()?;
        let has_row = self.row.is_some();
        let (rowids, values) = self.row.unwrap_or_default();
        let row = Row {
            rowids: &rowids,
            values: &values,
        };
        if let Some(having) = having {
            let condition = eval(&substitute(having, &results, has_row), &row)?;
            if truth(&condition) != Some(true) {
                return Ok(None);
            }
        }
        let output = exprs
            .iter()
            .map(|expr| eval(&substitute(expr, &results, has_row), &row))
            .collect::<Result<Vec<Value>>>()?;
        let sort_values = keys
            .iter()
            .map(|key| match key {
                SortKey::Output(index) => Ok(output[*index].clone()),
                SortKey::Expr(expr) => eval(&substitute(expr, &results, has_row), &row),
            })
            .collect::<Result<Vec<Value>>>()?;
        Ok(Some((sort_values, output)))
    }
}

/// The expression with each aggregate call replaced by its result. Without a
/// row, the columns of the group are NULL.
fn substitute(bound: &Bound, results: &[Value], has_row: bool) -> Bound {
    let sub = |inner: &Bound| Box::new(substitute(inner, results, has_row));
    match bound {
        Bound::Aggregate(index) => Bound::Literal(results[*index].clone()),
        Bound::Column(_) | Bound::Rowid(_) if !has_row => Bound::Literal(Value::Null),
        Bound::Not(inner) => Bound::Not(sub(inner)),
        Bound::Compare(op, convert, left, right) => {
            Bound::Compare(*op, *convert, sub(left), sub(right))
        }
        Bound::And(left, right) => Bound::And(sub(left), sub(right)),
        Bound::Or(left, right) => Bound::Or(sub(left), sub(right)),
        Bound::Binary(op, left, right) => Bound::Binary(*op, sub(left), sub(right)),
        Bound::Negate(inner) => Bound::Negate(sub(inner)),
        Bound::BitNot(inner) => Bound::BitNot(sub(inner)),
        Bound::Pattern {
            op,
            negated,
            escape,
            value,
            pattern,
        } => Bound::Pattern {
            op: *op,
            negated: *negated,
            escape: *escape,
            value: sub(value),
            pattern: sub(pattern),
        },
        Bound::InList(convert, negated, value, items) => Bound::InList(
            *convert,
            *negated,
            sub(value),
            items
                .iter()
                .map(|item| substitute(item, results, has_row))
                .collect(),
        ),
        Bound::Case {
            base,
            branches,
            otherwise,
        } => Bound::Case {
            base: base.as_deref().map(sub),
            branches: branches
                .iter()
                .map(|(convert, when, then)| {
                    (
                        *convert,
                        substitute(when, results, has_row),
                        substitute(then, results, has_row),
                    )
                })
                .collect(),
            otherwise: otherwise.as_deref().map(sub),
        },
        Bound::Literal(_) | Bound::Column(_) | Bound::Rowid(_) => bound.clone(),
    }
}

/// True when two result rows hold equal values in every column. NULL equals
/// NULL here, as `compare_values` gives.
fn same_row(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| compare_values(a, b) == std::cmp::Ordering::Equal)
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
    let mut aggregates = Some(Vec::new());
    let (columns, exprs) = result_columns(select, tables, &mut aggregates)?;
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
        keys.push(sort_key(
            position,
            term,
            select,
            tables,
            exprs.len(),
            &mut aggregates,
        )?);
    }

    // The terms of `GROUP BY`: each is the value that a row groups by.
    let mut group_terms = Vec::new();
    for (position, term) in select.group_by.iter().enumerate() {
        group_terms.push(group_key(position, term, select, tables, &exprs)?);
    }
    let having = select
        .having
        .as_ref()
        .map(|expr| {
            bind_with(
                &expand_aliases(expr, select, tables),
                tables,
                &mut aggregates,
            )
        })
        .transpose()?;
    let specs = aggregates.unwrap_or_default();
    // A query with an aggregate call or with `GROUP BY` works on groups.
    let grouped = !specs.is_empty() || !select.group_by.is_empty();
    if having.is_some() && !grouped {
        return Err(Error::Sql(
            "HAVING clause on a non-aggregate query".to_string(),
        ));
    }

    // The groups, in the order of their keys. Each kept row: its sort values,
    // then its result values.
    let mut groups: Vec<(Vec<Value>, Group)> = Vec::new();
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut keep = |row: &Row| -> Result<()> {
        if filter
            .as_ref()
            .map(|f| eval(f, row))
            .transpose()?
            .is_some_and(|v| truth(&v) != Some(true))
        {
            return Ok(());
        }
        if grouped {
            let key = group_terms
                .iter()
                .map(|term| eval(term, row))
                .collect::<Result<Vec<Value>>>()?;
            match groups.binary_search_by(|(other, _)| cmp_keys(other, &key)) {
                Ok(index) => groups[index].1.add(&specs, row)?,
                Err(index) => {
                    let mut group = Group::new(&specs);
                    group.add(&specs, row)?;
                    groups.insert(index, (key, group));
                }
            }
            return Ok(());
        }
        let output: Vec<Value> = exprs
            .iter()
            .map(|expr| eval(expr, row))
            .collect::<Result<_>>()?;
        let sort_values = keys
            .iter()
            .map(|key| match key {
                SortKey::Output(index) => Ok(output[*index].clone()),
                SortKey::Expr(expr) => eval(expr, row),
            })
            .collect::<Result<Vec<Value>>>()?;
        kept.push((sort_values, output));
        Ok(())
    };
    let sources: Vec<Rows> = tables
        .iter()
        .map(|table| read_rows(pager, table))
        .collect::<Result<_>>()?;
    for_each_combination(&sources, &mut keep)?;
    // A query with aggregates and no `GROUP BY` gives one group, even for no
    // rows.
    if grouped && select.group_by.is_empty() && groups.is_empty() {
        groups.push((Vec::new(), Group::new(&specs)));
    }
    for (_, group) in groups {
        if let Some(pair) = group.finish(&exprs, having.as_ref(), &keys)? {
            kept.push(pair);
        }
    }

    // `SELECT DISTINCT`: keep the first row of each class of equal results.
    if select.distinct {
        let mut unique: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
        for row in kept {
            if !unique.iter().any(|(_, seen)| same_row(seen, &row.1)) {
                unique.push(row);
            }
        }
        kept = unique;
    }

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
    use super::super::pattern::Escape;
    use super::*;
    use crate::sql::{BinaryOp, CompareOp, PatternOp};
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

    fn aggregate_call() -> Expr {
        Expr::Aggregate {
            func: AggregateFunc::Count,
            arg: None,
            distinct: false,
            separator: None,
        }
    }

    /// Bind `expr` with its aggregate calls, and replace the calls by `results`.
    fn replaced(expr: &Expr, results: &[Value]) -> Value {
        let mut specs = Some(Vec::new());
        let bound = bind_with(expr, &[], &mut specs).unwrap();
        let row = Row {
            rowids: &[],
            values: &[],
        };
        eval(&substitute(&bound, results, true), &row).unwrap()
    }

    #[test]
    fn the_aggregates_of_each_operator_read_their_results() {
        let results = [Value::Integer(3), Value::Integer(0)];
        let agg = aggregate_call;
        let not = |e: Expr| Expr::Not(Box::new(e));
        let bin = |op: BinaryOp, l: Expr, r: Expr| Expr::Binary(op, Box::new(l), Box::new(r));
        let eq = |l: Expr, r: Expr| Expr::Compare(CompareOp::Eq, Box::new(l), Box::new(r));
        let one = || Expr::Literal(Value::Integer(1));
        let check = |expr: Expr, want: i64| {
            assert_eq!(replaced(&expr, &results), Value::Integer(want), "{expr:?}");
        };
        check(bin(BinaryOp::Add, agg(), one()), 4);
        check(eq(agg(), Expr::Literal(Value::Integer(3))), 1);
        check(
            Expr::And(
                Box::new(eq(agg(), Expr::Literal(Value::Integer(3)))),
                Box::new(one()),
            ),
            1,
        );
        check(
            Expr::Or(
                Box::new(eq(agg(), Expr::Literal(Value::Integer(9)))),
                Box::new(one()),
            ),
            1,
        );
        check(not(agg()), 0);
        check(Expr::Negate(Box::new(agg())), -3);
        check(Expr::BitNot(Box::new(agg())), -4);
    }

    #[test]
    fn the_columns_of_a_group_without_a_row_are_null() {
        let null = Bound::Literal(Value::Null);
        assert_eq!(substitute(&Bound::Column(0), &[], false), null);
        assert_eq!(substitute(&Bound::Rowid(0), &[], false), null);
        assert_eq!(substitute(&Bound::Column(2), &[], true), Bound::Column(2));
    }

    #[test]
    fn in_list_and_case_take_the_result_of_an_aggregate() {
        use super::super::compare::Conversion;
        let results = [Value::Integer(7), Value::Integer(8)];
        let in_list = Bound::InList(
            Conversion::None,
            false,
            Box::new(Bound::Aggregate(0)),
            vec![Bound::Aggregate(1), Bound::Literal(Value::Integer(2))],
        );
        assert_eq!(
            substitute(&in_list, &results, false),
            Bound::InList(
                Conversion::None,
                false,
                Box::new(Bound::Literal(Value::Integer(7))),
                vec![
                    Bound::Literal(Value::Integer(8)),
                    Bound::Literal(Value::Integer(2)),
                ],
            )
        );
        let case = Bound::Case {
            base: Some(Box::new(Bound::Aggregate(0))),
            branches: vec![(
                Conversion::None,
                Bound::Aggregate(1),
                Bound::Literal(Value::Integer(3)),
            )],
            otherwise: Some(Box::new(Bound::Aggregate(1))),
        };
        assert_eq!(
            substitute(&case, &results, false),
            Bound::Case {
                base: Some(Box::new(Bound::Literal(Value::Integer(7)))),
                branches: vec![(
                    Conversion::None,
                    Bound::Literal(Value::Integer(8)),
                    Bound::Literal(Value::Integer(3)),
                )],
                otherwise: Some(Box::new(Bound::Literal(Value::Integer(8)))),
            }
        );
    }

    #[test]
    fn a_pattern_takes_the_result_of_an_aggregate_in_its_operands() {
        // `max(a) LIKE '1%'`: the value of the pattern is the aggregate's
        // result, and the pattern itself is a literal that stays.
        let bound = Bound::Pattern {
            op: PatternOp::Like,
            negated: false,
            escape: Escape::None,
            value: Box::new(Bound::Aggregate(0)),
            pattern: Box::new(Bound::Literal(Value::Text("1%".into()))),
        };
        let results = [Value::Text("12".into())];
        assert_eq!(
            substitute(&bound, &results, false),
            Bound::Pattern {
                op: PatternOp::Like,
                negated: false,
                escape: Escape::None,
                value: Box::new(Bound::Literal(Value::Text("12".into()))),
                pattern: Box::new(Bound::Literal(Value::Text("1%".into()))),
            }
        );
    }

    #[test]
    fn an_aggregate_query_gives_one_row_for_an_empty_table() {
        let mut db = database("CREATE TABLE t(a, b)");
        assert_eq!(
            rows(&mut db, "SELECT count(*), count(a), sum(a), total(a), avg(a), min(a), max(a), a, rowid FROM t"),
            vec![vec![
                Value::Integer(0),
                Value::Integer(0),
                Value::Null,
                Value::Real(0.0),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ]]
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM t WHERE a = 1"),
            vec![vec![Value::Integer(0)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM t LIMIT 0"),
            Vec::<Vec<Value>>::new()
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM t ORDER BY 1"),
            vec![vec![Value::Integer(0)]]
        );
    }

    #[test]
    fn the_aggregates_of_some_rows() {
        let mut db =
            database("CREATE TABLE t(a, b); INSERT INTO t VALUES (1, 'x'), (NULL, 'y'), (3, 'z');");
        assert_eq!(
            rows(
                &mut db,
                "SELECT count(*), count(a), sum(a), total(a), avg(a), min(b), max(b) FROM t"
            ),
            vec![vec![
                Value::Integer(3),
                Value::Integer(2),
                Value::Integer(4),
                Value::Real(4.0),
                Value::Real(2.0),
                Value::Text("x".into()),
                Value::Text("z".into()),
            ]]
        );
        // A bare column next to `min` or `max` reads the row of that value.
        assert_eq!(
            rows(&mut db, "SELECT b, min(a) FROM t"),
            vec![vec![Value::Text("x".into()), Value::Integer(1)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT b, max(a) FROM t"),
            vec![vec![Value::Text("z".into()), Value::Integer(3)]]
        );
        // Without `min` or `max`, a bare column reads the first row.
        assert_eq!(
            rows(&mut db, "SELECT b, count(*) FROM t"),
            vec![vec![Value::Text("x".into()), Value::Integer(3)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT rowid, count(*) FROM t"),
            vec![vec![Value::Integer(1), Value::Integer(3)]]
        );
        // `min` and `max` both in the list: the last row decides the bare column.
        assert_eq!(
            rows(&mut db, "SELECT b, min(a), max(a) FROM t"),
            vec![vec![
                Value::Text("z".into()),
                Value::Integer(1),
                Value::Integer(3)
            ]]
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) + 1, sum(a) * 2, -min(a), NOT count(*), count(*) = 3 AND max(a) = 3, ~count(*) FROM t"),
            vec![vec![
                Value::Integer(4),
                Value::Integer(8),
                Value::Integer(-1),
                Value::Integer(0),
                Value::Integer(1),
                Value::Integer(-4),
            ]]
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM t LIMIT 1 OFFSET 1"),
            Vec::<Vec<Value>>::new()
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*), sum(a) FROM t WHERE a > 1"),
            vec![vec![Value::Integer(1), Value::Integer(3)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM t ORDER BY a"),
            vec![vec![Value::Integer(3)]]
        );
    }

    #[test]
    fn the_names_of_the_aggregate_columns() {
        let mut db = database("CREATE TABLE t(a); INSERT INTO t VALUES (1);");
        let result = db
            .query("SELECT count(*), sum( a ), max(a) AS m FROM t")
            .unwrap();
        assert_eq!(result.columns, vec!["count(*)", "sum( a )", "m"]);
    }

    #[test]
    fn the_errors_of_the_aggregates() {
        let mut db =
            database("CREATE TABLE t(a); INSERT INTO t VALUES (9223372036854775807), (1);");
        assert_eq!(
            db.query("SELECT sum(a) FROM t").unwrap_err(),
            Error::Sql("integer overflow".into())
        );
        assert_eq!(
            rows(&mut db, "SELECT total(a), avg(a) FROM t"),
            vec![vec![
                Value::Real(9223372036854775808.0),
                Value::Real(4611686018427387904.0)
            ]]
        );
        assert_eq!(
            db.query("SELECT a FROM t WHERE count(*) > 1").unwrap_err(),
            Error::Sql("misuse of aggregate function count()".into())
        );
        assert_eq!(
            db.query("SELECT count(count(*)) FROM t").unwrap_err(),
            Error::Sql("misuse of aggregate function count()".into())
        );
    }

    /// The rows of the table `g` used by the `GROUP BY` tests.
    fn group_db() -> Database {
        database(
            "CREATE TABLE g(a, b);
             INSERT INTO g VALUES (2, 'x'), (1, 'y'), (2, 'z'), (NULL, 'w'), (NULL, 'v'), (1, 'y');",
        )
    }

    fn int_row(values: &[Option<i64>]) -> Vec<Value> {
        values
            .iter()
            .map(|v| v.map_or(Value::Null, Value::Integer))
            .collect()
    }

    fn query_error(db: &mut Database, sql: &str) -> String {
        db.query(sql).unwrap_err().to_string()
    }

    #[test]
    fn groups_come_out_in_key_order() {
        let mut db = group_db();
        assert_eq!(
            rows(&mut db, "SELECT a, count(*) FROM g GROUP BY a"),
            vec![
                int_row(&[None, Some(2)]),
                int_row(&[Some(1), Some(2)]),
                int_row(&[Some(2), Some(2)]),
            ]
        );
    }

    #[test]
    fn having_filters_groups() {
        let mut db = group_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a FROM g GROUP BY a HAVING count(*) > 1 AND a > 1"
            ),
            vec![int_row(&[Some(2)])]
        );
    }

    #[test]
    fn an_empty_table_has_no_group_with_group_by() {
        let mut db = database("CREATE TABLE e(a);");
        assert!(rows(&mut db, "SELECT a, count(*) FROM e GROUP BY a").is_empty());
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM e"),
            vec![int_row(&[Some(0)])]
        );
    }

    #[test]
    fn group_by_position_and_alias() {
        let mut db = group_db();
        let by_position = rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY 1");
        assert_eq!(
            by_position,
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY k")
        );
        assert_eq!(
            by_position,
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY a")
        );
        assert_eq!(
            query_error(&mut db, "SELECT a, count(*) FROM g GROUP BY 3"),
            "1st GROUP BY term out of range - should be between 1 and 2"
        );
    }

    #[test]
    fn having_needs_group_by_or_an_aggregate() {
        let mut db = group_db();
        assert_eq!(
            query_error(&mut db, "SELECT a FROM g HAVING a > 1"),
            "HAVING clause on a non-aggregate query"
        );
        assert!(rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 100").is_empty());
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 1"),
            vec![int_row(&[Some(6)])]
        );
    }

    #[test]
    fn an_aggregate_is_not_allowed_in_group_by() {
        let mut db = group_db();
        assert_eq!(
            query_error(&mut db, "SELECT a FROM g GROUP BY count(*)"),
            "aggregate functions are not allowed in the GROUP BY clause"
        );
    }

    #[test]
    fn order_by_can_use_an_aggregate_in_a_group_query() {
        let mut db = group_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) AS c FROM g GROUP BY a ORDER BY c DESC, a"
            ),
            vec![
                int_row(&[None, Some(2)]),
                int_row(&[Some(1), Some(2)]),
                int_row(&[Some(2), Some(2)]),
            ]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) FROM g GROUP BY a ORDER BY count(*) DESC, a DESC"
            ),
            vec![
                int_row(&[Some(2), Some(2)]),
                int_row(&[Some(1), Some(2)]),
                int_row(&[None, Some(2)]),
            ]
        );
    }

    #[test]
    fn group_by_takes_each_kind_of_term() {
        let mut db = group_db();
        let sql = "SELECT a, count(*) FROM g GROUP BY NOT a, -a, ~a, a = 1 AND b <> 'q', \
                   a = 1 OR b = 'q', a + 1, a LIKE '1', 'x' LIKE a, a IN (1, 2), \
                   CASE WHEN a THEN 1 END, CASE a WHEN 1 THEN 1 ELSE a END";
        assert_eq!(rows(&mut db, sql).len(), 3);
    }

    #[test]
    fn an_aggregate_in_each_kind_of_group_term_is_refused() {
        let mut db = group_db();
        let refused = [
            "NOT count(*)",
            "-count(*)",
            "~count(*)",
            "count(*) = 1 AND a = 1",
            "a = 1 OR count(*) = 1",
            "count(*) + 1",
            "count(*) LIKE '1'",
            "'1' LIKE count(*)",
            "'1' LIKE 'a' ESCAPE count(*)",
            "count(*) IN (1)",
            "1 IN (count(*))",
            "CASE count(*) WHEN 1 THEN 1 END",
            "CASE WHEN 1 THEN count(*) END",
            "CASE WHEN 1 THEN 1 ELSE count(*) END",
        ];
        for term in refused {
            let sql = format!("SELECT a FROM g GROUP BY {term}");
            assert_eq!(
                query_error(&mut db, &sql),
                "aggregate functions are not allowed in the GROUP BY clause",
                "{sql}"
            );
        }
    }

    #[test]
    fn an_aggregate_behind_a_position_or_an_alias_is_refused() {
        let mut db = group_db();
        assert_eq!(
            query_error(&mut db, "SELECT count(*) FROM g GROUP BY 1"),
            "aggregate functions are not allowed in the GROUP BY clause"
        );
        assert_eq!(
            query_error(&mut db, "SELECT count(*) AS c FROM g GROUP BY c"),
            "aggregate functions are not allowed in the GROUP BY clause"
        );
        assert_eq!(
            query_error(&mut db, "SELECT *, count(*) AS c FROM g GROUP BY c"),
            "aggregate functions are not allowed in the GROUP BY clause"
        );
    }

    #[test]
    fn a_star_column_has_no_expression_for_a_position_or_an_alias() {
        let mut db = group_db();
        // The groups are the pairs (a, b): five of them.
        assert_eq!(
            rows(&mut db, "SELECT *, count(*) FROM g GROUP BY 1, 2").len(),
            5
        );
        // The alias after a `*` counts the columns of the star.
        assert_eq!(rows(&mut db, "SELECT *, a AS k FROM g GROUP BY k").len(), 3);
    }

    #[test]
    fn having_names_a_result_alias_in_each_kind_of_expression() {
        let mut db = group_db();
        let sql_list = [
            "SELECT count(*) AS c FROM g HAVING NOT (c > 100)",
            "SELECT count(*) AS c FROM g HAVING -c < 0",
            "SELECT count(*) AS c FROM g HAVING ~c < 0",
            "SELECT count(*) AS c FROM g HAVING c > 0 AND c < 100",
            "SELECT count(*) AS c FROM g HAVING c > 100 OR c > 0",
            "SELECT count(*) AS c FROM g HAVING c + 1 > 0",
            "SELECT count(*) AS c FROM g HAVING c LIKE '6'",
            "SELECT count(*) AS c FROM g HAVING '6' LIKE c",
            "SELECT '!' AS e, count(*) AS c FROM g HAVING 'a!' LIKE 'a!!' ESCAPE e AND c > 0",
            "SELECT ',' AS k, count(*) AS c FROM g HAVING group_concat(b, k) <> '' AND c > 0",
            "SELECT a AS x, count(*) AS c FROM g HAVING sum(x) IS NULL OR c > 0",
            "SELECT count(*) AS c FROM g HAVING c IN (1, c)",
            "SELECT count(*) AS c FROM g HAVING CASE c WHEN 6 THEN 1 END = 1",
            "SELECT count(*) AS c FROM g HAVING CASE WHEN c > 0 THEN c END = 6",
            "SELECT count(*) AS c FROM g HAVING CASE WHEN 0 THEN 1 ELSE c END = 6",
        ];
        for sql in sql_list {
            assert_eq!(rows(&mut db, sql).len(), 1, "{sql}");
        }
    }

    #[test]
    fn a_name_that_is_neither_a_column_nor_an_alias_is_an_error() {
        let mut db = group_db();
        assert!(query_error(&mut db, "SELECT a FROM g GROUP BY nope").contains("nope"));
        assert_eq!(
            query_error(&mut db, "SELECT a FROM g ORDER BY 3"),
            "1st ORDER BY term out of range - should be between 1 and 1"
        );
    }

    #[test]
    fn distinct_keeps_one_row_of_each_result() {
        let mut db = group_db();
        assert_eq!(rows(&mut db, "SELECT DISTINCT a FROM g").len(), 3);
    }

    #[test]
    fn a_column_of_from_keeps_its_name_in_having() {
        let mut db = group_db();
        // `a` is a column, so the alias `a` does not replace it.
        assert_eq!(
            rows(&mut db, "SELECT count(*) AS a FROM g HAVING a > 0"),
            vec![int_row(&[Some(6)])]
        );
    }
}
