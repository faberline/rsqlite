# Audit of rsqlite@0.2.0 acceptance criteria (#26 to #51)

Method: each criterion was checked on `main` at `0fb4529` by the test files and
test names that cover it, by the reference comparisons (`Twins`, `same`, `sqlite3`)
those files make, by the README text, and by the check runs of the pull request
that closed the issue. The test bodies were not read line by line; a `covered`
row names the evidence, and a `gap` row says what is missing or not found.

Only the `## Acceptance criteria` section of each parent issue is audited there.
For the child issues (#38 to #49, #51) the criteria are the list in each body.
Where the parent issue also asks for something in its `Wanted` list, it is noted as such.

| issue | criterion | status | evidence or reason |
|---|---|---|---|
| #26 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/index.rs` (`the_reference_reads_an_index_of_rsqlite`, `lookups_give_the_reference_rows`, `rsqlite_index_passes_the_integrity_check`); integrity is also checked by `Twins::compare` in `tests/it/write.rs` |
| #26 | `README.md` is correct for the new state | covered | `README.md` "Not supported" index bullet and the paragraph that starts "The library can read an index B-tree" |
| #26 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #26 was found among the 99 closed PRs read; the child PRs #55 (#38), #97 (#40) and #129 (#42) have passing checks, #39 and #41 have no PR found |
| #27 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/join.rs` (`join_on_is_an_inner_join`, `a_left_join_keeps_the_rows_with_no_match`, `the_file_is_still_correct`, `an_aggregate_over_a_join_counts_the_joined_rows`) |
| #27 | `README.md` is correct for the new state | covered | `README.md` "Supported SQL": the joins bullet (`FROM a, b`, `JOIN ... ON`, `LEFT JOIN`) |
| #27 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #27 was found; child #51 (PR #70) has passing checks |
| #28 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/aggregate.rs`, `tests/it/aggregate_distinct.rs`, `tests/it/group_by.rs`, `tests/it/distinct.rs`; the statements are `SELECT` only, so integrity applies where the helper runs it (`group_by.rs`, `distinct.rs`) |
| #28 | `README.md` is correct for the new state | covered | `README.md` "Supported SQL": the aggregate, `GROUP BY`, `HAVING` and `DISTINCT` bullets |
| #28 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #28 was found |
| #29 | differential tests with the reference; `integrity_check` is `ok` | covered | through the children #43 to #47: `tests/it/arith.rs`, `tests/it/pattern.rs`, `tests/it/cast.rs`, `tests/it/function.rs`, `tests/it/params.rs`, `tests/it/check_default.rs` (`Twins`, which compares with the reference and runs `integrity_check`) |
| #29 | `README.md` is correct for the new state | covered | `README.md` function list and the "Not supported" bullet for the other functions and `COLLATE` |
| #29 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #29 was found; child PRs #148 (#47), #50 (#48), #64 (#49) and #93 (#46) have passing checks |
| #30 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/wal_read.rs`, `tests/it/wal_write.rs`, `tests/it/wal_checkpoint.rs` (reference comparisons, and `integrity_check` in each) |
| #30 | `README.md` is correct for the new state | covered | `README.md` paragraph "In WAL mode a commit appends frames" and the `PRAGMA wal_checkpoint` section |
| #30 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #30 was found |
| #31 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/vacuum.rs` (`vacuum_matches_the_reference`, `vacuum_keeps_a_table_with_overflow_rows_and_a_reference_file`); `tests/it/delete_merge.rs` (`a_big_delete_matches_the_reference_and_gives_pages_back`) |
| #31 | `README.md` is correct for the new state | covered | `README.md` "Known differences": a database with auto-vacuum stays read-only, as the spec chose |
| #31 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #31 was found |
| #32 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/journal.rs` (24 reference or `same` comparisons, `integrity_check`); the master-journal case is in the same file (`journal_bytes` with `master`) |
| #32 | `README.md` is correct for the new state | covered | `README.md` line 17 still names the file locks as part of 0.2.0, which is correct while the lock work is open |
| #32 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #54 (the PR that closed #32): check runs `gate`, `test: workspace, coverage`, `lint: fmt, clippy, deny`, all `success` |
| #32 | (Wanted, not an acceptance criterion) reader takes SHARED; POSIX byte-range locks; a test runs `sqlite3` and rsqlite on one file at the same time | gap | `src/storage/file.rs:139-149` uses `try_lock` (`flock`) on the whole file, with no reader lock and no POSIX byte-range lock at 0x40000000; no test in `tests/it/` runs `sqlite3` and rsqlite on one file at the same time |
| #34 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/drop.rs`, `tests/it/alter.rs`, `tests/it/schema_name.rs`, `tests/it/autoincrement.rs` (reference comparisons; integrity through `Twins`) |
| #34 | `README.md` is correct for the new state | covered | `README.md` "ALTER TABLE name RENAME TO" and "ADD [COLUMN]" bullets |
| #34 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #34 was found |
| #35 | differential tests with the reference; `integrity_check` is `ok` | covered | `tests/it/subquery.rs`, `tests/it/compound.rs`, `tests/it/view.rs`, `tests/it/insert_select.rs` |
| #35 | `README.md` is correct for the new state | covered | `README.md` "Supported SQL": the subquery, compound `SELECT` and view bullets |
| #35 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #35 was found |
| #38 | unit test: an index leaf page and an interior page parse and encode back to the same bytes | covered | `src/btree/index_page.rs` (`a_page_survives_a_round_trip`, `a_cell_with_an_overflow_pointer_survives_a_round_trip`) |
| #38 | differential test: a few thousand rows, long text, overflow pages, more than two levels; all index records read in reference order | gap | `tests/it/index.rs:12-16` builds 3000 rows with 300-byte text and compares the reference order; the overflow case is only a unit test (`src/btree/tests_index.rs:45`), and this test text does not show overflow pages or a depth above two |
| #38 | `README.md` is correct for the new state | covered | `README.md` "Not supported" indexes bullet |
| #38 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #55: check runs `gate`, `test: workspace, coverage`, `lint: fmt, clippy, deny`, all `success` |
| #39 | unit test: keys inserted in random order and deleted; the cursor reads the rest in order | covered | `src/btree/tests_index.rs` (`keys_go_in_in_any_order_and_the_cursor_reads_them_in_order`, `keys_go_out_in_a_random_order_and_the_cursor_reads_the_rest`) |
| #39 | differential test: reference `integrity_check` is `ok` and reference `SELECT` through the index gives the expected rows | covered | `tests/it/index.rs` (`rsqlite_changes_keep_the_integrity`, `the_reference_reads_an_index_of_rsqlite`) |
| #39 | `README.md` is correct for the new state | covered | `README.md` paragraph on index changes |
| #39 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #39 was found |
| #40 | differential tests of each result and error; `integrity_check` is `ok` | covered | `tests/it/index.rs` (`index_errors_are_the_same`, `if_not_exists_and_if_exists_are_the_same`, `a_unique_conflict_is_the_same_error`) |
| #40 | the reference reads an index that rsqlite made | covered | `tests/it/index.rs` `the_reference_reads_an_index_of_rsqlite` |
| #40 | `README.md` is correct for the new state (`CREATE INDEX` is out of "Not supported") | covered | `README.md` index paragraph: "`CREATE INDEX` and `DROP INDEX` make and remove an index B-tree" |
| #40 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #97: check runs all `success` |
| #41 | `INSERT`, `DELETE` and `UPDATE` keep each index correct; `UNIQUE` gives the reference error | covered | `tests/it/index.rs` (`update_and_delete_keep_an_automatic_index`, `a_unique_conflict_is_the_same_error`, `a_unique_conflict_of_a_table_key`, `automatic_index_rows_are_the_same`) |
| #41 | differential tests; `integrity_check` is `ok` | covered | `tests/it/index.rs` (`rsqlite_changes_keep_the_integrity`, `the_same_changes_give_the_same_rows`) |
| #41 | `README.md` is correct for the new state | covered | `README.md` "INSERT, DELETE and UPDATE keep each index" paragraph |
| #41 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #41 was found |
| #42 | `SELECT` uses an index for an equality on its first column | covered | `tests/it/index.rs` `a_lookup_reads_few_pages` (page counter) |
| #42 | differential tests with the reference | covered | `tests/it/index.rs` `lookups_give_the_reference_rows`, `an_integer_column_converts_the_probe` |
| #42 | `README.md` is correct for the new state | covered | `README.md` "SELECT on one table uses an index for WHERE col = literal" |
| #42 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #129: check runs all `success` |
| #43 | differential tests of `+ - * / % ||` and bit operators on each value type, with overflow, `-9223372036854775808`, division and shifts; in `WHERE`, `SET` and `VALUES` | covered | `tests/it/arith.rs` (`binary_operators_match_the_reference`, `bit_and_concat_operators_match_the_reference` with shift counts 63, 64, 65, -64, -63, -65, 100, `columns_where_update_and_insert_match_the_reference`) |
| #43 | `integrity_check` is `ok` for each changed file | covered | `Twins::compare` in `tests/it/write.rs` |
| #43 | `README.md` is correct for the new state | covered | `README.md` "Not supported": no "Arithmetic" line |
| #43 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #43 was found |
| #44 | differential tests incl. NULL, `NOT`, `ESCAPE`, non-ASCII, `CAST` of `'12abc'`, `' 3 '`, `'1e3'`, `'0x10'`, a big real, `CASE` without `ELSE` | covered | `tests/it/pattern.rs` (`like_with_escape_matches_the_reference`, `like_and_glob_match_the_reference`, non-ASCII cases), `tests/it/cast.rs` (`cast_matches_the_reference`, `0x10` case), `tests/it/predicate.rs` (`CASE WHEN X THEN 'y' END`) |
| #44 | `README.md` is correct for the new state | covered | `README.md` "Supported SQL": `LIKE` and `GLOB` bullet |
| #44 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #44 was found |
| #45 | differential tests incl. NULL, integer, real, text, blob, non-ASCII, negative or zero `substr` positions and lengths; error messages | covered | `tests/it/function.rs` (`substr_matches_the_reference_for_every_start_and_length`, `errors_match_the_reference`, `new_function_errors_match_the_reference`, non-ASCII cases) |
| #45 | `README.md` is correct for the new state (functions listed) | covered | `README.md` function list in "Supported SQL" |
| #45 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | gap | no PR with a closing line for #45 was found |
| #46 | each value type bound to each parameter form in `SELECT`, `INSERT`, `UPDATE`, `DELETE` and `LIMIT`, compared with the reference | covered | `tests/it/params.rs` (`parameters_in_select_match_constants`, `parameters_in_insert_match_constants`, `parameters_in_update_match_constants`, `parameters_in_delete_match_constants`, `parameters_in_limit_and_offset_match_constants`) |
| #46 | `README.md` is correct for the new state (library API) | covered | `README.md` lines naming `Database::query_with` and `Database::execute_with` |
| #46 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #93: check runs all `success` |
| #47 | differential tests of each result and error for a column default and a `CHECK`, with `INSERT`, `UPDATE` and a refused statement | covered | `tests/it/check_default.rs` (`defaults_that_are_expressions`, `a_column_check`, `a_table_check_and_the_rowid`, `check_and_not_null_and_unique_come_in_the_reference_order`), each through `Twins` |
| #47 | `integrity_check` is `ok` for each changed file | covered | `Twins::compare` in `tests/it/write.rs` |
| #47 | `README.md` is correct for the new state | covered | `README.md` defaults and `CHECK` paragraph ("CHECK constraint failed") |
| #47 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #148: check runs all `success` |
| #48 | differential tests of `+ - * / %` and a sign on each value type, with overflow, `-9223372036854775808`, division and remainder by zero; in `WHERE`, `SET`, `VALUES` | covered | `tests/it/arith.rs` (`binary_operators_match_the_reference`, `the_sign_matches_the_reference`, `precedence_matches_the_reference`, `columns_where_update_and_insert_match_the_reference`); unit tests in `src/exec/arith.rs` (10 tests) |
| #48 | `integrity_check` is `ok` for each changed file | covered | `Twins::compare` in `tests/it/write.rs` |
| #48 | `README.md` is correct for the new state | covered | `README.md` "Not supported": the "Arithmetic" text is removed |
| #48 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #50: check runs all `success` |
| #49 | differential tests of `||`, `&`, `|`, `<<`, `>>`, `~` on each value type, with shifts by a negative count or by 64 or more; in `WHERE`, `SET`, `VALUES` | covered | `tests/it/arith.rs` (`bit_and_concat_operators_match_the_reference` with shift counts 64, 63, 65, -64, -63, -65, 100; `columns_where_update_and_insert_match_the_reference`) |
| #49 | `integrity_check` is `ok` for each changed file | covered | `Twins::compare` in `tests/it/write.rs` |
| #49 | `README.md` is correct for the new state | covered | `README.md` "Not supported": no `||` or bit-operator text remains |
| #49 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #64: check runs all `success` |
| #51 | differential tests: `SELECT x.a FROM t AS x`, `SELECT x.a FROM t x WHERE x.a > 1 ORDER BY x.a`, `SELECT t.a FROM t AS x` gives the reference error | covered | alias tests in `tests/it/join.rs`, `tests/it/select.rs`, `tests/it/subquery.rs`, `tests/it/distinct.rs` (`FROM t AS x`, `x.a`) |
| #51 | `integrity_check` is `ok` for each changed file | covered | the statements are `SELECT` only; the helper runs `integrity_check` where a file changes |
| #51 | `README.md` says `FROM t AS x` works and that a join is still not there | covered | `README.md` "Supported SQL": `FROM t AS x` / `FROM t x` bullet. The "join is still not there" part is superseded by #27 (joins are supported now), so this row is covered for the state at close and no longer true as written |
| #51 | `cargo fmt`, `clippy`, `deny` and `test` pass; line coverage does not go down | covered | PR #70: check runs all `success` |

## Gaps

Gap: #26 cargo fmt, clippy, deny and test pass: no PR with a closing line for #26 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #27 cargo fmt, clippy, deny and test pass: no PR with a closing line for #27 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #28 cargo fmt, clippy, deny and test pass: no PR with a closing line for #28 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #29 cargo fmt, clippy, deny and test pass: no PR with a closing line for #29 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #30 cargo fmt, clippy, deny and test pass: no PR with a closing line for #30 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #31 cargo fmt, clippy, deny and test pass: no PR with a closing line for #31 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #34 cargo fmt, clippy, deny and test pass: no PR with a closing line for #34 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #35 cargo fmt, clippy, deny and test pass: no PR with a closing line for #35 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #38 differential test with overflow pages and more than two index levels: `tests/it/index.rs` uses 300-byte text, and the overflow case is only a unit test. Tracking issue: none yet.
Gap: #39 cargo fmt, clippy, deny and test pass: no PR with a closing line for #39 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #41 cargo fmt, clippy, deny and test pass: no PR with a closing line for #41 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #43 cargo fmt, clippy, deny and test pass: no PR with a closing line for #43 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #44 cargo fmt, clippy, deny and test pass: no PR with a closing line for #44 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #45 cargo fmt, clippy, deny and test pass: no PR with a closing line for #45 among the 99 closed PRs read. Tracking issue: none yet.
Gap: #32 (Wanted, not a criterion) SHARED reader lock, POSIX byte-range locks, and a test with `sqlite3` on one file at the same time are not in `main`; the writer uses `flock`. Tracking issue: none yet.
