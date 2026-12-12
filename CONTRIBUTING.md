# Contributing

Issue work goes through the `aw` CLI (`aw claim`, the work, `aw report`), as [AGENTS.md](AGENTS.md) says.

## Brief

rsqlite is one pure Rust library crate. The goal is in [README.md](README.md).

## Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo deny check
cargo test --workspace --locked
```

CI runs the same commands (see `.github/workflows/ci.yml`). CI also runs the
fuzz targets of `fuzz/` for a fixed time (see "Develop" in the README). The
test `tests/it/corrupt.rs` changes the seed files of the target `open` and
compares rsqlite with the reference program.

The property tests `tests/it/property.rs` and `src/btree/tests_property.rs`
make random statements and random B-tree changes from a seed. `cargo test`
runs a fixed list of seeds. `RSQLITE_PROPERTY_CASES=<n>` runs n cases from a
new start seed, and `RSQLITE_PROPERTY_SEED=<seed>` runs one case again (the
report of a failure names the seed). See "Develop" in the README, also for
how to run the SQL of a report by hand (`rsqlite` cannot set the page size).

The test `src/storage/tests_crash.rs` stops the commit of a random
transaction at each step and checks the three images that a loss of power can
leave (see "Develop" in the README). It uses the same two variables. A change
to `src/storage/journal.rs` or `src/storage/pager.rs` must keep it green, also
with `RSQLITE_PROPERTY_CASES=500`. The storage of the test is in
`src/storage/tests_faulty.rs`.
