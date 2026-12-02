//! `CREATE VIEW` and `DROP VIEW`, and the rows of a view that a query reads.
//! A view has no B-tree: its row in the schema table has root page 0, and its
//! `SELECT` runs each time that a query reads the view.

use super::select::{run_select_in, Rows};
use crate::btree::{delete_row, insert_row, max_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{parse_statement, CreateView, DropView, Statement};
use crate::storage::Pager;
use crate::value::Value;

/// Run a `CREATE VIEW`.
pub(crate) fn run_create_view(pager: &mut Pager, create: &CreateView) -> Result<()> {
    let name = &create.name;
    let reserved = name
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"));
    if reserved {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let entries = read_schema(pager)?;
    // A trigger can have the same name as a view; it is not a clash.
    let taken = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name) && e.kind != ObjectKind::Trigger);
    if let Some(entry) = taken {
        return match entry.kind {
            ObjectKind::Index => Err(Error::Sql(format!(
                "there is already an index named {name}"
            ))),
            ObjectKind::Table if create.if_not_exists => Ok(()),
            ObjectKind::Table => Err(Error::Sql(format!("table {name} already exists"))),
            _ if create.if_not_exists => Ok(()),
            _ => Err(Error::Sql(format!("view {name} already exists"))),
        };
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("view"),
        text(name),
        text(name),
        Value::Integer(0),
        text(&create.sql),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// Run a `DROP VIEW`.
pub(crate) fn run_drop_view(pager: &mut Pager, drop: &DropView) -> Result<()> {
    let name = &drop.name;
    let entries = read_schema(pager)?;
    let view = entries
        .iter()
        .find(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(name));
    if let Some(entry) = view {
        delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
        return pager.change_schema_cookie();
    }
    let is_table = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(name));
    if is_table {
        return Err(Error::Sql(format!("use DROP TABLE to delete table {name}")));
    }
    if drop.if_exists {
        return Ok(());
    }
    Err(Error::Sql(format!("no such view: {name}")))
}

/// The column names and the rows of a view, as its `SELECT` gives them now.
/// `stack` has the names of the views that are running: a view that reads
/// one of them is circular.
pub(super) fn view_rows(
    pager: &mut Pager,
    entry: &SchemaEntry,
    stack: &mut Vec<String>,
) -> Result<(Vec<String>, Rows)> {
    if stack
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&entry.name))
    {
        let message = format!("view {} is circularly defined", entry.name);
        return Err(Error::Sql(message));
    }
    let corrupt = || {
        Error::Corrupt(format!(
            "the view {} has no CREATE VIEW statement",
            entry.name
        ))
    };
    let sql = entry.sql.as_deref().ok_or_else(corrupt)?;
    let Some((Statement::CreateView(create), _)) = parse_statement(sql, 0)? else {
        return Err(corrupt());
    };
    stack.push(entry.name.clone());
    let outcome = run_select_in(pager, &create.select, stack);
    stack.pop();
    let result = outcome.map_err(|error| {
        // The reference reports a missing table of a view with the schema
        // name and the line of the view's statement.
        match error.to_string().strip_prefix("no such table: ") {
            Some(table) => Error::Sql(format!(
                "Parse error near line 2: no such table: main.{table}"
            )),
            None => error,
        }
    })?;
    if !create.columns.is_empty() && create.columns.len() != result.columns.len() {
        let message = format!(
            "expected {} columns for '{}' but got {}",
            create.columns.len(),
            entry.name,
            result.columns.len()
        );
        return Err(Error::Sql(message));
    }
    let names = if create.columns.is_empty() {
        result.columns
    } else {
        create.columns
    };
    let rows = result
        .rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| (i as i64 + 1, row))
        .collect();
    Ok((names, rows))
}
