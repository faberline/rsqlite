//! The SQL parser gets each input. A statement and an error are both a
//! correct result; a panic, a stack overflow and a run without end are not.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(sql) = std::str::from_utf8(data) {
        rsqlite::fuzzing::parse(sql);
    }
});
