//! `GROUP BY` and `HAVING` in a `SELECT`, compared with the reference program.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use crate::select::kinds_db;

#[test]
fn one_group_term_on_each_column() {
    let dir = TempDir::new("group-by-columns");
    let db = kinds_db(&dir);
    let queries: Vec<String> = ["i", "r", "t", "b", "n", "x"]
        .iter()
        .map(|c| format!("SELECT {c}, count(*), sum(i), min(id), max(id) FROM kinds GROUP BY {c}"))
        .collect();
    same_all(&db, &queries);
    assert_eq!(
        reference::query(&db, "PRAGMA integrity_check;").unwrap(),
        vec![vec![Val::Text("ok".into())]]
    );
}

#[test]
fn bare_column_follows_the_last_min_or_max() {
    let dir = TempDir::new("group-by-extremes");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT b, id, min(id), max(id) FROM kinds GROUP BY b",
            "SELECT b, id, max(id), min(id) FROM kinds GROUP BY b",
            "SELECT b, id, min(id), max(id), sum(i) FROM kinds GROUP BY b",
            "SELECT b, id, max(id), min(id) FROM kinds WHERE b = 5",
        ],
    );
}

#[test]
fn two_group_terms() {
    let dir = TempDir::new("group-by-two");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, i, count(*) FROM kinds GROUP BY t, i",
            "SELECT t, i, count(*) FROM kinds GROUP BY i, t",
            "SELECT t, i, count(*) FROM kinds GROUP BY i, t, x",
        ],
    );
}

#[test]
fn null_group_keys_and_mixed_classes() {
    let dir = TempDir::new("group-by-null");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT x, count(*) FROM kinds GROUP BY x",
            "SELECT n, count(*) FROM kinds GROUP BY n",
        ],
    );
}

#[test]
fn having() {
    let dir = TempDir::new("group-by-having");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) FROM kinds GROUP BY t HAVING count(*) > 2",
            "SELECT t FROM kinds GROUP BY t HAVING sum(i) IS NULL",
            "SELECT t, count(*) FROM kinds GROUP BY t HAVING t IS NOT NULL AND count(*) = 1",
            "SELECT t FROM kinds GROUP BY t HAVING min(id) < 5",
            "SELECT t FROM kinds GROUP BY t HAVING max(id) > 3",
        ],
    );
}

#[test]
fn order_by_with_an_aggregate() {
    let dir = TempDir::new("group-by-order");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY count(*) DESC, t",
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY 2, 1",
            "SELECT t, sum(i) FROM kinds GROUP BY t ORDER BY sum(i)",
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY count(*) DESC, t LIMIT 2 OFFSET 1",
        ],
    );
}

#[test]
fn where_before_grouping() {
    let dir = TempDir::new("group-by-where");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) FROM kinds WHERE id > 5 GROUP BY t",
            "SELECT t, count(*) FROM kinds WHERE i IS NOT NULL GROUP BY t",
        ],
    );
}

#[test]
fn an_empty_table() {
    let dir = TempDir::new("group-by-empty");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT a, count(*) FROM empty GROUP BY a",
            "SELECT count(*) FROM empty",
            "SELECT a FROM empty GROUP BY a HAVING count(*) > 0",
        ],
    );
}

#[test]
fn group_by_alias_and_column() {
    let dir = TempDir::new("group-by-alias");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t AS k, count(*) FROM kinds GROUP BY k",
            "SELECT t AS k, count(*) FROM kinds GROUP BY 1",
            "SELECT i AS t, count(*) FROM kinds GROUP BY t",
            "SELECT t, count(*) AS c FROM kinds GROUP BY t HAVING c > 1",
        ],
    );
}

#[test]
fn bare_columns_and_distinct() {
    let dir = TempDir::new("group-by-bare");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, i, min(id) FROM kinds GROUP BY t",
            "SELECT DISTINCT count(*) FROM kinds GROUP BY t",
            "SELECT t, count(*) FROM kinds GROUP BY t, 1",
        ],
    );
}

#[test]
fn a_join_with_group_by() {
    let dir = TempDir::new("group-by-join");
    let db = kinds_db(&dir);
    same(
        &db,
        &["SELECT x.t, count(*) FROM kinds x JOIN kinds y ON x.id = y.id GROUP BY x.t"],
    );
}

#[test]
fn names_of_the_columns() {
    let dir = TempDir::new("group-by-names");
    let db = kinds_db(&dir);
    same_names(&db, "SELECT t, count(*) FROM kinds GROUP BY t");
}

#[test]
fn errors_are_the_same() {
    let dir = TempDir::new("group-by-errors");
    let db = kinds_db(&dir);
    for sql in [
        "SELECT a FROM empty HAVING a",
        "SELECT a FROM empty GROUP BY 3",
        "SELECT a FROM empty GROUP BY nope",
        "SELECT a FROM empty GROUP BY count(*)",
        "SELECT a FROM empty GROUP BY 0",
    ] {
        same_error(&db, sql);
    }
}
