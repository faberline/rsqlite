# rsqlite

SQLite made again in Rust.

`rsqlite` is an independent project. Its goal is a library that reads and writes
SQLite 3 database files and accepts the SQLite SQL dialect, with no C code in
the product.

## Status

This repository is a skeleton. It has no database function yet.

The crate has one constant and one function that recognize the first 16 bytes
of a SQLite 3 database file. The version is `0.0.0` and the crate is not
published.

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

- No page reader, no B-tree reader and no record decoder.
- No SQL parser, no planner and no execution.
- No write path, no journal and no write-ahead log (WAL).
- No locks and no access from more than one process.
- No differential test harness.
- No coverage baseline.

The first milestone, `rsqlite@0.1.0`, is a read-only slice: open an existing
database file and return all rows of one table. See the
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
