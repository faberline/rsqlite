//! The differential test harness: the reference `sqlite3` program.
//!
//! The program has one fixed version. `scripts/fetch-sqlite3.sh` gets it from
//! the official download and checks its SHA3-256. The harness does not use a
//! `sqlite3` from the `PATH`.

use std::fmt;
use std::io::{BufRead, BufReader, PipeReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The file that names the reference version.
const REFERENCE_ENV: &str = include_str!("../../scripts/sqlite3-reference.env");

/// One SQL value, as the reference program printed it.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl fmt::Display for Val {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// An rsqlite value as a harness value, for a comparison.
pub fn to_val(value: &rsqlite::Value) -> Val {
    match value {
        rsqlite::Value::Null => Val::Null,
        rsqlite::Value::Integer(i) => Val::Int(*i),
        rsqlite::Value::Real(r) => Val::Real(*r),
        rsqlite::Value::Text(t) => Val::Text(t.clone()),
        rsqlite::Value::Blob(b) => Val::Blob(b.clone()),
    }
}

/// The reference version, for example `3.54.1`.
pub fn reference_version() -> String {
    env_value(REFERENCE_ENV, "SQLITE3_REF_VERSION").expect("the env file names the version")
}

/// Read `KEY="value"` from the text of the env file.
pub fn env_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix(key)?.strip_prefix('=')?;
        Some(rest.trim().trim_matches('"').to_string())
    })
}

/// The folder for test files. Cargo sets `CARGO_TARGET_TMPDIR` for the
/// integration test binary only; the unit tests of the crate use the system
/// temporary folder.
fn tmp_root() -> PathBuf {
    match option_env!("CARGO_TARGET_TMPDIR") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::temp_dir(),
    }
}

/// The path where the tests look for the reference program.
pub fn program_path() -> PathBuf {
    match std::env::var_os("RSQLITE_SQLITE3") {
        Some(p) => PathBuf::from(p),
        None => tmp_root().join("sqlite3-ref/sqlite3"),
    }
}

/// Check that `program` exists and reports the version `want`.
pub fn check_program(program: &Path, want: &str) -> Result<String, String> {
    let out = Command::new(program)
        .arg("--version")
        .output()
        .map_err(|e| {
            format!(
                "the reference sqlite3 program is not at {}: {e}. \
                 Run `sh scripts/fetch-sqlite3.sh` first, or set RSQLITE_SQLITE3.",
                program.display()
            )
        })?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let version = text.split_whitespace().next().unwrap_or("").to_string();
    if version != want {
        return Err(format!(
            "the program at {} reports version `{version}`, but the reference version is {want}. \
             Run `sh scripts/fetch-sqlite3.sh`.",
            program.display()
        ));
    }
    Ok(text.trim().to_string())
}

/// The checked reference program. It panics with a clear message when the
/// program is absent or has another version.
pub fn program() -> PathBuf {
    let path = program_path();
    match check_program(&path, &reference_version()) {
        Ok(_) => path,
        Err(message) => panic!("{message}"),
    }
}

/// Run a script of SQL and dot-commands. Returns the standard output.
pub fn run_script(db: &Path, script: &str) -> Result<String, String> {
    let mut child = Command::new(program())
        .arg("-batch")
        .arg("-bail")
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the reference program: {e}"))?;
    // A thread writes the script while this thread reads the output. With
    // one thread, a long script and a long output would wait for each other.
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let bytes = script.as_bytes().to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&bytes));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("cannot wait for the reference program: {e}"))?;
    // With `-bail`, the program can stop before it reads all of the script.
    let _ = writer.join();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    String::from_utf8(out.stdout).map_err(|e| format!("the output is not UTF-8: {e}"))
}

/// Run SQL that changes the database. The output is not read.
pub fn exec(db: &Path, sql: &str) -> Result<(), String> {
    run_script(db, sql).map(|_| ())
}

/// Run SQL and return the rows of all its queries.
pub fn query(db: &Path, sql: &str) -> Result<Vec<Vec<Val>>, String> {
    let out = run_script(db, &format!(".mode quote --escape off\n{sql}\n"))?;
    parse_quote_output(&out)
}

/// Parse the output of `.mode quote --escape off`: one row on each line,
/// values with a comma between them. A text value can hold a line break or a
/// comma between its quote marks.
pub fn parse_quote_output(out: &str) -> Result<Vec<Vec<Val>>, String> {
    let bytes = out.as_bytes();
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let (value, next) = parse_value(out, at)?;
        row.push(value);
        at = next;
        match bytes.get(at) {
            Some(b',') => at += 1,
            Some(b'\n') => {
                at += 1;
                rows.push(std::mem::take(&mut row));
            }
            other => return Err(format!("unexpected {other:?} at byte {at}")),
        }
    }
    if !row.is_empty() {
        return Err("the output does not end with a line break".to_string());
    }
    Ok(rows)
}

fn parse_value(out: &str, at: usize) -> Result<(Val, usize), String> {
    let bytes = out.as_bytes();
    match bytes[at] {
        b'\'' => {
            let (text, next) = quoted(out, at)?;
            Ok((Val::Text(text), next))
        }
        b'x' | b'X' if bytes.get(at + 1) == Some(&b'\'') => {
            let (hex, next) = quoted(out, at + 1)?;
            let blob = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16))
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|e| format!("bad blob `{hex}`: {e}"))?;
            Ok((Val::Blob(blob), next))
        }
        _ => {
            let end = out[at..]
                .find([',', '\n'])
                .map(|n| at + n)
                .unwrap_or(out.len());
            let word = &out[at..end];
            Ok((bare_word(word)?, end))
        }
    }
}

/// A quoted string that starts at `at`. Two quote marks mean one.
fn quoted(out: &str, at: usize) -> Result<(String, usize), String> {
    let bytes = out.as_bytes();
    let mut text = Vec::new();
    let mut i = at + 1;
    loop {
        match bytes.get(i) {
            None => return Err(format!("no end of the string that starts at byte {at}")),
            Some(b'\'') if bytes.get(i + 1) == Some(&b'\'') => {
                text.push(b'\'');
                i += 2;
            }
            Some(b'\'') => {
                let text = String::from_utf8(text).map_err(|e| e.to_string())?;
                return Ok((text, i + 1));
            }
            Some(b) => {
                text.push(*b);
                i += 1;
            }
        }
    }
}

fn bare_word(word: &str) -> Result<Val, String> {
    match word {
        "NULL" => Ok(Val::Null),
        "Inf" => Ok(Val::Real(f64::INFINITY)),
        "-Inf" => Ok(Val::Real(f64::NEG_INFINITY)),
        _ => {
            if let Ok(i) = word.parse::<i64>() {
                return Ok(Val::Int(i));
            }
            word.parse::<f64>()
                .map(Val::Real)
                .map_err(|e| format!("bad value `{word}`: {e}"))
        }
    }
}

/// The reference program as a second connection that stays open. It reads
/// its commands from a pipe, so a test can run SQL in it between the steps
/// of `rsqlite`. Its errors come on the same pipe as its output.
pub struct Sqlite3 {
    child: Child,
    input: ChildStdin,
    output: BufReader<PipeReader>,
}

/// The line that ends the output of each [`Sqlite3::run`].
const DONE: &str = "-- sqlite3 done --";

impl Sqlite3 {
    pub fn open(db: &Path) -> Sqlite3 {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut child = Command::new(program())
            .arg(db)
            .stdin(Stdio::piped())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        Sqlite3 {
            child,
            input,
            output: BufReader::new(reader),
        }
    }

    /// Run `sql` and return its output and its error lines.
    pub fn run(&mut self, sql: &str) -> String {
        writeln!(self.input, "{sql}\n.print '{DONE}'").unwrap();
        self.input.flush().unwrap();
        let mut out = String::new();
        loop {
            let mut line = String::new();
            let read = self.output.read_line(&mut line).unwrap();
            assert!(read > 0, "sqlite3 stopped; output: {out}");
            if line.trim_end() == DONE {
                return out;
            }
            out.push_str(&line);
        }
    }

    /// Stop the program at once (SIGKILL on unix), as a crash would.
    pub fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Sqlite3 {
    fn drop(&mut self) {
        let _ = writeln!(self.input, ".quit");
        let _ = self.input.flush();
        let _ = self.child.wait();
    }
}

/// A folder for the files of one test. The folder is removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = tmp_root().join(format!("it-{}-{n}-{name}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).expect("remove an old test folder");
        }
        std::fs::create_dir_all(&path).expect("create the test folder");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
