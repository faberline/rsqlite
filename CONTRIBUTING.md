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

CI runs the same commands (see `.github/workflows/ci.yml`).
