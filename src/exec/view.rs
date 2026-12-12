//! `CREATE VIEW` and `DROP VIEW`: a view has a row in the schema table and
//! no pages. A query that reads it runs its stored `SELECT`.

use super::select::{numbered, run_select_typed, Rows};
use super::with::Context;
use crate::btree::{delete_row, insert_new_row, next_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{parse_statement, Affinity, CreateView, DropView, Statement};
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
    let taken = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name) && e.kind != ObjectKind::Trigger);
    if let Some(entry) = taken {
        // `IF NOT EXISTS` accepts a table or a view of the same name.
        if create.if_not_exists && entry.kind != ObjectKind::Index {
            return Ok(());
        }
        let message = match entry.kind {
            ObjectKind::Table => format!("table {name} already exists"),
            ObjectKind::View => format!("view {name} already exists"),
            _ => format!("there is already an index named {name}"),
        };
        return Err(Error::Sql(message));
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("view"),
        text(name),
        text(name),
        Value::Integer(0),
        text(&create.sql),
    ];
    let rowid = next_rowid(pager, SCHEMA_ROOT_PAGE)?;
    insert_new_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// Run a `DROP VIEW`: its row leaves the schema.
pub(crate) fn run_drop_view(pager: &mut Pager, drop: &DropView) -> Result<()> {
    let entries = read_schema(pager)?;
    let name = &drop.name;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(name));
    if let Some(entry) = found {
        // The triggers of the view go with it.
        let triggers = entries.iter().filter(|e| {
            e.kind == ObjectKind::Trigger && e.table_name.eq_ignore_ascii_case(&entry.name)
        });
        for trigger in triggers {
            delete_row(pager, SCHEMA_ROOT_PAGE, trigger.rowid)?;
        }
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

/// The error of a query that reads a missing table of a view. The reference
/// program names that table with its schema: `main.<name>`.
fn named_for_reference(error: Error) -> Error {
    let message = error.to_string();
    match message
        .strip_prefix("no such table: ")
        .filter(|t| !t.contains('.'))
    {
        Some(table) => Error::Sql(format!("no such table: main.{table}")),
        None => error,
    }
}

/// The `CREATE VIEW` statement of a view. It is a function of its own, so
/// the stack of the parser is not under the run of the view.
#[inline(never)]
fn parse_view(entry: &SchemaEntry) -> Result<Box<CreateView>> {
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
    Ok(Box::new(create))
}

/// The columns, their affinities and the rows of a view, for a query that
/// reads it. `cx` holds the views that are being run now, to refuse a view
/// that reads itself.
pub(super) fn view_rows(
    pager: &mut Pager,
    entry: &SchemaEntry,
    cx: &mut Context,
) -> Result<(Vec<String>, Vec<Option<Affinity>>, Rows)> {
    if cx
        .views
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&entry.name))
    {
        return Err(Error::Sql(format!(
            "view {} is circularly defined",
            entry.name
        )));
    }
    let create = parse_view(entry)?;
    cx.views.push(entry.name.clone());
    let outcome = cx.outside(|cx| cx.level(|cx| run_select_typed(pager, &create.select, cx, None)));
    cx.views.pop();
    let (result, types) = outcome.map_err(named_for_reference)?;
    if !create.columns.is_empty() && create.columns.len() != result.columns.len() {
        return Err(Error::Sql(format!(
            "expected {} columns for '{}' but got {}",
            create.columns.len(),
            entry.name,
            result.columns.len()
        )));
    }
    let names = if create.columns.is_empty() {
        result.columns
    } else {
        create.columns
    };
    let affinities = types.iter().map(|column| column.affinity).collect();
    Ok((names, affinities, numbered(result.rows)))
}
