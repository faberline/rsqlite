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

/// The result columns: their names and their expressions. Aggregate calls
/// are added to `aggregates`.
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

/// The state of an aggregate query while its rows are read: one accumulator
/// for each aggregate call, and the row that the bare columns read.
struct Group {
    accumulators: Vec<Accumulator>,
    /// The only `min` or `max` call, when the query has exactly one: a bare
    /// column then reads the row of its extreme value.
    extreme: Option<usize>,
    /// The rowid and the values of that row. The last row when no `min` or
    /// `max` call decides it.
    row: Option<(i64, Vec<Value>)>,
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
                .map(|spec| Accumulator::new(spec.func))
                .collect(),
            extreme: (extremes.len() == 1).then(|| extremes[0]),
            row: None,
        }
    }

    /// Add one row that the query keeps.
    fn add(&mut self, specs: &[AggregateSpec], row: &Row) -> Result<()> {
        let mut extreme_moved = false;
        for (index, (accumulator, spec)) in self.accumulators.iter_mut().zip(specs).enumerate() {
            let value = spec.arg.as_ref().map(|arg| eval(arg, row));
            let moved = accumulator.add(value.as_ref())?;
            if Some(index) == self.extreme {
                extreme_moved = moved;
            }
        }
        if self.extreme.is_none() || extreme_moved || self.row.is_none() {
            self.row = Some((row.rowid, row.values.to_vec()));
        }
        Ok(())
    }

    /// The output row: each result expression, evaluated after its
    /// aggregate calls are replaced by their results.
    fn finish(self, exprs: &[Bound]) -> Result<Vec<Value>> {
        let results = self
            .accumulators
            .iter()
            .map(Accumulator::finish)
            .collect::<Result<Vec<Value>>>()?;
        let has_row = self.row.is_some();
        let (rowid, values) = self.row.unwrap_or_default();
        let row = Row {
            rowid,
            values: &values,
        };
        Ok(exprs
            .iter()
            .map(|expr| eval(&substitute(expr, &results, has_row), &row))
            .collect())
    }
}

/// The expression with each aggregate call replaced by its result. Without a
/// row, the columns of the group are NULL.
fn substitute(bound: &Bound, results: &[Value], has_row: bool) -> Bound {
    let sub = |inner: &Bound| Box::new(substitute(inner, results, has_row));
    match bound {
        Bound::Aggregate(index) => Bound::Literal(results[*index].clone()),
        Bound::Column(_) | Bound::Rowid if !has_row => Bound::Literal(Value::Null),
        Bound::Not(inner) => Bound::Not(sub(inner)),
        Bound::Compare(op, convert, left, right) => {
            Bound::Compare(*op, *convert, sub(left), sub(right))
        }
        Bound::And(left, right) => Bound::And(sub(left), sub(right)),
        Bound::Or(left, right) => Bound::Or(sub(left), sub(right)),
        Bound::Binary(op, left, right) => Bound::Binary(*op, sub(left), sub(right)),
        Bound::Negate(inner) => Bound::Negate(sub(inner)),
        Bound::BitNot(inner) => Bound::BitNot(sub(inner)),
        Bound::Literal(_) | Bound::Column(_) | Bound::Rowid => bound.clone(),
    }
}

/// Run a `SELECT`.
/// True when two result rows hold equal values in every column. NULL equals
/// NULL here, as `compare_values` gives.
fn same_row(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| compare_values(a, b) == std::cmp::Ordering::Equal)
}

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
    // The aggregate calls of the result list and of `ORDER BY`.
    let mut aggregates = Some(Vec::new());
    let (columns, exprs) = result_columns(select, table, &mut aggregates)?;
    let filter = match &select.where_clause {
        Some(expr) => Some(bind(expr, table)?),
        None => None,
    };
    let mut keys = Vec::new();
    for (position, term) in select.order_by.iter().enumerate() {
        let key = sort_key(position, term, select, table, exprs.len(), &mut aggregates)?;
        keys.push(key);
    }
    let specs = aggregates.unwrap_or_default();

    // Each kept row: its sort values, then its result values.
    let mut kept: Vec<(Vec<Value>, Vec<Value>)> = Vec::new();
    let mut group = Group::new(&specs);
    let mut keep = |row: &Row| -> Result<()> {
        if filter
            .as_ref()
            .is_some_and(|f| truth(&eval(f, row)) != Some(true))
        {
            return Ok(());
        }
        if !specs.is_empty() {
            return group.add(&specs, row);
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
    // An aggregate query gives exactly one row, with no sort.
    if !specs.is_empty() {
        kept.push((Vec::new(), group.finish(&exprs)?));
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
    use crate::sql::{BinaryOp, CompareOp};
    use crate::{Database, Error, MemStorage};

    /// An empty database, with the statements of `setup` run on it.
    fn database(setup: &str) -> Database {
        let mut db = Database::from_storage(Box::new(MemStorage::new(Vec::new()))).unwrap();
        db.query(setup).unwrap();
        db
    }

    fn rows(db: &mut Database, sql: &str) -> Vec<Vec<Value>> {
        db.query(sql).unwrap().rows
    }

    fn aggregate_call() -> Expr {
        Expr::Aggregate {
            func: AggregateFunc::Count,
            arg: None,
        }
    }

    /// Bind `expr` with its aggregate calls, and replace the calls by `results`.
    fn replaced(expr: &Expr, results: &[Value]) -> Value {
        let mut specs = Some(Vec::new());
        let bound = bind_with(expr, None, &mut specs).unwrap();
        let row = Row {
            rowid: 0,
            values: &[],
        };
        eval(&substitute(&bound, results, true), &row)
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
        assert_eq!(substitute(&Bound::Rowid, &[], false), null);
        assert_eq!(substitute(&Bound::Column(2), &[], true), Bound::Column(2));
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
