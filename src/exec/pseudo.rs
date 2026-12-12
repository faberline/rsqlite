//! The rows NEW and OLD of a trigger: a body statement with each
//! `NEW.<column>` and `OLD.<column>` replaced by its value.

use std::rc::Rc;

use super::expr::ROWID_NAMES;
use super::table::Table;
use crate::error::{Error, Result};
use crate::sql::{
    Compound, Expr, InsertSource, Query, ResultColumn, Select, Statement, TableRef, UpsertAction,
};
use crate::value::Value;

/// One row that `NEW` or `OLD` names: the rowid, and the values of the
/// columns in table order, with the rowid in the rowid alias column.
pub(crate) type PseudoRow<'a> = (i64, &'a [Value]);

/// The rows `NEW` and `OLD` of one trigger run on `table`. `None` when the
/// change has no such row: an INSERT has no OLD, a DELETE has no NEW.
pub(crate) struct Pseudo<'a> {
    pub(crate) table: &'a Table,
    pub(crate) new: Option<PseudoRow<'a>>,
    pub(crate) old: Option<PseudoRow<'a>>,
}

impl Pseudo<'_> {
    /// `statement` with each `NEW.<column>` and `OLD.<column>` replaced.
    pub(crate) fn statement(&self, statement: &Statement) -> Result<Statement> {
        let mut statement = statement.clone();
        self.rewrite().statement(&mut statement)?;
        Ok(statement)
    }

    /// `expr` with each `NEW.<column>` and `OLD.<column>` replaced.
    pub(crate) fn expr(&self, expr: &Expr) -> Result<Expr> {
        let mut expr = expr.clone();
        self.rewrite().expr(&mut expr)?;
        Ok(expr)
    }

    fn rewrite(&self) -> Rewrite<'_> {
        Rewrite {
            pseudo: self,
            hide_new: false,
            hide_old: false,
        }
    }
}

/// The value of `qualifier.name` in `row`. The qualifier and the name are
/// as the SQL writes them, also in the error.
fn value(table: &Table, qualifier: &str, name: &str, row: Option<PseudoRow>) -> Result<Value> {
    let missing = || Error::Sql(format!("no such column: {qualifier}.{name}"));
    let (rowid, values) = row.ok_or_else(missing)?;
    if let Some(index) = table.column_index(name) {
        return Ok(values[index].clone());
    }
    if table.has_rowid() && ROWID_NAMES.iter().any(|r| name.eq_ignore_ascii_case(r)) {
        return Ok(Value::Integer(rowid));
    }
    Err(missing())
}

/// A walk that replaces the names of NEW and OLD in place. `hide_new` and
/// `hide_old` are true inside a `SELECT` whose `FROM` has a table or an
/// alias named `new` or `old`: there the name is that table, as in SQLite.
struct Rewrite<'a> {
    pseudo: &'a Pseudo<'a>,
    hide_new: bool,
    hide_old: bool,
}

impl Rewrite<'_> {
    fn statement(&mut self, statement: &mut Statement) -> Result<()> {
        match statement {
            Statement::Insert(insert) => {
                match &mut insert.source {
                    InsertSource::Values(rows) => {
                        for expr in rows.iter_mut().flatten() {
                            self.expr(expr)?;
                        }
                    }
                    InsertSource::Select(select) => self.select(select)?,
                }
                for upsert in &mut insert.upserts {
                    self.optional(&mut upsert.target_where)?;
                    if let UpsertAction::Update {
                        assignments,
                        where_clause,
                    } = &mut upsert.action
                    {
                        for (_, expr) in assignments {
                            self.expr(expr)?;
                        }
                        self.optional(where_clause)?;
                    }
                }
                Ok(())
            }
            Statement::Update(update) => {
                for (_, expr) in &mut update.assignments {
                    self.expr(expr)?;
                }
                self.optional(&mut update.where_clause)
            }
            Statement::Delete(delete) => self.optional(&mut delete.where_clause),
            Statement::Select(select) => self.select(select),
            Statement::Compound(compound) => self.compound(compound),
            // The parser puts no other statement in a trigger body.
            _ => Ok(()),
        }
    }

    fn optional(&mut self, expr: &mut Option<Expr>) -> Result<()> {
        match expr {
            Some(expr) => self.expr(expr),
            None => Ok(()),
        }
    }

    fn boxed(&mut self, expr: &mut Option<Box<Expr>>) -> Result<()> {
        match expr {
            Some(expr) => self.expr(expr),
            None => Ok(()),
        }
    }

    fn select(&mut self, select: &mut Select) -> Result<()> {
        let saved = (self.hide_new, self.hide_old);
        self.with(&mut select.with)?;
        if let Some(from) = &mut select.from {
            self.table_ref(&mut from.first)?;
            for join in &mut from.joins {
                self.table_ref(&mut join.table)?;
            }
            let shown = std::iter::once(&from.first)
                .chain(from.joins.iter().map(|join| &join.table))
                .map(|table| table.alias.as_deref().unwrap_or(&table.name));
            for name in shown {
                self.hide_new |= name.eq_ignore_ascii_case("new");
                self.hide_old |= name.eq_ignore_ascii_case("old");
            }
            for join in &mut from.joins {
                self.optional(&mut join.on)?;
            }
        }
        for column in &mut select.columns {
            if let ResultColumn::Expr { expr, .. } = column {
                self.expr(expr)?;
            }
        }
        self.optional(&mut select.where_clause)?;
        for expr in &mut select.group_by {
            self.expr(expr)?;
        }
        self.optional(&mut select.having)?;
        for term in &mut select.order_by {
            self.expr(&mut term.expr)?;
        }
        (self.hide_new, self.hide_old) = saved;
        Ok(())
    }

    fn compound(&mut self, compound: &mut Compound) -> Result<()> {
        self.with(&mut compound.with)?;
        self.select(&mut compound.first)?;
        for (_, select) in &mut compound.rest {
            self.select(select)?;
        }
        for term in &mut compound.order_by {
            self.expr(&mut term.expr)?;
        }
        Ok(())
    }

    fn with(&mut self, with: &mut Option<Rc<crate::sql::With>>) -> Result<()> {
        if let Some(rc) = with {
            let mut inner = (**rc).clone();
            for table in &mut inner.tables {
                self.query(&mut table.query)?;
            }
            *rc = Rc::new(inner);
        }
        Ok(())
    }

    fn query(&mut self, query: &mut Query) -> Result<()> {
        match query {
            Query::Select(select) => self.select(select),
            Query::Compound(compound) => self.compound(compound),
        }
    }

    fn table_ref(&mut self, table: &mut TableRef) -> Result<()> {
        match &mut table.subquery {
            Some(select) => self.select(select),
            None => Ok(()),
        }
    }

    /// There is no `_` arm: a new kind of expression must be added here.
    fn expr(&mut self, expr: &mut Expr) -> Result<()> {
        match expr {
            Expr::Column {
                table: Some(qualifier),
                name,
            } => {
                let pseudo = self.pseudo;
                let row = if qualifier.eq_ignore_ascii_case("new") && !self.hide_new {
                    pseudo.new
                } else if qualifier.eq_ignore_ascii_case("old") && !self.hide_old {
                    pseudo.old
                } else {
                    return Ok(());
                };
                // A `+` keeps the value from being a number of the text, which
                // `AND`, `OR` and a position in `ORDER BY` read.
                let found = Expr::Literal(value(pseudo.table, qualifier, name, row)?);
                *expr = Expr::Plus(Box::new(found));
            }
            Expr::Column { table: None, .. }
            | Expr::Literal(_)
            | Expr::Outer { .. }
            | Expr::Inner { .. } => {}
            Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) | Expr::Plus(inner) => {
                self.expr(inner)?
            }
            Expr::Compare(_, left, right)
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Binary(_, left, right) => {
                self.expr(left)?;
                self.expr(right)?;
            }
            Expr::Cast { value, .. } => self.expr(value)?,
            Expr::Pattern {
                value,
                pattern,
                escape,
                ..
            } => {
                self.expr(value)?;
                self.expr(pattern)?;
                self.boxed(escape)?;
            }
            Expr::Aggregate { arg, separator, .. } => {
                self.boxed(arg)?;
                self.boxed(separator)?;
            }
            Expr::Between {
                value, low, high, ..
            } => {
                self.expr(value)?;
                self.expr(low)?;
                self.expr(high)?;
            }
            Expr::IsTruth { value, .. } => self.expr(value)?,
            Expr::InList { value, list, .. } => {
                self.expr(value)?;
                for inner in list {
                    self.expr(inner)?;
                }
            }
            Expr::InSelect { value, select, .. } => {
                self.expr(value)?;
                self.select(select)?;
            }
            Expr::Case {
                base,
                branches,
                otherwise,
            } => {
                self.boxed(base)?;
                for (when, then) in branches {
                    self.expr(when)?;
                    self.expr(then)?;
                }
                self.boxed(otherwise)?;
            }
            Expr::Function { args, .. } => {
                for inner in args {
                    self.expr(inner)?;
                }
            }
            Expr::Subquery(select) | Expr::Exists(select) => self.select(select)?,
            Expr::Raise { message, .. } => self.boxed(message)?,
        }
        Ok(())
    }
}
