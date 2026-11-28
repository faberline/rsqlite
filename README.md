# rsqlite

SQLite made again in Rust.

`rsqlite` is an independent project. Its goal is a library that reads and writes
SQLite 3 database files and accepts the SQLite SQL dialect, with no C code in
the product.

## Status

The work on the first version (the MVP) is in progress. The crate reads a
database file and runs `SELECT` on one table. It cannot change a database
yet. The version is `0.0.0` and the crate is not published.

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
- The differential test harness. It runs SQL in the `sqlite3` program of the
  reference version and gives the result to a test.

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

- Only `SELECT` runs. The parser reads the other statements of the first
  version, and nothing runs them yet.
- In a `SELECT`: no join, no subquery, no function, no aggregate, no
  arithmetic, no `LIKE`, `IN` or `BETWEEN`, no `GROUP BY`, no `DISTINCT`, and
  no use of an index.
- No write path, no journal and no write-ahead log (WAL). A database with a WAL
  file that is not empty does not open.
- No locks and no access from more than one process.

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
