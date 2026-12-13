# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- On unix, `rsqlite` and other SQLite programs can read, commit and run
  checkpoints in one database in WAL mode at the same time. The index of the
  WAL is in the `-shm` file, with the locks of the reference version. A reader
  keeps its state while other programs commit, readers and a writer do not
  stop each other, and a second writer gets `Error::Busy`. Before, only one
  program at a time could use the WAL. See "The `-shm` file" in the README.
- The modes `PASSIVE`, `FULL`, `RESTART` and `TRUNCATE` of `PRAGMA
  wal_checkpoint` do the work that the reference version does, and the row has
  its values of `busy`, `log` and `checkpointed` (on unix). Before, each mode
  ran the same full checkpoint.
- `PRAGMA journal_mode = delete` works while the `-wal` file has frames: it
  copies them to the database file. Before, it gave an error.

### Changed

- In WAL mode on unix, the last connection that closes copies the frames to the
  database file and removes the `-wal` and the `-shm` file. Before, the files
  stayed.
- `PRAGMA wal_checkpoint` with no mode, and the automatic checkpoint, are
  `PASSIVE`: they do not make the `-wal` file smaller. Use `TRUNCATE` for that.
- `PRAGMA wal_checkpoint` in a transaction that has read or changed something
  gives the error "database table is locked", also outside WAL mode. After a
  `BEGIN` alone it works.
- In WAL mode on unix, a connection keeps a SHARED lock on the database file
  between two statements, until it closes. `PRAGMA journal_mode = delete`
  gives `Error::Busy` while another connection has the database open.
- In WAL mode on unix, a transaction that has read gets `Error::Busy` at its
  first change when another connection has committed since the read.
- In WAL mode on unix, the automatic checkpoint waits for nobody, and it does
  not change the result of the commit.

### Fixed

- A transaction that started before the database file existed could write over
  a database that another program made in that time. Now the change or the
  `COMMIT` gives `Error::Busy`, and the other database stays.
- After `PRAGMA journal_mode = wal` gave `Error::Busy`, the next change also
  switched the mode. Now the mode stays.
- Two threads that close and open the same database file at the same time
  could lose a file lock: the close of the file came after another thread had
  taken its lock.
- A write into a large table was slow. Each new row read the table from its
  first row to find out if the new rowid was there, and read each `UNIQUE`
  index two times from its first entry. So two times the rows took four times
  the work: one `INSERT` of 32,000 rows took 37 seconds. A write now finds the
  rowid and the conflicts with a search in the tree, and the same `INSERT`
  takes about one second. The conflicts, their order and their actions are the
  same as before.
- An `UPDATE` that keeps the rowid now changes the row in its page, when the
  new row fits. Before, it removed the row and added it again.

## [0.5.0] - 2026-12-13

Safety: damaged files, crashes, a loss of power and very deep statements.
Fuzz targets and property tests look for faults, and the faults that they
found are corrected. **Before you update** a database that you open through a
symbolic link, read the first entry of "Fixed".

### Added

- A property test for the rollback journal (`src/storage/tests_crash.rs`). It
  makes random transactions (page sizes 512, 1024 and 4096, tables with
  indexes, `CREATE`, `DROP`, `VACUUM`, a file of no bytes) and stops the
  commit at each step. For each stop it opens four images of the database and
  the journal (all writes, the writes up to the last sync, some of the
  later writes, also cut in the middle of a page, and all writes of the
  database with only the synced part of the journal). rsqlite must give the old
  file or the new file, and the reference program must read the same rows. It
  also checks a second crash while the old pages are put back, `ROLLBACK`, a
  failed statement, the hot journals of the
  reference program and journals that are damaged. The storage of the test
  moved from `src/storage/tests_journal_it.rs` to
  `src/storage/tests_faulty.rs`. `RSQLITE_PROPERTY_CASES` and
  `RSQLITE_PROPERTY_SEED` work as in the other property tests.

- A fuzz target for the SQL parser (`fuzz/`, cargo-fuzz). CI runs it for 60
  seconds on each change.
- A fuzz target for the file reader (`fuzz/fuzz_targets/open.rs`). It opens
  the bytes of a database file, reads the schema, each table and some keys of
  each index, and changes the file in memory. The seed files are in `fuzz/corpus/open/`
  (`fuzz/seeds.sh` makes them with the reference program). CI runs it for 60
  seconds on each change. The job `fuzz` runs both targets.
- A test (`tests/it/corrupt.rs`) that changes the seed files in a fixed way
  and runs both programs: when the reference program calls the changed file
  `ok`, rsqlite gives the same rows.

- Property tests for the table and the index B-trees. `tests/it/property.rs`
  runs random statements (with transactions, `VACUUM`, `UNIQUE` and several
  page sizes) in rsqlite and in the reference program, and compares both with
  a model; the reference program reads the file of rsqlite and checks it.
  `src/btree/tests_property.rs` changes the B-trees in memory and checks that
  each page is used one time; it also builds trees of 3 levels or more, takes
  most rows out, and frees whole trees (many trunk pages in the free list). A
  panic in rsqlite gives the same report as another failure.
  `RSQLITE_PROPERTY_CASES=<n>` runs n cases from a
  new start seed, and `RSQLITE_PROPERTY_SEED=<seed>` runs one case again.

### Fixed

- When the path of a database is a link, the `-journal`, `-wal` and `-shm`
  files were made beside the link. The reference program makes them beside
  the real file, so a program that opened the real path did not see a hot
  journal or the frames of the WAL: it could read a half-written database or
  miss rows that were committed. `Pager::open` now finds the real path one
  time, before it opens a file (`src/storage/real_path.rs`), and makes the four
  paths from it. The real path is absolute, so a change of the current folder
  does not move the files. This holds for a link with an absolute or a
  relative target, a link to a link, a file in a linked folder, a path with `.`
  or `..`, and a link to a file that does not exist (the new file and its side
  files are made beside the target). A loop of links, a chain that is longer
  than the system allows (32 on macOS) and a link to a file in a folder that
  does not exist are errors, and no file is made. A hard link keeps its own
  name, as in the reference program. The sync of the folder of a new file
  (issue 321) now syncs the folder of the real file only.
  A message about the database file names the path that the caller gave; a
  message about a side file names its real path. Tests run both programs on
  13 kinds of path and compare the place of the journal, and on 4 kinds the
  place of the `-wal` and `-shm` files; they also run both programs on one
  database through the link and the real path, in journal and in WAL mode.
  **Before you update:** a journal, a WAL file or a `-shm` file that an older
  version left beside a link is not looked at any more (the reference program
  does the same). A hot journal beside a link is then not put back, and the
  committed frames of a WAL beside a link are not read. For each such database,
  open it through the link with the older version first: the open puts back a
  hot journal, and in WAL mode `PRAGMA wal_checkpoint(TRUNCATE)` through the
  link moves the frames into the database file. `PRAGMA journal_mode = delete`
  does not work for this: the older version gives the error "unsupported:
  leave WAL mode with frames in the WAL".
  Known differences: the limit of links is the limit of the system (the
  reference program allows 200); the path `none/../real/a.db`, where `none`
  does not exist, is an empty database for a read and an error at the first
  write (the reference program opens `real/a.db`); a relative path is an error
  when its absolute path is too long for the system or a folder above cannot
  be passed (as in the reference program); two hard links of one database do not share a journal, as in the
  reference program.

- A loss of power in a commit could lose the new journal file, while the
  database was already changed in part: the old pages were then gone.
  `Storage::sync` now also makes the name of a new file safe. A journal, a
  WAL file and a new database file get a sync of their folder (on unix, with
  the same order as the reference program: write the journal, sync it, sync
  the folder, then write the database). In journal mode each commit syncs the
  folder once; in WAL mode only the first commit of a connection does. A
  folder that cannot be opened and a file system with no sync of a folder give
  no error; any other error of this sync fails the commit before the database
  changes. On one macOS machine 1,000
  commits of one row took about 20 s before and after in journal mode, and
  about 8 s in WAL mode (4 alternating runs; see the pull request).
- A journal took any bytes at its end as the name of a master journal. Now
  only the form that the reference program makes is a name (ends in `-mj`, 6
  hexadecimal digits, `9` and 2 hexadecimal digits; 12 to 512 bytes; ASCII,
  no byte 0). A journal with another end is a normal journal, and its old
  pages are put back. A test runs both programs on 26 names.
- The crash test did not cut a journal inside its header, so the fixed seeds
  did not find a fault in the check of a short header. `damages` now cuts
  inside the first header and inside a later one, and a fixed seed with a
  file of no bytes finds the fault. The crash test has a fourth image: all
  writes of the database and only the synced part of the journal.
  `src/storage/tests_folder.rs` records the calls of the file storages and
  checks the order of the sync of the folder.

- A long chain of views, common table expressions or triggers stopped the
  program with a stack overflow (a chain of 1702 views, 2094 common table
  expressions, 878 views in subqueries or 3616 triggers). The executor now
  counts the levels. More than 100 levels (views, common tables that a query
  reads, subqueries in `FROM` and subqueries in expressions, one inside the
  other; the outer statement and the parts of a compound are no levels) give
  the error "VIEWs and/or subqueries nested too deep". The heights of the
  expressions on the way down add up to 500 at most ("Expression tree is
  too large (maximum depth 500)"), and more than 100 triggers one inside the
  other give "triggers nested too deep". The reference program gives the same
  errors at 999 levels, at the height 1000 and at 1000 triggers. A statement
  over a limit changes no data. A view that reads a common table of its own
  `WITH`, or a subquery in `FROM`, is two levels, so such a chain stops at 50
  views. The functions that bind, evaluate and resolve an expression, and the
  run of a query, have a smaller stack frame: a chain of the height 499
  needs a stack of 341 KiB at most in a release build (948 KiB before for a
  chain of `+`) and 1.5 MiB in a debug build (5.9 MiB before).
- A join of many sources (a thousand or more, comma, `JOIN`, `LEFT JOIN`,
  `RIGHT JOIN` or `FULL JOIN`) used one stack frame for each source and
  stopped the program with a stack overflow at about 5000 sources. The join
  is now a loop. The rows, their order and the errors are the same.
- A journal with a header that is shorter than its sector, and that says
  that the database had no page, cut the database file to no bytes. Such a
  journal is not a whole journal, so now it changes nothing and is removed
  (SQLite does the same with a sector of 512 bytes). Found by `src/storage/tests_crash.rs`.
- A free page count of 4294967295 in the header made the first `DROP TABLE` or
  `DELETE` that frees a page overflow the count and panic. Now a count that is
  larger than the file is `Error::Corrupt`.
- A header with a page count of 1.9 million in a file of 6 KB made the first
  change write a file of 1.9 GB. Now a change to a file that has fewer pages
  than the header says gives `Error::Corrupt`. A read still works.
- A header with a text encoding of 4, 5, 8 or 0x80000001 gave an error. The
  reference program uses the low two bits of the field, so the file is UTF-8
  (or UTF-16 for 2 and 3). rsqlite does the same now.
- A table or index where two cells have the same child page gave the rows of
  that page again and again (a tree of four levels gave 80 million rows and
  needed 30 GB). A scan that enters more pages than the file has is now
  `Error::Corrupt`.
- An `INSERT` into a table whose leaf page has rowids out of order stopped at
  an assertion (a panic) or dropped the row without a word, because the search
  for a conflict and the insert did not find the same row. Now the insert
  gives `Error::Corrupt`. The same holds for the other places that add a row
  to a table: `CREATE`, `ALTER TABLE`, `VACUUM` and `sqlite_sequence`.
- A `CREATE` statement on a damaged schema table with the largest rowid
  overflowed. Now it gives `Error::Corrupt`.
- `x IS TRUE`, `x IS NOT TRUE`, `x IS FALSE` and `x IS NOT FALSE` with a
  real, text or blob value compared the value with 1 or 0. Now the word gives
  the truth of the value, and the result is never NULL. `2 IS +TRUE` and
  `2 = TRUE` still compare numbers.
- A `+` before a column, a `CAST` or a subquery gave the value the affinity of
  the operand. Now the value has no affinity, as in the reference version, so
  `+a = '1'` compares as the reference version does. `ORDER BY +1` is a
  position, `ORDER BY +name` is the result alias only when no column has the
  name, and the name of the result column of `+a` is `+a`.
- A column of a view, a subquery in `FROM` or a common table expression with no
  affinity (`SELECT a + 0 AS x`) did not compare as text with a text column.
- `-9223372036854775808` behind brackets or `+` signs (`-(9223372036854775808)`,
  `-+9223372036854775808`) was a real. Now it is the smallest integer.
  `-0x8000000000000000` (also with brackets) gives the error "hex literal too
  big".
- `x AND 0` and `x OR 1` ran `x`, so an error in `x` came out. Now the
  literal decides, as in the reference version. See "Known differences".
- A statement with deep nesting, or a long row of operators, made the program
  stop with a stack overflow. Now it gives an error: "Recursion limit" over 100
  levels of expressions and queries, and "Expression tree is too large
  (maximum depth 500)" for an expression whose tree is higher than 500.
- A chain of `BETWEEN` (`a BETWEEN 1 AND 2 BETWEEN ...`) used two times more
  memory and time for each link. The value of `BETWEEN` now runs one time.

## [0.4.0] - 2026-12-12

Writes: the conflict clauses (`OR REPLACE` and the others, `ON CONFLICT` in
`CREATE TABLE`), upsert, triggers and `RETURNING`.
### Added

- `INSERT OR REPLACE`, `INSERT OR IGNORE`, `INSERT OR ABORT`, `INSERT OR FAIL`,
  `INSERT OR ROLLBACK` and `REPLACE INTO`
  ([#272](https://github.com/faberline/rsqlite/issues/272)).
- `UPDATE OR REPLACE`, `UPDATE OR IGNORE`, `UPDATE OR ABORT`,
  `UPDATE OR FAIL` and `UPDATE OR ROLLBACK`
  ([#273](https://github.com/faberline/rsqlite/issues/273)).
- `ON CONFLICT <action>` in `CREATE TABLE`, after `PRIMARY KEY`, `UNIQUE` and
  `NOT NULL`, used by `INSERT` and `UPDATE` with no `OR` clause
  ([#274](https://github.com/faberline/rsqlite/issues/274)).
- `INSERT ... ON CONFLICT ... DO NOTHING` (upsert), with one or more clauses
  ([#280](https://github.com/faberline/rsqlite/issues/280)).
- `INSERT ... ON CONFLICT ... DO UPDATE SET ... [WHERE ...]` with the
  `excluded` row ([#281](https://github.com/faberline/rsqlite/issues/281)).
- `CREATE TRIGGER` and `DROP TRIGGER`: a trigger is stored in the schema
  ([#276](https://github.com/faberline/rsqlite/issues/276)).
- `AFTER` triggers fire for each changed row, with `WHEN`, `NEW` and `OLD`
  ([#277](https://github.com/faberline/rsqlite/issues/277)).
- `BEFORE` triggers fire for each row before it is written, with `WHEN`, `NEW`
  and `OLD` ([#278](https://github.com/faberline/rsqlite/issues/278)).
- `RAISE(IGNORE)`, `RAISE(ROLLBACK, ...)`, `RAISE(ABORT, ...)` and
  `RAISE(FAIL, ...)` in the `WHEN` and the body of a trigger
  ([#297](https://github.com/faberline/rsqlite/issues/297)).
- `INSTEAD OF` triggers on views: `INSERT`, `UPDATE` and `DELETE` of a view
  run them ([#298](https://github.com/faberline/rsqlite/issues/298)).
- `INSERT ... ON CONFLICT ... DO UPDATE` fires the `BEFORE UPDATE` and
  `AFTER UPDATE` triggers of the table for each row that it changes
  ([#299](https://github.com/faberline/rsqlite/issues/299)).
- `INSERT ... RETURNING` ([#282](https://github.com/faberline/rsqlite/issues/282)).
- `UPDATE ... RETURNING` and `DELETE ... RETURNING` ([#283](https://github.com/faberline/rsqlite/issues/283)).

### Fixed

- An `INSERT` with a rowid that is not an integer gives `datatype mismatch`
  before a NOT NULL error of the same row, as in SQLite
  ([#278](https://github.com/faberline/rsqlite/issues/278)).
- A row that `ON CONFLICT ... DO NOTHING` or `OR IGNORE` skips now moves
  `sqlite_sequence` to its rowid in an `AUTOINCREMENT` table, as in SQLite
  ([#281](https://github.com/faberline/rsqlite/issues/281)).

## [0.3.0] - 2026-12-09

Queries: `RIGHT JOIN` and `FULL JOIN`, correlated subqueries, `WITH` and
`WITH RECURSIVE`.

### Added

- `RIGHT [OUTER] JOIN` and `FULL [OUTER] JOIN`, as in SQLite 3.39 and later
  ([#258](https://github.com/faberline/rsqlite/issues/258)).
- Correlated subqueries in a `SELECT`: a scalar subquery, `EXISTS` and
  `IN (SELECT ...)` can name a column of an outer query
  ([#259](https://github.com/faberline/rsqlite/issues/259)).
- `WITH` before a `SELECT`, a compound, a subquery, a view and
  `INSERT ... SELECT`; `VALUES` as a query; a compound `SELECT` as a
  subquery and as the query of a view
  ([#260](https://github.com/faberline/rsqlite/issues/260)).
- `WITH RECURSIVE`: a common table whose compound reads the table itself,
  with `UNION` or `UNION ALL`, several recursive selects, `ORDER BY` as a
  priority queue, `LIMIT` and `OFFSET`, and the errors of SQLite. A loop
  does the steps, so a deep recursion uses no stack
  ([#261](https://github.com/faberline/rsqlite/issues/261)).

### Fixed

- An `ON` that names a table to its right gives the error of SQLite when the
  join is an outer join, or when the `FROM` has a right join
  ([#258](https://github.com/faberline/rsqlite/issues/258)).
- A comparison with a scalar subquery or with `IN (SELECT ...)` uses the
  affinity of the result column of the subquery, as SQLite does
  ([#259](https://github.com/faberline/rsqlite/issues/259)).
- A subquery in `FROM` and a view have no rowid, and their columns have the
  affinity of the result columns of their query, as in SQLite
  ([#260](https://github.com/faberline/rsqlite/issues/260)).

## [0.2.0] - 2026-12-08

The file locks of SQLite: on unix, `rsqlite` and the reference `sqlite3` can
use one database file at the same time.

### Added

- Tests that run `rsqlite` and the reference `sqlite3` on one file at the same
  time: readers, a writer with readers, two writers that take turns, and a
  program that is killed in a write.

### Changed

- The file locks of SQLite 3.54.1 on unix: byte-range `fcntl` locks (SHARED,
  RESERVED, PENDING, EXCLUSIVE) in place of a `flock` lock of the whole file.
  A reader takes SHARED. A hot journal is put back only when no writer holds
  RESERVED. One dependency is new: `nix`, on unix only.
- A busy lock gives `Error::Busy` ("database is locked"). A busy `COMMIT` keeps
  the transaction.
- WAL mode on unix: `rsqlite` holds the write lock on the DMS byte of the
  `-shm` file while it uses the WAL. It makes the `-shm` file empty at each
  commit, in place of a delete. A `-shm` file that cannot be opened for
  writing gives an error.

## [0.1.0] - Unreleased

### Added

- Read and write of SQLite 3 database files (reference version 3.54.1): the header,
  pages, varints, records, table B-trees with overflow pages, the schema table.
- Transactions with a rollback journal and crash recovery; `PRAGMA journal_mode`
  for WAL mode; read and write of a WAL file; `PRAGMA wal_checkpoint`.
- `SELECT` from one or more tables (cross, inner and left join); `WHERE`, `ORDER BY`,
  `LIMIT` and `OFFSET`; aggregates, `GROUP BY`, `HAVING` and `DISTINCT`; compound
  `SELECT` (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`); subqueries; views.
- Expressions: operators, `LIKE`, `GLOB`, `IN`, `BETWEEN`, `CASE`, `CAST`, and the
  scalar functions of the reference version; bound parameters.
- `CREATE TABLE`, `CREATE INDEX` (also `UNIQUE` and automatic indexes), `CREATE VIEW`,
  `CREATE TEMP TABLE`; `DROP TABLE`, `DROP INDEX`, `DROP VIEW`.
- `INSERT` (values, column list, `DEFAULT VALUES`, `INSERT ... SELECT`), `UPDATE`,
  `DELETE`, `BEGIN`, `COMMIT`, `END`, `ROLLBACK`.
- `ALTER TABLE ... ADD COLUMN` and `ALTER TABLE ... RENAME TO`.
- `AUTOINCREMENT` and `sqlite_sequence`.
- `VACUUM`.
- The `rsqlite` command-line program: `rsqlite <database file> "<SQL>"`.
- The library: `Database::open`, `Database::query`, `Database::execute`,
  `Database::query_with`, `Database::execute_with`.
- The public API is the list of #188; the other items are not exported.

### Known limits

- Not supported (the error "unsupported"): `WITHOUT ROWID`, `STRICT`,
  `ALTER TABLE ... DROP COLUMN` and `RENAME COLUMN`, `WITH`, `CREATE TABLE ... AS SELECT`,
  correlated subqueries, `SAVEPOINT`, `ATTACH`, triggers, virtual tables, and most
  `PRAGMA` statements. See `README.md`, section "Not supported".
- Locks use `flock`. Do not open one database file with `rsqlite` and another program at the same time.
- The page layout can differ from the reference version. The files are valid.
- Foreign keys are not enforced.
