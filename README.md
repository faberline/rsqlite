# rsqlite

SQLite made again in Rust.

`rsqlite` is an independent project. Its goal is a library that reads and writes
SQLite 3 database files and accepts the SQLite SQL dialect, with no C code in
the product.

## Status

The work on the first version (the MVP) is in progress. The crate reads a
database file and runs `SELECT` on one table. `CREATE TABLE`, `INSERT`,
`DELETE` and `UPDATE` change a database, with transactions. The version is
`0.0.0` and the crate is not published.

What exists:

- The parser of the database header, and a page reader that gives the bytes of
  page N of a database file.
- The decoder of varints and records: the bytes of one row into values.
- The table B-tree reader: every row of a table in rowid order, with
  overflow pages.
- The schema reader: the tables, indexes, views and triggers of a database.
- A coverage ratchet in CI. The line coverage baseline is in `aw.toml`.
- The SQL tokenizer and parser for the statements of the first version:
  `SELECT`, `CREATE TABLE`, `INSERT`, `DELETE`, `UPDATE`, `BEGIN`, `COMMIT`
  and `ROLLBACK`. A feature that `rsqlite` does not have gives the error
  "unsupported" with the name of the feature.
- `SELECT` on one table by a full table scan: `Database::open` and
  `Database::query`. A query has a list of result columns or `*`, `WHERE`
  with comparisons, `AND`, `OR` and `NOT`, `ORDER BY`, `LIMIT` and `OFFSET`.
  The text of a real number and the comparison of values are the same as in
  the reference version. A view, a virtual table and a table
  `WITHOUT ROWID` give the error "unsupported".
- Page writes in a transaction: `Pager::begin`, `write_page`,
  `allocate_page`, `free_page`, `commit` and `rollback`. A commit first
  writes the old pages to a rollback journal, the file `<database>-journal`,
  in the format of the reference version. When a process stops in a commit,
  the next open puts the old pages back. The reference version also puts back
  a journal that `rsqlite` left, and `rsqlite` puts back a journal that the
  reference version left. Tests stop a commit at each step and examine the
  file.
- A file that does not exist opens as an empty database. The first commit
  makes the file.
- `CREATE TABLE` and `INSERT` through `Database::query`. Each statement is
  one transaction: all of it is in the file, or none of it. `INSERT` has
  `VALUES` with one or more rows, a column list, `DEFAULT VALUES`, constant
  defaults, `NOT NULL`, an `INTEGER PRIMARY KEY` column and the column
  affinity rules. The table B-tree grows by page splits. A large row uses
  overflow pages. Tests examine each written file with `PRAGMA
  integrity_check` of the reference version and compare the content with a
  file that the reference version wrote from the same statements.
- `DELETE` and `UPDATE` with `WHERE`, by a full table scan. `UPDATE` can
  change the rowid. A table that loses all its rows gives its pages to the
  list of free pages, and later rows use them again.
- `BEGIN`, `COMMIT` (or `END`) and `ROLLBACK`. The changes of a transaction
  are in the database file only after `COMMIT`. A statement that gives an
  error in a transaction changes nothing, and the earlier statements of the
  transaction stay.
- The command-line program `rsqlite <database file> "<SQL>"`. See
  [Use](#use).
- The differential test harness. It runs SQL in the `sqlite3` program of the
  reference version and gives the result to a test.

## Use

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
   code. The real `sqlite3` is used only by tests, as a separate program.

## Not there yet

- No `DROP TABLE`, no `ALTER TABLE`, no `CREATE INDEX`, no `SAVEPOINT` and
  no `PRAGMA`.
- `DELETE` and `UPDATE` have no `ORDER BY`, no `LIMIT` and no `RETURNING`.
- `DELETE` does not merge pages that have few rows. The file is correct, and
  it can be larger than the file that the reference version makes.
- A transaction keeps its changed pages in memory until `COMMIT`.
- `BEGIN IMMEDIATE` and `BEGIN EXCLUSIVE` are the same as `BEGIN`: the first
  change of the transaction takes the write lock.
- A table is read-only when it has an index, a trigger, a `UNIQUE` or `CHECK`
  constraint, a primary key that is not `INTEGER PRIMARY KEY`,
  `AUTOINCREMENT`, or a default that is an expression. `CREATE TABLE`
  refuses a table that would be read-only.
- A database with UTF-16 text is read-only.
- No schema name before a table name (`main.t`).
- `INSERT` has no `SELECT` source, no `OR REPLACE` and no `RETURNING`.
- When the largest rowid of a table is in use, an `INSERT` without a rowid
  gives the error "unsupported". The reference version tries other rowids.
- The pages of a file that `rsqlite` wrote are valid, and they are not
  byte-for-byte the pages that the reference version writes for the same
  statements.
- In a `SELECT`: no join, no subquery, no function, no aggregate, no
  arithmetic, no `LIKE`, `IN` or `BETWEEN`, no `GROUP BY`, no `DISTINCT`, and
  no use of an index.
- No write-ahead log (WAL). A database with a WAL file that is not empty does
  not open. A database in WAL mode and a database with auto-vacuum are
  read-only.
- A journal that names a master journal (a transaction on more than one
  database file) is put back without a check of the master journal.
- The write lock is not the lock of the reference version. A transaction of
  `rsqlite` locks the whole file with `flock`. The `sqlite3` program uses
  other locks, and on Linux it does not see this lock. Do not use `rsqlite`
  and `sqlite3` on one database file at the same time. A reader in `rsqlite`
  takes no lock.

The first milestone, `rsqlite@0.1.0`, is the MVP: read a database file that
SQLite 3.54.1 wrote, `SELECT` with `WHERE`, `ORDER BY` and `LIMIT` by a full
scan of one table, `CREATE TABLE`, `INSERT`, `DELETE` and `UPDATE` with
rollback-journal transactions, and a small command-line program. Indexes,
joins, aggregates and WAL are not in the MVP. See the
[issues](https://github.com/faberline/rsqlite/issues).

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

See [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md).
Report a vulnerability as described in [SECURITY.md](SECURITY.md).
The threat model is in [docs/threat-model.md](docs/threat-model.md).

## License

MIT. See [LICENSE](LICENSE).
