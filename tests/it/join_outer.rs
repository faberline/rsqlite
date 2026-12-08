//! `RIGHT JOIN` and `FULL JOIN`, compared with the reference program: the
//! rows with no match, NULLs in the join columns, empty tables, joins after
//! an outer join, and the order of the rows.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir};
use std::path::PathBuf;

/// The tables `a`, `b`, `c` and `e` (empty), with NULLs in the join columns
/// and a row of `b` that matches two rows of `a`.
fn outer_db(dir: &TempDir) -> PathBuf {
    let db = dir.file("outer.db");
    let script = "CREATE TABLE a(x, y);\n\
        CREATE TABLE b(x, z);\n\
        CREATE TABLE c(x, w);\n\
        CREATE TABLE e(x);\n\
        INSERT INTO a VALUES (1, 'a1'), (2, 'a2'), (NULL, 'an'), (4, 'a4'), (1, 'a1b');\n\
        INSERT INTO b VALUES (3, 'b3'), (1, 'b1'), (NULL, 'bn'), (2, 'b2'), (1, 'b1b');\n\
        INSERT INTO c VALUES (2, 'c2'), (5, 'c5'), (3, 'c3'), (NULL, 'cn');\n";
    reference::exec(&db, script).unwrap();
    db
}

#[test]
fn a_right_join_keeps_the_right_rows_with_no_match() {
    let dir = TempDir::new("outer-right");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x",
            "SELECT * FROM a RIGHT OUTER JOIN b ON a.x = b.x",
            "SELECT a.y, b.z FROM a RIGHT JOIN b ON a.x = b.x ORDER BY 1",
            "SELECT * FROM a RIGHT JOIN b ON b.x = 1",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x AND b.z = 'b1'",
            "SELECT * FROM a RIGHT JOIN b",
            "SELECT * FROM a RIGHT JOIN b ON 0",
            "SELECT * FROM a RIGHT JOIN b ON NULL",
            "SELECT a.rowid, b.rowid FROM a RIGHT JOIN b ON a.x = b.x",
        ],
    );
}

#[test]
fn a_full_join_keeps_the_rows_with_no_match_of_both_sides() {
    let dir = TempDir::new("outer-full");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a FULL JOIN b ON a.x = b.x",
            "SELECT * FROM a FULL OUTER JOIN b ON a.x = b.x",
            "SELECT * FROM a FULL JOIN c ON 0",
            "SELECT * FROM a FULL JOIN c ON NULL",
            "SELECT * FROM a FULL JOIN c",
            "SELECT * FROM b FULL JOIN b AS d ON b.x = d.x",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x LIMIT 3 OFFSET 4",
            "SELECT DISTINCT a.x FROM a FULL JOIN b ON a.x = b.x",
        ],
    );
}

#[test]
fn where_comes_after_an_outer_join() {
    let dir = TempDir::new("outer-where");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x WHERE a.y IS NOT 'a2'",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x WHERE a.x IS NULL",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x WHERE a.x IS NULL OR b.x IS NULL",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x WHERE b.z > 'b1'",
        ],
    );
}

#[test]
fn an_empty_table_in_an_outer_join() {
    let dir = TempDir::new("outer-empty");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM e RIGHT JOIN b ON e.x = b.x",
            "SELECT * FROM b RIGHT JOIN e ON e.x = b.x",
            "SELECT * FROM a FULL JOIN e ON a.x = e.x",
            "SELECT * FROM e FULL JOIN a ON a.x = e.x",
            "SELECT * FROM e FULL JOIN e AS f ON 1",
            "SELECT count(*) FROM e FULL JOIN e AS f ON 1",
        ],
    );
}

#[test]
fn aggregates_and_groups_over_an_outer_join() {
    let dir = TempDir::new("outer-aggregate");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*), count(a.x), count(b.x) FROM a FULL JOIN b ON a.x = b.x",
            "SELECT b.x, count(a.y) FROM a RIGHT JOIN b ON a.x = b.x GROUP BY b.x",
            "SELECT a.x, group_concat(b.z) FROM a FULL JOIN b ON a.x = b.x GROUP BY a.x",
            "SELECT a.y, b.z FROM a FULL JOIN b ON a.x = b.x ORDER BY b.z DESC, a.y",
        ],
    );
}

#[test]
fn joins_of_three_tables_with_outer_joins() {
    let dir = TempDir::new("outer-three");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x JOIN c ON c.x = b.x",
            "SELECT * FROM a JOIN b ON a.x = b.x RIGHT JOIN c ON c.x = a.x",
            "SELECT * FROM a JOIN b ON a.x = b.x RIGHT JOIN c ON c.x = b.x + 1",
            "SELECT * FROM a LEFT JOIN b ON a.x = b.x RIGHT JOIN c ON c.x = a.x",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x LEFT JOIN c ON c.x = b.x",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x LEFT JOIN c ON c.x = a.x + 1",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x FULL JOIN c ON c.x = a.x",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x RIGHT JOIN c ON c.x = b.x",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x RIGHT JOIN c ON c.x = a.x",
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x FULL JOIN c ON c.x = b.x",
            "SELECT * FROM a, b RIGHT JOIN c ON c.x = b.x WHERE a.x = b.x OR a.x IS NULL",
            "SELECT * FROM a CROSS JOIN b RIGHT JOIN c ON 0",
            "SELECT count(*) FROM a, b RIGHT JOIN c ON 1",
        ],
    );
}

/// Each pair of join kinds over three tables, with each kind of `ON`. The
/// rows are sorted, so that only the set of rows counts.
#[test]
fn each_pair_of_join_kinds() {
    let dir = TempDir::new("outer-pairs");
    let db = outer_db(&dir);
    let kinds = ["JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN", ","];
    let first = ["a.x = b.x", "a.x IS b.x", "a.x < b.x", "b.x = 1"];
    let second = ["c.x = b.x", "c.x = a.x", "c.x IS NULL", "c.x > a.x"];
    let mut queries = Vec::new();
    for one in kinds {
        for two in kinds {
            for (on1, on2) in first.iter().zip(&second) {
                let on1 = if one == "," {
                    String::new()
                } else {
                    format!(" ON {on1}")
                };
                let on2 = if two == "," {
                    String::new()
                } else {
                    format!(" ON {on2}")
                };
                queries.push(format!(
                    "SELECT * FROM a {one} b{on1} {two} c{on2} ORDER BY 1, 2, 3, 4, 5, 6"
                ));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), 100);
}

#[test]
fn outer_joins_of_subqueries_and_views() {
    let dir = TempDir::new("outer-subquery");
    let db = outer_db(&dir);
    reference::exec(&db, "CREATE VIEW v AS SELECT x, w FROM c WHERE x > 2").unwrap();
    same(
        &db,
        &[
            "SELECT * FROM (SELECT * FROM a WHERE x > 1) s RIGHT JOIN b ON s.x = b.x",
            "SELECT * FROM v FULL JOIN b ON v.x = b.x",
            "SELECT * FROM b RIGHT JOIN v ON v.x = b.x",
        ],
    );
}

#[test]
fn an_index_does_not_change_an_outer_join() {
    let dir = TempDir::new("outer-index");
    let db = outer_db(&dir);
    reference::exec(&db, "CREATE INDEX bx ON b(x)").unwrap();
    same(
        &db,
        &[
            "SELECT * FROM a RIGHT JOIN b ON a.x = b.x",
            "SELECT * FROM a FULL JOIN b ON a.x = b.x",
        ],
    );
}

#[test]
fn names_and_errors_of_outer_joins() {
    let dir = TempDir::new("outer-names");
    let db = outer_db(&dir);
    same_names(&db, "SELECT * FROM a RIGHT JOIN b ON a.x = b.x");
    same_names(&db, "SELECT a.x, b.x FROM a FULL JOIN b ON a.x = b.x");
    same_error(&db, "SELECT x FROM a RIGHT JOIN b ON 1");
    same_error(&db, "SELECT * FROM a FULL JOIN nope ON 1");
    same_error(&db, "SELECT * FROM a RIGHT JOIN b ON a.nope = 1");
    same_error(&db, "SELECT * FROM a FULL JOIN b ON");
    same_error(&db, "SELECT * FROM a RIGHT JOIN");
    same_error(&db, "SELECT * FROM a FULL OUTER JOIN b ON a.x =");
}

/// An `ON` that names a source to its right: an inner join puts it in the
/// filter, but an outer join, or a right join in the same `FROM`, refuses it.
#[test]
fn an_on_that_names_a_source_to_its_right() {
    let dir = TempDir::new("outer-on-right");
    let db = outer_db(&dir);
    same(
        &db,
        &[
            "SELECT * FROM a JOIN b ON b.x = c.x JOIN c ON c.x = a.x",
            "SELECT * FROM a JOIN b ON b.x = c.x JOIN c ON 1",
            "SELECT * FROM a JOIN b ON b.x = c.x JOIN c ON 1 WHERE a.y <> 'a2'",
            "SELECT * FROM a JOIN b ON b.x = c.x LEFT JOIN c ON c.x = a.x",
            "SELECT * FROM a LEFT JOIN b ON 1 JOIN c ON c.x = e.x JOIN e ON 1",
            "SELECT * FROM a, b JOIN c ON c.x = a.x",
        ],
    );
    for sql in [
        "SELECT * FROM a LEFT JOIN b ON b.x = c.x JOIN c ON 1",
        "SELECT * FROM a FULL JOIN b ON b.x = c.x JOIN c ON 1",
        "SELECT * FROM a RIGHT JOIN b ON b.x = c.x JOIN c ON 1",
        "SELECT * FROM a JOIN b ON b.x = c.x RIGHT JOIN c ON 1",
        "SELECT * FROM a JOIN b ON b.x = c.x JOIN c ON 1 FULL JOIN e ON 1",
        "SELECT * FROM a RIGHT JOIN b ON 1 JOIN c ON c.x = e.x JOIN e ON 1",
        "SELECT * FROM a JOIN b ON b.x = c.x, c RIGHT JOIN e ON 1",
    ] {
        same_error(&db, sql);
    }
}
