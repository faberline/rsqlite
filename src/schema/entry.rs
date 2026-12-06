//! The rows of the schema table, `sqlite_schema`.

use crate::btree::TableCursor;
use crate::error::{Error, Result};
use crate::format::decode_record;
use crate::storage::Pager;
use crate::value::Value;

/// The page of the root of the schema table.
pub const SCHEMA_ROOT_PAGE: u32 = 1;

/// The kind of an object in the schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Table,
    Index,
    View,
    Trigger,
}

/// One row of the schema table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaEntry {
    /// The rowid of the row in the schema table.
    pub rowid: i64,
    /// The column `type`.
    pub kind: ObjectKind,
    /// The column `name`: the name of the object.
    pub name: String,
    /// The column `tbl_name`: the table that the object belongs to.
    pub table_name: String,
    /// The column `rootpage`. It is 0 for a view, a trigger and a virtual
    /// table.
    pub root_page: u32,
    /// The column `sql`. It is `None` for an index that SQLite made
    /// automatically.
    pub sql: Option<String>,
}

fn text(value: &Value, column: &str, rowid: i64) -> Result<String> {
    match value {
        Value::Text(text) => Ok(text.clone()),
        other => Err(Error::Corrupt(format!(
            "schema row {rowid}: the column `{column}` is not text: {other:?}"
        ))),
    }
}

impl SchemaEntry {
    /// Make an entry from the values of one row of the schema table.
    pub fn from_row(rowid: i64, values: &[Value]) -> Result<SchemaEntry> {
        let corrupt = |m: String| Error::Corrupt(format!("schema row {rowid}: {m}"));
        let [kind, name, table_name, root_page, sql] = values else {
            return Err(corrupt(format!(
                "the row has {} columns, and the schema table has 5",
                values.len()
            )));
        };
        let kind = match text(kind, "type", rowid)?.as_str() {
            "table" => ObjectKind::Table,
            "index" => ObjectKind::Index,
            "view" => ObjectKind::View,
            "trigger" => ObjectKind::Trigger,
            other => return Err(corrupt(format!("unknown object type `{other}`"))),
        };
        let root_page = match root_page {
            Value::Null => 0,
            Value::Integer(n) => u32::try_from(*n)
                .map_err(|_| corrupt(format!("the root page {n} is not a page number")))?,
            other => {
                return Err(corrupt(format!(
                    "the root page is not an integer: {other:?}"
                )))
            }
        };
        let sql = match sql {
            Value::Null => None,
            other => Some(text(other, "sql", rowid)?),
        };
        Ok(SchemaEntry {
            rowid,
            kind,
            name: text(name, "name", rowid)?,
            table_name: text(table_name, "tbl_name", rowid)?,
            root_page,
            sql,
        })
    }
}

/// Read all rows of the schema table of a database.
pub fn read_schema(pager: &mut Pager) -> Result<Vec<SchemaEntry>> {
    let mut entries = Vec::new();
    if pager.page_count() == 0 {
        return Ok(entries);
    }
    let encoding = pager.header().text_encoding;
    let mut cursor = TableCursor::new(SCHEMA_ROOT_PAGE);
    while let Some((rowid, payload)) = cursor.next_row(pager)? {
        let values = decode_record(&payload, encoding)?;
        entries.push(SchemaEntry::from_row(rowid, &values)?);
    }
    Ok(entries)
}

/// Find the table with the name `name`. As in SQLite, the upper case and the
/// lower case of the ASCII letters are equal: `Users` finds the table
/// `users`. Other letters must be equal byte for byte.
#[cfg(test)]
pub fn find_table<'a>(entries: &'a [SchemaEntry], name: &str) -> Option<&'a SchemaEntry> {
    entries
        .iter()
        .find(|entry| entry.kind == ObjectKind::Table && entry.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btree::{LeafCell, TablePage};
    use crate::format::{encode_record, Header};
    use crate::storage::MemStorage;

    fn row(kind: &str, name: &str, root: i64) -> Vec<Value> {
        vec![
            Value::Text(kind.into()),
            Value::Text(name.into()),
            Value::Text(name.into()),
            Value::Integer(root),
            Value::Text(format!("CREATE {kind} {name}")),
        ]
    }

    /// A database of one page: the schema table with `rows`.
    fn pager(rows: &[Vec<Value>]) -> Pager {
        let cells = rows
            .iter()
            .enumerate()
            .map(|(i, values)| {
                let payload = encode_record(values);
                LeafCell {
                    rowid: i as i64 + 1,
                    payload_size: payload.len(),
                    local: payload,
                    overflow: 0,
                }
            })
            .collect();
        let mut bytes = TablePage::Leaf(cells).encode(1, 1024, 1024).unwrap();
        bytes[..100].copy_from_slice(&Header::new(1024, 1).to_bytes());
        Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
    }

    #[test]
    fn rows_become_entries() {
        let mut view = row("view", "v", 0);
        view[3] = Value::Null;
        let mut auto = row("index", "sqlite_autoindex_t_1", 3);
        auto[4] = Value::Null;
        let mut pager = pager(&[row("table", "t", 2), auto, view, row("trigger", "g", 0)]);
        let entries = read_schema(&mut pager).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[0],
            SchemaEntry {
                rowid: 1,
                kind: ObjectKind::Table,
                name: "t".into(),
                table_name: "t".into(),
                root_page: 2,
                sql: Some("CREATE table t".into()),
            }
        );
        assert_eq!(
            (entries[1].kind, &entries[1].sql),
            (ObjectKind::Index, &None)
        );
        assert_eq!(
            (entries[2].kind, entries[2].root_page),
            (ObjectKind::View, 0)
        );
        assert_eq!(entries[3].kind, ObjectKind::Trigger);
    }

    #[test]
    fn a_table_is_found_without_regard_to_ascii_case() {
        let mut pager = pager(&[
            row("index", "Users", 3),
            row("table", "Users", 2),
            row("table", "Örtlich", 4),
        ]);
        let entries = read_schema(&mut pager).unwrap();
        for name in ["Users", "users", "USERS"] {
            assert_eq!(find_table(&entries, name).unwrap().root_page, 2);
        }
        assert_eq!(find_table(&entries, "Örtlich").unwrap().root_page, 4);
        // Only the ASCII letters fold.
        assert!(find_table(&entries, "örtlich").is_none());
        assert!(find_table(&entries, "user").is_none());
    }

    #[test]
    fn a_file_with_only_a_header_has_an_empty_schema() {
        let bytes = Header::new(1024, 0).to_bytes().to_vec();
        let mut pager = Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
        assert_eq!(pager.page_count(), 0);
        assert_eq!(read_schema(&mut pager).unwrap(), Vec::new());
    }

    fn error(change: impl Fn(&mut Vec<Value>)) -> String {
        let mut values = row("table", "t", 2);
        change(&mut values);
        read_schema(&mut pager(&[values])).unwrap_err().to_string()
    }

    #[test]
    fn a_row_with_the_wrong_number_of_columns_is_corrupt() {
        assert!(error(|v| v.truncate(4)).contains("the row has 4 columns"));
        assert!(error(|v| v.push(Value::Null)).contains("the row has 6 columns"));
    }

    #[test]
    fn a_row_with_the_wrong_value_types_is_corrupt() {
        assert!(error(|v| v[0] = Value::Integer(1)).contains("column `type` is not text"));
        assert!(error(|v| v[0] = Value::Text("sequence".into())).contains("unknown object type"));
        assert!(error(|v| v[1] = Value::Null).contains("column `name` is not text"));
        assert!(error(|v| v[2] = Value::Blob(vec![1])).contains("column `tbl_name` is not text"));
        assert!(error(|v| v[3] = Value::Text("2".into())).contains("root page is not an integer"));
        assert!(error(|v| v[3] = Value::Integer(-1)).contains("is not a page number"));
        assert!(error(|v| v[3] = Value::Integer(1 << 40)).contains("is not a page number"));
        assert!(error(|v| v[4] = Value::Real(1.0)).contains("column `sql` is not text"));
    }
}
