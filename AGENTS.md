# rsqlite repository instructions

rsqlite is one pure Rust library crate: SQLite made again in Rust.

## Output style

- Write in the user's language. Keep paths, commands and exact output contracts intact.
- Use ASD-STE100 Simplified Technical English: active voice, short sentences, one idea in each sentence.
- Report what changed, what passed, what is unknown and the next action.
- Offer at most two choices and recommend one.

## Scope

- The product is pure Rust. Do not add a dependency that compiles or links C code to the product, for example `libsqlite3-sys` or `rusqlite`.
- Do not add `unsafe` code. `Cargo.toml` forbids it.
- The real `sqlite3` is a test oracle only. A test may run it as a separate program.
- The reference version is SQLite 3.54.1. Tests use the `sqlite3` program of that version from the official sqlite.org download, with a verified checksum. Do not use the `sqlite3` of the runner or of the machine. A move to another reference version is a separate issue.
- Do not copy source code, test files or documentation text from SQLite or from another database project into this repo. Use the public file format and SQL documentation as the reference, and write the code and the tests new.
- Keep the "Not there yet" list in `README.md` true. Update it when a feature lands.
- Do not write a secret, a token, a private host name, an e-mail address or a personal path in this repo. It is public.
- CI uses GitHub-hosted runners only. A job that costs money needs the owner's approval first.

## Issue work

- Work on a claimed issue only through the [`aw` CLI](https://github.com/faberline/aw): `aw claim`, the work, `aw report`.
  `aw` does the branch, push, pull request, merge and signal comment.
- Edit labels only in the plan step of the `aw-worker` skill.

## Rust

- Layout: [Rust layout standard](https://github.com/faberline/aw/blob/main/docs/standards/rust-layout.md). This repo has the one-package shape: no `[workspace]` table.
- `src/lib.rs` holds only `mod` and `pub use`. No `mod.rs` files.
- Tests: [Rust tests](https://github.com/faberline/aw/blob/main/docs/standards/rust-tests.md). Integration tests are one binary in `tests/it/`.
- Build output goes outside the checkout: set `CARGO_TARGET_DIR` on a developer machine.
- Before a commit, run what CI runs: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo deny check`, `cargo test --workspace --locked`.
- Do not delete or weaken a test to make it pass.
