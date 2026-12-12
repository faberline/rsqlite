//! The tables that a statement names, with the schema name of each. The
//! database uses them to pick the pager of a statement.

use super::ast::{
    Compound, Delete, Expr, FromClause, Insert, InsertSource, Query, ResultColumn, SchemaName,
    Select, TableRef, Update, With,
};

/// A table that a statement names: the schema name that the SQL gives, and the table name.
pub(crate) type TableName = (SchemaName, String);

/// The tables of `select`: `FROM` and the joins first, then the columns,
/// `WHERE`, `GROUP BY`, `HAVING` and `ORDER BY`. A table of a subquery is in
/// the place of the subquery.
pub(crate) fn select_tables(select: &Select, out: &mut Vec<TableName>) {
    Walk::new(out).select(select);
}

/// The tables of each select of a compound `SELECT`, then of its `ORDER BY`.
pub(crate) fn compound_tables(compound: &Compound, out: &mut Vec<TableName>) {
    Walk::new(out).compound(compound);
}

/// The number of places in `select` that name `name` with no schema name,
/// at any depth, where no inner `WITH` hides the name.
pub(crate) fn count_names(select: &Select, name: &str) -> usize {
    let mut out = Vec::new();
    Walk::new(&mut out).select(select);
    out.iter()
        .filter(|(schema, table)| {
            *schema == SchemaName::Unspecified && table.eq_ignore_ascii_case(name)
        })
        .count()
}

/// The tables of the source of an `INSERT`. The target table is not in the list.
pub(crate) fn insert_tables(insert: &Insert, out: &mut Vec<TableName>) {
    match &insert.source {
        InsertSource::Values(rows) => {
            for expr in rows.iter().flatten() {
                Walk::new(out).expr(expr);
            }
        }
        InsertSource::Select(select) => select_tables(select, out),
    }
}

/// The tables of the `SET` and `WHERE` of an `UPDATE`. The target table is not in the list.
pub(crate) fn update_tables(update: &Update, out: &mut Vec<TableName>) {
    let mut walk = Walk::new(out);
    for (_, expr) in &update.assignments {
        walk.expr(expr);
    }
    if let Some(expr) = &update.where_clause {
        walk.expr(expr);
    }
}

/// The tables of the `WHERE` of a `DELETE`. The target table is not in the list.
pub(crate) fn delete_tables(delete: &Delete, out: &mut Vec<TableName>) {
    if let Some(expr) = &delete.where_clause {
        Walk::new(out).expr(expr);
    }
}

/// A walk over a statement that collects the tables it names.
struct Walk<'a> {
    out: &'a mut Vec<TableName>,
    /// The names of the common tables of the `WITH` clauses in scope.
    common: Vec<String>,
}

impl<'a> Walk<'a> {
    fn new(out: &'a mut Vec<TableName>) -> Walk<'a> {
        Walk {
            out,
            common: Vec::new(),
        }
    }

    /// The tables of `select`: the queries of its `WITH`, then `FROM` and
    /// the joins, then the columns, `WHERE`, `GROUP BY`, `HAVING` and
    /// `ORDER BY`. A table of a subquery is in the place of the subquery.
    fn select(&mut self, select: &Select) {
        let depth = self.with(&select.with);
        if let Some(from) = &select.from {
            self.from(from);
        }
        for column in &select.columns {
            if let ResultColumn::Expr { expr, .. } = column {
                self.expr(expr);
            }
        }
        if let Some(expr) = &select.where_clause {
            self.expr(expr);
        }
        for expr in &select.group_by {
            self.expr(expr);
        }
        if let Some(expr) = &select.having {
            self.expr(expr);
        }
        for term in &select.order_by {
            self.expr(&term.expr);
        }
        self.common.truncate(depth);
    }

    /// The tables of each select of a compound `SELECT`, then of its `ORDER BY`.
    fn compound(&mut self, compound: &Compound) {
        let depth = self.with(&compound.with);
        self.select(&compound.first);
        for (_, select) in &compound.rest {
            self.select(select);
        }
        for term in &compound.order_by {
            self.expr(&term.expr);
        }
        self.common.truncate(depth);
    }

    /// Put the names of a `WITH` in scope, then walk its queries. Gives the
    /// number of names in scope before.
    fn with(&mut self, with: &Option<std::rc::Rc<With>>) -> usize {
        let depth = self.common.len();
        if let Some(with) = with {
            self.common
                .extend(with.tables.iter().map(|table| table.name.clone()));
            for table in &with.tables {
                match &table.query {
                    Query::Select(select) => self.select(select),
                    Query::Compound(compound) => self.compound(compound),
                }
            }
        }
        depth
    }

    fn from(&mut self, from: &FromClause) {
        self.table_ref(&from.first);
        for join in &from.joins {
            self.table_ref(&join.table);
            if let Some(on) = &join.on {
                self.expr(on);
            }
        }
    }

    /// A table or view in `FROM` is one name; `FROM (SELECT ..)` is the tables
    /// of its select. The name of a common table in scope is not a table.
    fn table_ref(&mut self, table: &TableRef) {
        match &table.subquery {
            Some(select) => self.select(select),
            None if table.schema == SchemaName::Unspecified
                && self
                    .common
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&table.name)) => {}
            None => self.out.push((table.schema, table.name.clone())),
        }
    }

    /// The tables of the subqueries in `expr`, at any depth. There is no `_` arm:
    /// a new kind of expression must be added here.
    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Literal(_) | Expr::Column { .. } | Expr::Outer { .. } | Expr::Inner { .. } => {}
            Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) | Expr::Plus(inner) => {
                self.expr(inner)
            }
            Expr::Compare(_, left, right)
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Binary(_, left, right) => {
                self.expr(left);
                self.expr(right);
            }
            Expr::Cast { value, .. } => self.expr(value),
            Expr::Pattern {
                value,
                pattern,
                escape,
                ..
            } => {
                self.expr(value);
                self.expr(pattern);
                if let Some(inner) = escape {
                    self.expr(inner);
                }
            }
            Expr::Aggregate { arg, separator, .. } => {
                for inner in arg.iter().chain(separator.iter()) {
                    self.expr(inner);
                }
            }
            Expr::Between {
                value, low, high, ..
            } => {
                self.expr(value);
                self.expr(low);
                self.expr(high);
            }
            Expr::IsTruth { value, .. } => self.expr(value),
            Expr::InList { value, list, .. } => {
                self.expr(value);
                for inner in list {
                    self.expr(inner);
                }
            }
            Expr::InSelect { value, select, .. } => {
                self.expr(value);
                self.select(select);
            }
            Expr::Case {
                base,
                branches,
                otherwise,
            } => {
                if let Some(inner) = base {
                    self.expr(inner);
                }
                for (when, then) in branches {
                    self.expr(when);
                    self.expr(then);
                }
                if let Some(inner) = otherwise {
                    self.expr(inner);
                }
            }
            Expr::Function { args, .. } => {
                for inner in args {
                    self.expr(inner);
                }
            }
            Expr::Subquery(select) | Expr::Exists(select) => self.select(select),
            Expr::Raise { message, .. } => {
                if let Some(inner) = message {
                    self.expr(inner);
                }
            }
        }
    }
}
