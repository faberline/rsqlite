//! The command-line program: `rsqlite <database file> "<SQL>"`.

use std::ffi::OsString;
use std::io::{stderr, stdout};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    ExitCode::from(rsqlite::run_cli(
        &args,
        &mut stdout().lock(),
        &mut stderr().lock(),
    ))
}
