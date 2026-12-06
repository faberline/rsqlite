//! A schema row of a virtual table, made by rsqlite.

use crate::btree::{insert_row, max_rowid};
use crate::format::encode_record;
use crate::reference::{self, TempDir};
use crate::schema::SCHEMA_ROOT_PAGE;
use crate::storage::Pager;
use crate::{Database, Error, Value};

#[test]
fn a_select_on_a_virtual_table_is_unsupported() {
    let dir = TempDir::new("select-virtual");
    let db = dir.file("v.db");
    reference::exec(&db, "CREATE TABLE plain(a);").unwrap();
    // A virtual table is a schema row with root page 0. The reference build
    // has no virtual-table module and its shell refuses a write to the
    // schema, so rsqlite writes the row.
    let mut pager = Pager::open(&db).unwrap();
    let text = |text: &str| Value::Text(text.to_string());
    let row = [
        text("table"),
        text("vt"),
        text("vt"),
        Value::Integer(0),
        text("CREATE VIRTUAL TABLE vt USING fts5(a)"),
    ];
    let rowid = max_rowid(&mut pager, SCHEMA_ROOT_PAGE)
        .unwrap()
        .map_or(1, |max| max + 1);
    assert!(insert_row(&mut pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&row)).unwrap());
    pager.commit().unwrap();
    drop(pager);
    let mut database = Database::open(&db).unwrap();
    let error = database.query("SELECT * FROM vt").unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
    assert_eq!(error.to_string(), "unsupported: a virtual table");
    assert!(database
        .query("SELECT * FROM plain")
        .unwrap()
        .rows
        .is_empty());
}
