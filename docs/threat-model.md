# Threat model

State: draft. The crate has the `Database` API (`src/db.rs`) with the file reader and writer.

## What an attacker controls

- **The database file.** A caller can open a file from an unknown source. Every
  byte of the file is untrusted input: the header, the page contents, the
  pointers between pages and the record sizes.
- **The SQL text.** A caller can pass SQL text from an unknown source.

## Rules

- A malformed file or a malformed statement gives an error. It does not cause a
  panic, a read outside a buffer, a loop without an end or memory use without a
  limit.
- The SQL parser has a limit for the depth of a statement (see "The limits of
  depth" in the README), so a deep statement gives an error and not a stack
  overflow. A long chain of views, common table expressions or triggers has no
  limit yet: it can stop the program with a stack overflow.
  A statement at the limits needs a stack of 2 MiB in a release
  build and 8 MiB in a debug build: a debug build on a thread with a smaller
  stack can stop with a stack overflow below the limits.
- A fuzz target gives random text to the SQL parser (`fuzz/fuzz_targets/parse.rs`).
  A second target gives random bytes as a database file to the reader and the
  writer (`fuzz/fuzz_targets/open.rs`). CI runs each target for 60 seconds on
  each change. A damaged file gives `Error::Corrupt` and not a panic, and the
  test `tests/it/corrupt.rs` checks that a changed file that the reference
  program calls `ok` gives the same rows.
  The target does not read a view and does not change a file that has a view
  or a trigger: the SQL of a view in a changed file can run without end.
- The crate forbids `unsafe` code.
- The product links no C code.

## Third-party components in the request path

None. rsqlite is a library. It has no ingress, no proxy and no sidecar.

## Supply chain

- The product has no dependency now.
- CI runs `cargo deny check` on each change. A daily workflow checks new
  advisories on the default branch.
- CI actions are pinned to a commit SHA.
