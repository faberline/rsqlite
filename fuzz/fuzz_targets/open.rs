//! The bytes of a database file go to the reader: the schema, each table,
//! some keys of each index and, when the schema has no trigger and no view, the writer.
//! The target does not read a view and does not change a file that has a view
//! or a trigger: the SQL of such a file can run without end. A view that
//! reads the view before it many times takes a time that is a power of the
//! length of the chain. The stack is safe now, because the executor limits
//! the levels of views and triggers, so such a file gives an error or a long
//! run, and not a stack overflow.
//! A statement gives rows or an error, and both are a correct result. A
//! panic, a stack overflow, a run over the memory limit and a run without
//! end are faults.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rsqlite::{Database, MemStorage, Value};

/// The most tables, and the most values for each column, that one input
/// reads. The limits keep the run time of one input small.
const MAX_TABLES: usize = 8;
const MAX_VALUES: usize = 3;

fuzz_target!(|data: &[u8]| {
    let Ok(mut db) = Database::from_storage(Box::new(MemStorage::new(data.to_vec()))) else {
        return;
    };
    let Ok(schema) = db.query("SELECT type, name, tbl_name FROM sqlite_schema") else {
        return;
    };
    let text = |v: &Value| match v {
        Value::Text(t) => t.clone(),
        _ => String::new(),
    };
    let mut tables = Vec::new();
    let mut indexed = Vec::new();
    let mut can_write = true;
    for row in &schema.rows {
        match text(&row[0]).as_str() {
            "table" => tables.push(text(&row[1])),
            "index" => indexed.push(text(&row[2])),
            "trigger" | "view" => can_write = false,
            _ => {}
        }
    }
    tables.truncate(MAX_TABLES);
    for table in &tables {
        let name = quote(table);
        let _ = db.query(&format!("SELECT count(*) FROM {name}"));
        let Ok(rows) = db.query(&format!("SELECT * FROM {name}")) else {
            continue;
        };
        if !indexed.contains(table) {
            continue;
        }
        // A WHERE on an indexed column reads the index.
        for (at, column) in rows.columns.iter().enumerate() {
            for row in rows.rows.iter().take(MAX_VALUES) {
                if let Some(literal) = literal(&row[at]) {
                    let sql = format!("SELECT * FROM {name} WHERE {} = {literal}", quote(column));
                    let _ = db.query(&sql);
                }
            }
        }
    }
    if !can_write {
        return;
    }
    for table in &tables {
        let name = quote(table);
        let _ = db.query(&format!("INSERT INTO {name} DEFAULT VALUES"));
        let _ = db.query(&format!("UPDATE {name} SET rowid = rowid + 1"));
        let _ = db.query(&format!("DELETE FROM {name} WHERE rowid % 2 = 0"));
        let _ = db.query(&format!("DELETE FROM {name}"));
    }
    let _ = db.query("CREATE TABLE fuzz_new (a INTEGER, b TEXT)");
    let _ = db.query("INSERT INTO fuzz_new VALUES (1, 'x'), (2, 'y')");
    let _ = db.query("DROP TABLE fuzz_new");
    let _ = db.query("VACUUM");
    for table in &tables {
        let name = quote(table);
        let _ = db.query(&format!("SELECT count(*) FROM {name}"));
        let _ = db.query(&format!("DROP TABLE {name}"));
    }
});

/// A name as a quoted SQL name.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A value as SQL text. A real that is not a finite number has none.
fn literal(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Integer(i) => Some(i.to_string()),
        Value::Real(r) if r.is_finite() => Some(format!("{r:?}")),
        Value::Real(_) => None,
        Value::Text(t) => Some(format!("'{}'", t.replace('\'', "''"))),
        Value::Blob(b) => Some(format!(
            "x'{}'",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        )),
    }
}
