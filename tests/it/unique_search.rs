//! A `UNIQUE` index is searched for the rows that conflict with a new row.
//! Each test has tables with many rows, so the index has many pages, and
//! compares rsqlite with the reference program on the same statements.

use crate::write::Twins;

/// The rows `1..=n` of a recursive query, to put in a statement.
fn rows(n: u32, select: &str) -> String {
    format!(
        "WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < {n}) {select}"
    )
}

/// Tables with a `UNIQUE` index of each kind of value, 3,000 rows each.
fn setup() -> String {
    let fill = |sql: &str| rows(3000, sql);
    [
        // No affinity: an integer, a real, a text and a blob stay as they are.
        "CREATE TABLE n(id INTEGER PRIMARY KEY, a UNIQUE, b)".to_string(),
        fill("INSERT INTO n SELECT i, i, 'x' FROM q WHERE i % 5 = 0"),
        fill("INSERT INTO n SELECT i, i + 0.5, 'y' FROM q WHERE i % 5 = 1"),
        fill("INSERT INTO n SELECT i, printf('%d', i), 'z' FROM q WHERE i % 5 = 2"),
        fill("INSERT INTO n SELECT i, cast('b' || i AS blob), 'w' FROM q WHERE i % 5 = 3"),
        fill("INSERT INTO n SELECT i, NULL, 'v' FROM q WHERE i % 5 = 4"),
        // Text affinity and integer affinity convert the new value.
        "CREATE TABLE tx(id INTEGER PRIMARY KEY, a TEXT UNIQUE)".to_string(),
        fill("INSERT INTO tx SELECT i, i FROM q"),
        "CREATE TABLE nu(id INTEGER PRIMARY KEY, a INTEGER UNIQUE)".to_string(),
        fill("INSERT INTO nu SELECT i, i * 2 FROM q"),
        // Keys of two columns, many rows with the same first value.
        "CREATE TABLE two(id INTEGER PRIMARY KEY, a, b, UNIQUE(a, b))".to_string(),
        fill("INSERT INTO two SELECT i, i % 3, i / 3 FROM q"),
        // Long keys with overflow pages.
        "CREATE TABLE lg(id INTEGER PRIMARY KEY, a UNIQUE)".to_string(),
        fill("INSERT INTO lg SELECT i, printf('%05d', i) || replace(hex(zeroblob(3000)), '0', 'k') FROM q WHERE i <= 400"),
        // Two indexes with their own actions, and a rowid.
        "CREATE TABLE ac(id INTEGER PRIMARY KEY, a UNIQUE ON CONFLICT IGNORE, \
         b UNIQUE ON CONFLICT REPLACE, c)"
            .to_string(),
        fill("INSERT INTO ac SELECT i, i, i + 10000, 'c' FROM q"),
        // Two indexes of one column, made one after the other.
        "CREATE TABLE dup(id INTEGER PRIMARY KEY, a UNIQUE, b)".to_string(),
        "CREATE UNIQUE INDEX dup_a2 ON dup(a)".to_string(),
        fill("INSERT INTO dup SELECT i, i, i FROM q"),
        // Many NULLs, across many leaf pages: they never conflict.
        "CREATE TABLE nl(id INTEGER PRIMARY KEY, a UNIQUE, b)".to_string(),
        fill("INSERT INTO nl SELECT i, NULL, i FROM q"),
    ]
    .join(";\n")
        + ";"
}

/// Run each statement on both files, and compare the files at the end.
fn run(name: &str, statements: &[&str], tables: &[&str]) {
    let twins = Twins::new(name, &setup());
    for sql in statements {
        twins.step(sql);
    }
    twins.compare(tables);
}

#[test]
fn equal_numbers_of_each_kind_conflict() {
    run(
        "unique-search-numbers",
        &[
            // The integer 5 is in the index: the real 5.0 is equal to it.
            "INSERT INTO n VALUES (9001, 5.0, 'r')",
            "INSERT INTO n VALUES (9002, 5, 'r')",
            // 6.5 is stored as a real: the integer is not equal.
            "INSERT INTO n VALUES (9003, 6.5, 'r')",
            "INSERT INTO n VALUES (9004, 6, 'r')",
            // The text '7' is a text: a number is not equal to it.
            "INSERT INTO n VALUES (9005, 7, 'r')",
            "INSERT INTO n VALUES (9006, '7', 'r')",
            "INSERT INTO n VALUES (9007, '07', 'r')",
            // Large integers and reals that are close.
            "INSERT INTO n VALUES (9008, 9007199254740993, 'r')",
            "INSERT INTO n VALUES (9009, 9007199254740992.0, 'r')",
            "INSERT INTO n VALUES (9010, 9007199254740992, 'r')",
            "INSERT INTO n VALUES (9011, -0.0, 'r')",
            "INSERT INTO n VALUES (9012, 0, 'r')",
            "INSERT INTO n VALUES (9013, 0.0, 'r')",
            "INSERT INTO n VALUES (9014, 1e999, 'r')",
            "INSERT INTO n VALUES (9015, 1e999, 'r')",
        ],
        &["n"],
    );
}

#[test]
fn texts_and_blobs_conflict_by_their_bytes() {
    run(
        "unique-search-text",
        &[
            "INSERT INTO n VALUES (9001, '3', 'r')",
            "INSERT INTO n VALUES (9002, '12', 'r')",
            "INSERT INTO n VALUES (9003, '12 ', 'r')",
            "INSERT INTO n VALUES (9004, '012', 'r')",
            "INSERT INTO n VALUES (9005, '12.0', 'r')",
            // The row 3 has the blob 'b3'.
            "INSERT INTO n VALUES (9006, x'6233', 'r')",
            "INSERT INTO n VALUES (9007, x'62333', 'r')",
            "INSERT INTO n VALUES (9008, x'623334', 'r')",
            "INSERT INTO n VALUES (9009, cast('b8' AS blob), 'r')",
            "INSERT INTO n VALUES (9010, 'b13', 'r')",
            "INSERT INTO n VALUES (9011, 'b18', 'r')",
            "INSERT INTO n VALUES (9012, 'b18', 'r')",
            // The text affinity gives '12' for 12, the integer affinity gives 24.
            "INSERT INTO tx VALUES (9001, 12)",
            "INSERT INTO tx VALUES (9002, 12.0)",
            "INSERT INTO tx VALUES (9003, ' 12')",
            "INSERT INTO nu VALUES (9001, '24')",
            "INSERT INTO nu VALUES (9002, 24.0)",
            "INSERT INTO nu VALUES (9003, ' 26 ')",
            "INSERT INTO nu VALUES (9004, 27.5)",
            "INSERT INTO nu VALUES (9005, 27.5)",
            "INSERT INTO nu VALUES (9006, 'abc')",
            "INSERT INTO nu VALUES (9007, 'abc')",
        ],
        &["n", "tx", "nu"],
    );
}

#[test]
fn a_null_never_conflicts() {
    run(
        "unique-search-null",
        &[
            "INSERT INTO nl VALUES (9001, NULL, 1)",
            "INSERT INTO nl VALUES (9002, NULL, 2)",
            "INSERT INTO nl VALUES (9003, 1, 3)",
            "INSERT INTO nl VALUES (9004, 1, 4)",
            "INSERT INTO n VALUES (9001, NULL, 'r')",
            "INSERT OR REPLACE INTO n VALUES (9002, NULL, 'r')",
            "INSERT INTO two VALUES (9001, NULL, NULL)",
            "INSERT INTO two VALUES (9002, NULL, NULL)",
            "INSERT INTO two VALUES (9003, 1, NULL)",
            "INSERT INTO two VALUES (9004, 1, NULL)",
            "UPDATE nl SET a = NULL WHERE id < 100",
            "UPDATE nl SET a = id WHERE id > 100",
            "UPDATE nl SET a = 7",
        ],
        &["nl", "n", "two"],
    );
}

#[test]
fn keys_of_many_columns_and_long_keys_conflict() {
    run(
        "unique-search-wide",
        &[
            // The row i has (i % 3, i / 3): (1, 5) is the row 16.
            "INSERT INTO two VALUES (9001, 1, 5)",
            "INSERT INTO two VALUES (9002, 1, 5.0)",
            "INSERT INTO two VALUES (9003, 1, 1000000)",
            "INSERT INTO two VALUES (9004, 7, 5)",
            "INSERT INTO two VALUES (9005, 1.0, 5)",
            "INSERT INTO two VALUES (9006, '1', 5)",
            "INSERT OR REPLACE INTO two VALUES (9007, 2, 7)",
            "INSERT OR IGNORE INTO two VALUES (9008, 0, 7)",
            // A key that is larger than a page: its end is in overflow pages.
            "INSERT INTO lg SELECT 9001, '00005' || replace(hex(zeroblob(3000)), '0', 'k')",
            "INSERT INTO lg SELECT 9002, '00005' || replace(hex(zeroblob(3000)), '0', 'j')",
            "INSERT INTO lg SELECT 9003, '00005' || replace(hex(zeroblob(2999)), '0', 'k')",
            "INSERT INTO lg SELECT 9004, '00401' || replace(hex(zeroblob(3000)), '0', 'k')",
            "INSERT OR REPLACE INTO lg SELECT 9005, '00006' || replace(hex(zeroblob(3000)), '0', 'k')",
        ],
        &["two", "lg"],
    );
}

#[test]
fn the_five_actions_handle_a_conflict() {
    for (index, action) in ["ABORT", "FAIL", "IGNORE", "REPLACE", "ROLLBACK"]
        .into_iter()
        .enumerate()
    {
        let name = format!("unique-search-{action}");
        run(
            &name,
            &[
                // One row of the statement conflicts in the middle.
                &format!(
                    "INSERT OR {action} INTO n VALUES (9001, 20001, 'a'), (9002, 10, 'b'), (9003, 20002, 'c')"
                ),
                &format!("INSERT OR {action} INTO n VALUES (9004, 5, 'd')"),
                &format!("INSERT OR {action} INTO nu VALUES (9005, 100), (9006, 100)"),
                &format!("INSERT OR {action} INTO two VALUES (9007, 0, 3), (9008, 0, 3)"),
                &format!("REPLACE INTO ac VALUES ({}, 1, 10001, 'q')", 9100 + index),
                &format!("UPDATE OR {action} nu SET a = 10 WHERE id > 2990"),
                &format!("UPDATE OR {action} nu SET a = a - 2 WHERE id > 1"),
            ],
            &["n", "nu", "two", "ac"],
        );
    }
}

#[test]
fn two_indexes_with_their_own_actions() {
    run(
        "unique-search-actions",
        &[
            // The value of `a` conflicts and its action is IGNORE.
            "INSERT INTO ac VALUES (9001, 5, 20000, 'r')",
            // The value of `b` conflicts and its action is REPLACE.
            "INSERT INTO ac VALUES (9002, 20000, 10007, 'r')",
            // Both conflict: the index made last is checked first.
            "INSERT INTO ac VALUES (9003, 9, 10010, 'r')",
            "INSERT INTO ac VALUES (9004, 11, 10009, 'r')",
            "INSERT OR REPLACE INTO ac VALUES (9005, 12, 10020, 'r')",
            "INSERT OR ABORT INTO ac VALUES (9006, 30, 20031, 'r')",
            "INSERT OR FAIL INTO ac VALUES (9007, 40, 20041, 'r')",
            "INSERT OR IGNORE INTO ac VALUES (9008, 50, 10051, 'r')",
            // The rowid, and two indexes of one column.
            "INSERT INTO ac VALUES (60, 20001, 20001, 'r')",
            "INSERT OR REPLACE INTO ac VALUES (61, 20002, 10062, 'r')",
            "INSERT INTO dup VALUES (9001, 4, 4)",
            "INSERT OR REPLACE INTO dup VALUES (9002, 5, 5)",
            "INSERT OR IGNORE INTO dup VALUES (9003, 6, 6)",
            "INSERT INTO dup VALUES (9004, 3001, 3001)",
        ],
        &["ac", "dup"],
    );
}

#[test]
fn an_update_that_moves_a_value_along_many_rows() {
    run(
        "unique-search-update",
        &[
            // Each row takes the value of its next row: the first row meets
            // a conflict in rowid order.
            "UPDATE nu SET a = a + 2",
            // Each row takes the value that the row before it left.
            "UPDATE nu SET a = a - 2",
            "UPDATE OR REPLACE nu SET a = a + 2",
            "UPDATE OR IGNORE nu SET a = a + 2 WHERE id > 100",
            "UPDATE nu SET a = a + 10000 WHERE id % 2 = 0",
            "UPDATE nu SET a = id * 2 WHERE id % 2 = 0",
            "UPDATE OR FAIL nu SET a = 4 WHERE id > 5",
            "UPDATE dup SET a = a - 1, b = b + 1",
            "UPDATE dup SET a = a + 5000 WHERE id < 10",
            "UPDATE two SET a = 5, b = 5 WHERE id > 100",
            "UPDATE OR REPLACE two SET a = 5, b = 5 WHERE id > 100",
        ],
        &["nu", "dup", "two"],
    );
}

#[test]
fn an_upsert_finds_its_conflict_in_the_index() {
    run(
        "unique-search-upsert",
        &[
            "INSERT INTO nu VALUES (9001, 10) ON CONFLICT(a) DO UPDATE SET id = id + 20000",
            "INSERT INTO nu VALUES (9002, 11) ON CONFLICT(a) DO NOTHING",
            "INSERT INTO nu VALUES (9003, 12) ON CONFLICT(id) DO NOTHING",
            "INSERT INTO nu VALUES (3, 12), (9004, 14), (9005, 15) ON CONFLICT DO NOTHING",
            "INSERT INTO two VALUES (9006, 1, 5) ON CONFLICT(a, b) DO UPDATE SET id = excluded.id",
            "INSERT INTO two VALUES (9007, 1, 5) ON CONFLICT(a) DO NOTHING",
            "INSERT INTO ac VALUES (9008, 7, 10008, 'u') ON CONFLICT(b) DO UPDATE SET c = 'up'",
            "INSERT INTO ac VALUES (9009, 7, 10009, 'u') ON CONFLICT(a) DO UPDATE SET c = 'up2'",
        ],
        &["nu", "two", "ac"],
    );
}
