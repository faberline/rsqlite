//! The package name, version and targets of the crate, and the docs that name them.

const CARGO_TOML: &str = include_str!("../../Cargo.toml");
const README: &str = include_str!("../../README.md");
const READINESS: &str = include_str!("../../docs/release/0.1.0-readiness.md");

/// The lines of the table `header` (for example `[lib]`), up to the next table.
fn table(text: &str, header: &str) -> String {
    let mut inside = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == header;
            continue;
        }
        if inside {
            lines.push(trimmed);
        }
    }
    lines.join("\n")
}

#[test]
fn package_is_named_rsqlite_db_at_0_2_0() {
    assert!(
        CARGO_TOML
            .lines()
            .any(|l| l.trim() == r#"name = "rsqlite-db""#),
        "Cargo.toml must name the package rsqlite-db"
    );
    assert!(
        CARGO_TOML
            .lines()
            .any(|l| l.trim() == r#"version = "0.2.0""#),
        "Cargo.toml must have version 0.2.0"
    );
}

#[test]
fn publish_is_not_disabled() {
    assert!(
        !CARGO_TOML.lines().any(|l| l.trim() == "publish = false"),
        "Cargo.toml must not contain publish = false"
    );
}

#[test]
fn library_and_program_keep_the_name_rsqlite() {
    let lib = table(CARGO_TOML, "[lib]");
    assert!(
        lib.lines().any(|l| l == r#"name = "rsqlite""#),
        "[lib] must be named rsqlite, found: {lib:?}"
    );
    let bin = table(CARGO_TOML, "[[bin]]");
    assert!(
        bin.lines().any(|l| l == r#"name = "rsqlite""#),
        "[[bin]] must be named rsqlite, found: {bin:?}"
    );
    assert!(!env!("CARGO_BIN_EXE_rsqlite").is_empty());
}

#[test]
fn readme_and_readiness_name_the_package() {
    assert!(README.contains("rsqlite-db"), "README must name rsqlite-db");
    assert!(
        README.contains("cargo add rsqlite-db"),
        "README must show cargo add rsqlite-db"
    );
    assert!(
        READINESS.contains("rsqlite-db"),
        "the readiness report must name rsqlite-db"
    );
}
