//! The tables that a statement names, with the schema name of each. The
//! database uses them to pick the pager of a statement.

use super::ast::{
    Compound, Delete, Expr, FromClause, Insert, InsertSource, ResultColumn, SchemaName, Select,
    TableRef, Update,
};

/// A table that a statement names: the schema name that the SQL gives, and the table name.
pub(crate) type TableName = (SchemaName, String);

/// The tables of `select`: `FROM` and the joins first, then the columns,
/// `WHERE`, `GROUP BY`, `HAVING` and `ORDER BY`. A table of a subquery is in
/// the place of the subquery.
pub(crate) fn select_tables(select: &Select, out: &mut Vec<TableName>) {
    if let Some(from) = &select.from {
        from_tables(from, out);
    }
    for column in &select.columns {
        if let ResultColumn::Expr { expr, .. } = column {
            expr_tables(expr, out);
        }
    }
    if let Some(expr) = &select.where_clause {
        expr_tables(expr, out);
    }
    for expr in &select.group_by {
        expr_tables(expr, out);
    }
    if let Some(expr) = &select.having {
        expr_tables(expr, out);
    }
    for term in &select.order_by {
        expr_tables(&term.expr, out);
    }
}

/// The tables of each select of a compound `SELECT`, then of its `ORDER BY`.
pub(crate) fn compound_tables(compound: &Compound, out: &mut Vec<TableName>) {
    select_tables(&compound.first, out);
    for (_, select) in &compound.rest {
        select_tables(select, out);
    }
    for term in &compound.order_by {
        expr_tables(&term.expr, out);
    }
}

/// The tables of the source of an `INSERT`. The target table is not in the list.
pub(crate) fn insert_tables(insert: &Insert, out: &mut Vec<TableName>) {
    match &insert.source {
        InsertSource::Values(rows) => {
            for expr in rows.iter().flatten() {
                expr_tables(expr, out);
            }
        }
        InsertSource::Select(select) => select_tables(select, out),
    }
}

/// The tables of the `SET` and `WHERE` of an `UPDATE`. The target table is not in the list.
pub(crate) fn update_tables(update: &Update, out: &mut Vec<TableName>) {
    for (_, expr) in &update.assignments {
        expr_tables(expr, out);
    }
    if let Some(expr) = &update.where_clause {
        expr_tables(expr, out);
    }
}

/// The tables of the `WHERE` of a `DELETE`. The target table is not in the list.
pub(crate) fn delete_tables(delete: &Delete, out: &mut Vec<TableName>) {
    if let Some(expr) = &delete.where_clause {
        expr_tables(expr, out);
    }
}

fn from_tables(from: &FromClause, out: &mut Vec<TableName>) {
    table_ref_tables(&from.first, out);
    for join in &from.joins {
        table_ref_tables(&join.table, out);
        if let Some(on) = &join.on {
            expr_tables(on, out);
        }
    }
}

/// A table or view in `FROM` is one name; `FROM (SELECT ..)` is the tables of its select.
fn table_ref_tables(table: &TableRef, out: &mut Vec<TableName>) {
    match &table.subquery {
        Some(select) => select_tables(select, out),
        None => out.push((table.schema, table.name.clone())),
    }
}

/// The tables of the subqueries in `expr`, at any depth. There is no `_` arm:
/// a new kind of expression must be added here.
fn expr_tables(expr: &Expr, out: &mut Vec<TableName>) {
    match expr {
        Expr::Literal(_) | Expr::Column { .. } | Expr::Outer { .. } | Expr::Inner { .. } => {}
        Expr::Not(inner) | Expr::Negate(inner) | Expr::BitNot(inner) => expr_tables(inner, out),
        Expr::Compare(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Binary(_, left, right) => {
            expr_tables(left, out);
            expr_tables(right, out);
        }
        Expr::Cast { value, .. } => expr_tables(value, out),
        Expr::Pattern {
            value,
            pattern,
            escape,
            ..
        } => {
            expr_tables(value, out);
            expr_tables(pattern, out);
            if let Some(inner) = escape {
                expr_tables(inner, out);
            }
        }
        Expr::Aggregate { arg, separator, .. } => {
            for inner in arg.iter().chain(separator.iter()) {
                expr_tables(inner, out);
            }
        }
        Expr::InList { value, list, .. } => {
            expr_tables(value, out);
            for inner in list {
                expr_tables(inner, out);
            }
        }
        Expr::InSelect { value, select, .. } => {
            expr_tables(value, out);
            select_tables(select, out);
        }
        Expr::Case {
            base,
            branches,
            otherwise,
        } => {
            if let Some(inner) = base {
                expr_tables(inner, out);
            }
            for (when, then) in branches {
                expr_tables(when, out);
                expr_tables(then, out);
            }
            if let Some(inner) = otherwise {
                expr_tables(inner, out);
            }
        }
        Expr::Function { args, .. } => {
            for inner in args {
                expr_tables(inner, out);
            }
        }
        Expr::Subquery(select) | Expr::Exists(select) => select_tables(select, out),
    }
}
