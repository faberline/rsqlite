//! The command-line program: `rsqlite <database file> "<SQL>"`.

use crate::db::{display_value, Database};
use std::ffi::OsString;
use std::io::Write;

const USAGE: &str = "usage: rsqlite <database file> \"<SQL>\"";

/// Run the command-line program with the arguments `args`, without the name
/// of the program. Returns the exit code.
///
/// The rows of each `SELECT` go to `out`: one row on each line, with `|`
/// between the values. An error goes to `err` and gives the exit code 1.
/// A wrong use gives the usage on `err` and the exit code 2.
pub fn run_cli(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let [file, sql] = args else {
        let _ = writeln!(err, "{USAGE}");
        return 2;
    };
    let sql = sql.to_string_lossy();
    let mut print = |row: &[crate::Value]| {
        let values: Vec<String> = row.iter().map(display_value).collect();
        // A reader that went away is not an error of the statement.
        let _ = writeln!(out, "{}", values.join("|"));
    };
    let result = Database::open(file).and_then(|mut db| {
        db.execute(&sql, &mut |result| {
            result.rows.iter().for_each(|row| print(row));
        })
    });
    match result {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "Error: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> (u8, String, String) {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_cli(&args, &mut out, &mut err);
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        (code, text(out), text(err))
    }

    #[test]
    fn the_rows_of_each_select_are_printed() {
        // The file does not exist: it is an empty database.
        let file = "/nonexistent/rsqlite/cli.db";
        let sql = "SELECT 1, 'two', NULL, 2.5; SELECT name FROM sqlite_schema; SELECT x'6869'";
        let (code, out, err) = run(&[file, sql]);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, "1|two||2.5\nhi\n", "")
        );
    }

    #[test]
    fn an_error_gives_code_1_after_the_rows_before_it() {
        let file = "/nonexistent/rsqlite/cli.db";
        let (code, out, err) = run(&[file, "SELECT 1; SELECT a FROM nope; SELECT 2"]);
        assert_eq!((code, out.as_str()), (1, "1\n"));
        assert_eq!(err, "Error: no such table: nope\n");
    }

    #[test]
    fn a_wrong_use_gives_code_2() {
        for args in [&[][..], &["a.db"], &["a.db", "SELECT 1", "more"]] {
            let (code, out, err) = run(args);
            assert_eq!((code, out.as_str()), (2, ""));
            assert_eq!(err, format!("{USAGE}\n"));
        }
    }
}
