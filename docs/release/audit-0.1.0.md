# Audit of the acceptance criteria of rsqlite@0.1.0, against main

Method: each criterion of the 13 closed issues was checked by reading the named test or README line on `main` (commit `0fb4529`), and by the CI run `47448989204` of `main`.

| issue | criterion | status | evidence or reason |
|---|---|---|---|
| #1 | Unit tests parse a header for each page size from 512 to 65536 | covered | src/format/header.rs `each_page_size_parses` |
| #1 | Tests cover each error case in "Wanted" | covered | src/format/header.rs `a_short_file_is_not_a_database`, `a_wrong_magic_string_is_not_a_database`, `an_invalid_page_size_is_corrupt`; src/storage/tests_pager.rs `a_page_number_out_of_range_is_an_error` |
| #1 | A test reads page 1 and a later page of a database with more than one page | covered | tests/it/pager.rs `each_page_size_and_encoding_from_sqlite_opens` (reads page 1 and the last page) |
| #1 | A WAL database opens when the WAL file is empty or absent | covered | tests/it/pager.rs `a_wal_database_opens_when_the_wal_file_is_absent_or_empty` |
| #1 | fmt, clippy, deny and test pass; no new dependency links C code | covered | CI run 47448989204: lint job (fmt, clippy, deny) passed; Cargo.toml has no `[dependencies]` |
| #1 | The "Not there yet" list in README.md is true after the change | gap | the heading is now "Not supported" (README.md:226); see Gaps; tracked by #194 |
| #2 | Unit tests cover serial types 0 to 9, a BLOB, a TEXT, the empty BLOB (12) and the empty TEXT (13) | covered | src/format/record.rs `each_serial_type_from_0_to_9_decodes`, `blob_and_text_decode` |
| #2 | Varints of 1 to 9 bytes, the largest value and a negative value | covered | src/format/varint.rs `each_length_from_1_to_9_round_trips`, `the_largest_and_a_negative_value_use_nine_bytes` |
| #2 | Each error case in "Wanted" | covered | src/format/record.rs `a_varint_that_ends_early_is_corrupt`, `a_header_size_larger_than_the_payload_is_corrupt`, `a_short_body_is_corrupt`, `a_reserved_serial_type_is_corrupt`, `invalid_text_is_corrupt` |
| #2 | Integers of 3 and 6 bytes keep their sign | covered | src/format/record.rs `integers_keep_their_sign` |
| #2 | TEXT decodes for UTF-8, UTF-16le and UTF-16be | covered | src/format/record.rs `text_decodes_in_each_encoding` |
| #2 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #3 | A table that fits in one leaf page is read | covered | tests/it/btree.rs `a_table_in_one_leaf_page_is_read` |
| #3 | A table with two levels of interior pages: row count and rowid order are checked | covered | tests/it/btree.rs `a_table_with_two_levels_of_interior_pages_is_read` (20000 rows, rowid order, equal to the reference) |
| #3 | A row with an overflow chain is read | covered | tests/it/btree.rs `a_row_larger_than_one_page_is_read` |
| #3 | The B-tree whose root is page 1 is read | covered | tests/it/btree.rs `the_tree_with_root_page_1_is_read` |
| #3 | Error cases with corrupt pages that the test builds | covered | src/btree/page.rs `a_cell_pointer_outside_the_page_is_corrupt`; src/btree/tests_delete.rs `a_cycle_of_pages_is_corrupt`, `a_visit_past_the_pages_of_the_file_is_a_loop`, `a_payload_that_is_larger_than_the_database_is_corrupt` |
| #3 | The tests need no C library; the test file comes from a stated source | covered | tests/it/btree.rs `reference_rows` runs the sqlite3 program as a separate process |
| #3 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #4 | A database with two tables, one index and one view: every field is checked | covered | tests/it/schema.rs `every_field_of_a_schema_is_read` (view and index at tests/it/schema.rs:50 and :83) |
| #4 | An empty database gives an empty list | covered | tests/it/schema.rs `an_empty_database_has_an_empty_schema` |
| #4 | A schema of more than one page is read | covered | tests/it/schema.rs `a_schema_of_more_than_one_page_is_read` |
| #4 | Error cases in "Wanted" | covered | src/schema/entry.rs `a_row_with_the_wrong_number_of_columns_is_corrupt`, `a_row_with_the_wrong_value_types_is_corrupt` |
| #4 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #5 | Version, each download file name and SHA3-256 are named, with the date of the read | covered | scripts/sqlite3-reference.env lines 2 and 4 to 8 (version `3.54.1`, file `sqlite-amalgamation-3540100.zip`, `SQLITE3_REF_SHA3_256`, read on 2026-11-28 per line 2) |
| #5 | A wrong checksum fails | covered | tests/it/harness.rs `the_fetch_script_fails_on_a_wrong_checksum` |
| #5 | One test checks `has_sqlite3_magic` on a harness database | covered | tests/it/harness.rs `a_database_from_the_harness_has_the_magic_string` |
| #5 | One test reads each of the five value kinds | covered | tests/it/harness.rs `the_harness_reads_the_five_value_kinds` |
| #5 | A clear failure when the program is absent | covered | tests/it/harness.rs `an_absent_program_fails_with_a_clear_message` |
| #5 | A clear failure when the program reports another version | covered | tests/it/harness.rs `a_program_with_another_version_fails_with_a_clear_message` |
| #5 | The ci log is green and shows 3.54.1 | covered | CI run 46111951019 (pull request #9, which closed #5; head `6bef448`, conclusion success): its log has "sqlite3 3.54.1 is ready" (2026-11-28T05:25:11) |
| #5 | A new dev-dependency is pure Rust and passes cargo deny | covered | Cargo.toml has no `[dependencies]`; CI lint job passed |
| #5 | fmt, clippy and test pass | covered | CI run 47448989204 is green; fmt and clippy also pass on this branch |
| #6 | Differential cases: empty table, five value kinds, INTEGER PRIMARY KEY, many pages, overflow row, comparisons, affinities, NULL logic, ORDER BY, LIMIT and OFFSET | covered | tests/it/select.rs `kinds_db`, `a_select_without_a_table_and_the_empty_table`, `a_table_of_many_pages_and_a_row_with_overflow_pages`, `each_comparison_of_each_pair_of_classes_and_affinities`, `the_logic_operators_and_the_truth_of_each_class`, `order_by_and_limit` |
| #6 | Each "unsupported" case, the missing table and the missing column | gap | a view is supported now (README.md:182) and no SELECT on a virtual table is tested; WITHOUT ROWID, COLLATE and generated columns are tested in tests/it/select.rs `the_tables_and_statements_that_rsqlite_does_not_read`; tracked by #195 |
| #6 | The doc comment example of the public function compiles | covered | src/db.rs doc examples at lines 22 and 107 (`no_run` doctests) |
| #6 | The "Status" and "Not there yet" sections of README.md are true | gap | there is no "Not there yet" heading; the list is "Not supported" (README.md:226); "Status" is at README.md:9; tracked by #195 |
| #6 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #7 | The ci run is green and its job shows COV1 to COV3 passed | covered | CI run 47448989204, job "test: workspace, coverage": COV1, COV2 and COV3 pass |
| #7 | `line` in aw.toml equals the measured value rounded down to two decimals | gap | aw.toml has `line = 100`; run 47448989204 measured 99.9 (COV3: "measured 99.9, line 100, tolerance 0.1"); tracked by #196 |
| #7 | `aw ci check --dir . --no-ruleset` passes | covered | run on this branch: `"passed": true` |
| #7 | No test, threshold or timeout is weakened | covered | aw.toml gets the table in 72b3009 (#20); no later commit lowers `line` |
| #10 | Unit tests cover each statement kind, each expression kind, the operator order and each error kind | covered | src/sql/tests.rs `insert_statements`, `delete_and_update_statements`, `transaction_statements`, `comparisons`, `the_operator_order`, `syntax` |
| #10 | Unit tests cover the unsupported join, GROUP BY, function call, subquery and arithmetic | gap | these features are supported now (README.md:58-150); their tests check support: src/sql/tests.rs `group_by_is_parsed`, `function_calls_parse`, `subquery_expressions`, `arithmetic_operator_order`; tracked by #197 |
| #10 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #11 | A fault test stops a commit at each write and sync; the content is before or after | covered | tests/it/journal.rs `a_crash_at_each_step_of_a_commit_keeps_the_old_database` |
| #11 | sqlite3 opens a hot journal that rsqlite wrote, and `integrity_check` gives ok | covered | tests/it/journal.rs `reference_state` (PRAGMA integrity_check) and `a_crash_at_each_step_of_a_commit_keeps_the_old_database` |
| #11 | rsqlite opens a hot journal that sqlite3 left | covered | tests/it/journal.rs `a_journal_that_the_reference_program_left_is_put_back` |
| #11 | Freelist unit tests: free, allocate again, full trunk page | covered | src/storage/tests_pager.rs `free_pages_are_used_again`, `a_full_trunk_page_gets_a_new_trunk_page` |
| #11 | A write to a WAL or auto-vacuum database gives "unsupported" | gap | WAL writes work now (tests/it/wal_write.rs; README.md:254-256); the pager test src/storage/tests_pager.rs `a_database_that_rsqlite_cannot_keep_correct_is_not_changed` refuses both headers at pager level only; tracked by #198 |
| #11 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #12 | Differential: the same statements in both programs; `integrity_check` gives ok and the rows are equal | covered | tests/it/write.rs (twin files and `check`, lines 14-51); tests/it/write.rs `the_statements_that_the_reference_refuses_are_refused` |
| #12 | Cases: many rows, overflow rows, affinities, defaults, unsorted rowids, negative rowids, insert into a sqlite3 file | covered | tests/it/write.rs `many_rows_make_a_tree_of_three_levels` (overflow at line 222), unsorted rowids at line 221, negative rowid at line 101, declared types at lines 94-105; tests/it/check_default.rs for defaults |
| #12 | Each error in "Wanted" | covered | tests/it/write.rs `the_statements_that_the_reference_refuses_are_refused`, `the_parts_that_rsqlite_cannot_keep_correct_are_unsupported` |
| #12 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #13 | Differential: the same statements, `integrity_check` gives ok, the rows are equal | covered | tests/it/change.rs `rows_change_and_go_away_as_in_the_reference`; tests/it/delete_merge.rs `a_big_delete_matches_the_reference_and_gives_pages_back` |
| #13 | Cases: delete all rows, each second row of a large table, overflow rows, update that makes rows larger and smaller, rowid update, rollback after each kind | covered | tests/it/delete_merge.rs `deleting_every_row_keeps_the_root_page`, `deletes_in_pieces_match_the_reference`; tests/it/change.rs (`UPDATE big SET s = s || s` at line 125, rowid update at line 20, ROLLBACK cases at lines 115-117) |
| #13 | New inserts use pages from the freelist after a large delete | covered | tests/it/delete_merge.rs `a_big_delete_matches_the_reference_and_gives_pages_back`; tests/it/write.rs `free_pages_of_the_reference_are_used_again` |
| #13 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #14 | Integration tests start the built program: a query, a write then a query, an SQL error, a wrong use | covered | tests/it/cli.rs `a_write_then_a_query`, `an_sql_error_and_a_wrong_use` |
| #14 | A differential test for integer, text and NULL values | covered | tests/it/cli.rs `the_output_is_the_output_of_the_reference_program` |
| #14 | README.md shows one example | covered | README.md "Use" section (lines 347-362) |
| #14 | fmt, clippy, deny and test pass | covered | CI run 47448989204 is green |
| #15 | The ci run on main is green and its log shows the case count | covered | CI run 47448989204 is success; log: "mvp differential suite, reference SQLite 3.54.1: 130 cases, 130 pass" |
| #15 | Each "not supported" line in README.md has a test or an issue | gap | several lines have neither; see Gaps; tracked by #199 |

## Run

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: pass.
- `cargo test --lib --locked`: 574 pass, 1 fails. The failing test is `storage::tests_file::a_file_without_the_write_permission_is_read`. The check runner runs as root, which can write a file with mode 0444, so the test cannot fail there. CI run 47448989204 passes the same tests (575 lib tests).
- The sqlite.org download of the reference program returned HTTP 403 here, so the integration tests were not run here. CI run 47448989204 ran them: the test result lines show 357 passed and the MVP suite 130 of 130.

## Gaps

Gap: #1 "The 'Not there yet' list in README.md is true after the change": the heading is now "Not supported" (README.md:226), and AGENTS.md still names "Not there yet". Tracked by #194.
Gap: #6 "The 'Status' and 'Not there yet' sections of README.md are true": there is no "Not there yet" heading; the list is "Not supported" (README.md:226). Tracked by #195.
Gap: #6 "Each 'unsupported' case gives the error": a view is supported now (README.md:182), and no SELECT on a virtual table is tested. Tracked by #195.
Gap: #7 "line equals the measured value rounded down to two decimals": aw.toml has `line = 100`, and run 47448989204 measured 99.9. Lowering `line` breaks the rule that it never goes down, so this needs a desk decision. Tracked by #196.
Gap: #10 "unit tests cover the unsupported join, GROUP BY, function call, subquery and arithmetic": these features are supported now (README.md:58-150), so no unsupported test remains for them. Tracked by #197.
Gap: #11 "a write to a WAL or auto-vacuum database gives 'unsupported'": WAL writes work now (tests/it/wal_write.rs; README.md:254-256). Tracked by #198.
Gap: #15 "each 'not supported' line has a test or an issue": FULL JOIN, NATURAL joins, JOIN ... USING and VACUUM with a schema name (README.md:247-248) have no test and no issue. Tracked by #199.
Gap: #15 "each 'not supported' line has a test or an issue": NULLS FIRST (README.md:246) has no test (tests/it/mvp.rs tests NULLS LAST only) and no issue. Tracked by #199.
Gap: #15 "each 'not supported' line has a test or an issue": the Indexes line (README.md:233-234) lists a descending index column, COLLATE and expressions in an index, and a partial index; none has a test or an issue. Tracked by #199.
