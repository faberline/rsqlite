//! `ALTER TABLE ... RENAME TO`: the schema rows of the table and of its
//! indexes get the new name. The rows keep their rowid and their root page.
//! `ALTER TABLE ... ADD COLUMN`: the column goes at the end of the table, and
//! the schema row of the table gets its text. The old rows are not rewritten.

use super::table::Table;
use crate::btree::{delete_row, insert_row, TableCursor};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{rename_table_in_sql, AddColumn, AlterAction, AlterTable, ColumnDefault};
use crate::storage::Pager;
use crate::value::Value;

/// Run an `ALTER TABLE`.
pub(crate) fn run_alter_table(pager: &mut Pager, alter: &AlterTable) -> Result<()> {
    match &alter.action {
        AlterAction::RenameTo(new_name) => rename(pager, &alter.table, new_name),
        AlterAction::AddColumn(add) => add_column(pager, &alter.table, add),
    }
}

/// Run an `ALTER TABLE ... RENAME TO`. The errors come in the order of the
/// reference: no such table, the new name is taken, the table may not be
/// altered, and the new name is reserved.
fn rename(pager: &mut Pager, old_name: &str, new_name: &str) -> Result<()> {
    let entries = read_schema(pager)?;
    // The schema table is not a row of itself, but it has two names.
    let table = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(old_name));
    if table.is_none() && !is_schema_table(old_name) {
        return Err(Error::Sql(format!("no such table: {old_name}")));
    }
    // A trigger does not hold a name against a table, as in the reference.
    let taken = entries
        .iter()
        .any(|e| e.kind != ObjectKind::Trigger && e.name.eq_ignore_ascii_case(new_name));
    if taken || is_schema_table(new_name) {
        return Err(Error::Sql(format!(
            "there is already another table or index with this name: {new_name}"
        )));
    }
    let Some(table) = table else {
        return Err(Error::Sql("table sqlite_master may not be altered".into()));
    };
    if is_internal(&table.name) {
        return Err(Error::Sql(format!(
            "table {} may not be altered",
            table.name
        )));
    }
    if is_internal(new_name) {
        return Err(Error::Sql(format!(
            "object name reserved for internal use: {new_name}"
        )));
    }
    // rsqlite does not rewrite the text of a view or a trigger, and it does
    // not keep the sequence of an AUTOINCREMENT table.
    if entries
        .iter()
        .any(|e| matches!(e.kind, ObjectKind::View | ObjectKind::Trigger))
    {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with a view or a trigger".into(),
        ));
    }
    if entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence"))
    {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with AUTOINCREMENT".into(),
        ));
    }

    // All the new rows are made before the first write, so an error leaves
    // the schema as it was.
    let indexes = entries
        .iter()
        .filter(|e| e.kind == ObjectKind::Index && e.table_name.eq_ignore_ascii_case(&table.name));
    let changed = std::iter::once(table)
        .chain(indexes)
        .map(|entry| renamed(entry, &table.name, new_name))
        .collect::<Result<Vec<_>>>()?;
    for row in &changed {
        let values = encode_record(&schema_values(row));
        delete_row(pager, SCHEMA_ROOT_PAGE, row.rowid)?;
        insert_row(pager, SCHEMA_ROOT_PAGE, row.rowid, &values)?;
    }
    pager.change_schema_cookie()
}

/// Run an `ALTER TABLE ... ADD COLUMN`. The checks come in the order of the
/// reference, and all of them run before the first write, so an error leaves
/// the schema as it was.
fn add_column(pager: &mut Pager, table_name: &str, add: &AddColumn) -> Result<()> {
    let entries = read_schema(pager)?;
    if is_schema_table(table_name) {
        return Err(Error::Sql("table sqlite_master may not be altered".into()));
    }
    let Some(table) = entries
        .iter()
        .find(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(table_name))
    else {
        if entries
            .iter()
            .any(|e| e.kind == ObjectKind::View && e.name.eq_ignore_ascii_case(table_name))
        {
            return Err(Error::Sql("Cannot add a column to a view".into()));
        }
        return Err(Error::Sql(format!("no such table: {table_name}")));
    };
    if is_internal(&table.name) {
        return Err(Error::Sql(format!(
            "table {} may not be altered",
            table.name
        )));
    }
    if Table::find(&entries, table_name)?
        .column_index(&add.column.name)
        .is_some()
    {
        return Err(Error::Sql(format!(
            "duplicate column name: {}",
            add.column.name
        )));
    }
    if add.primary_key {
        return Err(Error::Sql("Cannot add a PRIMARY KEY column".into()));
    }
    if add.unique {
        return Err(Error::Sql("Cannot add a UNIQUE column".into()));
    }
    // The reference refuses these two defaults only when the table has a row.
    // On an empty table the statement succeeds.
    let refused = match &add.column.default {
        ColumnDefault::Value(Value::Null) if add.column.not_null => {
            Some("Cannot add a NOT NULL column with default value NULL")
        }
        ColumnDefault::Value(_) => None,
        ColumnDefault::Expression | ColumnDefault::Computed(_) => {
            Some("Cannot add a column with non-constant default")
        }
    };
    if let Some(message) = refused {
        if has_rows(pager, table.root_page)? {
            return Err(Error::Sql(message.into()));
        }
    }

    // The text of the column goes before the last `)` of the table text, as
    // SQLite writes it. `Table::find` has refused the tables whose text ends
    // in another way.
    // `Table::find` has parsed the text, so it is a `CREATE TABLE` text and
    // it has a `)`.
    let sql = table.sql.as_deref().unwrap_or_default();
    let close = sql.rfind(')').unwrap_or(sql.len());
    let mut row = table.clone();
    row.sql = Some(format!("{}, {}{}", &sql[..close], add.text, &sql[close..]));
    let values = encode_record(&schema_values(&row));
    delete_row(pager, SCHEMA_ROOT_PAGE, row.rowid)?;
    insert_row(pager, SCHEMA_ROOT_PAGE, row.rowid, &values)?;
    pager.change_schema_cookie()
}

/// Whether the table with the root page `root` has a row.
fn has_rows(pager: &mut Pager, root: u32) -> Result<bool> {
    Ok(TableCursor::new(root).next_row(pager)?.is_some())
}

/// The schema row of `entry` after the table `old` is renamed to `new`.
fn renamed(entry: &SchemaEntry, old: &str, new: &str) -> Result<SchemaEntry> {
    let mut row = entry.clone();
    row.table_name = new.to_string();
    if entry.kind == ObjectKind::Table {
        row.name = new.to_string();
    } else if entry.sql.is_none() {
        // An automatic index is named after its table: `sqlite_autoindex_<table>_<n>`.
        if let Some(number) = entry.name.strip_prefix(&format!("sqlite_autoindex_{old}_")) {
            row.name = format!("sqlite_autoindex_{new}_{number}");
        }
    }
    if let Some(sql) = &entry.sql {
        row.sql = Some(rename_table_in_sql(sql, old, new)?);
    }
    Ok(row)
}

/// The five values of a schema row of a table or an index.
fn schema_values(row: &SchemaEntry) -> [Value; 5] {
    let kind = if row.kind == ObjectKind::Table {
        "table"
    } else {
        "index"
    };
    let sql = match &row.sql {
        Some(sql) => Value::Text(sql.clone()),
        None => Value::Null,
    };
    [
        Value::Text(kind.into()),
        Value::Text(row.name.clone()),
        Value::Text(row.table_name.clone()),
        Value::Integer(i64::from(row.root_page)),
        sql,
    ]
}

/// The names of the schema table, which the reference reports under both.
fn is_schema_table(name: &str) -> bool {
    name.eq_ignore_ascii_case("sqlite_schema") || name.eq_ignore_ascii_case("sqlite_master")
}

/// The names that the reference keeps for itself: `sqlite_` and then anything.
fn is_internal(name: &str) -> bool {
    name.as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sqlite_"))
}
