# Audit of rsqlite@0.2.0 acceptance criteria (#83 to #159)

Method: each criterion of the 22 closed issues was checked by reading the named test or README line on `main` (commit `5e04975`), and by the CI check runs of the pull request that closed the issue (its merge commit, or its last head when the merge commit has no check run). A child issue shares the criteria of its parent when the body says so. Each gap has a tracking issue.

| issue | criterion | status | evidence or reason |
|---|---|---|---|
| #83 | Differential tests compare each result and error with sqlite3, with NULL, integer, real, text, blob, non-ASCII and negative or zero `substr` positions and lengths | covered | tests/it/function.rs `substr_matches_the_reference_for_every_start_and_length` (starts and lengths from -3 to 100, and NULL), `text_functions_match_the_reference`, `text_function_errors_match_the_reference`, `text_functions_over_columns_match_the_reference`; operands in `text_operands` |
| #83 | README.md is correct for the new state (lists the functions) | covered | README.md:139-141 (upper, lower, substr, substring, trim, ltrim, rtrim, replace, instr) |
| #83 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #128 (merge 2d0db84): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #84 | Differential tests compare each result and error with sqlite3, with NULL, integer, real, text, blob and non-ASCII arguments (hex, quote, round, unicode, char, zeroblob, min and max) | covered | tests/it/function.rs `hex_quote_unicode_zeroblob_match_the_reference`, `round_matches_the_reference`, `char_matches_the_reference`, `min_and_max_with_many_arguments_match_the_reference`, `new_function_errors_match_the_reference` |
| #84 | README.md is correct for the new state (lists the functions) | covered | README.md:139-141 (hex, quote, round, unicode, char, zeroblob, min and max with two or more arguments) |
| #84 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #144 (merge 634dd7b): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #101 | `INSERT`, `DELETE` and `UPDATE` keep each index correct; a UNIQUE index gives the error of the reference | covered | tests/it/index.rs `rsqlite_changes_keep_the_integrity`, `the_same_changes_give_the_same_rows`, `update_and_delete_keep_an_automatic_index`, `a_unique_conflict_is_the_same_error` |
| #101 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/index.rs `rsqlite_changes_keep_the_integrity` and `the_same_changes_give_the_same_rows` run `PRAGMA integrity_check` of the reference on the file that rsqlite changed |
| #101 | README.md is correct for the new state (the read-only rule for a table with an index) | covered | README.md:264-268 (INSERT, DELETE and UPDATE keep each index; a table with an index rsqlite cannot read is read-only) |
| #101 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #117 (merge eb6115c): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #102 | UNIQUE and PRIMARY KEY (not INTEGER PRIMARY KEY) make an automatic index `sqlite_autoindex_<table>_<n>` with a schema row; a UNIQUE conflict gives the reference error | covered | tests/it/index.rs `automatic_index_rows_are_the_same`, `a_unique_conflict_of_a_table_key`, `a_unique_conflict_is_the_same_error` |
| #102 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/index.rs `rsqlite_index_passes_the_integrity_check` (line 20) and `automatic_index_rows_are_the_same` |
| #102 | README.md is correct for the new state (the "Not supported" line for indexes) | covered | README.md:264-268 (the automatic index of each UNIQUE and PRIMARY KEY, `sqlite_autoindex_<table>_<n>`); the indexes line of "Not supported" (README.md:233-234) lists only the index forms still unsupported |
| #102 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #122 (merge 3d14d15): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #107 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/vacuum.rs `vacuum_matches_the_reference`, `the_schema_rows_keep_their_rowids_and_objects`, `a_vacuum_is_idempotent`, `vacuum_keeps_a_table_with_overflow_rows_and_a_reference_file`; the Twins compare runs integrity_check (tests/it/write.rs:63-64) |
| #107 | README.md is correct for the new state | covered | README.md:199-203 (VACUUM: new pages, empty free list, file cut to the pages in use) |
| #107 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #136 (merge aad96f6): advisories, gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #108 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/delete_merge.rs `a_big_delete_matches_the_reference_and_gives_pages_back`, `deletes_in_pieces_match_the_reference`, `deleting_every_row_keeps_the_root_page`; the file is checked with `check` (tests/it/write.rs:19) |
| #108 | README.md is correct for the new state | covered | README.md:289-293 (a DELETE merges two neighbour pages of a table when they fit in one page; the page goes to the free list) |
| #108 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #119 (merge fa23e23): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #109 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/index_merge.rs `a_big_delete_gives_index_pages_back`, `deletes_in_pieces_match_the_reference`, `deleting_every_row_keeps_the_index_root`, `lookups_give_the_reference_rows`; the Twins compare runs integrity_check |
| #109 | README.md is correct for the new state | covered | README.md:289-293 (a DELETE merges two neighbour pages of an index when they fit in one page) |
| #109 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #151 (merge 2d32daa): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #110 | Subqueries in FROM, scalar subqueries, IN (SELECT) and EXISTS: differential tests with sqlite3 | covered | the children #138, #139 and #140 carry the tests: tests/it/subquery.rs `scalar_in_each_position`, `exists_and_not_exists`, `in_and_not_in_a_subquery`, `a_subquery_in_from` |
| #110 | README.md is correct for the new state | covered | README.md:94-111 (scalar subqueries, EXISTS, IN (SELECT ...) and the subquery in FROM, with their limits) |
| #110 | fmt, clippy, deny and test pass; coverage does not go down | gap | no merged pull request names #110 in its title or body; the merged pull requests of the subquery work (#169, #175, #180) name its children #138, #139 and #140. Tracked by #205 |
| #111 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/compound.rs `union_removes_duplicates`, `union_all_keeps_duplicates`, `intersect_keeps_the_common_rows_and_null_equals_null`, `except_keeps_the_left_rows_without_a_match`, `a_chain_of_three_parts_goes_left_to_right`; `the_file_keeps_its_integrity_after_compound_queries` |
| #111 | README.md is correct for the new state | covered | README.md:83-93 (compound SELECT: UNION, UNION ALL, INTERSECT, EXCEPT, ORDER BY and LIMIT of the whole result) |
| #111 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #163 (merge 67c30b6): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #112 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/view.rs `a_view_made_by_rsqlite_is_read_by_both`, `a_view_made_by_the_reference_is_read_by_rsqlite`, `a_view_over_a_view`, `drop_view`, `a_change_of_a_view_is_refused` |
| #112 | README.md is correct for the new state | covered | README.md:181-186 (CREATE VIEW, DROP VIEW and SELECT from a view) |
| #112 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #156 (merge 9edf42d): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #113 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/insert_select.rs `copy_of_a_table`, `column_list`, `insert_from_the_same_table`, `where_order_by_and_limit`, `wrong_column_count`, `an_error_changes_nothing`; the file is checked with `check` |
| #113 | README.md is correct for the new state | covered | README.md:162-166 (INSERT INTO t [(columns)] SELECT ...) |
| #113 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #166 (merge 2031552): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #120 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/group_by.rs `one_group_term_on_each_column`, `two_group_terms`, `null_group_keys_and_mixed_classes`, `an_empty_table`, `group_by_alias_and_column`, `errors_are_the_same`; `integrity_is_ok` (line 11) |
| #120 | README.md is correct for the new state | covered | README.md:74-77 (GROUP BY with one or more terms, one row per group, NULL keys form one group) |
| #120 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #147 (merge 800b81d): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #121 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/group_by.rs `having`, `having_with_alias`, `having_with_min_or_max_only_in_having`, `having_without_group_by`, `having_keeps_no_group` |
| #121 | README.md is correct for the new state | covered | README.md:78-81 (HAVING expr, and the error for a non-aggregate query) |
| #121 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #157 (merge d75ef0f): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #124 | `ALTER TABLE name RENAME TO new_name` parses to `Statement::AlterTable`; every other form gives "unsupported" | covered | src/sql/tests_alter.rs (parse of `ALTER TABLE t RENAME TO u`, line 29, and with `main.t`, line 44); `other_forms_of_alter_table_are_unsupported` (line 48) |
| #124 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #130 (merge d2c0a39): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #125 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/alter.rs `rename_gives_the_schema_rows_of_the_reference`, `rename_errors_are_the_same_as_the_reference`, `a_failed_rename_changes_nothing`, `a_rename_can_be_rolled_back`; the Twins compare runs integrity_check |
| #125 | README.md is correct for the new state | covered | README.md:186-190 (ALTER TABLE name RENAME TO new_name) |
| #125 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #152 at its head c63d25b: gate, test: workspace, coverage, lint: fmt, clippy, deny all success. The merge commit 9c7746d has no check run |
| #126 | `main` before a table name in SELECT, INSERT, UPDATE and DELETE | covered | tests/it/schema_name.rs `main_before_a_table_name_matches_the_reference` (SELECT), `main_before_a_table_name_changes_the_same_rows` (lines 30-32) |
| #126 | `main` before a table name in CREATE TABLE and DROP TABLE | covered | tests/it/schema_name.rs `main_before_a_table_name_changes_the_same_rows` (line 33: `CREATE TABLE main.u`, line 34: `DROP TABLE main.u`) |
| #126 | `main` before a table name in CREATE INDEX ... ON | gap | no test runs CREATE INDEX with the schema name `main`; a search of tests/it for `CREATE INDEX` with `main.` finds none. Tracked by #206 |
| #126 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | the Twins compare of tests/it/schema_name.rs runs integrity_check (tests/it/write.rs:63-64) |
| #126 | README.md is correct for the new state | covered | README.md:214-216 (a table name may start with the schema name `main`, `temp` or `temporary`) |
| #126 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #133 (merge 9420adb): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #127 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/temp_table.rs `create_temp_table_and_read_it_back`, `temp_t_in_each_single_table_statement`, `a_temp_table_hides_a_main_table`, `the_file_has_no_trace_of_the_temp_table` (integrity checked with `check`) |
| #127 | The temp schema lists its objects as the reference does; `temp` before a table name works | covered | tests/it/temp_schema.rs (sqlite_temp_schema and temp.sqlite_schema, with the reference program); README.md:151 and README.md:214-221 |
| #127 | README.md is correct for the new state | covered | README.md:151 (sqlite_temp_schema and sqlite_temp_master) and README.md:216-221 (CREATE TEMP TABLE, temp.t) |
| #127 | fmt, clippy, deny and test pass; coverage does not go down | gap | no merged pull request names #127 in its title or body; the merged temp pull requests (#181 to #184) name #170, #171, #142 and #143. Tracked by #207 |
| #138 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/subquery.rs `scalar_in_each_position`, `no_row_gives_null_and_two_rows_use_the_first`, `exists_and_not_exists`; the file of the Twins test is checked with `check` (tests/it/subquery.rs:34) |
| #138 | README.md is correct for the new state | covered | README.md:94-102 (scalar subqueries and EXISTS) |
| #138 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #169 (merge 985181e): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #139 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/subquery.rs `in_and_not_in_a_subquery`, `in_a_subquery_with_null`, `in_a_subquery_with_order_by_and_limit`, `in_a_subquery_in_insert_select` |
| #139 | README.md is correct for the new state | covered | README.md:105-111 (value [NOT] IN (SELECT ...)) |
| #139 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #175 (merge 7abf0f1): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #140 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/subquery.rs `a_subquery_in_from`, `a_subquery_in_from_in_a_join`, `the_column_names_of_a_subquery_in_from`, `a_subquery_in_from_in_insert_select` |
| #140 | README.md is correct for the new state | covered | README.md:112-116 (a subquery in FROM, with its column names) |
| #140 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #180 (merge aa587d4): advisories, gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #158 | `AUTOINCREMENT` with `sqlite_sequence`: CREATE TABLE, INSERT, DELETE, UPDATE sqlite_sequence and DELETE FROM sqlite_sequence | covered | tests/it/autoincrement.rs `autoincrement_schema_rows_are_the_same`, `delete_of_every_row_keeps_seq`, `sqlite_sequence_can_be_changed` (UPDATE; DELETE FROM sqlite_sequence at lines 99 and 101) |
| #158 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/autoincrement.rs: the Twins compare runs integrity_check (`compare` in 14 tests) |
| #158 | README.md is correct for the new state | covered | README.md:168-174 (AUTOINCREMENT, sqlite_sequence, DELETE does not lower seq) |
| #158 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #172 (merge 231663b): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #159 | `DROP TABLE` and `ALTER TABLE RENAME TO` keep sqlite_sequence right | covered | tests/it/autoincrement.rs `drop_table_of_an_autoincrement_table_works`, `drop_and_create_again_starts_at_one`, `drop_with_two_autoincrement_tables_keeps_the_other_row`; tests/it/alter.rs `rename_of_an_autoincrement_table_works`, `rename_in_a_database_with_two_autoincrement_tables` |
| #159 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | the same tests run the reference program and the Twins compare (integrity_check) |
| #159 | README.md is correct for the new state | covered | README.md:168-174 and README.md:186-190 (the sqlite_sequence row follows a rename) |
| #159 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #178 (merge bbff4e9; title "2/2 of #69", body names the child #159): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |

## Run

- `cargo fmt --all -- --check`: pass.
- This change adds one Markdown file. No Rust file changed. The test results of the main branch are in the rows above.

## Gaps

Gap: #110 "fmt, clippy, deny and test pass": no merged pull request names #110; the merged subquery pull requests name its children. Tracked by #205.
Gap: #126 "`main` before a table name in CREATE INDEX ... ON": no test runs CREATE INDEX with the schema name `main`. Tracked by #206.
Gap: #127 "fmt, clippy, deny and test pass": no merged pull request names #127. Tracked by #207.
