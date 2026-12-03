//! `DROP TABLE`: the pages of a table go to the free list and its rows leave
//! the schema.

use crate::btree::{delete_row, free_index_tree, free_table_tree};
use crate::error::{Error, Result};
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::DropTable;
use crate::storage::Pager;

use super::alter::is_internal;

/// Run a `DROP TABLE`. Its indexes and its triggers go with it.
pub(crate) fn run_drop_table(pager: &mut Pager, drop: &DropTable) -> Result<()> {
    let name = &drop.name;
    // The reference reports the schema table under its other name.
    if name.eq_ignore_ascii_case("sqlite_schema") || name.eq_ignore_ascii_case("sqlite_master") {
        return Err(Error::Sql("table sqlite_master may not be dropped".into()));
    }
    let entries = read_schema(pager)?;
    let found = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(name));
    let Some(entry) = found else {
        let is_view = entries
            .iter()
            .any(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(name));
        if is_view {
            return Err(Error::Sql(format!("use DROP VIEW to delete view {name}")));
        }
        if drop.if_exists {
            return Ok(());
        }
        return Err(Error::Sql(format!("no such table: {name}")));
    };
    // The names that the reference keeps for itself, such as `sqlite_sequence`.
    if is_internal(&entry.name) {
        return Err(Error::Sql(format!(
            "table {} may not be dropped",
            entry.name
        )));
    }
    free_table_tree(pager, entry.root_page)?;
    // An automatic index (of a UNIQUE constraint) has no SQL text. It goes too.
    let indexes = entries
        .iter()
        .filter(|e| e.kind == ObjectKind::Index && e.table_name.eq_ignore_ascii_case(&entry.name));
    for index in indexes {
        free_index_tree(pager, index.root_page)?;
        delete_row(pager, SCHEMA_ROOT_PAGE, index.rowid)?;
    }
    let triggers = entries.iter().filter(|e| {
        e.kind == ObjectKind::Trigger && e.table_name.eq_ignore_ascii_case(&entry.name)
    });
    for trigger in triggers {
        delete_row(pager, SCHEMA_ROOT_PAGE, trigger.rowid)?;
    }
    // The sequence row of an AUTOINCREMENT table goes with it.
    super::insert::delete_sequence(pager, &entry.name)?;
    // The row of the table goes last.
    delete_row(pager, SCHEMA_ROOT_PAGE, entry.rowid)?;
    pager.change_schema_cookie()
}
