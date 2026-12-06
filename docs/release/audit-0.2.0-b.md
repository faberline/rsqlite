# Audit of rsqlite@0.2.0 acceptance criteria (#52 to #82)

Method: each criterion of the 22 closed issues was checked by reading the named test or README line on `main` (commit `5e04975`), and by the CI check runs of the pull request that closed the issue (its merge commit, or its last head when the merge commit has no check run). Each gap has a tracking issue.

| issue | criterion | status | evidence or reason |
|---|---|---|---|
| #52 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/join.rs `a_comma_list_is_a_cross_join`, `join_on_is_an_inner_join`, `three_tables`, `a_self_join` (`same` runs the reference program); `the_file_is_still_correct` checks integrity |
| #52 | README.md is correct for the new state | covered | README.md:58-62 names cross and inner joins, by nested loops |
| #52 | Column names with a table name resolve; an ambiguous name gives its error | covered | tests/it/join.rs `result_column_names`, `an_error_text_is_the_text_of_the_reference`; src/exec/expr.rs:296-298 (`ambiguous column name`), src/exec/expr.rs `ambiguous_and_qualified_names` |
| #52 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #77 (merge 6b48773): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #53 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/join.rs `a_left_join_keeps_the_rows_with_no_match`, `where_after_a_left_join`, `the_on_condition_of_a_left_join_is_not_the_where_condition`, `three_tables_with_left_joins`; `the_file_is_still_correct` checks integrity |
| #53 | README.md is correct for the new state | covered | README.md:58-61 names LEFT JOIN; README.md:247-248 names the forms that are not supported (RIGHT, FULL, NATURAL, JOIN ... USING) |
| #53 | `FROM a, b`, `JOIN ... ON`, `LEFT JOIN` and `FROM t AS x` work | covered | tests/it/join.rs `a_comma_list_is_a_cross_join`, `join_on_is_an_inner_join`, `a_left_join_keeps_the_rows_with_no_match`, `a_self_join` (line 78: `FROM t AS x, t AS y`) |
| #53 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #100 (merge 4a0c5cd): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #56 | Differential tests compare each result with sqlite3 | covered | tests/it/aggregate.rs `each_function_on_each_class`, `an_expression_of_aggregates`, `the_names_of_the_aggregate_columns` (`same`); the statements change no file, so the integrity item does not apply |
| #56 | README.md is correct for the new state | covered | README.md:67-68 names count, sum, total, avg, min and max |
| #56 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #76 (merge a4245ad): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #57 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/aggregate_distinct.rs `each_function_on_each_class` (group_concat with and without a separator), `expressions_and_several_calls`, `errors_match_the_reference`, `the_file_stays_ok` |
| #57 | README.md is correct for the new state | covered | README.md:67-69 names group_concat and DISTINCT before the argument |
| #57 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #99 (merge 7301cbe): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #58 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/group_by.rs `one_group_term_on_each_column`, `two_group_terms`, `null_group_keys_and_mixed_classes`, `having`, `having_with_alias`; `integrity_is_ok` |
| #58 | README.md is correct for the new state | covered | README.md:74-80 names GROUP BY and HAVING |
| #58 | fmt, clippy, deny and test pass; coverage does not go down | covered | changed: desk decision (comment on #201, 2026-12-05). #58 was split; its children #120 and #121 closed through merged PRs #147 (merge 800b81d) and #157 (merge d75ef0f). CI check runs of their heads: gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #59 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/distinct.rs `distinct_drops_equal_rows_of_each_kind`, `distinct_with_order_by_limit_and_offset`, `distinct_with_many_rows`, `distinct_over_a_join` (reference program, integrity) |
| #59 | README.md is correct for the new state | gap | README.md has no line for `SELECT DISTINCT`: neither the Supported SQL list nor the Not supported list names it; README.md:69-70 is only for aggregate calls. Tracked by #202 |
| #59 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #86 (merge f7f5a77): advisories, gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #60 | Differential tests compare each result with sqlite3; the file is unchanged after the read | covered | tests/it/wal_read.rs `the_newest_version_of_a_page_wins`, `a_bigger_table_that_uses_many_pages`, `the_reference_reads_the_same_pair_after_rsqlite`; `a_read_never_changes_the_files` (line 133) |
| #60 | README.md is correct for the new state | covered | README.md:255-257 (in WAL mode rsqlite reads the newest committed version of each page from the WAL file) |
| #60 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #104 (merge d19a21f): advisories, gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #61 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/wal_write.rs `each_statement_is_read_by_the_reference`, `a_rollback_and_a_transaction`, `a_big_transaction`, `rsqlite_reads_its_own_wal_after_a_reopen`; integrity checks in the same file |
| #61 | README.md is correct for the new state | covered | README.md:255-257 (a commit appends frames to the -wal file and does not change the database file) |
| #61 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #123 (merge 3fe64cc): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #62 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/pragma_journal.rs `reading_the_mode`, `switch_a_new_database_to_wal`, `switch_an_existing_database_to_wal_and_write`, `switch_back_to_delete_when_the_wal_is_empty`, `leaving_wal_with_frames_is_an_error` (reference program) |
| #62 | README.md is correct for the new state | covered | README.md:33-37 (`PRAGMA journal_mode`, the other modes give "unsupported") |
| #62 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #145 (merge 461c065): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #63 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/wal_checkpoint.rs `wal_checkpoint_modes`, `wal_checkpoint_rows`, `the_database_file_alone_has_the_rows_after_a_checkpoint`, `a_database_not_in_wal_mode_gives_minus_one` |
| #63 | README.md is correct for the new state | covered | README.md:38-44 (`PRAGMA wal_checkpoint` and its modes) |
| #63 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #150 (merge 02b7c4f): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #65 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/drop.rs `drop_table_matches_the_reference`, `drop_table_errors_match_the_reference`, `drop_table_in_a_file_with_a_trigger_matches`; the Twins compare in tests/it/write.rs:63-64 runs integrity_check |
| #65 | The pages of the dropped table go to the list of free pages | covered | tests/it/drop.rs `the_freed_pages_are_in_the_free_list`, `a_new_table_uses_a_free_page` |
| #65 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #106 (merge c456020): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #66 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/alter.rs `rename_gives_the_schema_rows_of_the_reference`, `rename_errors_are_the_same_as_the_reference`, `a_reference_to_the_table_inside_its_own_text_is_renamed`; the Twins compare runs integrity_check |
| #66 | README.md is correct for the new state | covered | README.md:186-189 (ALTER TABLE name RENAME TO) |
| #66 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #152 at its head c63d25b: gate, test: workspace, coverage, lint: fmt, clippy, deny all success. The merge commit 9c7746d has no check run |
| #67 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/alter.rs `add_column_without_default`, `add_column_with_defaults`, `new_and_old_rows`, `add_column_errors_are_the_same_as_the_reference`; the Twins compare runs integrity_check |
| #67 | README.md is correct for the new state | covered | README.md:191-196 (ALTER TABLE name ADD [COLUMN]) |
| #67 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #161 (merge 782169f): advisories, gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #68 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/schema_name.rs `main_before_a_table_name_matches_the_reference`, `main_before_a_table_name_changes_the_same_rows` (Twins compare runs integrity_check); tests/it/temp_table.rs `temp_t_in_each_single_table_statement` |
| #68 | README.md is correct for the new state | covered | README.md:214-219 (schema names main, temp and temporary; temp.t names the temp table) |
| #68 | fmt, clippy, deny and test pass; coverage does not go down | covered | #68 was split; CI of the pull requests of its children: PR #133 (#126, merge 9420adb), PR #181 (#170, merge 65780be), PR #182 (#171, merge 50a684c), PR #183 (#142, merge 4567bdf) and PR #184 (#143, merge 0547e35): gate, test: workspace, coverage, lint: fmt, clippy, deny all success on each merge commit (changed: desk decision https://github.com/faberline/rsqlite/issues/203, comment of 2026-12-05 07:35 UTC). Newest green `ci` run of `main`: 47567083330 |
| #69 | Differential tests compare each result with sqlite3; integrity_check is ok for each changed file | covered | tests/it/autoincrement.rs `autoincrement_schema_rows_are_the_same`, `rowids_never_go_back`, `an_explicit_rowid_raises_seq_and_a_small_one_does_not`, `delete_of_every_row_keeps_seq`; the Twins compare runs integrity_check |
| #69 | README.md is correct for the new state | covered | README.md:168-174 (AUTOINCREMENT and sqlite_sequence) |
| #69 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #178 (merge bbff4e9; title "2/2 of #69", body names the child #159): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #72 | Unit test: random-order inserts (some with overflow payloads), read back in key order, a key in the tree gives false | covered | src/btree/tests_index.rs `keys_go_in_in_any_order_and_the_cursor_reads_them_in_order` (MemStorage, SIZE 512, every 40th key uses overflow payloads), `an_entry_that_is_in_the_tree_gives_false_and_changes_nothing` |
| #72 | Differential test: sqlite3 integrity_check is ok and SELECT INDEXED BY gives the rows | covered | tests/it/btree.rs `index_keys_that_rsqlite_inserts_pass_the_integrity_check_of_the_reference` (integrity_check line 240, INDEXED BY line 251) |
| #72 | README.md is correct for the new state | covered | README.md:261-262 (the library can insert a key with `insert_index_key`) |
| #72 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #74 (merge 724ea79): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #73 | Unit test: random-order inserts and deletes, rest read back, empty tree at the end, pages in the free list, a missing key gives false | covered | src/btree/tests_index.rs `keys_go_out_in_a_random_order_and_the_cursor_reads_the_rest`, `an_entry_that_is_not_in_the_tree_gives_false_and_changes_nothing`, `empty_the_tree` (asserts the tree is empty and every page of the tree and its overflow chains is free) |
| #73 | Differential test: sqlite3 integrity_check is ok and SELECT INDEXED BY gives the rows | covered | tests/it/btree.rs `index_keys_that_rsqlite_deletes_pass_the_integrity_check_of_the_reference` (integrity_check line 300, INDEXED BY line 314) |
| #73 | README.md is correct for the new state | covered | README.md:261-262 (the library can delete a key with `delete_index_key`) |
| #73 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #88 (merge 3191333): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #78 | Differential tests compare each result with sqlite3, with NULL operands, NOT, ESCAPE and non-ASCII text | covered | tests/it/pattern.rs `like_and_glob_match_the_reference` (NULL, 'é', '日本', NOT LIKE, NOT GLOB), `like_with_escape_matches_the_reference`, `a_change_with_a_pattern_matches_the_reference` |
| #78 | README.md is correct for the new state | covered | README.md:123-128 (LIKE and GLOB, NOT, ESCAPE, ASCII-only case rule) |
| #78 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #91 (merge a310209): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #79 | Differential tests compare each result with sqlite3, with NULL operands, NOT and CASE without ELSE | covered | tests/it/predicate.rs `in_matches_the_reference` (NULL operands, NOT IN), `between_matches_the_reference`, `case_matches_the_reference` (CASE without ELSE, lines 100, 103, 107) |
| #79 | README.md is correct for the new state | covered | README.md:129-131 (IN, BETWEEN and CASE) |
| #79 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #96 (merge 0c8e936): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #80 | Differential tests compare each result with sqlite3, with NULL and the CAST texts '12abc', ' 3 ', '1e3', '0x10' and a big real | covered | tests/it/cast.rs `cast_matches_the_reference` (inputs NULL, 1e300, 9223372036854775808, '12abc', ' 3 ', '1e3', '0x10'), `cast_type_names_match_the_reference` |
| #80 | README.md is correct for the new state | covered | README.md:132-137 (CAST to TEXT, BLOB, INTEGER, REAL and NUMERIC) |
| #80 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #114 (merge b781ddc): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #81 | No result of any existing test changes | covered | PR #94 changes only src/exec/change.rs, src/exec/expr.rs, src/exec/insert.rs and src/exec/select.rs; no file under tests/ changed, and the test job of its CI passed |
| #81 | README.md is correct for the new state | covered | PR #94 changes no line of README.md; no change is needed |
| #81 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #94 (merge 6eb8f40): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |
| #82 | Differential tests compare each result and each error with sqlite3, with NULL, integer, real, text, blob and non-ASCII arguments | covered | tests/it/function.rs `one_argument_functions_match_the_reference` (typeof, length; x'31', x'6162', '日本é'), `iif_and_coalesce_with_more_arguments_match_the_reference`, `errors_match_the_reference` |
| #82 | README.md is correct for the new state (lists the functions) | covered | README.md:138-141 (typeof, length, abs, coalesce, ifnull, nullif, iif and the other scalar functions) |
| #82 | fmt, clippy, deny and test pass; coverage does not go down | covered | CI of PR #116 (merge 1917fcb): gate, test: workspace, coverage, lint: fmt, clippy, deny all success |

## Run

- `cargo fmt --all -- --check`: pass.
- This change adds one Markdown file. No Rust file changed, so the test suite is unchanged by it.

## Gaps

Gap: #59 "README.md is correct for the new state": README.md does not name `SELECT DISTINCT` (only the aggregate `DISTINCT`, README.md:69-70). Tracked by #202.
