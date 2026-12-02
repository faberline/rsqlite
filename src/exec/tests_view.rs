//! Tests of the rows of a view that a schema row cannot give.

use super::view::view_rows;
use crate::error::Error;
use crate::format::Header;
use crate::schema::{ObjectKind, SchemaEntry};
use crate::storage::{MemStorage, Pager};

/// A database of only a header: an empty schema.
fn empty_pager() -> Pager {
    let bytes = Header::new(1024, 0).to_bytes().to_vec();
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

fn view(sql: Option<&str>) -> SchemaEntry {
    SchemaEntry {
        rowid: 1,
        kind: ObjectKind::View,
        name: "v".into(),
        table_name: "v".into(),
        root_page: 0,
        sql: sql.map(String::from),
    }
}

#[test]
fn a_view_without_a_create_view_statement_is_corrupt() {
    let mut pager = empty_pager();
    for sql in [None, Some("SELECT 1")] {
        let error = view_rows(&mut pager, &view(sql), &mut Vec::new()).unwrap_err();
        assert!(
            matches!(&error, Error::Corrupt(m) if m == "the view v has no CREATE VIEW statement"),
            "{sql:?}: {error:?}"
        );
    }
}
