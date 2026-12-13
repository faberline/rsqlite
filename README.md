# rsqlite

> **Warning: `rsqlite` is experimental.**
>
> - Do not use it for data that you cannot lose.
> - On platforms other than unix, do not open the same database file from
>   another program at the same time: there `rsqlite` does not take the file
>   locks of SQLite. See [Known differences](#known-differences-from-sqlite-3541).
> - Large parts of SQL are missing, for example `SAVEPOINT` and `ATTACH`.
>   See [Not supported](#not-supported).

SQLite made again in Rust.

`rsqlite` is an independent project. Its goal is a library that reads and writes
SQLite 3 database files and accepts the SQLite SQL dialect, with no C code in
the product.

## Status

The first version (the MVP, milestone `rsqlite@0.1.0`) is complete. The crate
reads and writes database files of SQLite 3.54.1, runs the SQL in
[Supported SQL](#supported-sql), and has a small command-line program. The
package is named `rsqlite-db`, and its version is `0.5.0`. The library is
named `rsqlite` (`use rsqlite::...`), and the program is named `rsqlite`. The
owner publishes the crate and makes the tag `rsqlite@0.1.0` by hand; until
then the crate is not on crates.io.

Version `0.2.0` (milestone and tag `rsqlite@0.2.0`) adds the file locks of SQLite. On unix, `rsqlite`
and the reference `sqlite3` can use one database file at the same time; see
"Locks" in [Known differences](#known-differences-from-sqlite-3541).

Version `0.3.0` (milestone and tag `rsqlite@0.3.0`) adds queries: `RIGHT JOIN`
and `FULL JOIN`, correlated subqueries, `WITH` and `WITH RECURSIVE`.

Version `0.4.0` (milestone and tag `rsqlite@0.4.0`) adds writes: the conflict
clauses, upsert (`INSERT ... ON CONFLICT`), triggers and `RETURNING`.

Version `0.5.0` (milestone and tag `rsqlite@0.5.0`) adds safety: fuzz targets
for the SQL parser and the file reader, property tests for the B-trees and the
rollback journal, limits for the depth of statements, views and triggers, the
sync of the folder of a new file, and the side files of a linked database
beside its real file. The next
milestones add the features of [Not supported](#not-supported). See the
[issues](https://github.com/faberline/rsqlite/issues).

What exists:

- The file format: the database header, pages, varints, records, table
  B-trees with overflow pages, the list of free pages and the schema table.
  `rsqlite` opens a file that the reference version wrote, and the reference
  version opens a file that `rsqlite` wrote.
- Transactions with a rollback journal, the file `<database>-journal`, in the
  format of the reference version. When a process stops in a commit, the next
  open puts the old pages back. The reference version also puts back a
  journal that `rsqlite` left, and `rsqlite` puts back a journal that the
  reference version left. A journal that names a master journal is put back
  only when that master journal file exists, and only a name in the form that
  the reference version makes is a name (it ends in `-mj`, 6 hexadecimal
  digits, `9` and 2 hexadecimal digits; at most 512 bytes, ASCII only); with
  another end, the journal is a normal journal. A commit writes the journal,
  syncs it, syncs the folder of the journal, and only then writes the
  database, so a loss of power cannot lose the name of the journal. A new
  database file and a new WAL file get a sync of their folder too. On unix a
  folder that the process cannot open and a file system with no sync of a
  folder give no error (as in the reference version); other errors of this
  sync fail the commit before the database changes. Other platforms have no
  sync of a folder. Tests stop a commit at each step and examine the file.
  When the path of the database is a link, the journal is beside the real
  file (see "Known differences").
- `PRAGMA journal_mode`. It reads the mode. `= wal` and `= delete` switch a
  database file between the rollback journal and WAL mode. Leaving WAL mode
  copies the frames to the database file and removes the `-wal` and `-shm`
  files. It is busy while another connection has the database open.
  The other modes (`truncate`, `persist`, `memory`, `off`) and the other
  `PRAGMA` statements give the error "unsupported".
- `PRAGMA wal_checkpoint`, with no mode, with a mode in parentheses or after
  `=`. A checkpoint copies the newest committed version of each page from the
  `-wal` file to the database file. It waits for nobody. The modes:
  - `PASSIVE` (also with no mode) copies the frames that no reader stops.
  - `FULL` has to copy all frames, and takes the write lock for it.
  - `RESTART` does the same, and no reader may use a frame after it. So the
    next commit starts at the first frame of the `-wal` file again.
  - `TRUNCATE` does the same, and cuts the `-wal` file to 0 bytes. Only this
    mode makes the file smaller.

  The result is one row with `busy`, `log` (the frames in the `-wal` file) and
  `checkpointed` (the frames that are in the database file). `busy` is 1 when
  another connection stopped a part of the work of the mode: that is no error.
  The row is `1, -1, -1` when another checkpoint runs, and `0, -1, -1` outside
  WAL mode. In a transaction that has read or changed something, the result is
  the error "database table is locked". Here a statement that failed, because
  its table does not exist, is a read too (not in the reference version), and a
  change of only temporary tables is not one. A new read waits for the end of the
  copy. With a very large `-wal` file, that read can give "database is locked".
  A commit that leaves 1000 or more frames in the `-wal` file runs a `PASSIVE`
  checkpoint. It never changes the result of the commit.
  On platforms that are not unix, each mode copies all frames and cuts the
  `-wal` file.
- The library: `Database::open`, `Database::query`, `Database::execute`,
  `Database::query_with` and `Database::execute_with`.
  A file that does not exist opens as an empty database. The first commit
  makes the file.
- The command-line program `rsqlite <database file> "<SQL>"`. See
  [Use](#use).
- The differential tests. See [Checked behaviour](#checked-behaviour).
- A coverage ratchet in CI. The line coverage baseline is in `aw.toml`.

## Supported SQL

A statement text can have more than one statement, with `;` between them.

- `SELECT` from one table or from more tables (cross, inner, left, right and full join, by nested loops):
  - `FROM a, b`, `JOIN`, `INNER JOIN`, `CROSS JOIN`, `LEFT [OUTER] JOIN` with `ON`,
    `RIGHT [OUTER] JOIN` and `FULL [OUTER] JOIN`, and a table with two names (a self join).
    The `ON` of an outer join decides the matches; `WHERE` runs after the join.
  - A right or full join works as in SQLite 3.39 and later: its left side is the
    result of all tables before it. A row of the right table that matches no row gives one row with
    NULLs for the left side. These rows come after the other rows, in the order of the
    reference version. A join after a right or full join applies to these rows too. A column name that is in more than one table is an error, as in the
    reference version: `ambiguous column name: c`.
  - Result columns: `*`, column names, constants, expressions with the operators below, the rowid names `rowid`,
    `_rowid_` and `oid`, and another name for a result column (`AS`).
  - `SELECT` without `FROM`, for constants.
  - `SELECT DISTINCT` drops the rows that are equal in every result column, and `SELECT ALL`
    keeps all rows (the default). NULL equals NULL; `1` and `1.0` are equal; `'1'`, `'a'` and
    `'A'` are not equal to each other or to a number, and text compares as in the reference
    version (case sensitive). It works with `*`, expressions, `ORDER BY`, `LIMIT` and `OFFSET`,
    on an empty table, with no `FROM`, and over a join.
  - One table: `WHERE col = literal` (or such a term inside `AND`) on the first column of an index reads only the matching rows through the index.
  - The aggregate functions `count`, `sum`, `total`, `avg`, `min`, `max` and
    `group_concat` with one argument (`group_concat` also with a separator),
    or `count(*)`. `DISTINCT` is allowed before the argument
    (`count(DISTINCT x)`). A `SELECT` with an aggregate and no `GROUP BY` gives
    exactly one row, also for a table with no rows. A bare column next to `min`
    or `max` gives the value of its row; with several `min` or `max` calls, the
    last one decides.
  - `GROUP BY` with one or more terms gives one row for each group, in the order
    of the group key. An integer term is the position of a result column, and a
    name can be the alias of one. NULL keys form one group, and a table with no
    rows gives no row.
  - `HAVING expr` keeps the groups for which `expr` is true, after the
    aggregates ran. It can use aggregates and result aliases. Without
    `GROUP BY`, `HAVING` on an aggregate select filters its one group; on a
    select that is not an aggregate it gives the error
    `HAVING clause on a non-aggregate query`.
  - Compound `SELECT`: `UNION`, `UNION ALL`, `INTERSECT` and `EXCEPT`, run
    left to right. The parts must have the same number of result columns, or
    the error names the operator:
    `SELECTs to the left and right of UNION do not have the same number of result columns`.
    One `ORDER BY` and one `LIMIT` (with `OFFSET`) apply to the whole result.
    An `ORDER BY` term is a position of a result column, or a name that the
    first part with that name has, as a result name or as a column. The
    names of the result are the names of the first `SELECT`. `UNION`,
    `INTERSECT` and `EXCEPT` remove duplicate rows, with NULL equal to NULL.
    Without `ORDER BY` the rows of these operators can come in another order
    than in the reference version.
  - `VALUES (...), (...)` as a query: alone, as a part of a compound, in a
    subquery and in `INSERT ... SELECT`. Its columns are `column1`,
    `column2` and so on. All rows must have the same number of values, or
    the error is `all VALUES must have the same number of terms`. Several
    rows after a compound operator are one part. `ORDER BY` or `LIMIT` after
    `VALUES` is a syntax error, as in the reference version.
  - `WITH name [(columns)] AS [[NOT] MATERIALIZED] (query), ...` before a
    `SELECT`, a compound `SELECT`, a subquery, the query of a view and the
    `SELECT` of `INSERT ... SELECT`. The query of a common table can be a
    compound, can have its own `WITH` and can name the common tables before
    it. A common table hides a table or a view with its name; `main.name`
    and `temp.name` still name the table. An inner `WITH` hides an outer one
    with the same name. The common table runs each time a query names it.
    The errors are those of the reference version: `duplicate WITH table name: x`,
    `table x has 1 values for 2 columns` and `circular reference: x`.
    `MATERIALIZED` changes nothing in the result.
  - `WITH [RECURSIVE]`: a common table whose query is a compound and whose
    last selects name the table in their `FROM` is a recursive table. The
    selects before them are the setup. Each step takes one row from a
    queue, gives it as a result row, and runs each recursive select with
    that row as the table. Without `ORDER BY` the queue is first in, first
    out; with `ORDER BY` the step takes the smallest row, and of equal rows
    the oldest one. After `UNION` a row that was in the queue before does
    not go into it again (NULL equals NULL). `LIMIT` and `OFFSET` in the
    compound count the result rows. A loop does the steps, so a deep
    recursion (100000 rows) uses no stack. Inside a step the table has the
    affinity of the whole compound. The errors are those of the reference
    version: `recursive aggregate queries not supported`,
    `circular reference: x`, `multiple references to recursive table: x`
    and `multiple recursive references: x`.
    rsqlite makes all rows of a common table before the outer query reads
    them. Thus a `LIMIT` in the outer query does not stop a recursive table
    that has no end: put the `LIMIT` in the compound of the table.
  - A subquery, a common table and a view have no rowid: `rowid` names the
    rowid of the only real table of the `FROM`, or gives
    `no such column: rowid`. Their columns have the affinity of the result
    columns of their query. For a compound, a column has the affinity of the
    first part that gives one, by the rules of the reference version.
  - Scalar subqueries `(SELECT ...)` and `[NOT] EXISTS (SELECT ...)` in every
    place of an expression of a `SELECT`: result columns, `WHERE`, `ON`,
    `GROUP BY`, `HAVING`, `ORDER BY`, `CASE` and function arguments, also
    inside another subquery, and the `SELECT` of `INSERT ... SELECT`. Its
    value is the first column of its first row, or NULL for no row. A
    comparison with it uses the affinity of its result column. An inner query
    with more than one column gives the error
    `sub-select returns 2 columns - expected 1`, or `row value misused` when it
    is an operand of a comparison.
  - Correlated subqueries: the inner query can name a column of an outer
    query, also through more than one level and with `rowid`. The inner query
    then runs again for each outer row (each group with `GROUP BY`). The name
    of the innermost query that has the column wins. An uncorrelated inner
    query runs once. An aggregate in an inner query whose arguments name only
    columns of an outer query (for example `SELECT (SELECT count(t.a)) FROM t`)
    gives the error "unsupported". An inner query cannot use a result column
    alias of an outer query. A subquery in `INSERT ... VALUES`, `UPDATE`, `DELETE` and `CHECK` gives the
    error "unsupported".
  - `value [NOT] IN (SELECT ...)` in the same places. The inner query has one
    column and runs once. Its rows are the list of the `IN`, so a NULL in the
    result and a NULL value follow the rules of `IN (list)`. An inner query with
    no row gives 0 for `IN` and 1 for `NOT IN`. An inner query with more than
    one column gives the error `sub-select returns 2 columns - expected 1`. A
    correlated inner query runs again for each outer row. The inner query
    can have `WITH`, be `VALUES` or be a compound.
  - A subquery in `FROM`: `FROM (SELECT ...) [AS] name`, also in a join and
    inside another subquery. The inner query runs first and its rows are a
    table. It can name a column of an enclosing query only when it is itself
    inside a subquery of that query. Its columns have the names of the result columns of the inner
    query. Without a name for the subquery, only unqualified column names work.
    The inner query can have `WITH`, be `VALUES` or be a compound.
  - Another name for the one table in `FROM`: `FROM t AS x` or `FROM t x`.
    The qualifier of a column is then `x`, and `t.a` is an error.
  - `WHERE` with `=`, `==`, `<>`, `!=`, `<`, `<=`, `>`, `>=`, `IS`, `IS NOT`,
    `IS NULL`, `IS NOT NULL`, `IS [NOT] TRUE`, `IS [NOT] FALSE`, `AND`, `OR`,
    `NOT` and parentheses. `x IS TRUE` and `x IS FALSE` are never NULL. The
    comparison of values of different types and the column affinity rules
    are the rules of the reference version. A `+` before a column, a `CAST`
    or a subquery gives the value no affinity, as in the reference version.
    `IS NOT DISTINCT FROM` is not supported.
  - `LIKE` and `GLOB`, also with `NOT`, in every expression. `LIKE` has
    `ESCAPE` with a constant of one character. `LIKE` ignores the case of
    ASCII letters only; `GLOB` is case-sensitive and has `*`, `?`, `[...]`
    and `[^...]`. The results are the results of the reference version, also
    for NULL, numbers and blobs (they are used as text). `ESCAPE` with an
    expression that is not a constant gives the error "unsupported".
  - `IN` with a list, `BETWEEN` (also with `NOT`) and `CASE` (with and
    without a base expression), in every expression, with the results of the
    reference version.
  - `CAST(expr AS type)` to `TEXT`, `BLOB`, `INTEGER`, `REAL` and `NUMERIC`, in
    every expression. The type name gives its type affinity by the rules of a
    column type (`varchar(10)` is `TEXT`, `DOUBLE PRECISION` is `REAL`); a
    length in brackets is read and ignored. The results are the results of the
    reference version, also for NULL, text with a number at its start, blobs
    and a big real.
  - The scalar functions `typeof`, `length`, `abs`, `coalesce`, `ifnull`,
    `nullif`, `iif`, `upper`, `lower`, `substr`, `substring`, `trim`, `ltrim`,
    `rtrim`, `replace`, `instr`, `hex`, `quote`, `round`, `unicode`, `char` and
    `zeroblob`, and `min` and `max` with two or more arguments (one argument
    is the aggregate), in every expression, with the results of the reference
    version. A function name is not case sensitive.
  - Operators in result columns, `WHERE`, `ORDER BY`, `UPDATE ... SET` and
    `INSERT ... VALUES`: `+`, `-`, `*`, `/`, `%`, `||`, `&`, `|`, `<<`, `>>`,
    and the prefix signs `-`, `+` and `~`, in the order and with the results
    of the reference version.
  - `ORDER BY` with one or more terms, `ASC` and `DESC`, and a column number.
  - `LIMIT n`, `LIMIT n OFFSET m` and `LIMIT m, n`.
  - The tables `sqlite_schema` and `sqlite_master`.
  - `sqlite_temp_schema` and `sqlite_temp_master` (also `temp.sqlite_schema` and `temp.sqlite_master`) list the objects of the temp database; `sqlite_schema` lists only the objects of the file.
- `CREATE TABLE`, with `IF NOT EXISTS`: column types, `NOT NULL`, constant
  defaults, an `INTEGER PRIMARY KEY` column, `UNIQUE` and `PRIMARY KEY`
  constraints, and a `REFERENCES` clause.
- A default that is a constant expression in brackets, for example
  `DEFAULT (1 + 2)`, is calculated for each new row. `CHECK` constraints,
  at column and table level, with or without `CONSTRAINT <name>`, are checked
  by `INSERT` and `UPDATE`. A `CHECK` that gives false gives the error
  "CHECK constraint failed", and the statement changes nothing.
- `INSERT INTO ... VALUES` with one or more rows, a column list, and
  `DEFAULT VALUES`. A row without a rowid gets the next rowid.
- `INSERT INTO t [(columns)] SELECT ...`: the `SELECT` can be any `SELECT` that
  rsqlite runs (with `WHERE`, `ORDER BY`, `LIMIT`, joins and `GROUP BY`; not a
  compound `SELECT` and not `WITH`). rsqlite reads all rows of the `SELECT`
  first and then inserts them, so `INSERT INTO t SELECT * FROM t` copies the
  table once. A wrong number of columns gives the error of the reference
  version, and the statement changes nothing.
- `INSERT OR REPLACE`, `IGNORE`, `ABORT`, `FAIL` and `ROLLBACK`, and `REPLACE INTO`.
  `REPLACE` deletes the rows that conflict on the rowid or on a `UNIQUE` index,
  then inserts the new row. `IGNORE` skips the row that conflicts. `ABORT`
  (the default) undoes the statement. `FAIL` keeps the rows that the statement
  wrote before the error. `ROLLBACK` rolls back the whole transaction. With
  `REPLACE`, a `NOT NULL` column takes its default, and a failed `CHECK` is an
  error. The rows that `REPLACE` deletes do not fire `DELETE` triggers, as in
  SQLite with `recursive_triggers` off.
- `INSERT ... RETURNING`, `UPDATE ... RETURNING` and `DELETE ... RETURNING` with a list of
  expressions, `*` and `AS` aliases. `INSERT` and `UPDATE` give the new values of each written
  row like a `SELECT`, with the values as stored (the rowid, the defaults and the affinity
  applied). `DELETE` gives the old values of each deleted row. The rows come in the order that
  the statement changes them. `OR IGNORE` gives no row for a skipped row. A statement that
  fails gives no rows and changes nothing.
- `INTEGER PRIMARY KEY AUTOINCREMENT`, and the table `sqlite_sequence(name,seq)`
  that the first such table makes. A new rowid is `max(largest rowid, seq) + 1`.
  `seq` is kept for each AUTOINCREMENT table: a rowid that is larger than `seq`
  raises it, and a smaller one does not. `DELETE` does not lower it.
  `UPDATE`, `INSERT` and `DELETE` on `sqlite_sequence` work as ordinary table
  changes. A new rowid after 9223372036854775807 gives "database or disk is full".
- `DELETE FROM ... WHERE`.
- `DROP TABLE [IF EXISTS] name`: the pages of the table and of its indexes go to
  the free list, and the schema rows of the table, its indexes and its triggers
  are removed. `DROP TABLE` of a view, of `sqlite_schema` and of a name that
  starts with `sqlite_` gives the error of the reference version. The row of
  an `AUTOINCREMENT` table in `sqlite_sequence` is deleted; `sqlite_sequence`
  stays, also when it is empty.
- `CREATE VIEW [IF NOT EXISTS] name [(columns)] AS SELECT ...` and
  `DROP VIEW [IF EXISTS] name`. A `SELECT` reads a view as a table, also a view
  over a view; the view runs when it is read. `INSERT`, `UPDATE` and `DELETE`
  of a view run its `INSTEAD OF` triggers; without a matching trigger they
  give the error `cannot modify <name> because it is a view`. `DROP VIEW`
  removes the triggers of the view. A view
  column has the affinity of the result column of its query. The query can
  have `WITH` and can be a compound. `CREATE TEMP VIEW` is not supported.
- `ALTER TABLE name RENAME TO new_name`: the schema rows of the table and of
  its indexes get the new name, and the SQL text of each one names the new
  name. The row of an `AUTOINCREMENT` table in `sqlite_sequence` gets the new
  name too. The errors are the errors of the reference version. A database
  with a view or a trigger gives "unsupported" (see "Known differences").
- `ALTER TABLE name ADD [COLUMN] column_def`: the new column goes at the end
  of the table. The old rows are not rewritten: a missing value is the default
  of the column. The errors are the errors of the reference version, for
  example a duplicate name, `PRIMARY KEY`, `UNIQUE`, `NOT NULL` with the
  default NULL, and a default that is not constant. The last two errors apply
  only when the table has rows. A `CHECK` in the added
  column, or a collation other than BINARY or a generated column, gives
  "unsupported".
- `VACUUM`: each table and index gets new pages in the order of the schema,
  the free list is empty, and the file is cut to the pages in use. The rows
  and the schema rows stay the same. `VACUUM` in a transaction gives the error
  of the reference version. See "Known differences" for the limits.
- `UPDATE ... SET ... WHERE`. It can change the rowid.
- `CREATE TRIGGER` and `DROP TRIGGER`. rsqlite parses a trigger and writes its
  row in `sqlite_schema` in the format of SQLite. `DROP TABLE` removes the
  triggers of the table. The body can have `INSERT`, `UPDATE`, `DELETE` and
  `SELECT` statements. The reference program fires a trigger that rsqlite made.
- `AFTER INSERT`, `AFTER DELETE`, `AFTER UPDATE` and `AFTER UPDATE OF` triggers
  fire for each changed row, right after the row is written, with `WHEN`,
  `NEW.<column>` and `OLD.<column>`. The newest trigger fires first. Recursive
  triggers are off: a trigger does not fire while it runs. The `OR` clause of
  the statement that fires a trigger wins over the `OR` clause of an `INSERT`
  or `UPDATE` in the body. An error in the body is an error of the statement.
- `BEFORE INSERT`, `BEFORE DELETE`, `BEFORE UPDATE` and `BEFORE UPDATE OF`
  triggers fire for each row before the row is written, with `WHEN`,
  `NEW.<column>` and `OLD.<column>`. In a `BEFORE INSERT` trigger, `NEW.rowid`
  is -1 when the statement gives no rowid. After the `BEFORE` triggers, an
  `UPDATE` or `DELETE` reads the row again: a row that a trigger deleted is
  skipped, and an `UPDATE` takes the columns that its `SET` list does not name
  from the row as it is now.
- `INSTEAD OF INSERT`, `INSTEAD OF DELETE`, `INSTEAD OF UPDATE` and
  `INSTEAD OF UPDATE OF` triggers on a view fire once for each row of the
  change, with `WHEN`, `NEW.<column>` and `OLD.<column>`, and the view does not
  change. `INSERT` gives `NEW` the values as written (a column that the list
  does not name is NULL); `UPDATE` and `DELETE` take the rows of the view that
  `WHERE` keeps, and `UPDATE` gives `NEW` the `SET` values with the affinity of
  the view column. A view has no rowid: `NEW.rowid` is an error.
  `INSERT ... ON CONFLICT` on a view gives `cannot UPSERT a view`. A body
  statement that writes its own view does not fire the running trigger again:
  it changes nothing.
- `RAISE(IGNORE)` and `RAISE(ROLLBACK, <message>)`, `RAISE(ABORT, <message>)`
  and `RAISE(FAIL, <message>)` in the `WHEN` and the body of a trigger. The
  message is an expression, as text (NULL gives an empty message).
  `RAISE(IGNORE)` ends the trigger quietly: the later triggers of the row do
  not run, a `BEFORE` trigger skips the row (it is not written, changed or
  deleted, and `RETURNING` has no row for it), and the statement goes on with
  the next row. The changes that the trigger made before it stay. In a trigger
  that a statement of another trigger fired, it ends only the row of that
  statement. The other forms give the message as the error of the statement:
  `ABORT` undoes the statement, `FAIL` keeps the rows that the statement
  changed before the error, and `ROLLBACK` rolls back the whole transaction.
  The `OR` clause of the statement does not change them. `RAISE` outside a
  trigger gives `RAISE() may only be used within a trigger-program`.
- `UPDATE OR REPLACE`, `IGNORE`, `ABORT`, `FAIL` and `ROLLBACK`. They act as
  the same actions of `INSERT OR ...`, for the rows that the `UPDATE`
  changes: `REPLACE` deletes the other rows that conflict on the new rowid
  or on a `UNIQUE` index, then changes the row; `IGNORE` leaves a row that
  would conflict unchanged and goes on with the next row; `ABORT` (the
  default) undoes the statement; `FAIL` keeps the rows that the statement
  changed before the error; `ROLLBACK` rolls back the whole transaction.
- `ON CONFLICT <action>` after `PRIMARY KEY`, `UNIQUE` or `NOT NULL` (the
  same actions as above). The clause is kept in the schema text. An `INSERT`
  or an `UPDATE` with no `OR` clause uses it; an `OR` clause of the statement
  wins. A `CHECK` has no action of its own: a failed `CHECK` is an error, or
  skips the row with `OR IGNORE`. Two different clauses for one key (a
  `UNIQUE` and a `PRIMARY KEY` on the same columns) are an error, "conflicting
  ON CONFLICT clauses specified".
  With `REPLACE`, a `NOT NULL` column that gets `NULL` takes its default,
  and a failed `CHECK` is an error. The rows that `REPLACE` deletes do not
  fire `DELETE` triggers, as in SQLite with `recursive_triggers` off.
- `INSERT ... ON CONFLICT [(<columns>) [WHERE ...]] DO NOTHING`, also more than
  one clause and with `INSERT ... SELECT`. A row that conflicts on the target
  (a `UNIQUE` or `PRIMARY KEY` index, or the rowid) is skipped; a clause
  without a target skips a row that conflicts on any key and must be the last
  clause. The target is checked first; a conflict on another key gives its
  usual error or action. `NOT NULL` and `CHECK` errors stay errors. As in
  SQLite, `INSERT INTO t SELECT ... FROM s ON CONFLICT ...` is a syntax error:
  write `... FROM s WHERE true ON CONFLICT ...`.
- `INSERT ... ON CONFLICT [(<columns>) [WHERE ...]] DO UPDATE SET ... [WHERE ...]`.
  The row that conflicts is changed by the `SET` list when the `WHERE` is true.
  In `SET` and `WHERE`, a plain or table-qualified name is the row in the table,
  and `excluded.<column>` is the new row. As in SQLite, the first clause whose
  target conflicts takes the row, then a clause without a target; each error of
  this change is `ABORT`, whatever the `OR` clause and the `ON CONFLICT` of the
  columns; `BEFORE INSERT` triggers fire for the row and `AFTER INSERT` triggers
  do not; `RETURNING` gives the changed rows. A row that `DO UPDATE` changes
  fires the `BEFORE UPDATE` and `AFTER UPDATE` triggers of the table, and
  `UPDATE OF` looks at the `SET` list of the clause that takes the row. The
  statements of these trigger bodies run with `ABORT`, whatever their own `OR`
  clause and the `OR` clause of the statement.
- `BEGIN`, `COMMIT`, `END` and `ROLLBACK`. Without `BEGIN`, each statement is
  one transaction. A statement that gives an error in a transaction changes
  nothing, and the earlier statements of the transaction stay.
- Constants: integers, real numbers, text, blobs (`x'00ff'`) and `NULL`.
  The text of a real number is the text that the reference version prints.
- Bound parameters `?`, `?NNN`, `:name`, `@name` and `$name` in `SELECT`,
  `INSERT`, `UPDATE` and `DELETE`, with `Database::query_with` and
  `Database::execute_with`. The numbers start at 1 in each statement. A
  parameter with no value is NULL. A parameter in `CREATE TABLE` is not
  supported.
- A table name may start with the schema name `main`, `temp` or `temporary`
  (not case sensitive). Another schema name gives an error.
- `CREATE TEMP TABLE` and `CREATE TEMPORARY TABLE` make a table in the temp
  database: a second database in memory that ends with the `Database` and is
  never saved in the file. `temp.t` names it. A name with no schema is searched
  in temp, then in main. All single-table statements work on a temp table.
  Inside `BEGIN`, `COMMIT` keeps and `ROLLBACK` drops the changes of both the
  main and the temp database.
- Error messages for a table or column that does not exist, a syntax error,
  a `NOT NULL` or rowid conflict, and a wrong use of a transaction are the
  messages of the reference version.

## Not supported

Each statement of this list gives the error "unsupported" with the name of
the feature, and changes nothing. The test
`each_unsupported_statement_says_so` in `tests/it/mvp.rs` has one statement
for each line. The number is the issue that adds the feature.

- Indexes: `WITHOUT ROWID`, a descending index column, `COLLATE` and
  expressions in an index, and a partial index.
- The other functions, `COLLATE` and a default that is `CURRENT_TIME`,
  `CURRENT_DATE` or `CURRENT_TIMESTAMP`
  ([#29](https://github.com/faberline/rsqlite/issues/29)).
- The `PRAGMA` statements other than `journal_mode` and `wal_checkpoint`
  ([#30](https://github.com/faberline/rsqlite/issues/30)).
- `ALTER TABLE ... DROP COLUMN` and `RENAME COLUMN` and
  `STRICT` ([#34](https://github.com/faberline/rsqlite/issues/34)).
- `WITH` before `INSERT`, `UPDATE` or `DELETE`, `CREATE TABLE ... AS SELECT`,
  an aggregate of an outer query in a subquery, and an outer result column
  alias in a subquery ([#35](https://github.com/faberline/rsqlite/issues/35)).
- No issue yet: `SAVEPOINT`,
  `ATTACH`, `EXPLAIN`, `NULLS FIRST`, `RETURNING` on a view, `CREATE TEMP TRIGGER` and a trigger on a temp table,
  `CREATE VIRTUAL TABLE`, `NATURAL` joins,
  `JOIN ... USING`, `VACUUM INTO` and `VACUUM` with a schema name.

A table that has a trigger that rsqlite cannot read
(for example one with `CURRENT_TIMESTAMP` in its body), a descending `PRIMARY KEY`
or `UNIQUE`, or a default that is
`CURRENT_TIME`, `CURRENT_DATE` or `CURRENT_TIMESTAMP` is read-only: `SELECT` reads it, and a change gives the
error "unsupported". A database with auto-vacuum, a database with UTF-16 text
and a rollback-journal database with a WAL file that is not empty are
read-only in the same way. In WAL mode a commit appends frames to the `-wal`
file and does not change the database file. `rsqlite` reads the newest
committed version of each page from the WAL file. A checkpoint copies the
committed pages to the database file, as described in `PRAGMA wal_checkpoint`
above. On unix the index of the WAL is in the `-shm` file, so other programs
can use the database at the same time (see "The `-shm` file" below).

The library can read an index B-tree (`IndexCursor`), insert a key in it
(`insert_index_key`) and delete a key from it (`delete_index_key`).
`CREATE INDEX` and `DROP INDEX` make and remove an index B-tree.
`INSERT`, `DELETE` and `UPDATE` keep each index of `CREATE INDEX` correct, and
the automatic index of each `UNIQUE` and `PRIMARY KEY` that is not the rowid
(`sqlite_autoindex_<table>_<n>`). A table with an index that rsqlite cannot read (for example an index on an
expression) is read-only. `SELECT` on one table uses an index for `WHERE col = literal` (and for such a term inside `AND`) when `col` is the first column of an index; other queries read the whole table.

## Known differences from SQLite 3.54.1

These are the differences in the features that `rsqlite` has.

- **`AND` with 0 and `OR` with a number.** As in the reference version,
  `x AND 0` and `x OR 1` do not run `x` when the 0 or the number is a literal
  (also `FALSE`, `TRUE`, `0x0` and brackets). Only the whole numbers 1 to
  2147483647 fold in `OR`; `+0`, `0.0`, `NULL` and `(1 = 2)` do not fold.
  `rsqlite` folds when it binds the names, so `nosuch AND 0` gives the error
  "no such column" and the reference version gives 0. The terms of the
  top-level `AND` chain of a `WHERE`, an `ON` or a `HAVING` do not fold, as in
  the reference version. A subquery that reads no column of the outer row
  runs before the fold, so an error in `(SELECT ...) AND 0` comes out in
  `rsqlite` only. `-0x8000000000000000 AND 0` gives the error "hex literal too
  big" in `rsqlite`, and the reference version gives 0.

- **Errors in a trigger body.** An error in a trigger body other than a `NEW`
  or `OLD` name (for example a missing table) comes when the trigger fires.
  SQLite gives it when the statement starts, also when the statement changes
  no row.

- **The limits of depth.** `rsqlite` accepts 100 levels of expressions and
  queries, one in the other (brackets, the arguments of a function, `CASE`,
  a subquery). A deeper statement gives the error "Recursion limit". The tree
  of one expression can have the height 500: `1 + 1 + ...` with 499 operators.
  Brackets and a sign before an operand count one more. A higher one gives
  "Expression tree is too large (maximum depth 500)".
  SQLite has the same two errors at larger depths: the height 1000, and a
  nesting that changes with the statement (for example 2493 brackets). For a
  subquery in an expression SQLite counts more height: it accepts 43 levels,
  and `rsqlite` accepts 49. The limits keep the stack small: a statement at
  the limits needs a stack of 2 MiB in a release build and 8 MiB in a debug
  build. A view of a file that SQLite wrote, with an expression over these
  limits, gives the same errors. A table with such a `CHECK`, default value or
  trigger can be read, and a change to it gives an error. The limits are for
  one statement. A view and a trigger is a text of its own, so the executor
  counts the levels as it runs.
  A level is a view, a common table that a query reads, a subquery in `FROM`
  or a subquery in an expression, one inside the other. The outer statement
  is no level, and the parts of a compound `SELECT` and the steps of a
  recursive common table are no levels. More than 100 levels give the error
  "VIEWs and/or subqueries nested too deep". SQLite has the same error at
  999 levels. A chain of 100 views is fine and a chain of 101 views gives
  the error, also when the query of each view is a compound. Some steps are
  two levels: a view that reads a common table of its own `WITH` (also a
  recursive one), a view that reads a subquery in `FROM`, and a view that
  reads the view before it in a subquery of an expression. A chain of such
  views stops at 50 views (SQLite accepts longer chains). The heights of the
  expressions on the way down add up, also from one view to the next: the
  sum can be 500, the height of one expression, and a larger sum gives
  "Expression tree is too large (maximum depth 500)". SQLite adds the heights
  too, to 1000. The limit of triggers is 100 triggers one inside the other,
  and a trigger that starts a 101st gives the error "triggers nested too
  deep". SQLite has the same error above 1000. `rsqlite` checks the depth of
  triggers when a trigger runs. SQLite checks it when it prepares the
  statement, so it refuses a chain of 1001 triggers also when no `WHEN`
  condition is true and no trigger would run. A statement over a limit
  changes no data: the statement is undone, and the rest of a transaction
  stays. Each query and each trigger counts on its own, so a trigger at
  level 100 can read a chain of 100 views. The values keep the worst mix
  (all the levels of triggers, then all the levels of queries with the full
  sum of the heights, then the parser on the text of the last view) below a
  stack of 2 MiB in a release build and 8 MiB in a debug build, with a margin
  of 1.2. A statement with parentheses, `CASE` or function calls 98 levels
  deep needs about 640 KiB in a release build and 2.4 MiB in a debug build.
  One expression that is a chain of the height 499 needs at most 341 KiB of stack in a release build (a chain of
  `LIKE ... ESCAPE`; `+` needs 260 KiB) and 1.5 MiB in a debug build (a chain
  of `BETWEEN`; `+` needs 1.2 MiB). A view that joins itself many times, for
  example a view that reads the view before it twice, can take very long: the
  run time is a power of the number of reads, but the stack is safe. A chain
  of views, common table expressions or triggers of any length gives the
  error and not a stack overflow.
  A join has no limit for the number of sources, and it uses no stack for
  them (a join of 5000 sources works). SQLite refuses a join of more than 64
  tables, and `rsqlite` accepts it.

- **The time of the write to `sqlite_sequence`.** `rsqlite` writes the `seq`
  of an `AUTOINCREMENT` table for each row. SQLite keeps it in memory and
  writes it when the statement ends without an error. The next rowid is the
  same. The value in `sqlite_sequence` is different in these cases: after a
  statement that fails with `FAIL` (`OR FAIL`, `ON CONFLICT FAIL`,
  `RAISE(FAIL)`) after it wrote a row, and when a trigger of the statement
  reads or changes the row of its own table in `sqlite_sequence`. In the
  second case the next rowid can be different too.

- **`RAISE` outside a trigger.** `rsqlite` refuses it when it parses the
  statement. SQLite first reports a missing table or column, accepts `RAISE`
  in a `CHECK` or a view until it runs, and drops it in a part that is always
  false, such as `WHERE 0 AND RAISE(IGNORE)`.

- **`RAISE` in the `ORDER BY` of a subquery in `FROM`.** In a `SELECT` of a
  trigger body, in each part of a compound `SELECT` of a trigger body, and in
  the `SELECT` of `EXISTS`, nobody reads the rows. SQLite flattens a subquery
  in their `FROM` and drops its `ORDER BY`, so a `RAISE` there never runs,
  also a `RAISE` inside a subquery of an `ORDER BY` term. `rsqlite` does not flatten, so it refuses such a
  `RAISE` when the trigger runs: `unsupported: RAISE in the ORDER BY of a
  subquery in FROM whose rows nobody reads`. It runs the `ORDER BY` as SQLite
  does when the outer query has an aggregate, `GROUP BY` or `HAVING`, or when
  the subquery has `DISTINCT`, an aggregate, `GROUP BY`, `HAVING` or `OFFSET`.

- **Files of a database that is a link.** The `-journal`, `-wal` and `-shm`
  files are made beside the real file, as in the reference version. `rsqlite`
  finds the real path one time, when it opens the database: it follows the
  links of the path (for a link to a file that does not exist, it follows the
  links itself and uses the real folder of the target). The real path is
  absolute, so a change of the current folder does not move the files. A hard
  link is a file: its files are beside the name that the caller gave, so two
  programs that use one database through two hard links do not share a journal
  (the reference version has the same problem). The limits:
  - A journal, a WAL file or a `-shm` file that an older version of `rsqlite`
    left beside a link is not looked at, as in the reference version. Before
    the update, open the database through the link with the older version (it
    puts back a hot journal), and in WAL mode run `PRAGMA
    wal_checkpoint(TRUNCATE)` through the link. `PRAGMA journal_mode = delete`
    does not work in the older version while the WAL has frames.
  - A loop of links, a chain that is longer than the limit of the system (32
    on macOS) and a link to a file in a folder that does not exist are errors,
    and no file is made. The reference version allows a chain of 200 links.
  - A path with `..` after a folder that does not exist (`none/../real/a.db`)
    is a database that does not exist: a read sees an empty database, and the
    first write is an error. The reference version opens `real/a.db`.
  - A relative path is an error when the absolute path is longer than the
    system allows, or when the process has no right to go through a folder
    above the current folder. The reference version gives an error too.
  - On a file system that ignores the case of names, the side files have the
    name of the file on the disk, and not the name as the caller wrote it.
    Both names lead to the same files.
  - A message about the database file names the path that the caller gave. A
    message about a side file names its real path.
  - A database file that another program moves or replaces while `rsqlite`
    has it open: the files stay at the real path from the open.
  - The tests for links run on unix only.
- **Locks.** On unix, `rsqlite` takes the byte-range locks of the reference
  version (`fcntl`): SHARED for a reader, RESERVED for a writer, and
  EXCLUSIVE while a commit changes the file. So `rsqlite` and the reference
  `sqlite3` can use one database file at the same time. A journal that no
  writer holds (a hot journal) is put back before a read. Tests run the two
  programs on one file: readers at the same time, a writer with readers, two
  writers that take turns, and a program that is killed in a write. The
  limits:
  - `rsqlite` has no busy handler and no busy timeout. A lock that another
    connection or program holds gives the error "database is locked"
    (`Error::Busy`) at once. The caller tries again. A failed `COMMIT` keeps
    the transaction, and a later `COMMIT` can work. A failed statement
    outside `BEGIN` changes nothing.
  - With a rollback journal, new readers can start after a busy `COMMIT`. So
    readers that overlap can keep a `COMMIT` busy for a long time. The
    reference version stops new readers there. When the database file did not
    exist at the first change, a busy `COMMIT` keeps no lock: when another
    program makes the database first, only a `ROLLBACK` ends the transaction.
  - With a rollback journal, `BEGIN` takes SHARED at once, and the lock stays
    until `COMMIT` or `ROLLBACK`.
  - On other platforms, a write transaction locks the whole file, and a
    reader takes no lock. These locks do not work with the locks of the
    reference version.

  The file locks are the reason for the one dependency of the product:
  `nix`, on unix only (the standard library has only locks of the whole
  file).
- **The `-shm` file.** On unix, `rsqlite` uses the index of the WAL in the
  `<db>-shm` file, with the locks of the reference version. So some
  connections of `rsqlite` and of `sqlite3` can use one database in WAL mode
  at the same time, also two connections in one process:
  - A transaction sees the state of its first read until its end. A commit or
    a checkpoint of another connection does not change its rows.
  - Readers do not stop a writer, and a writer does not stop readers. A
    second writer gets "database is locked" (`Error::Busy`) at once.
    The start of a read tries again for some seconds at most, when other
    programs change the index at that moment.
  - A transaction that has read, and then changes data after a commit of
    another connection, gets `Error::Busy` too. It stays open, but only a
    new transaction can write (`SQLITE_BUSY_SNAPSHOT` in the reference
    version).
  - Each connection to a database in WAL mode keeps SHARED on the database
    file and the DMS byte (byte 128) of the `-shm` file, also between two
    statements. So another program cannot remove the `-wal` file or leave
    WAL mode while `rsqlite` has the database open.
  - The last connection that closes copies all frames to the database file and
    removes the `-wal` and the `-shm` file, also when it ran no statement. A
    new connection gets "database is locked" until the copy ends. When another
    connection has the database open, a close changes no file. So when two
    connections close at the same moment, the files can stay. The close of a
    `Database` gives no error: when the copy does not work, the files stay,
    and the next connection reads them. A program that stops with no close
    leaves them too.
  - When the database file is not at its path any more, or another file is
    there, a close leaves all files, and `PRAGMA journal_mode = delete` gives
    an error: the `-wal` file at the path can belong to another database.
  - A process that is killed in a commit stops no other connection. When its
    frames were complete in the `-wal` file, but not yet in the index, the
    other connections do not see the commit, and the next build of the index
    can find it (as in the reference version). The killed program had no
    result of that commit.

  `rsqlite` reads and writes the `-shm` file with normal file calls and does
  not map it in memory. All programs must run on one machine: the WAL does not
  work on a network file system. `rsqlite` makes the `-shm` file when it does
  not exist. A `-shm` file that `rsqlite` cannot open for writing gives an
  error, also for a read. On other platforms, `rsqlite` keeps the index in
  memory, makes the `-shm` file empty at each commit, and takes no lock on it:
  there, only one program at a time can use a database in WAL mode, and a close
  leaves the `-wal` file.
- **Page layout.** The pages of a file that `rsqlite` wrote are valid, and
  `PRAGMA integrity_check` of the reference version gives `ok`. They are not
  byte-for-byte the pages that the reference version writes for the same
  statements.
- **File size.** A `DELETE` merges two neighbour pages of a table, or of an
  index, when one of them is small and their rows or entries fit in one page.
  The page that is not needed goes to the list of free pages. A file can still
  be larger than the file that the reference version makes; `VACUUM` writes a
  file with no free pages.
- **Memory.** A transaction keeps its changed pages in memory until `COMMIT`.
- **`VACUUM`.** It reads the whole database into memory. It gives the error
  "unsupported" for a database with auto-vacuum (the file stays as it is), for
  an index that rsqlite cannot rebuild (a descending column, `COLLATE` or an
  expression), for a `WITHOUT ROWID` table and for a virtual table. The file
  has no free pages, but the order of its pages can differ from the reference
  version. A table with no `INTEGER PRIMARY KEY` keeps its rowids; the
  reference version gives the rows new rowids (1, 2, 3 and so on).
- **`LIMIT` and `OFFSET`.** One constant or one bound parameter works. A whole
  number works, also as a real or a text (`LIMIT 2.0`, `LIMIT '2'`). Another
  value gives "datatype mismatch", as in the reference. An expression, for
  example `LIMIT 1 + 1`, gives "unsupported".
- **`BEGIN IMMEDIATE` and `BEGIN EXCLUSIVE`** are the same as `BEGIN`: the
  first change of the transaction takes the write lock.
- **The largest rowid.** When the rowid 9223372036854775807 is in use, an
  `INSERT` without a rowid gives the error "unsupported". The reference
  version tries other rowids.
- **`RETURNING`** works on `INSERT`, `UPDATE` and `DELETE`. A subquery in the list gives the error
  "unsupported"; the reference version runs it.
- **`rowid` of a subquery in `FROM`.** A subquery in `FROM` has the row numbers
  `1, 2, ...` as `rowid`. The reference version gives the error "no such
  column: rowid".
- **`ALTER TABLE ... RENAME TO`.** It rewrites the names of the table in the
  SQL text of the table and of its indexes, but not a `REFERENCES` clause of
  another table. It gives the error "unsupported" in a database that has a
  view or a trigger, because it does not rewrite a view or a trigger.
- **Foreign keys.** `rsqlite` keeps a `REFERENCES` clause in the schema and
  does not enforce it. The reference version enforces it only after
  `PRAGMA foreign_keys = ON`.
- **Command-line program.** It has no options and no dot-commands. An error
  message starts with `Error: `, and the `sqlite3` program adds other words
  and a line number. The output of a `SELECT` is the default output of the
  `sqlite3` program.
- **Temp database.** A statement that names a table of main and a table of
  temp (in `FROM`, a join, a compound `SELECT`, `INSERT ... SELECT` or a
  subquery) gives "unsupported", because the temp database is a second pager.
  A view of main never reads a temp table (the reference version does the same).

## Checked behaviour

The tests get the `sqlite3` program of the reference version from the
official sqlite.org download and verify its checksum. They run the same SQL
in `rsqlite` and in that program:

- The MVP suite, `tests/it/mvp.rs`, has a table of cases. `rsqlite` runs each
  case on its file and the reference program runs it on a twin file. The two
  must give the same rows, or the two must refuse the case with the same
  message. Then the reference program examines the file of `rsqlite` with
  `PRAGMA integrity_check`, and the schema and the rows of the two files must
  be equal. The test writes the number of cases and passes to the log of CI,
  in a line that starts with `mvp differential suite`.
- Other tests in `tests/it/` do the same for larger data: many rows, small
  pages, overflow pages, deletes of each second row, and a commit that stops
  at each step.

## Use

### Install

After the owner publishes the crate, add the library to a Rust project, or
install the program:

```console
$ cargo add rsqlite-db
$ cargo install rsqlite-db
```

The library is used as `use rsqlite::Database;`.

The command-line program runs SQL on one database file:

```console
$ cargo run --quiet -- app.db "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT, age INT)"
$ cargo run --quiet -- app.db "INSERT INTO users(name, age) VALUES ('Ann', 31), ('Bo', NULL)"
$ cargo run --quiet -- app.db "SELECT id, name, age FROM users ORDER BY name"
1|Ann|31
2|Bo|
```

It prints the rows of each `SELECT`: one row on each line, with `|` between
the values, and NULL as an empty text. An error goes to the standard error
output and the exit code is 1. A wrong use gives the exit code 2. The
program has no options.

The library has the same function:

```rust,no_run
let mut db = rsqlite::Database::open("app.db")?;
db.query("BEGIN; UPDATE users SET age = 32 WHERE name = 'Ann'; COMMIT")?;
let result = db.query("SELECT name, age FROM users WHERE age >= 18")?;
for row in &result.rows {
    println!("{row:?}");
}
# Ok::<(), rsqlite::Error>(())
```

## Goal (draft)

This goal is a draft. The owner can change it.

1. **Reference version.** The reference is SQLite 3.54.1 (2026-10-16). Behaviour
   is compared with this one version only. A move to another reference version
   is a separate issue.
2. **File format.** Read and write the SQLite 3 database file format
   (format 3). SQLite 3.54.1 opens a file that `rsqlite` writes. `rsqlite`
   opens a file that SQLite 3.54.1 writes.
3. **SQL dialect.** Accept the SQLite SQL dialect.
4. **Checked behaviour.** Differential tests compare each result with the
   result of the `sqlite3` program of the reference version for the same
   input. The tests get that program from the official sqlite.org download and
   verify its checksum. They do not use the `sqlite3` of the CI runner or of
   the developer machine, because its version is not fixed. A difference is a
   bug, or it is in a written list of known differences.
5. **Pure Rust.** The product links no C code. The crate forbids `unsafe`
   code. The product has one dependency: `nix`, on unix only, for the file
   locks of SQLite. The real `sqlite3` is used only by tests, as a separate
   program.

## Names and other projects

`rsqlite` is not a part of the SQLite project. The SQLite project does not
endorse it and has no connection with it.

The name "SQLite" belongs to its owner. The SQLite test suites belong to their
owners. This repository does not contain them.

The public SQLite documentation is the reference for the file format and the
SQL dialect: <https://www.sqlite.org/fileformat2.html> and
<https://www.sqlite.org/lang.html>.

## Develop

The Rust toolchain version is in `rust-toolchain.toml`.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo deny check
cargo test --workspace --locked
```

CI runs the same commands (see `.github/workflows/ci.yml`). All CI jobs run on
GitHub-hosted runners.

The fuzz targets are in `fuzz/` (cargo-fuzz). They need a nightly toolchain;
CI has the date of the one it uses. CI runs each target for 60 seconds.

```bash
cargo install --locked cargo-fuzz --version 0.13.2
cargo +nightly fuzz run parse -- -max_total_time=60 -dict=fuzz/dict/sql.dict
cargo +nightly fuzz run open -- -max_total_time=60 -max_len=65536
```

The target `parse` gives random text to the SQL parser. The target `open`
gives random bytes as a database file to the reader: it reads the schema, each
table and some keys of each index, and it changes the file in memory (the writer, the free
list and `VACUUM`). The seed files of `open` are in `fuzz/corpus/open/`.
`sh fuzz/seeds.sh` makes them again: set `RSQLITE_SQLITE3` to the `sqlite3`
program of the reference version.

A fault writes its input to `fuzz/artifacts/`. Correct the fault and add the
input to a test.

Two property tests change tables and indexes at random and check the result:

- `tests/it/property.rs` makes cases from a seed: a page size (512, 1024,
  4096 or 65536), a schema of one or two tables with up to three indexes and
  `UNIQUE` constraints, and 20 to 200 statements (`INSERT`, also
  `OR REPLACE` and `OR IGNORE`, `UPDATE`, `DELETE`, transactions, `VACUUM`,
  `CREATE INDEX` and `DROP INDEX`). The statements run in rsqlite and in the
  reference program, and a model in the test follows them. Each 10 statements
  the rows, the index lookups and `PRAGMA integrity_check` of the reference
  program on the file of rsqlite must be right. A failure (also a panic)
  prints the seed, the page size and a shorter list of the statements as SQL.
- `src/btree/tests_property.rs` does random inserts and deletes on a table
  B-tree and on an index B-tree in memory, and checks that each page is used
  one time. It also builds trees of 3 levels or more (3000 rows or keys on
  pages of 512 bytes) and takes most rows out again from the left, from the
  right or at random, and it frees whole trees, so the free list has many
  trunk pages.

`cargo test` runs a fixed list of seeds. Two variables change this:

```bash
# 2000 cases from a new start seed (the test prints the start seed)
RSQLITE_PROPERTY_CASES=2000 cargo test --test it random_statements -- --nocapture
# run the one case of a seed again (from the report of a failure)
RSQLITE_PROPERTY_SEED=42 cargo test --test it random_statements
```

`RSQLITE_PROPERTY_SEED` also runs the one seed in `src/btree/tests_property.rs`
and in `src/storage/tests_crash.rs`.

A third property test, `src/storage/tests_crash.rs`, checks the rollback
journal. A case is made from a seed: a page size (512, 1024 or 4096), one or
two tables with up to two indexes and some rows (the reference program makes
the file; some cases start with a file of no bytes), and one transaction of 1
to 8 statements, or `VACUUM`. Some cases add, free or cut many pages. The
test runs the commit on a pager with two storages of its own (the database and
the journal) and stops it at each step: a write, a change of the size or a
sync (at most 60 steps for a case; the steps around each sync and around the
removal of the journal are always in). A stop gives four images of the two
files: all writes, the writes up to the last sync, the writes up to the last
sync with some of the later ones (the last one can be cut in the middle of a
page), and all writes of the database with only the synced part of the journal
(a journal that was not made safe is gone). rsqlite opens each image. It must read the rows from before the
transaction, and the file must be the old file byte for byte. It may read the
rows from after the transaction only when the database was synced and the
journal is gone. The open that puts the old pages back stops at each step too
(a second crash), and the next open must still give the old file. The
reference program opens a copy of some images and must
read the same rows, and `PRAGMA integrity_check` must give `ok`. The test also
checks `ROLLBACK`, a statement with a `UNIQUE` conflict in the middle of many
rows, a hot journal that the reference program leaves (it runs the
transaction with a cache of 2 pages), and journals that are damaged (the
header, the number of records, a checksum, a cut, bytes added): rsqlite and
the reference program must read the same rows. A failure (also a panic) prints
the seed, the step, the image and the statements. The test cannot find a fault
that needs a storage that keeps the writes in another order. Its storage has no
folder: `src/storage/tests_folder.rs` records the calls of the file storages
(unix only) and checks the order of the sync of the folder.

```bash
# 500 cases from a new start seed (the test prints the start seed)
RSQLITE_PROPERTY_CASES=500 cargo test --lib tests_crash -- --nocapture
# run the one case of a seed again
RSQLITE_PROPERTY_SEED=42 cargo test --lib tests_crash
```

`rsqlite` does not accept `PRAGMA page_size`. To run the SQL of a report by
hand, put the part under `-- schema` in the file `schema.sql` and the
statements in `statements.sql`. The reference program makes the file with the
schema, which sets the page size. Then each program runs the statements on a
copy of that file:

```bash
sqlite3 ours.db < schema.sql && cp ours.db theirs.db
rsqlite ours.db "$(cat statements.sql)"
sqlite3 theirs.db < statements.sql
sqlite3 ours.db "PRAGMA integrity_check"
```

See [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md).
Report a vulnerability as described in [SECURITY.md](SECURITY.md).
The threat model is in [docs/threat-model.md](docs/threat-model.md).

## License

MIT. See [LICENSE](LICENSE).
