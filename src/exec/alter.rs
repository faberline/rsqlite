//! `ALTER TABLE ... RENAME TO`: the schema rows of the table and of its
//! indexes get the new name. No page of the table or of an index changes.

use crate::btree::{delete_row, insert_row};
use crate::error::{Error, Result};
use crate::format::encode_record;
use crate::schema::{find_table, read_schema, ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{rename_table_in_sql, AlterAction, AlterTable};
use crate::storage::Pager;
use crate::value::Value;

/// The schema table, which the reference finds under either of its names.
fn is_schema_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("sqlite_schema") || name.eq_ignore_ascii_case("sqlite_master")
}

/// Run an `ALTER TABLE ... RENAME TO`. The checks come in the order of the
/// reference: the table, the new name, the schema tables, the reserved names.
pub(crate) fn run_alter_table(pager: &mut Pager, alter: &AlterTable) -> Result<()> {
    let AlterAction::RenameTo(new_name) = &alter.action;
    let old = &alter.table;
    let entries = read_schema(pager)?;
    if find_table(&entries, old).is_none() && !is_schema_name(old) {
        return Err(Error::Sql(format!("no such table: {old}")));
    }
    // The new name may not be a table, an index or a view, nor a schema name.
    let taken = is_schema_name(new_name)
        || entries
            .iter()
            .any(|e| e.kind != ObjectKind::Trigger && e.name.eq_ignore_ascii_case(new_name));
    if taken {
        return Err(Error::Sql(format!(
            "there is already another table or index with this name: {new_name}"
        )));
    }
    if old.to_ascii_lowercase().starts_with("sqlite_") {
        let shown = if is_schema_name(old) {
            "sqlite_master"
        } else {
            old
        };
        return Err(Error::Sql(format!("table {shown} may not be altered")));
    }
    if new_name.to_ascii_lowercase().starts_with("sqlite_") {
        return Err(Error::Sql(format!(
            "object name reserved for internal use: {new_name}"
        )));
    }
    // rsqlite does not rewrite the SQL text of a view or of a trigger, and it
    // does not rewrite the `sqlite_sequence` rows of an AUTOINCREMENT table.
    let has_view_or_trigger = entries
        .iter()
        .any(|e| matches!(e.kind, ObjectKind::View | ObjectKind::Trigger));
    if has_view_or_trigger {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with a view or a trigger".into(),
        ));
    }
    let has_sequence = entries
        .iter()
        .any(|e| e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case("sqlite_sequence"));
    if has_sequence {
        return Err(Error::Unsupported(
            "ALTER TABLE RENAME TO in a database with AUTOINCREMENT".into(),
        ));
    }
    // The new rows, each with the rowid of the row that it replaces.
    let mut rows = Vec::new();
    let targets = entries.iter().filter(|e| {
        (e.kind == ObjectKind::Table && e.name.eq_ignore_ascii_case(old))
            || (e.kind == ObjectKind::Index && e.table_name.eq_ignore_ascii_case(old))
    });
    for entry in targets {
        rows.push((entry.rowid, renamed_row(entry, old, new_name)?));
    }
    for (rowid, values) in rows {
        delete_row(pager, SCHEMA_ROOT_PAGE, rowid)?;
        insert_row(pager, SCHEMA_ROOT_PAGE, rowid, &encode_record(&values))?;
    }
    pager.change_schema_cookie()
}

/// The values of the schema row of `entry` after the table `old` is renamed
/// to `new`.
fn renamed_row(entry: &SchemaEntry, old: &str, new: &str) -> Result<Vec<Value>> {
    let text = |s: &str| Value::Text(s.to_string());
    let is_table = entry.kind == ObjectKind::Table;
    let name = if is_table {
        new.to_string()
    } else {
        // An automatic index keeps its number: `sqlite_autoindex_<table>_<n>`.
        let prefix = format!("sqlite_autoindex_{old}_");
        match entry.name.get(..prefix.len()) {
            Some(head) if entry.sql.is_none() && head.eq_ignore_ascii_case(&prefix) => {
                format!("sqlite_autoindex_{new}_{}", &entry.name[prefix.len()..])
            }
            _ => entry.name.clone(),
        }
    };
    let sql = match &entry.sql {
        Some(sql) => text(&rename_table_in_sql(sql, old, new)?),
        None => Value::Null,
    };
    Ok(vec![
        text(if is_table { "table" } else { "index" }),
        text(&name),
        text(new),
        Value::Integer(i64::from(entry.root_page)),
        sql,
    ])
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::db::Database;
    use crate::value::Value;

    /// A database file that a test removes at the end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let path = std::env::temp_dir()
                .join(format!("rsqlite-alter-{}-{name}.db", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("db-journal"));
        }
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    /// The table `Foo` with a `UNIQUE` column (an automatic index), an index
    /// `i` on `Foo`, a table `"x y"` and two rows.
    fn setup(db: &mut Database) {
        db.query(
            "CREATE TABLE Foo(a INTEGER PRIMARY KEY, b UNIQUE);
             INSERT INTO Foo VALUES (1, 'x'), (2, 'y');
             CREATE INDEX i ON Foo(b);
             CREATE TABLE \"x y\"(c);",
        )
        .unwrap();
    }

    fn schema(db: &mut Database) -> Vec<Vec<Value>> {
        db.query(
            "SELECT rowid, type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid",
        )
        .unwrap()
        .rows
    }

    #[test]
    fn rename_gives_the_table_and_its_indexes_the_new_name() {
        let scratch = Scratch::new("rename");
        let mut db = Database::open(&scratch.0).unwrap();
        setup(&mut db);
        let before = schema(&mut db);
        db.query("ALTER TABLE Foo RENAME TO Bar").unwrap();
        let after = schema(&mut db);
        assert_eq!(after.len(), before.len());
        // The rowid and the root page of each row do not change.
        for (old, new) in before.iter().zip(&after) {
            assert_eq!(old[0], new[0]);
            assert_eq!(old[4], new[4]);
        }
        assert_eq!(after[0][1..4], [text("table"), text("Bar"), text("Bar")]);
        assert_eq!(
            after[0][5],
            text("CREATE TABLE \"Bar\"(a INTEGER PRIMARY KEY, b UNIQUE)")
        );
        assert_eq!(
            after[1][1..4],
            [text("index"), text("sqlite_autoindex_Bar_1"), text("Bar")]
        );
        assert_eq!(after[1][5], Value::Null);
        assert_eq!(after[2][1..4], [text("index"), text("i"), text("Bar")]);
        assert_eq!(after[2][5], text("CREATE INDEX i ON \"Bar\"(b)"));
        let rows = db.query("SELECT a, b FROM Bar ORDER BY a").unwrap().rows;
        assert_eq!(
            rows,
            vec![
                vec![Value::Integer(1), text("x")],
                vec![Value::Integer(2), text("y")]
            ]
        );
    }

    #[test]
    fn the_old_name_is_gone_and_a_quoted_name_is_kept() {
        let scratch = Scratch::new("old-name");
        let mut db = Database::open(&scratch.0).unwrap();
        setup(&mut db);
        db.query("ALTER TABLE \"x y\" RENAME TO z").unwrap();
        db.query("ALTER TABLE Foo RENAME TO \"q\"\"r\"").unwrap();
        let error = db.query("SELECT * FROM Foo").unwrap_err();
        assert_eq!(error.to_string(), "no such table: Foo");
        let rows = db.query("SELECT count(*) FROM \"q\"\"r\"").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(2)]]);
        assert!(db.query("SELECT * FROM z").is_ok());
    }

    #[test]
    fn rename_errors_are_refused_and_change_nothing() {
        let scratch = Scratch::new("errors");
        let mut db = Database::open(&scratch.0).unwrap();
        setup(&mut db);
        let before = schema(&mut db);
        let cases = [
            ("ALTER TABLE nope RENAME TO q", "no such table: nope"),
            (
                "ALTER TABLE Foo RENAME TO \"x y\"",
                "there is already another table or index with this name: x y",
            ),
            (
                "ALTER TABLE Foo RENAME TO i",
                "there is already another table or index with this name: i",
            ),
            (
                "ALTER TABLE Foo RENAME TO foo",
                "there is already another table or index with this name: foo",
            ),
            (
                "ALTER TABLE Foo RENAME TO sqlite_x",
                "object name reserved for internal use: sqlite_x",
            ),
            (
                "ALTER TABLE sqlite_schema RENAME TO q",
                "table sqlite_master may not be altered",
            ),
            (
                "ALTER TABLE sqlite_master RENAME TO q",
                "table sqlite_master may not be altered",
            ),
            // The reference checks the new name before the schema table.
            (
                "ALTER TABLE sqlite_master RENAME TO Foo",
                "there is already another table or index with this name: Foo",
            ),
            (
                "ALTER TABLE Foo RENAME TO sqlite_master",
                "there is already another table or index with this name: sqlite_master",
            ),
            (
                "ALTER TABLE Foo RENAME TO sqlite_schema",
                "there is already another table or index with this name: sqlite_schema",
            ),
            (
                "ALTER TABLE sqlite_nope RENAME TO q",
                "no such table: sqlite_nope",
            ),
        ];
        for (sql, message) in cases {
            let error = db.query(sql).unwrap_err();
            assert_eq!(error.to_string(), message, "{sql}");
        }
        assert_eq!(schema(&mut db), before);
    }

    #[test]
    fn a_rename_can_be_rolled_back() {
        let scratch = Scratch::new("rollback");
        let mut db = Database::open(&scratch.0).unwrap();
        setup(&mut db);
        db.query("BEGIN").unwrap();
        db.query("ALTER TABLE Foo RENAME TO Bar").unwrap();
        let rows = db.query("SELECT count(*) FROM Bar").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(2)]]);
        db.query("ROLLBACK").unwrap();
        let rows = db.query("SELECT count(*) FROM Foo").unwrap().rows;
        assert_eq!(rows, vec![vec![Value::Integer(2)]]);
        let error = db.query("SELECT count(*) FROM Bar").unwrap_err();
        assert_eq!(error.to_string(), "no such table: Bar");
    }
}
