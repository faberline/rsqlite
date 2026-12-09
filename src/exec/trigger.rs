//! `CREATE TRIGGER` and `DROP TRIGGER`: a trigger has a row in the schema
//! table and no pages. A trigger does not fire yet.

use crate::btree::{delete_row, insert_row, max_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{CreateTrigger, DropTrigger, TriggerTime};
use crate::storage::Pager;
use crate::value::Value;

use super::table::is_schema_table_name;

/// Run a `CREATE TRIGGER`: its row joins the schema.
pub(crate) fn run_create_trigger(pager: &mut Pager, create: &CreateTrigger) -> Result<()> {
    let name = &create.name;
    let table_name = &create.table;
    let entries = read_schema(pager)?;
    // The same order as SQLite: the table (or view) first, then the names,
    // then the table kind.
    let is_system = |name: &str| {
        name.get(..7)
            .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"))
    };
    let table = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(table_name));
    let is_view = entries
        .iter()
        .any(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(table_name));
    // The schema table has no row in the schema; every other missing name
    // is `no such table`, also a name that starts with `sqlite_`.
    if table.is_none() && !is_view && !is_schema_table_name(table_name) {
        return Err(Error::Sql(format!("no such table: main.{table_name}")));
    }
    if is_system(name) {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let taken = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Trigger && e.name.eq_ignore_ascii_case(name));
    if taken {
        if create.if_not_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("trigger {name} already exists")));
    }
    if is_system(table_name) {
        return Err(Error::Sql("cannot create trigger on system table".into()));
    }
    if table.is_none() {
        let when = match create.time {
            TriggerTime::Before => "BEFORE",
            TriggerTime::After => "AFTER",
        };
        let message = format!("cannot create {when} trigger on view: {table_name}");
        return Err(Error::Sql(message));
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("trigger"),
        text(name),
        // The spelling of the statement, as SQLite stores it.
        text(table_name),
        Value::Integer(0),
        text(&create.sql),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    pager.change_schema_cookie()
}

/// Run a `DROP TRIGGER`: its row leaves the schema.
pub(crate) fn run_drop_trigger(pager: &mut Pager, drop: &DropTrigger) -> Result<()> {
    let entries = read_schema(pager)?;
    let name = &drop.name;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Trigger && e.name.eq_ignore_ascii_case(name));
    if let Some(entry) = found {
        delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
        return pager.change_schema_cookie();
    }
    if drop.if_exists {
        return Ok(());
    }
    Err(Error::Sql(format!("no such trigger: {name}")))
}
