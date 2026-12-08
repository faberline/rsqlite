//! Tests of the differential test harness itself.

use crate::reference::{self, TempDir, Val};
use std::path::Path;
use std::process::Command;

#[test]
fn the_reference_program_has_the_pinned_version() {
    let line = reference::check_program(&reference::program(), &reference::reference_version())
        .expect("the reference program is ready");
    // The CI log shows the version that the tests used.
    println!("reference sqlite3: {line}");
    assert!(line.starts_with("3.54.1 "), "{line}");
}

#[test]
fn a_database_from_the_harness_has_the_magic_string() {
    let dir = TempDir::new("magic");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a);").unwrap();
    let bytes = std::fs::read(&db).unwrap();
    assert!(rsqlite::has_sqlite3_magic(&bytes));
}

#[test]
fn the_harness_reads_the_five_value_kinds() {
    let dir = TempDir::new("kinds");
    let db = dir.file("a.db");
    reference::exec(
        &db,
        "CREATE TABLE t(a, b);
         INSERT INTO t VALUES (NULL, 42), (-7, 0.5), ('it''s, a\nline', x'00ff10'), ('', x'');",
    )
    .unwrap();
    let rows = reference::query(&db, "SELECT a, b FROM t ORDER BY rowid;").unwrap();
    assert_eq!(
        rows,
        vec![
            vec![Val::Null, Val::Int(42)],
            vec![Val::Int(-7), Val::Real(0.5)],
            vec![
                Val::Text("it's, a\nline".to_string()),
                Val::Blob(vec![0x00, 0xff, 0x10])
            ],
            vec![Val::Text(String::new()), Val::Blob(Vec::new())],
        ]
    );
}

#[test]
fn real_values_keep_all_their_bits() {
    let dir = TempDir::new("reals");
    let db = dir.file("a.db");
    let rows = reference::query(
        &db,
        "SELECT 0.1, 0.1+0.2, 1.0/3, 1e300, 5e-324, 1.7976931348623157e308, 1e999, -1e999, 9007199254740992.0;",
    )
    .unwrap();
    let want = [
        0.1,
        0.1 + 0.2,
        1.0 / 3.0,
        1e300,
        5e-324,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        9007199254740992.0,
    ];
    let got: Vec<Val> = rows.into_iter().next().unwrap();
    let want: Vec<Val> = want.iter().map(|r| Val::Real(*r)).collect();
    assert_eq!(got, want);
}

#[test]
fn a_query_with_no_rows_gives_an_empty_list() {
    let dir = TempDir::new("empty");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE t(a);").unwrap();
    assert_eq!(
        reference::query(&db, "SELECT * FROM t;").unwrap(),
        Vec::<Vec<Val>>::new()
    );
}

#[test]
fn an_sql_error_is_an_error() {
    let dir = TempDir::new("sqlerror");
    let db = dir.file("a.db");
    let err = reference::query(&db, "SELECT * FROM no_such_table;").unwrap_err();
    assert!(err.contains("no such table"), "{err}");
}

#[test]
fn an_absent_program_fails_with_a_clear_message() {
    let err = reference::check_program(Path::new("/no/such/folder/sqlite3"), "3.54.1").unwrap_err();
    assert!(err.contains("is not at /no/such/folder/sqlite3"), "{err}");
    assert!(err.contains("scripts/fetch-sqlite3.sh"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_program_with_another_version_fails_with_a_clear_message() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("otherversion");
    let fake = dir.file("sqlite3");
    std::fs::write(&fake, "#!/bin/sh\necho '3.0.0 2001-01-01 00:00:00 fake'\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // On Linux, a test thread that starts a program at the same time can
    // keep the new file open for writing for a short time. Then the start of
    // the fake program fails with "Text file busy" (os error 26), and a new
    // try works.
    let mut err = reference::check_program(&fake, "3.54.1").unwrap_err();
    for _ in 0..100 {
        if !err.contains("os error 26") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        err = reference::check_program(&fake, "3.54.1").unwrap_err();
    }
    assert!(err.contains("reports version `3.0.0`"), "{err}");
    assert!(err.contains("reference version is 3.54.1"), "{err}");
}

#[cfg(unix)]
#[test]
fn the_fetch_script_fails_on_a_wrong_checksum() {
    let dir = TempDir::new("checksum");
    let wrong = dir.file("wrong.zip");
    std::fs::write(&wrong, b"this is not the official file").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/fetch-sqlite3.sh");
    let out = Command::new("sh")
        .arg(script)
        .arg(dir.file("out"))
        .env("SQLITE3_REF_LOCAL_FILE", &wrong)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error: SHA3-256 of"), "{stderr}");
    assert!(!dir.file("out/sqlite3").exists());
}

#[test]
fn the_env_file_names_the_version_and_the_checksum() {
    let text = "A=\"1\"\nSQLITE3_REF_VERSION=\"9.9.9\"\n";
    assert_eq!(
        reference::env_value(text, "SQLITE3_REF_VERSION").as_deref(),
        Some("9.9.9")
    );
    assert_eq!(reference::env_value(text, "MISSING"), None);
    assert_eq!(reference::reference_version(), "3.54.1");
}

#[test]
fn bad_output_is_an_error() {
    assert!(reference::parse_quote_output("'no end").is_err());
    assert!(reference::parse_quote_output("1,2").is_err());
    assert!(reference::parse_quote_output("x'zz'\n").is_err());
    assert!(reference::parse_quote_output("word\n").is_err());
    assert!(reference::parse_quote_output("'a'b\n").is_err());
    assert_eq!(format!("{}", Val::Int(1)), "Int(1)");
}

#[test]
fn a_temp_dir_is_removed_on_drop() {
    let path = {
        let dir = TempDir::new("drop");
        std::fs::write(dir.file("x"), b"x").unwrap();
        dir.path().to_path_buf()
    };
    assert!(!path.exists());
}
