//! The public API of the library: `src/lib.rs` exports only the twelve items
//! of the `public` list of the decision in #188.

const LIB: &str = include_str!("../../src/lib.rs");

const PUBLIC: [&str; 12] = [
    "Database",
    "Error",
    "FileStorage",
    "MemStorage",
    "QueryResult",
    "REFERENCE_VERSION_NUMBER",
    "Result",
    "Storage",
    "Value",
    "display_value",
    "has_sqlite3_magic",
    "run_cli",
];

/// The names that one `pub use` statement exports. `statement` is the whole
/// statement, from `pub use` to `;`.
fn exported_names(statement: &str) -> Vec<String> {
    let body = statement
        .trim()
        .trim_start_matches("pub use ")
        .trim_end_matches(';')
        .trim();
    let names: Vec<&str> = match (body.find('{'), body.rfind('}')) {
        (Some(open), Some(close)) => body[open + 1..close]
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .collect(),
        _ => vec![body.rsplit("::").next().unwrap_or(body)],
    };
    names
        .into_iter()
        .map(|item| item.rsplit(" as ").next().unwrap_or(item).to_string())
        .collect()
}

#[test]
fn lib_rs_exports_only_the_public_items() {
    let mut exported = Vec::new();
    let mut statement = String::new();
    let mut in_use = false;
    for line in LIB.lines() {
        if line.starts_with("pub use ") {
            in_use = true;
        }
        if in_use {
            statement.push_str(line.trim());
            statement.push(' ');
            if line.contains(';') {
                exported.extend(exported_names(&statement));
                statement.clear();
                in_use = false;
            }
        }
    }
    exported.sort();
    let mut expected: Vec<String> = PUBLIC.iter().map(|name| name.to_string()).collect();
    expected.sort();
    assert_eq!(exported, expected);
}

use rsqlite::{
    display_value, has_sqlite3_magic, run_cli, Database, Error, FileStorage, MemStorage,
    QueryResult, Result, Storage, Value, REFERENCE_VERSION_NUMBER,
};

#[test]
fn the_twelve_public_items_resolve() {
    let _ = std::any::type_name::<Database>();
    let _ = std::any::type_name::<Error>();
    let _ = std::any::type_name::<FileStorage>();
    let _ = std::any::type_name::<MemStorage>();
    let _ = std::any::type_name::<QueryResult>();
    let _ = std::any::type_name::<Value>();
    let _ = std::any::type_name::<dyn Storage>();
    let _: Result<()> = Ok(());
    let _ = REFERENCE_VERSION_NUMBER;
    let _ = &display_value;
    let _ = &has_sqlite3_magic;
    let _ = &run_cli;
}
