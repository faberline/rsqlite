//! `SELECT`: nested loops over the tables of `FROM` (a full scan of each,
//! or for an equality on an indexed column of one table, a lookup by index),
//! then a grouping, a sort and a limit.

use super::aggregate::Accumulator;
use super::compare::compare_values;
use super::condition::{holds, Filter};
use super::expr::{
    bind_condition, bind_with, column_name, eval, AggregateSpec, Bound, Outer, Row, RunInner, Test,
};
use super::lookup::index_rows;
use super::table::Table;
use super::view::view_rows;
use super::with::{common_table, ColumnType, Context};
use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry};
use crate::sql::{AggregateFunc, Expr, JoinKind, OrderTerm, ResultColumn, Select, TableRef};
use crate::storage::Pager;
use crate::value::Value;
use std::cell::{Cell, RefCell};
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
pub(super) type Rows = Vec<(i64, Vec<Value>)>;

/// `1st`, `2nd`, `3rd`, `4th`, as SQLite writes a position.
pub(super) fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n / 10 % 10) {
        (1, tens) if tens != 1 => "st",
        (2, tens) if tens != 1 => "nd",
        (3, tens) if tens != 1 => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The result columns: their names and their expressions.
pub(super) fn result_columns(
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
    // A `+` before a name changes no sort order. The name is an alias only
    // when no column of the tables has it: a column wins over an alias here.
    let expr = match &term.expr {
        Expr::Plus(inner) => match &**inner {
            Expr::Column { table: None, name }
                if !tables
                    .iter()
                    .any(|table| table.column_index(name).is_some()) =>
            {
                &**inner
            }
            _ => &term.expr,
        },
        other => other,
    };
    match expr {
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
            Ok(SortKey::Expr(bind_with(expr, tables, aggregates)?))
        }
        expr => {
            let before = aggregates.as_ref().map_or(0, Vec::len);
            let bound = bind_with(expr, tables, aggregates)?;
            // A term that `AND` or `OR` folded is a constant: its aggregates
            // do not make the query an aggregate query.
            if let (Bound::Folded(..), Some(specs)) = (&bound, aggregates) {
                specs.truncate(before);
            }
            Ok(SortKey::Expr(bound))
        }
    }
}

/// The expression of the result column whose alias is `name`.
pub(super) fn alias_expr<'a>(name: &str, select: &'a Select) -> Option<&'a Expr> {
    select.columns.iter().find_map(|column| match column {
        ResultColumn::Expr {
            expr,
            alias: Some(alias),
            ..
        } if alias.eq_ignore_ascii_case(name) => Some(expr),
        _ => None,
    })
}

/// The expression with each name that is an alias of a result column
/// replaced by that column's expression. A name of a column of `tables` is
/// a column, and it stays.
fn expand_aliases(expr: &Expr, select: &Select, tables: &[Table]) -> Expr {
    let expand = |inner: &Expr| Box::new(expand_aliases(inner, select, tables));
    match expr {
        Expr::Column { table: None, name }
            if !tables
                .iter()
                .any(|table| table.column_index(name).is_some()) =>
        {
            alias_expr(name, select)
                .cloned()
                .unwrap_or_else(|| expr.clone())
        }
        Expr::Not(inner) => Expr::Not(expand(inner)),
        Expr::Compare(op, left, right) => Expr::Compare(*op, expand(left), expand(right)),
        Expr::And(left, right) => Expr::And(expand(left), expand(right)),
        Expr::Or(left, right) => Expr::Or(expand(left), expand(right)),
        Expr::Binary(op, left, right) => Expr::Binary(*op, expand(left), expand(right)),
        Expr::Negate(inner) => Expr::Negate(expand(inner)),
        Expr::BitNot(inner) => Expr::BitNot(expand(inner)),
        Expr::Plus(inner) => Expr::Plus(expand(inner)),
        Expr::Cast { value, affinity } => Expr::Cast {
            value: expand(value),
            affinity: *affinity,
        },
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
            escape: escape.as_deref().map(expand),
        },
        Expr::Between {
            negated,
            value,
            low,
            high,
        } => Expr::Between {
            negated: *negated,
            value: expand(value),
            low: expand(low),
            high: expand(high),
        },
        Expr::IsTruth {
            negated,
            value,
            truth,
        } => Expr::IsTruth {
            negated: *negated,
            value: expand(value),
            truth: *truth,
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
            base: base.as_deref().map(expand),
            branches: branches
                .iter()
                .map(|(when, then)| {
                    (
                        expand_aliases(when, select, tables),
                        expand_aliases(then, select, tables),
                    )
                })
                .collect(),
            otherwise: otherwise.as_deref().map(expand),
        },
        Expr::Function { name, args } => Expr::Function {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| expand_aliases(arg, select, tables))
                .collect(),
        },
        Expr::Literal(_)
        | Expr::Column { .. }
        | Expr::Aggregate { .. }
        | Expr::Subquery(_)
        | Expr::Exists(_)
        | Expr::InSelect { .. }
        | Expr::Outer { .. }
        | Expr::Inner { .. }
        | Expr::Raise { .. } => expr.clone(),
    }
}

/// The value that a term of `GROUP BY` groups by. An integer is the position
/// of a result column, and a name can be the alias of one. An aggregate call
/// is not allowed.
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
                Ok(k) if (1..=count).contains(&k) => {
                    // SQLite refuses an aggregate in a position term too.
                    let bound = &results[k - 1];
                    if has_aggregate(bound) {
                        return Err(Error::Sql(AGGREGATE_IN_GROUP_BY.into()));
                    }
                    Ok(bound.clone())
                }
                _ => Err(Error::Sql(format!(
                    "{} GROUP BY term out of range - should be between 1 and {count}",
                    ordinal(position + 1)
                ))),
            }
        }
        _ => {
            let expr = expand_aliases(term, select, tables);
            let mut aggregates = Some(Vec::new());
            let bound = bind_with(&expr, tables, &mut aggregates)?;
            if aggregates.is_some_and(|specs| !specs.is_empty()) {
                return Err(Error::Sql(AGGREGATE_IN_GROUP_BY.into()));
            }
            Ok(bound)
        }
    }
}

/// The error of an aggregate call inside a `GROUP BY` term.
const AGGREGATE_IN_GROUP_BY: &str = "aggregate functions are not allowed in the GROUP BY clause";

/// True when `bound` calls an aggregate anywhere in its tree.
fn has_aggregate(bound: &Bound) -> bool {
    match bound {
        Bound::Aggregate(_) => true,
        Bound::Not(inner)
        | Bound::Negate(inner)
        | Bound::BitNot(inner)
        | Bound::Plus(inner)
        | Bound::Cast(_, inner) => has_aggregate(inner),
        Bound::Compare(_, _, left, right)
        | Bound::And(left, right)
        | Bound::Or(left, right)
        | Bound::Binary(_, left, right) => has_aggregate(left) || has_aggregate(right),
        Bound::Pattern { value, pattern, .. } => has_aggregate(value) || has_aggregate(pattern),
        Bound::Between {
            value, low, high, ..
        } => has_aggregate(value) || has_aggregate(&low.1) || has_aggregate(&high.1),
        Bound::IsTruth { value, .. } => has_aggregate(value),
        Bound::Folded(_, dropped) => has_aggregate(dropped),
        Bound::InList(_, _, value, items) => {
            has_aggregate(value) || items.iter().any(has_aggregate)
        }
        Bound::Case {
            base,
            branches,
            otherwise,
        } => {
            base.as_deref().is_some_and(has_aggregate)
                || branches
                    .iter()
                    .any(|(_, when, then)| has_aggregate(when) || has_aggregate(then))
                || otherwise.as_deref().is_some_and(has_aggregate)
        }
        Bound::Function(_, args) => args.iter().any(has_aggregate),
        Bound::Raise(_, message) => message.as_deref().is_some_and(has_aggregate),
        Bound::Subquery(Test::In(_, _, value, _), _) => has_aggregate(value),
        Bound::Literal(_)
        | Bound::Column(_)
        | Bound::Rowid(_)
        | Bound::Outer(..)
        | Bound::Subquery(..) => false,
    }
}

/// The order of two group keys, term by term. NULL equals NULL here.
fn cmp_keys(left: &[Value], right: &[Value]) -> std::cmp::Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| compare_values(a, b))
        .find(|order| order.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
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
struct Link {
    /// The condition that a row of this source must pass, with the sources
    /// before it. For an inner join, this is its `ON` when the `ON` names no
    /// source to its right; else the `ON` is part of the filter.
    on: Option<Bound>,
    /// `LEFT` or `FULL`: a combination of the sources before it with no
    /// matching row gives one row, with NULLs for this source.
    keep_left: bool,
    /// `RIGHT` or `FULL`: a row of this source that matches no combination
    /// of the sources before it gives one row, with NULLs for those sources.
    keep_right: bool,
}

impl Link {
    fn inner(on: Option<Bound>) -> Link {
        Link {
            on,
            keep_left: false,
            keep_right: false,
        }
    }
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
    /// For each source of a right or full join: which of its rows matched.
    matched: Vec<Vec<bool>>,
    inner: Option<RunInner<'a>>,
}

impl Combined<'_> {
    fn row(&self) -> Row<'_> {
        Row {
            rowids: &self.rowids,
            values: &self.values,
            inner: self.inner,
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

    /// Whether the row of source `index` passes the condition of its link.
    fn matches(&self, index: usize) -> Result<bool> {
        match &self.links[index].on {
            None => Ok(true),
            Some(on) => holds(on, &self.row()),
        }
    }

    /// Call `keep` for each row of the last source `index`, with the rows
    /// that the sources before it have now.
    fn last_source(
        &mut self,
        index: usize,
        keep: &mut dyn FnMut(&Row) -> Result<()>,
    ) -> Result<()> {
        let rows = &self.sources[index];
        let link = &self.links[index];
        let columns = self.columns[index].clone();
        let mut matched = false;
        for (position, (rowid, values)) in rows.iter().enumerate() {
            // The same as `put`, with what does not change kept outside.
            self.rowids[index] = Some(*rowid);
            self.values[columns.clone()].clone_from_slice(values);
            let keeps = match &link.on {
                None => true,
                Some(on) => holds(on, &self.row())?,
            };
            if keeps {
                matched = true;
                if link.keep_right {
                    self.matched[index][position] = true;
                }
                keep(&self.row())?;
            }
        }
        if !matched && link.keep_left {
            self.put(index, None);
            keep(&self.row())?;
        }
        Ok(())
    }

    /// Call `keep` with each combination of the sources from `start` on. A
    /// left join with no match gives one row, with NULLs for its source.
    ///
    /// This is a loop and not a recursion, so a join of many sources uses no
    /// stack. For each source it keeps the position of the next row and
    /// whether a row matched, in the place of a frame.
    fn combine(&mut self, start: usize, keep: &mut dyn FnMut(&Row) -> Result<()>) -> Result<()> {
        let sources = self.sources;
        let count = sources.len();
        if start >= count {
            return keep(&self.row());
        }
        let mut positions = vec![0usize; count - start];
        let mut matched = vec![false; count - start];
        let mut index = start;
        loop {
            if index + 1 == count {
                // The last source: all its rows in one loop.
                self.last_source(index, keep)?;
                self.put(index, None);
                if index == start {
                    return Ok(());
                }
                index -= 1;
                continue;
            }
            let slot = index - start;
            let rows = &sources[index];
            let link = &self.links[index];
            let mut found = false;
            while positions[slot] < rows.len() {
                let position = positions[slot];
                positions[slot] += 1;
                self.put(index, Some(&rows[position]));
                if self.matches(index)? {
                    matched[slot] = true;
                    if link.keep_right {
                        self.matched[index][position] = true;
                    }
                    found = true;
                    break;
                }
            }
            if !found && !matched[slot] && link.keep_left {
                // The source has no match: one row with NULLs. Marking it
                // as matched makes this happen one time.
                matched[slot] = true;
                self.put(index, None);
                found = true;
            }
            if !found {
                self.put(index, None);
                if index == start {
                    return Ok(());
                }
                index -= 1;
            } else {
                index += 1;
                positions[slot + 1] = 0;
                matched[slot + 1] = false;
            }
        }
    }
}

/// Call `keep` with each combination of one row of each source. The first
/// source is the outer loop. `widths` has the number of columns of each
/// source, and `links` has how each source joins (the first has no
/// condition). With no source, `keep` is called once.
///
/// After all combinations, each right or full join gives its rows that
/// matched nothing, from left to right, as the reference does. The sources
/// to the left are NULL, and the sources to the right join as usual.
fn for_each_combination(
    sources: &[Rows],
    widths: &[usize],
    links: &[Link],
    inner: Option<RunInner>,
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
    let matched = sources.iter().map(|rows| vec![false; rows.len()]).collect();
    let mut combined = Combined {
        sources,
        links,
        columns,
        rowids: vec![None; sources.len()],
        values: vec![Value::Null; end],
        matched,
        inner,
    };
    combined.combine(0, keep)?;
    for (index, link) in links.iter().enumerate() {
        if !link.keep_right {
            continue;
        }
        for (position, row) in sources[index].iter().enumerate() {
            if !combined.matched[index][position] {
                combined.put(index, Some(row));
                combined.combine(index + 1, keep)?;
            }
        }
        combined.put(index, None);
    }
    Ok(())
}

/// The state of an aggregate query while its rows are read: one accumulator
/// for each aggregate call, and the row that the bare columns read.
struct Group {
    accumulators: Vec<Accumulator>,
    /// The last `min` or `max` call of the list: a bare column reads the row
    /// of its extreme value, as the reference does.
    extreme: Option<usize>,
    /// The rowids and the values of that row. Without a `min` or `max` call
    /// it is the first row of the group.
    row: Option<(Vec<Option<i64>>, Vec<Value>)>,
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
            extreme: extremes.last().copied(),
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
        let update = self.extreme.is_some() && extreme_moved;
        if update || self.row.is_none() {
            self.row = Some((row.rowids.to_vec(), row.values.to_vec()));
        }
        Ok(())
    }

    /// The sort values and the output row of the group, or `None` when
    /// `HAVING` drops the group. The output row is each result expression,
    /// evaluated after its aggregate calls are replaced by their results.
    fn finish(
        self,
        exprs: &[Bound],
        having: Option<&Bound>,
        keys: &[SortKey],
        inner: Option<RunInner>,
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
            inner,
        };
        if let Some(having) = having {
            if !holds(&substitute(having, &results, has_row), &row)? {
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
        Bound::Plus(inner) => Bound::Plus(sub(inner)),
        Bound::Cast(affinity, inner) => Bound::Cast(*affinity, sub(inner)),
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
        Bound::Between {
            negated,
            value,
            low,
            high,
        } => Bound::Between {
            negated: *negated,
            value: sub(value),
            low: (low.0, sub(&low.1)),
            high: (high.0, sub(&high.1)),
        },
        Bound::IsTruth {
            negated,
            value,
            truth,
        } => Bound::IsTruth {
            negated: *negated,
            value: sub(value),
            truth: *truth,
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
        Bound::Function(name, args) => Bound::Function(
            name.clone(),
            args.iter()
                .map(|arg| substitute(arg, results, has_row))
                .collect(),
        ),
        Bound::Subquery(Test::In(convert, negated, value, list), select) => Bound::Subquery(
            Test::In(*convert, *negated, sub(value), list.clone()),
            select.clone(),
        ),
        Bound::Raise(action, message) => Bound::Raise(*action, message.as_deref().map(sub)),
        Bound::Literal(_)
        | Bound::Column(_)
        | Bound::Rowid(_)
        | Bound::Outer(..)
        | Bound::Folded(..)
        | Bound::Subquery(..) => bound.clone(),
    }
}

/// True when two result rows hold equal values in every column. NULL equals
/// NULL here, as `compare_values` gives.
pub(super) fn same_row(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| compare_values(a, b) == std::cmp::Ordering::Equal)
}

/// Run a `SELECT`.
pub(crate) fn run_select(pager: &mut Pager, select: &Select) -> Result<QueryResult> {
    run_select_in(pager, select, &mut Context::default(), None)
}

/// Run a `SELECT` in the context `cx`: the views and the common tables of
/// the queries that run now. For a subquery, `outer` is the current row of
/// the query that has it.
pub(super) fn run_select_in(
    pager: &mut Pager,
    select: &Select,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<QueryResult> {
    Ok(run_select_typed(pager, select, cx, outer)?.0)
}

/// Run a `SELECT` as [`run_select_in`] does. Also gives the type of each
/// result column: a column of a table has an affinity, other expressions
/// do not.
pub(super) fn run_select_typed(
    pager: &mut Pager,
    select: &Select,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    cx.scoped(&select.with, |cx| select_body(pager, select, cx, outer))
}

/// The rows of a query result, numbered from 1: the rows of a table that
/// has no pages.
pub(super) fn numbered(rows: Vec<Vec<Value>>) -> Rows {
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| (index as i64 + 1, row))
        .collect()
}

/// [`run_select_typed`] with the common tables of `select` in scope.
///
/// A chain of views has one frame of each function on the way down for each
/// level. So the part that runs a query is a function of its own, and the
/// frames of the functions on the way down stay small (see `depth`).
fn select_body(
    pager: &mut Pager,
    select: &Select,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    // Only this select is a recursive select, not the queries in it.
    let recursive = std::mem::take(&mut cx.recursive_select);
    let (tables, view_sources) = open_sources(pager, select, cx, outer)?;
    // The subqueries run first, so the rest sees each one as its value.
    let resolved = super::subquery::resolve_subqueries(pager, select, &tables, outer, cx)?;
    run_resolved(
        pager,
        &resolved,
        &tables,
        view_sources,
        recursive,
        cx,
        outer,
    )
}

/// The tables of the `FROM` of `select`, and for each the rows of a view, a
/// common table or a subquery, which a table reads from its pages.
#[inline(never)]
fn open_sources(
    pager: &mut Pager,
    select: &Select,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(Vec<Table>, Vec<Option<Rows>>)> {
    let mut tables = Vec::new();
    // For each source: the rows of a view, which a table reads from its pages.
    let mut view_sources: Vec<Option<Rows>> = Vec::new();
    if let Some(from) = &select.from {
        let schema = read_schema(pager)?;
        let refs = std::iter::once(&from.first).chain(from.joins.iter().map(|join| &join.table));
        for table_ref in refs {
            let (mut table, rows) = open_source(pager, &schema, table_ref, cx, outer)?;
            // The other name of the table is the qualifier of its columns.
            if let Some(alias) = &table_ref.alias {
                table.name = alias.clone();
            }
            tables.push(table);
            view_sources.push(rows);
        }
    }
    Ok((tables, view_sources))
}

/// The table of one source of a `FROM`, and the rows of it when it is a
/// view, a common table or a subquery. A function of its own for each kind
/// of source keeps the frames on the way down small.
#[inline(never)]
fn open_source(
    pager: &mut Pager,
    schema: &[SchemaEntry],
    table_ref: &TableRef,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(Table, Option<Rows>)> {
    let derived = match &table_ref.subquery {
        // A subquery in `FROM` runs first. Its rows are an in-memory
        // table. It sees the queries outside this one, but not the
        // other sources of this `FROM`.
        Some(inner) => Some(subquery_source(pager, table_ref, inner, cx, outer)?),
        // A common table hides a table or a view with its name.
        None => common_table(pager, cx, table_ref, outer)?,
    };
    if let Some((table, rows)) = derived {
        return Ok((table, Some(rows)));
    }
    let view = schema.iter().find(|entry| {
        entry.kind == ObjectKind::View && entry.name.eq_ignore_ascii_case(&table_ref.name)
    });
    match view {
        Some(entry) => view_source(pager, entry, cx),
        None => Ok((Table::find(schema, &table_ref.name)?, None)),
    }
}

/// The table of a subquery in `FROM`, and its rows.
#[inline(never)]
fn subquery_source(
    pager: &mut Pager,
    table_ref: &TableRef,
    inner: &Select,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(Table, Rows)> {
    let (result, types) = cx.level(|cx| run_select_typed(pager, inner, cx, outer))?;
    let affinities: Vec<_> = types.iter().map(|column| column.affinity).collect();
    let table = Table::view(&table_ref.name, &result.columns, &affinities);
    Ok((table, numbered(result.rows)))
}

/// The table of a view, and its rows.
#[inline(never)]
fn view_source(
    pager: &mut Pager,
    entry: &SchemaEntry,
    cx: &mut Context,
) -> Result<(Table, Option<Rows>)> {
    let (names, affinities, rows) = view_rows(pager, entry, cx)?;
    Ok((Table::view(&entry.name, &names, &affinities), Some(rows)))
}

/// Run `select`, whose subqueries are resolved, on the tables `tables`
/// and their `view_sources` (see `open_sources`).
#[inline(never)]
fn run_resolved(
    pager: &mut Pager,
    select: &Select,
    tables: &[Table],
    mut view_sources: Vec<Option<Rows>>,
    recursive: bool,
    cx: &mut Context,
    outer: Option<&Outer>,
) -> Result<(QueryResult, Vec<ColumnType>)> {
    let mut aggregates = Some(Vec::new());
    let (columns, mut exprs) = result_columns(select, tables, &mut aggregates)?;
    let types = exprs
        .iter()
        .map(|expr| ColumnType::of(expr, tables))
        .collect();
    // How each source joins: the first one is the outer loop. The `ON` of
    // an outer join belongs to its link. The `ON` of an inner join belongs
    // to its link too, so that a right join after it sees only the rows that
    // pass it; an `ON` that names a source to its right is in the filter.
    // As in SQLite, an `ON` cannot name a source to its right when the join
    // is an outer join, or when a right join is in the `FROM`.
    let mut links = Vec::new();
    // The `ON` of an inner join that names a source to its right, and the
    // terms of the other `ON` of an inner join that read nothing of the
    // rows. They join the filter after the `WHERE`, in the order of the
    // joins, as in SQLite.
    let mut on_terms = Vec::new();
    if let Some(from) = &select.from {
        links.push(Link::inner(None));
        let right = |kind| matches!(kind, JoinKind::Right | JoinKind::Full);
        let has_right = from.joins.iter().any(|join| right(join.kind));
        for (index, join) in from.joins.iter().enumerate() {
            let Some(expr) = &join.on else {
                links.push(Link {
                    on: None,
                    keep_left: matches!(join.kind, JoinKind::Left | JoinKind::Full),
                    keep_right: right(join.kind),
                });
                continue;
            };
            let on = bind_condition(expr, tables, &mut None)?;
            let left_of = bind_condition(expr, &tables[..index + 2], &mut None);
            let link = match left_of {
                Ok(bound) if join.kind == JoinKind::Inner && !has_right => {
                    let filter = Filter::new([bound]);
                    on_terms.extend(filter.constant);
                    Link::inner(filter.each_row)
                }
                Ok(bound) => Link {
                    on: Some(bound),
                    keep_left: matches!(join.kind, JoinKind::Left | JoinKind::Full),
                    keep_right: right(join.kind),
                },
                Err(_) if join.kind == JoinKind::Inner && !has_right => {
                    on_terms.push(on);
                    Link::inner(None)
                }
                Err(_) => {
                    let message = "ON clause references tables to its right";
                    return Err(Error::Sql(message.to_string()));
                }
            };
            links.push(link);
        }
    }
    // `WHERE` and the `ON` of an inner join that names a source to its
    // right: all of them must hold.
    let mut filter = Filter::new(
        select
            .where_clause
            .as_ref()
            .map(|expr| bind_condition(expr, tables, &mut None))
            .transpose()?,
    );
    for term in on_terms {
        filter.add(term);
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

    let mut group_terms = Vec::new();
    for (position, term) in select.group_by.iter().enumerate() {
        group_terms.push(group_key(position, term, select, tables, &exprs)?);
    }

    // `HAVING` is bound last, so an aggregate that appears only in it gets an
    // accumulator too.
    let having = select
        .having
        .as_ref()
        .map(|condition| {
            let expanded = expand_aliases(condition, select, tables);
            bind_condition(&expanded, tables, &mut aggregates)
        })
        .transpose()?;
    let specs = aggregates.unwrap_or_default();
    // The result columns of the `SELECT` of `EXISTS` never run (see
    // `exists_select`). Their aggregates stay: they decide the rows.
    if select.rows_only {
        exprs.fill(Bound::Literal(Value::Null));
    }
    // An aggregate query, or a query with `GROUP BY`, gives one row for each group.
    let grouped = !specs.is_empty() || !select.group_by.is_empty();
    if having.is_some() && !grouped {
        return Err(Error::Sql("HAVING clause on a non-aggregate query".into()));
    }
    if recursive && grouped {
        let message = "recursive aggregate queries not supported";
        return Err(Error::Sql(message.into()));
    }

    // The terms that read nothing of the rows run once, before the rows.
    let passes = filter.constant_holds()?;
    // One table with no join: an equality on an indexed column reads only its rows.
    let sources: Vec<Rows> = match tables {
        [table] => match view_sources[0].take() {
            Some(rows) => vec![rows],
            None => match index_rows(pager, table, select.where_clause.as_ref())? {
                Some(rows) => vec![rows],
                None => vec![read_rows(pager, table)?],
            },
        },
        _ => tables
            .iter()
            .zip(view_sources.iter_mut())
            .map(|(table, rows)| match rows.take() {
                Some(rows) => Ok(rows),
                None => read_rows(pager, table),
            })
            .collect::<Result<_>>()?,
    };
    // A correlated subquery runs for one row with the pager and the context.
    let width = tables.iter().map(|table| table.columns.len()).sum();
    let context = RefCell::new((pager, cx));
    let run_inner = |inner: &Select, rowids: &[Option<i64>], values: &[Value]| {
        // A group with no row has no values: its columns read as NULL.
        let (nulls, no_rowids) = (vec![Value::Null; width], vec![None; tables.len()]);
        let (rowids, values) = match values.len() == width {
            true => (rowids, values),
            false => (no_rowids.as_slice(), nulls.as_slice()),
        };
        let used = Cell::new(false);
        let frame = Outer {
            tables,
            rowids,
            values,
            used: &used,
            parent: outer,
        };
        let (pager, cx) = &mut *context.borrow_mut();
        // The sum of the heights is not charged here: the probe of each
        // subquery ran it before, in the same state and with a larger or
        // equal height, and it passed (see `Resolver::probe`).
        cx.level(|cx| run_select_in(pager, inner, cx, Some(&frame)))
    };
    let inner: Option<RunInner> = Some(&run_inner);
    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut groups: Vec<(Vec<Value>, Group)> = Vec::new();
    let mut keep = |row: &Row| -> Result<()> {
        if !filter.row_holds(row)? {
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
    let widths: Vec<usize> = tables.iter().map(|table| table.columns.len()).collect();
    // A constant term that is false stops the join: its `ON` does not run.
    if passes {
        for_each_combination(&sources, &widths, &links, inner, &mut keep)?;
    }
    if grouped {
        // Without `GROUP BY`, an aggregate query has one group even with no
        // row. With `GROUP BY`, no row gives no group.
        if select.group_by.is_empty() && groups.is_empty() {
            groups.push((Vec::new(), Group::new(&specs)));
        }
        for (_, group) in groups {
            if let Some(pair) = group.finish(&exprs, having.as_ref(), &keys, inner)? {
                kept.push(pair);
            }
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
    let result = QueryResult {
        columns,
        rows: rows.take(limit.unwrap_or(usize::MAX)).collect(),
    };
    Ok((result, types))
}

#[cfg(test)]
mod tests {
    use super::super::pattern::Escape;
    use super::*;
    use crate::sql::{Affinity, BinaryOp, CompareOp, PatternOp};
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
            inner: None,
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
        check(Expr::Plus(Box::new(agg())), 3);
        let is_true = |negated: bool, truth: bool| Expr::IsTruth {
            negated,
            value: Box::new(agg()),
            truth,
        };
        check(is_true(false, true), 1);
        check(is_true(true, true), 0);
        check(is_true(false, false), 0);
        let zero = || Expr::Literal(Value::Integer(0));
        check(Expr::And(Box::new(agg()), Box::new(zero())), 0);
        check(Expr::Or(Box::new(zero()), Box::new(agg())), 1);
    }

    #[test]
    fn a_folded_side_keeps_its_aggregate_call() {
        let zero = || Box::new(Expr::Literal(Value::Integer(0)));
        let mut specs = Some(Vec::new());
        let bound = bind_with(
            &Expr::And(Box::new(aggregate_call()), zero()),
            &[],
            &mut specs,
        )
        .unwrap();
        assert!(matches!(bound, Bound::Folded(Value::Integer(0), _)));
        assert!(has_aggregate(&bound));
        assert_eq!(specs.unwrap().len(), 1);
        // An aggregate in `ORDER BY` that a fold removed makes no aggregate query.
        let mut db = database("CREATE TABLE o(a); INSERT INTO o VALUES (1), (2);");
        assert_eq!(
            rows(&mut db, "SELECT a FROM o ORDER BY count(*) OR 1").len(),
            2
        );
        assert_eq!(
            rows(&mut db, "SELECT a FROM o ORDER BY count(*) + 1").len(),
            1
        );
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
        let literal = |value| Box::new(Bound::Literal(Value::Integer(value)));
        let between = |value, low, high| Bound::Between {
            negated: true,
            value,
            low: (Conversion::None, low),
            high: (Conversion::None, high),
        };
        let aggregate = |index| Box::new(Bound::Aggregate(index));
        assert_eq!(
            substitute(
                &between(aggregate(0), aggregate(1), aggregate(0)),
                &results,
                false
            ),
            between(literal(7), literal(8), literal(7))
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
    fn a_cast_takes_the_result_of_an_aggregate() {
        assert_eq!(
            substitute(
                &Bound::Cast(Affinity::Text, Box::new(Bound::Aggregate(0))),
                &[Value::Integer(7)],
                false
            ),
            Bound::Cast(Affinity::Text, Box::new(Bound::Literal(Value::Integer(7))))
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

    /// The table `g` of the group tests: keys 2, 1, 2 and NULL, NULL, 1.
    fn group_db() -> Database {
        database(
            "CREATE TABLE g(a, b); INSERT INTO g VALUES (2,'x'),(1,'y'),(2,'z'),(NULL,'w'),(NULL,'v'),(1,'y');",
        )
    }

    #[test]
    fn having_filters_groups() {
        let mut db = group_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a FROM g GROUP BY a HAVING count(*) > 1 AND a > 1"
            ),
            vec![vec![Value::Integer(2)]]
        );
    }

    #[test]
    fn having_needs_group_by_or_an_aggregate() {
        let mut db = group_db();
        assert_eq!(
            db.query("SELECT a FROM g HAVING a > 1").unwrap_err(),
            Error::Sql("HAVING clause on a non-aggregate query".into())
        );
        assert!(rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 100").is_empty());
        assert_eq!(
            rows(&mut db, "SELECT count(*) FROM g HAVING count(*) > 1"),
            vec![vec![Value::Integer(6)]]
        );
    }

    #[test]
    fn having_with_an_aggregate_only_in_having() {
        let mut db = group_db();
        assert_eq!(
            rows(
                &mut db,
                "SELECT a FROM g GROUP BY a HAVING sum(length(b)) = 2 AND a IS NOT NULL"
            ),
            vec![vec![Value::Integer(1)], vec![Value::Integer(2)]]
        );
    }

    #[test]
    fn having_keeps_no_group() {
        let mut db = group_db();
        assert!(rows(&mut db, "SELECT a FROM g GROUP BY a HAVING count(*) > 100").is_empty());
    }

    #[test]
    fn having_expands_every_kind_of_alias_use() {
        let mut db =
            database("CREATE TABLE m(t, i); INSERT INTO m VALUES ('x',1),('x',2),('y',3);");
        let sql = "SELECT t, count(*) AS c, sum(i) AS s FROM m GROUP BY t \
            HAVING NOT (c > 5 OR -s < 0 AND ~c = 0) AND CAST(c AS TEXT) LIKE '%' \
            AND c + 0 IN (2, c) AND c BETWEEN c - 1 AND c + 1 AND CASE c WHEN 2 THEN 1 ELSE 0 END = 1 \
            AND t <> 'z' AND count(*) = c AND +c = 2 AND c IS TRUE AND +c IS NOT FALSE";
        assert_eq!(
            rows(&mut db, sql),
            vec![vec![
                Value::Text("x".into()),
                Value::Integer(2),
                Value::Integer(3)
            ]]
        );
    }

    #[test]
    fn groups_come_out_in_key_order() {
        let mut db = group_db();
        assert_eq!(
            rows(&mut db, "SELECT a, count(*) FROM g GROUP BY a"),
            vec![
                pair(Value::Null, Value::Integer(2)),
                pair(Value::Integer(1), Value::Integer(2)),
                pair(Value::Integer(2), Value::Integer(2)),
            ]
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
        let mut db = group_db();
        let by_alias = rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY k");
        assert_eq!(
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY 1"),
            by_alias
        );
        assert_eq!(
            rows(&mut db, "SELECT a AS k, count(*) FROM g GROUP BY a"),
            by_alias
        );
        assert_eq!(
            db.query("SELECT a, count(*) FROM g GROUP BY 3")
                .unwrap_err(),
            Error::Sql("1st GROUP BY term out of range - should be between 1 and 2".into())
        );
        assert_eq!(
            db.query("SELECT a FROM g GROUP BY 1, 0").unwrap_err(),
            Error::Sql("2nd GROUP BY term out of range - should be between 1 and 1".into())
        );
    }

    #[test]
    fn an_aggregate_is_not_allowed_in_group_by() {
        let mut db = group_db();
        assert_eq!(
            db.query("SELECT a FROM g GROUP BY count(*)").unwrap_err(),
            Error::Sql("aggregate functions are not allowed in the GROUP BY clause".into())
        );
        // A position term that names a result column with an aggregate in it,
        // one for each kind of expression.
        for sql in [
            "SELECT a, count(*) FROM g GROUP BY 2",
            "SELECT count(*) + 1 FROM g GROUP BY 1",
            "SELECT count(*) FROM g GROUP BY 1",
            "SELECT NOT count(*) FROM g GROUP BY 1",
            "SELECT -count(*) FROM g GROUP BY 1",
            "SELECT ~count(*) FROM g GROUP BY 1",
            "SELECT CAST(count(*) AS TEXT) FROM g GROUP BY 1",
            "SELECT count(*) = 1 FROM g GROUP BY 1",
            "SELECT count(*) AND 1 FROM g GROUP BY 1",
            "SELECT count(*) OR 1 FROM g GROUP BY 1",
            "SELECT count(*) LIKE 'x' FROM g GROUP BY 1",
            "SELECT count(*) IN (1, 2) FROM g GROUP BY 1",
            "SELECT count(*) BETWEEN 1 AND 2 FROM g GROUP BY 1",
            "SELECT 1 BETWEEN count(*) AND 2 FROM g GROUP BY 1",
            "SELECT 1 NOT BETWEEN 1 AND count(*) FROM g GROUP BY 1",
            "SELECT CASE count(*) WHEN 1 THEN 1 ELSE 0 END FROM g GROUP BY 1",
            "SELECT CASE WHEN 1 THEN count(*) END FROM g GROUP BY 1",
            "SELECT CASE WHEN 0 THEN 1 ELSE count(*) END FROM g GROUP BY 1",
            "SELECT abs(count(*)) FROM g GROUP BY 1",
            "SELECT count(*) IN (SELECT 1) FROM g GROUP BY 1",
            "SELECT +CAST(count(*) AS INT) FROM g GROUP BY 1",
            "SELECT count(*) IS TRUE FROM g GROUP BY 1",
            "SELECT count(*) AND 0 FROM g GROUP BY 1",
            "SELECT 1 OR count(*) FROM g GROUP BY 1",
        ] {
            assert_eq!(
                db.query(sql).unwrap_err(),
                Error::Sql("aggregate functions are not allowed in the GROUP BY clause".into()),
                "{sql}"
            );
        }
        // A position term without an aggregate is still accepted.
        assert!(db.query("SELECT a FROM g GROUP BY 1").is_ok());
        assert!(db.query("SELECT 1 FROM g GROUP BY 1").is_ok());
        assert!(db.query("SELECT a IN (SELECT 1) FROM g GROUP BY 1").is_ok());
        // A `CASE` without an aggregate in any part is accepted too.
        assert!(db
            .query("SELECT CASE a WHEN 1 THEN 2 ELSE 3 END FROM g GROUP BY 1")
            .is_ok());
    }

    #[test]
    fn an_unknown_name_in_group_by_is_an_error() {
        let mut db = group_db();
        assert_eq!(
            db.query("SELECT a FROM g GROUP BY nope").unwrap_err(),
            Error::Sql("no such column: nope".into())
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
                pair(Value::Null, Value::Integer(2)),
                pair(Value::Integer(1), Value::Integer(2)),
                pair(Value::Integer(2), Value::Integer(2)),
            ]
        );
        assert_eq!(
            rows(
                &mut db,
                "SELECT a, count(*) FROM g GROUP BY a ORDER BY count(*) DESC, a DESC"
            ),
            vec![
                pair(Value::Integer(2), Value::Integer(2)),
                pair(Value::Integer(1), Value::Integer(2)),
                pair(Value::Null, Value::Integer(2)),
            ]
        );
    }

    #[test]
    fn a_bare_column_reads_the_last_min_or_max() {
        let mut db =
            database("CREATE TABLE m(b, id); INSERT INTO m VALUES (5, 2), (5.0, 9), (5, 1);");
        assert_eq!(
            rows(&mut db, "SELECT b, min(id), max(id) FROM m GROUP BY b"),
            vec![vec![Value::Real(5.0), Value::Integer(1), Value::Integer(9)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT b, max(id), min(id) FROM m GROUP BY b"),
            vec![vec![
                Value::Integer(5),
                Value::Integer(9),
                Value::Integer(1)
            ]]
        );
        assert_eq!(
            rows(&mut db, "SELECT b, min(id), max(id) FROM m"),
            vec![vec![Value::Real(5.0), Value::Integer(1), Value::Integer(9)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT b, max(id), min(id) FROM m"),
            vec![vec![
                Value::Integer(5),
                Value::Integer(9),
                Value::Integer(1)
            ]]
        );
        // A `min` only in `ORDER BY` is a `min` call of the query too.
        assert_eq!(
            rows(&mut db, "SELECT b FROM m GROUP BY b ORDER BY min(id)"),
            vec![vec![Value::Integer(5)]]
        );
    }

    #[test]
    fn a_bare_column_reads_the_first_row() {
        let mut db = database("CREATE TABLE m(b, k); INSERT INTO m VALUES ('x', 1), ('y', 1);");
        assert_eq!(
            rows(&mut db, "SELECT b, count(*) FROM m GROUP BY k"),
            vec![vec![Value::Text("x".into()), Value::Integer(2)]]
        );
        assert_eq!(
            rows(&mut db, "SELECT b, count(*) FROM m"),
            vec![vec![Value::Text("x".into()), Value::Integer(2)]]
        );
    }

    #[test]
    fn group_by_expands_every_kind_of_alias_use() {
        let mut db =
            database("CREATE TABLE m(t, i); INSERT INTO m VALUES ('x', 1), ('x', 2), ('y', 3);");
        assert_eq!(
            rows(
                &mut db,
                "SELECT t AS k, i AS j FROM m GROUP BY NOT (j > 5 OR -j < 0 AND ~j = 0), \
                 CAST(j AS TEXT) LIKE '%' ESCAPE '!', j + 0 IN (2, j), j BETWEEN j - 1 AND j + 1, \
                 CASE j WHEN 2 THEN 1 ELSE 0 END, abs(j), m.t, 'c', +j, j IS TRUE"
            ),
            vec![
                pair(Value::Text("x".into()), Value::Integer(1)),
                pair(Value::Text("y".into()), Value::Integer(3)),
                pair(Value::Text("x".into()), Value::Integer(2)),
            ]
        );
        assert_eq!(
            rows(&mut db, "SELECT 1 FROM m GROUP BY 99999999999"),
            vec![vec![Value::Integer(1)]]
        );
    }

    #[test]
    fn substitute_replaces_the_aggregates_inside_a_function_call() {
        let call = Bound::Function("abs".into(), vec![Bound::Aggregate(0)]);
        assert_eq!(
            substitute(&call, &[Value::Integer(-5)], true),
            Bound::Function("abs".into(), vec![Bound::Literal(Value::Integer(-5))])
        );
    }
}
