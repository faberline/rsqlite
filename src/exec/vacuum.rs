//! `VACUUM`: write the database again without free pages.

use crate::btree::{insert_index_key, insert_row, IndexCursor, IndexPage, TableCursor, TablePage};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{read_schema, ObjectKind, SCHEMA_ROOT_PAGE};
use crate::sql::{parse_statement, Statement};
use crate::storage::Pager;
use crate::value::Value;

use super::table::Table;

/// The rows or the keys of one object, read before the file changes.
#[derive(Default)]
struct Saved {
    rows: Vec<(i64, Vec<u8>)>,
    keys: Vec<Vec<Value>>,
}

/// Run a `VACUUM`. Every table and index gets new pages, in the order of the
/// schema table. The whole database is in memory during the rebuild.
pub(crate) fn run_vacuum(pager: &mut Pager) -> Result<()> {
    let entries = read_schema(pager)?;
    if entries.is_empty() {
        return Ok(());
    }
    for entry in &entries {
        match entry.kind {
            ObjectKind::Table => {
                Table::find(&entries, &entry.name)?;
            }
            ObjectKind::Index => {
                if let Some(text) = &entry.sql {
                    match parse_statement(text, 0) {
                        Ok(Some((Statement::CreateIndex(_), _))) => {}
                        _ => {
                            let message = "an index that rsqlite cannot rebuild".to_string();
                            return Err(Error::Unsupported(message));
                        }
                    }
                }
            }
            ObjectKind::View | ObjectKind::Trigger => {}
        }
    }

    // Read everything first: after the restart, the page numbers mean new pages.
    let mut saved = Vec::with_capacity(entries.len());
    for entry in &entries {
        let mut data = Saved::default();
        match entry.kind {
            ObjectKind::Table => {
                let mut cursor = TableCursor::new(entry.root_page);
                while let Some((rowid, payload)) = cursor.next_row(pager)? {
                    data.rows.push((rowid, payload));
                }
            }
            ObjectKind::Index => {
                let mut cursor = IndexCursor::new(entry.root_page);
                while let Some((mut key, rowid)) = cursor.next_entry(pager)? {
                    key.push(Value::Integer(rowid));
                    data.keys.push(key);
                }
            }
            ObjectKind::View | ObjectKind::Trigger => {}
        }
        saved.push(data);
    }

    pager.restart_pages()?;
    let (size, usable) = (pager.header().page_size as usize, pager.usable_size());
    let empty = TablePage::Leaf(Vec::new()).encode(SCHEMA_ROOT_PAGE, size, usable);
    pager.write_page(SCHEMA_ROOT_PAGE, empty.unwrap_or_default())?;

    for (entry, data) in entries.iter().zip(saved) {
        let root = match entry.kind {
            ObjectKind::Table => {
                let root = pager.allocate_page()?;
                let empty = TablePage::Leaf(Vec::new()).encode(root, size, usable);
                pager.write_page(root, empty.unwrap_or_default())?;
                for (rowid, payload) in &data.rows {
                    insert_row(pager, root, *rowid, payload)?;
                }
                root
            }
            ObjectKind::Index => {
                let root = pager.allocate_page()?;
                let empty = IndexPage::Leaf(Vec::new()).encode(root, size, usable);
                pager.write_page(root, empty.unwrap_or_default())?;
                for key in &data.keys {
                    insert_index_key(pager, root, key)?;
                }
                root
            }
            ObjectKind::View | ObjectKind::Trigger => 0,
        };
        let kind = match entry.kind {
            ObjectKind::Table => "table",
            ObjectKind::Index => "index",
            ObjectKind::View => "view",
            ObjectKind::Trigger => "trigger",
        };
        let text = |text: &str| Value::Text(text.to_string());
        let row = [
            text(kind),
            text(&entry.name),
            text(&entry.table_name),
            Value::Integer(i64::from(root)),
            entry.sql.clone().map_or(Value::Null, Value::Text),
        ];
        insert_row(pager, SCHEMA_ROOT_PAGE, entry.rowid, &encode_record(&row))?;
    }
    pager.change_schema_cookie()
}
