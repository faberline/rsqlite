//! `CREATE TABLE`: a new table B-tree and its row in the schema table.

use super::expr::bind;
use super::table::{columns_of, Table};
use crate::btree::{insert_row, max_rowid, IndexPage, TablePage};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{ColumnDefault, CreateTable};
use crate::storage::Pager;
use crate::value::Value;

/// Run a `CREATE TABLE`.
pub(crate) fn run_create_table(pager: &mut Pager, create: &CreateTable) -> Result<()> {
    let name = &create.name;
    let reserved = name
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_"));
    if reserved {
        let message = format!("object name reserved for internal use: {name}");
        return Err(Error::Sql(message));
    }
    let entries = read_schema(pager)?;
    for entry in entries.iter().filter(|e| e.name.eq_ignore_ascii_case(name)) {
        match entry.kind {
            ObjectKind::Table | ObjectKind::View if create.if_not_exists => return Ok(()),
            ObjectKind::Table => return Err(Error::Sql(format!("table {name} already exists"))),
            ObjectKind::View => return Err(Error::Sql(format!("view {name} already exists"))),
            ObjectKind::Index => {
                let message = format!("there is already an index named {name}");
                return Err(Error::Sql(message));
            }
            // A trigger and a table can have the same name.
            ObjectKind::Trigger => {}
        }
    }
    for (index, column) in create.columns.iter().enumerate() {
        let same = |other: &String| other.eq_ignore_ascii_case(&column.name);
        if create.columns[..index].iter().any(|c| same(&c.name)) {
            let message = format!("duplicate column name: {}", column.name);
            return Err(Error::Sql(message));
        }
    }
    // A default that is an expression may use no column, as in SQLite.
    for column in &create.columns {
        if let ColumnDefault::Computed(expr) = &column.default {
            bind(expr, &[]).map_err(|_| {
                Error::Sql(format!(
                    "default value of column [{}] is not constant",
                    column.name
                ))
            })?;
        }
    }
    // A `CHECK` names only columns of the new table and has no aggregate, as
    // in SQLite. Binding it now refuses a bad one before any page is written:
    // a schema row that does not bind makes the whole database unreadable.
    let shape = Table {
        name: name.clone(),
        root_page: 0,
        columns: columns_of(create),
        rowid_alias: create.rowid_alias,
        autoincrement: create.autoincrement,
        indexes: Vec::new(),
        checks: Vec::new(),
        rowid_conflict: None,
        write_error: None,
        excluded: false,
    };
    for check in &create.checks {
        bind(&check.expr, std::slice::from_ref(&shape))?;
    }
    // rsqlite cannot keep these parts correct in an INSERT, so it does not
    // make a table that has them.
    let limits = create.read_limits.iter().chain(&create.write_limits);
    if let Some(limit) = limits.into_iter().next() {
        return Err(Error::Unsupported(limit.clone()));
    }

    let root = pager.allocate_page()?;
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let empty = TablePage::Leaf(Vec::new()).encode(root, size, usable);
    pager.write_page(root, empty.unwrap_or_default())?;
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("table"),
        text(name),
        text(name),
        Value::Integer(i64::from(root)),
        text(&create.sql),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    // Each `UNIQUE` and `PRIMARY KEY` makes an automatic index: an empty
    // index tree and a schema row without SQL text.
    for (number, _) in create.unique_keys.iter().enumerate() {
        let index_root = pager.allocate_page()?;
        let empty = IndexPage::Leaf(Vec::new()).encode(index_root, size, usable);
        pager.write_page(index_root, empty.unwrap_or_default())?;
        let index_name = format!("sqlite_autoindex_{name}_{}", number + 1);
        let row = [
            text("index"),
            text(&index_name),
            text(name),
            Value::Integer(i64::from(index_root)),
            Value::Null,
        ];
        let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
        insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    }
    // The first AUTOINCREMENT table of the database makes `sqlite_sequence`.
    let has_sequence = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence"));
    if create.autoincrement && !has_sequence {
        make_sequence_table(pager)?;
    }
    pager.change_schema_cookie()
}

/// Make the table `sqlite_sequence(name,seq)`: an empty tree and its schema row.
fn make_sequence_table(pager: &mut Pager) -> Result<()> {
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let root = pager.allocate_page()?;
    let empty = TablePage::Leaf(Vec::new()).encode(root, size, usable);
    pager.write_page(root, empty.unwrap_or_default())?;
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("table"),
        text("sqlite_sequence"),
        text("sqlite_sequence"),
        Value::Integer(i64::from(root)),
        text("CREATE TABLE sqlite_sequence(name,seq)"),
    ];
    let rowid = max_rowid(pager, SCHEMA_ROOT_PAGE)?.map_or(1, |max| max + 1);
    insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row))?;
    Ok(())
}
