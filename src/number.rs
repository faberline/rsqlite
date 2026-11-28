//! Conversions between numbers and text.
//!
//! The results are the same as those of SQLite 3.54.1, digit for digit.

mod convert;
mod pow10;
mod text;

pub(crate) use text::{format_real, parse_real};
