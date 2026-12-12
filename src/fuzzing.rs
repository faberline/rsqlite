//! The entries of the fuzz targets in `fuzz/`. cargo-fuzz builds the crate
//! with `--cfg fuzzing`; a normal build does not have this module.

/// Parse each statement of `sql`, to the end or to the first error.
pub fn parse(sql: &str) {
    let mut from = 0;
    while let Ok(Some((_, next))) = crate::sql::parse_statement(sql, from) {
        from = next;
    }
}
