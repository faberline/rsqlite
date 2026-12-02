//! `GROUP BY` and `HAVING` in a `SELECT`, compared with the reference program. The queries
//! change no file, so the integrity check reads the file that the reference
//! program made.

use crate::differential::{same, same_all, same_error, same_names};
use crate::reference::{self, TempDir, Val};
use crate::select::kinds_db;

const COLUMNS: [&str; 6] = ["i", "r", "t", "b", "n", "x"];

fn integrity_is_ok(db: &std::path::Path) {
    assert_eq!(
        reference::query(db, "PRAGMA integrity_check").unwrap(),
        [[Val::Text("ok".into())]]
    );
}

#[test]
fn one_group_term_on_each_column() {
    let dir = TempDir::new("group-by-one-term");
    let db = kinds_db(&dir);
    let mut queries: Vec<String> = COLUMNS
        .iter()
        .map(|c| format!("SELECT {c}, count(*), sum(i), min(id), max(id) FROM kinds GROUP BY {c}"))
        .collect();
    queries.push("SELECT b, id, min(id), max(id) FROM kinds GROUP BY b".into());
    queries.push("SELECT b, id, max(id), min(id) FROM kinds GROUP BY b".into());
    same_all(&db, &queries);
    integrity_is_ok(&db);
}

#[test]
fn two_group_terms() {
    let dir = TempDir::new("group-by-two-terms");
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
    let dir = TempDir::new("group-by-null-keys");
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
fn order_by_with_an_aggregate() {
    let dir = TempDir::new("group-by-order");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY count(*) DESC, t",
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY 2, 1",
            "SELECT t, sum(i) FROM kinds GROUP BY t ORDER BY sum(i)",
            "SELECT t, count(*) FROM kinds GROUP BY t ORDER BY count(*), t LIMIT 2 OFFSET 1",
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
fn a_bare_column_without_group_by_reads_the_first_row() {
    let dir = TempDir::new("group-by-bare-first");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) FROM kinds",
            "SELECT id, count(*) FROM kinds",
            "SELECT t, sum(i) FROM kinds",
            "SELECT t, count(*) FROM kinds WHERE id > 3",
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
        "SELECT a FROM empty GROUP BY 3",
        "SELECT a FROM empty GROUP BY nope",
        "SELECT a FROM empty GROUP BY count(*)",
        "SELECT a FROM empty GROUP BY 0",
        "SELECT a, count(*) FROM empty GROUP BY 2",
        "SELECT count(*) + 1 FROM empty GROUP BY 1",
        "SELECT CASE WHEN 0 THEN 1 ELSE count(*) END FROM empty GROUP BY 1",
        "SELECT a FROM empty HAVING a",
        "SELECT a FROM empty GROUP BY a HAVING nope",
    ] {
        same_error(&db, sql);
    }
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
            "SELECT t FROM kinds GROUP BY t HAVING max(i) > 1",
            "SELECT t FROM kinds GROUP BY t HAVING count(*) > 1 ORDER BY count(*) DESC, t",
            "SELECT i, count(*) FROM kinds GROUP BY i HAVING i + 0 > 1",
        ],
    );
    integrity_is_ok(&db);
}

#[test]
fn having_with_an_alias() {
    let dir = TempDir::new("group-by-having-alias");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, count(*) AS c FROM kinds GROUP BY t HAVING c > 1",
            "SELECT t AS k, count(*) FROM kinds GROUP BY k HAVING k IS NOT NULL",
            "SELECT i AS t, count(*) AS c FROM kinds GROUP BY t HAVING c > 1 AND t IS NOT NULL",
            "SELECT count(*) AS c FROM kinds HAVING c > 1",
        ],
    );
}

#[test]
fn having_with_min_or_max_only_in_having() {
    let dir = TempDir::new("group-by-having-minmax");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t, id FROM kinds GROUP BY t HAVING min(id) > 3",
            "SELECT t, id FROM kinds GROUP BY t HAVING max(id) > 3",
            "SELECT t, i FROM kinds GROUP BY t HAVING max(i) IS NOT NULL",
        ],
    );
}

#[test]
fn having_without_group_by() {
    let dir = TempDir::new("group-by-having-whole");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT count(*) FROM kinds HAVING count(*) > 1",
            "SELECT count(*) FROM kinds HAVING count(*) > 100",
            "SELECT sum(i) FROM kinds HAVING 1",
            "SELECT count(*) FROM empty HAVING count(*) = 0",
            "SELECT count(*) FROM empty HAVING count(*) > 0",
        ],
    );
    integrity_is_ok(&db);
}

#[test]
fn having_keeps_no_group() {
    let dir = TempDir::new("group-by-having-none");
    let db = kinds_db(&dir);
    same(
        &db,
        &[
            "SELECT t FROM kinds GROUP BY t HAVING 0",
            "SELECT t FROM kinds GROUP BY t HAVING NULL",
            "SELECT a FROM empty GROUP BY a HAVING count(*) > 0",
        ],
    );
}

#[test]
fn having_names_of_the_columns() {
    let dir = TempDir::new("group-by-having-names");
    let db = kinds_db(&dir);
    same_names(
        &db,
        "SELECT t, count(*) AS c FROM kinds GROUP BY t HAVING c > 1",
    );
}
