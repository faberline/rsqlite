//! `CREATE TRIGGER` and `DROP TRIGGER`: a trigger has a row in the schema
//! table and no pages. rsqlite does not run a trigger yet: a change to a
//! table that has one is "unsupported" (see `table.rs`).

use crate::btree::{delete_row, insert_row, max_rowid};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{CreateTrigger, DropTrigger, TriggerTime};
use crate::storage::Pager;
use crate::value::Value;

/// Run a `CREATE TRIGGER`.
pub(crate) fn run_create_trigger(pager: &mut Pager, create: &CreateTrigger) -> Result<()> {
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
        .any(|e| e.kind == ObjectKind::Trigger && e.name.eq_ignore_ascii_case(name));
    if taken {
        if create.if_not_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("trigger {name} already exists")));
    }
    let table = &create.table;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(table));
    let Some(entry) = found else {
        let is_view = entries
            .iter()
            .any(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(table));
        if is_view {
            let time = match create.time {
                TriggerTime::Before => "BEFORE",
                TriggerTime::After => "AFTER",
            };
            return Err(Error::Sql(format!(
                "cannot create {time} trigger on view: {table}"
            )));
        }
        // The reference program names the table with its schema: `main.<name>`.
        return Err(Error::Sql(format!("no such table: main.{table}")));
    };
    if entry
        .name
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("sqlite_"))
    {
        return Err(Error::Sql("cannot create trigger on system table".into()));
    }
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("trigger"),
        text(name),
        text(&entry.name),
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
