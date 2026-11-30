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
use std::ops::Range;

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

/// The index of the result value whose alias is `name`. A `*` counts as all
/// of its columns, so the index is the position in the result row.
fn alias_position(name: &str, select: &Select, tables: &[Table]) -> Option<usize> {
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

/// The expression with each name that is not a column of the tables
/// replaced by the expression of the result column with that alias. The
/// arguments of an aggregate call are kept as they are.
fn with_aliases(expr: &Expr, select: &Select, tables: &[Table]) -> Expr {
    let rewrite = |inner: &Expr| Box::new(with_aliases(inner, select, tables));
    match expr {
        Expr::Column { table: None, name } if bind_with(expr, tables, &mut None).is_err() => {
            let aliased = select.columns.iter().find_map(|column| match column {
                ResultColumn::Expr {
                    expr,
                    alias: Some(alias),
                    ..
                } if alias.eq_ignore_ascii_case(name) => Some(expr.clone()),
                _ => None,
            });
            aliased.unwrap_or_else(|| expr.clone())
        }
        Expr::Column { .. } | Expr::Literal(_) | Expr::Aggregate { .. } => expr.clone(),
        Expr::Not(inner) => Expr::Not(rewrite(inner)),
        Expr::Compare(op, left, right) => Expr::Compare(*op, rewrite(left), rewrite(right)),
        Expr::And(left, right) => Expr::And(rewrite(left), rewrite(right)),
        Expr::Or(left, right) => Expr::Or(rewrite(left), rewrite(right)),
        Expr::Binary(op, left, right) => Expr::Binary(*op, rewrite(left), rewrite(right)),
        Expr::Negate(inner) => Expr::Negate(rewrite(inner)),
        Expr::BitNot(inner) => Expr::BitNot(rewrite(inner)),
        Expr::Pattern {
            op,
            negated,
            value,
            pattern,
            escape,
        } => Expr::Pattern {
            op: *op,
            negated: *negated,
            value: rewrite(value),
            pattern: rewrite(pattern),
            escape: escape
                .as_deref()
                .map(|e| Box::new(with_aliases(e, select, tables))),
        },
        Expr::InList {
            negated,
            value,
            list,
        } => Expr::InList {
            negated: *negated,
            value: rewrite(value),
            list: list
                .iter()
                .map(|item| with_aliases(item, select, tables))
                .collect(),
        },
        Expr::Case {
            base,
            branches,
            otherwise,
        } => Expr::Case {
            base: base
                .as_deref()
                .map(|b| Box::new(with_aliases(b, select, tables))),
            branches: branches
                .iter()
                .map(|(when, then)| {
                    (
                        with_aliases(when, select, tables),
                        with_aliases(then, select, tables),
                    )
                })
                .collect(),
            otherwise: otherwise
                .as_deref()
                .map(|o| Box::new(with_aliases(o, select, tables))),
        },
    }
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
        Expr::Column { table: None, name } => match alias_position(name, select, tables) {
            Some(index) => Ok(SortKey::Output(index)),
            None => Ok(SortKey::Expr(bind_with(&term.expr, tables, aggregates)?)),
        },
        expr => Ok(SortKey::Expr(bind_with(expr, tables, aggregates)?)),
    }
}

/// The bound value of one term of `GROUP BY`. An integer is the position of a
/// result column. A name is a column of the tables, or else the alias of a
/// result column. An aggregate call is not allowed.
fn group_key(
    position: usize,
    term: &Expr,
    select: &Select,
    tables: &[Table],
    results: &[Bound],
) -> Result<Bound> {
    let count = results.len();
    match term {
        Expr::Literal(Value::Integer(k)) if k.unsigned_abs() <= i32::MAX as u64 => {
            match usize::try_from(*k) {
                Ok(k) if (1..=count).contains(&k) => Ok(results[k - 1].clone()),
                _ => Err(Error::Sql(format!(
                    "{} GROUP BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            }
        }
        Expr::Column { table: None, name } => match bind_with(term, tables, &mut None) {
            Ok(bound) => Ok(bound),
            Err(error) => match alias_position(name, select, tables) {
                Some(index) => Ok(results[index].clone()),
                None => Err(error),
            },
        },
        _ => {
            let mut found = Some(Vec::new());
            let bound = bind_with(term, tables, &mut found)?;
            if found.is_some_and(|specs| !specs.is_empty()) {
                let message = "aggregate functions are not allowed in the GROUP BY clause";
                return Err(Error::Sql(message.into()));
            }
            Ok(bound)
        }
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

/// How a source joins the sources before it.
enum Link {
    /// A comma, `JOIN`, `INNER JOIN` or `CROSS JOIN`. Its `ON` is part of the filter.
    Inner,
    /// `LEFT [OUTER] JOIN`: the `ON` condition decides which rows match.
    Left(Bound),
}

/// The combined row of the sources, filled one source at a time. The row
/// has the full width at each depth: a source that has no row yet reads as
/// NULL.
struct Combined<'a> {
    sources: &'a [Rows],
    links: &'a [Link],
    /// The columns of each source in the combined row.
    columns: Vec<Range<usize>>,
    rowids: Vec<Option<i64>>,
    values: Vec<Value>,
}

impl Combined<'_> {
    fn row(&self) -> Row<'_> {
        Row {
            rowids: &self.rowids,
            values: &self.values,
        }
    }

    /// Put the row of source `index` in the combined row, or NULLs for `None`.
    fn put(&mut self, index: usize, row: Option<&(i64, Vec<Value>)>) {
        let columns = self.columns[index].clone();
        match row {
            Some((rowid, values)) => {
                self.rowids[index] = Some(*rowid);
                self.values[columns].clone_from_slice(values);
            }
            None => {
                self.rowids[index] = None;
                self.values[columns].fill(Value::Null);
            }
        }
    }

    /// Whether the row of source `index` passes its `ON`. A comma or an
    /// inner join always passes: its `ON` is in the filter of `WHERE`.
    fn matches(&self, index: usize) -> Result<bool> {
        match &self.links[index] {
            Link::Inner => Ok(true),
            Link::Left(on) => Ok(truth(&eval(on, &self.row())?) == Some(true)),
        }
    }

    /// Call `keep` with each combination of the sources from `index` on. A
    /// left join with no match gives one row, with NULLs for its source.
    fn combine(&mut self, index: usize, keep: &mut dyn FnMut(&Row) -> Result<()>) -> Result<()> {
        let sources = self.sources;
        let Some(rows) = sources.get(index) else {
            return keep(&self.row());
        };
        let mut matched = false;
        for row in rows {
            self.put(index, Some(row));
            if self.matches(index)? {
                matched = true;
                self.combine(index + 1, keep)?;
            }
        }
        if !matched && matches!(self.links[index], Link::Left(_)) {
            self.put(index, None);
            self.combine(index + 1, keep)?;
        }
        self.put(index, None);
        Ok(())
    }
}

/// Call `keep` with each combination of one row of each source. The first
/// source is the outer loop. `widths` has the number of columns of each
/// source, and `links` has how each source joins (the first is `Inner`).
/// With no source, `keep` is called once.
fn for_each_combination(
    sources: &[Rows],
    widths: &[usize],
    links: &[Link],
    keep: &mut dyn FnMut(&Row) -> Result<()>,
) -> Result<()> {
    let mut end = 0;
    let columns = widths
        .iter()
        .map(|width| {
            let range = end..end + width;
            end = range.end;
            range
        })
        .collect();
    let mut combined = Combined {
        sources,
        links,
        columns,
        rowids: vec![None; sources.len()],
        values: vec![Value::Null; end],
    };
    combined.combine(0, keep)
}

/// The state of an aggregate query while its rows are read: one accumulator
/// for each aggregate call, and the row that the bare columns read.
struct Group {
    accumulators: Vec<Accumulator>,
    /// The only `min` or `max` call, when the query has exactly one: a bare
    /// column then reads the row of its extreme value.
    extreme: Option<usize>,
    /// The rowids and the values of that row. The last row when no `min` or
    /// `max` call decides it, or the first row in a `GROUP BY` group.
    row: Option<(Vec<Option<i64>>, Vec<Value>)>,
    /// True when a bare column reads the first row of the group, as the
    /// reference does for `GROUP BY`.
    first_row: bool,
}

impl Group {
    fn new(specs: &[AggregateSpec], first_row: bool) -> Group {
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
            row: None,
            first_row,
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
        let replace = match self.extreme {
            Some(_) => extreme_moved || self.row.is_none(),
            None => !self.first_row || self.row.is_none(),
        };
        if replace {
            self.row = Some((row.rowids.to_vec(), row.values.to_vec()));
        }
        Ok(())
    }

    /// The output row and its sort values, each expression evaluated after
    /// its aggregate calls are replaced by their results. `None` when
    /// `having` drops the group.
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

/// Compare two group keys term by term. NULL equals NULL, and an integer
/// equals a real with the same value, as `compare_values` gives.
fn cmp_keys(left: &[Value], right: &[Value]) -> std::cmp::Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| compare_values(a, b))
        .find(|order| order.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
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
    // How each source joins: the first one is the outer loop. The `ON` of a
    // left join belongs to its link, the others are in the filter below.
    let mut links = Vec::new();
    if let Some(from) = &select.from {
        links.push(Link::Inner);
        for join in &from.joins {
            links.push(match join.kind {
                JoinKind::Left => Link::Left(
                    join.on
                        .as_ref()
                        .map(|on| bind(on, tables))
                        .transpose()?
                        .unwrap_or(Bound::Literal(Value::Integer(1))),
                ),
                JoinKind::Inner => Link::Inner,
            });
        }
    }
    // The condition of each `ON` of an inner join, then `WHERE`: all of them
    // must hold.
    let mut conditions = Vec::new();
    if let Some(from) = &select.from {
        for join in from
            .joins
            .iter()
            .filter(|join| join.kind == JoinKind::Inner)
        {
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
    let mut group_terms = Vec::new();
    for (position, term) in select.group_by.iter().enumerate() {
        group_terms.push(group_key(position, term, select, tables, &exprs)?);
    }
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
    let having = select
        .having
        .as_ref()
        .map(|expr| bind_with(&with_aliases(expr, select, tables), tables, &mut aggregates))
        .transpose()?;

    let specs = aggregates.unwrap_or_default();
    if having.is_some() && select.group_by.is_empty() && specs.is_empty() {
        return Err(Error::Sql("HAVING clause on a non-aggregate query".into()));
    }
    // A group query has an aggregate call or a GROUP BY. Its rows are kept
    // in groups, in the order of the group key.
    let grouped = !specs.is_empty() || !select.group_by.is_empty();
    let first_row = !select.group_by.is_empty();
    let mut groups: Vec<(Vec<Value>, Group)> = Vec::new();

    // Each kept row: its sort values, then its result values.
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
            return match groups.binary_search_by(|(k, _)| cmp_keys(k, &key)) {
                Ok(index) => groups[index].1.add(&specs, row),
                Err(index) => {
                    let mut group = Group::new(&specs, first_row);
                    group.add(&specs, row)?;
                    groups.insert(index, (key, group));
                    Ok(())
                }
            };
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
    let widths: Vec<usize> = tables.iter().map(|table| table.columns.len()).collect();
    for_each_combination(&sources, &widths, &links, &mut keep)?;
    // A query with aggregates and no GROUP BY gives one group, even for a
    // table with no rows. With GROUP BY, no row gives no group.
    if grouped && select.group_by.is_empty() && groups.is_empty() {
        groups.push((Vec::new(), Group::new(&specs, first_row)));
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
    }

    #[test]
    fn a_left_join_gives_a_null_row_for_no_match() {
        let mut db = joined_db();
        let text = |s: &str| Value::Text(s.into());
        let int = Value::Integer;
        // The outer row of id 2 has no match: one row, with NULL for `b`.
        assert_eq!(
            rows(
                &mut db,
                "SELECT a.id, b.v FROM a LEFT JOIN b ON a.id = b.aid"
            ),
            vec![
                pair(int(1), text("p")),
                pair(int(1), text("s")),
                pair(int(2), Value::Null),
                pair(int(3), text("q")),
            ]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT a.id FROM a LEFT JOIN b ON a.id = b.aid WHERE b.v IS NULL"
            ),
            vec![vec![int(2)]]
        );
        // The rowid of a source with no row is NULL.
        assert_eq!(
            rows(
                &mut db,
                "SELECT a.id, b.rowid FROM a LEFT JOIN b ON a.id = b.aid WHERE a.id = 2"
            ),
            vec![pair(int(2), Value::Null)]
        );
        // An empty right table: every outer row once, with NULL.
        assert_eq!(
            rows(&mut db, "SELECT a.id, e.z FROM a LEFT JOIN e ON 1"),
            vec![
                pair(int(1), Value::Null),
                pair(int(2), Value::Null),
                pair(int(3), Value::Null),
            ]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT count(*), count(b.v) FROM a LEFT JOIN b ON a.id = b.aid"
            ),
            vec![vec![int(4), int(3)]]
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
        // Without `min` or `max`, a bare column reads the last row.
        assert_eq!(
            rows(&mut db, "SELECT b, count(*) FROM t"),
            vec![vec![Value::Text("z".into()), Value::Integer(3)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT rowid, count(*) FROM t"),
            vec![vec![Value::Integer(3), Value::Integer(3)]]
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

    /// The table `g` of the grouping tests.
    fn grouped_db() -> Database {
        database(
            "CREATE TABLE g(a, b);
             INSERT INTO g VALUES (2,'x'),(1,'y'),(2,'z'),(NULL,'w'),(NULL,'v'),(1,'y');",
        )
    }

    fn sql_error(db: &mut Database, sql: &str) -> Error {
        db.query(sql).unwrap_err()
    }

    #[test]
    fn groups_come_out_in_key_order() {
        let mut db = grouped_db();
        assert_eq!(
            rows(&mut db, "SELECT a, count(*) FROM g GROUP BY a"),
            vec![
                vec![Value::Null, Value::Integer(2)],
                vec![Value::Integer(1), Value::Integer(2)],
                vec![Value::Integer(2), Value::Integer(2)],
            ]
        );
    }

    #[test]
    fn having_filters_groups() {
        let mut db = grouped_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a FROM g GROUP BY a HAVING count(*) > 1 AND a > 1"
            ),
            vec![vec![Value::Integer(2)]]
        );
    }

    #[test]
    fn an_empty_table_has_no_group_with_group_by() {
        let mut db = database("CREATE TABLE e(a);");
        assert!(rows(&mut db, "SELECT a, count(*) FROM e GROUP BY a").is_empty());
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM e"),
            vec![vec![Value::Integer(0)]]
        );
    }

    #[test]
    fn group_by_position_and_alias() {
        let mut db = grouped_db();
        let by_position = rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY 1");
        assert_eq!(
            by_position,
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY k")
        );
        assert_eq!(
            by_position,
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY a")
        );
        let err = sql_error(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY 3");
        assert!(
            matches!(&err, Error::Sql(m) if m == "1st GROUP BY term out of range - should be between 1 and 2"),
            "{err}"
        );
    }

    #[test]
    fn having_needs_group_by_or_an_aggregate() {
        let mut db = grouped_db();
        let err = sql_error(&mut db, "SELECT a FROM g HAVING a > 1");
        assert!(
            matches!(&err, Error::Sql(m) if m == "HAVING clause on a non-aggregate query"),
            "{err}"
        );
        assert!(rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 100").is_empty());
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 1"),
            vec![vec![Value::Integer(6)]]
        );
    }

    #[test]
    fn a_bare_column_of_a_group_reads_its_first_row() {
        let mut db = database("CREATE TABLE f(x); INSERT INTO f VALUES (1), (1.0), (2);");
        assert_eq!(
            rows(&mut db, "SELECT x, count(*) FROM f GROUP BY x"),
            vec![
                vec![Value::Integer(1), Value::Integer(2)],
                vec![Value::Integer(2), Value::Integer(1)],
            ]
        );
    }

    #[test]
    fn having_can_name_a_result_alias() {
        let mut db = grouped_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) AS c FROM g GROUP BY a HAVING c > 1 AND a > 1"
            ),
            vec![vec![Value::Integer(2), Value::Integer(2)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT a FROM g GROUP BY a HAVING a IS NULL"),
            vec![vec![Value::Null]]
        );
    }

    #[test]
    fn an_aggregate_is_not_allowed_in_group_by() {
        let mut db = grouped_db();
        let err = sql_error(&mut db, "SELECT a FROM g GROUP BY count(*)");
        assert!(
            matches!(&err, Error::Sql(m) if m == "aggregate functions are not allowed in the GROUP BY clause"),
            "{err}"
        );
    }

    #[test]
    fn order_by_can_use_an_aggregate_in_a_group_query() {
        let mut db = grouped_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) AS c FROM g GROUP BY a ORDER BY c DESC, a"
            ),
            vec![
                vec![Value::Null, Value::Integer(2)],
                vec![Value::Integer(1), Value::Integer(2)],
                vec![Value::Integer(2), Value::Integer(2)],
            ]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) FROM g GROUP BY a ORDER BY count(*) DESC, a DESC"
            ),
            vec![
                vec![Value::Integer(2), Value::Integer(2)],
                vec![Value::Integer(1), Value::Integer(2)],
                vec![Value::Null, Value::Integer(2)],
            ]
        );
    }
}
