//! The CAST operator.

use super::arith::{integer_prefix, to_number};
use super::compare::{apply_affinity, number_to_text};
use crate::sql::Affinity;
use crate::value::Value;

/// `CAST(value AS type)`: the value with the storage class of the affinity.
pub(crate) fn cast(value: Value, affinity: Affinity) -> Value {
    if value == Value::Null {
        return Value::Null;
    }
    match affinity {
        Affinity::Text => match value {
            Value::Integer(_) | Value::Real(_) => Value::Text(number_to_text(&value).unwrap()),
            Value::Blob(bytes) => Value::Text(String::from_utf8_lossy(&bytes).into_owned()),
            text => text,
        },
        Affinity::Blob => match value {
            Value::Text(text) => Value::Blob(text.into_bytes()),
            Value::Integer(_) | Value::Real(_) => {
                Value::Blob(number_to_text(&value).unwrap().into_bytes())
            }
            blob => blob,
        },
        // Text and a blob give only the integer digits at their start, so
        // `'1e3'` is 1. A real is cut toward zero.
        Affinity::Integer => match &value {
            Value::Text(text) => Value::Integer(integer_prefix(text.as_bytes())),
            Value::Blob(bytes) => Value::Integer(integer_prefix(bytes)),
            // NULL was handled above, so the number is always there.
            _ => match to_number(&value).unwrap_or(Value::Null) {
                Value::Real(r) => Value::Integer(r as i64),
                number => number,
            },
        },
        Affinity::Real => match to_number(&value).unwrap_or(Value::Null) {
            Value::Integer(i) => Value::Real(i as f64),
            number => number,
        },
        Affinity::Numeric => match to_number(&value).unwrap_or(Value::Null) {
            Value::Real(r) => apply_affinity(Value::Real(r), Affinity::Numeric),
            number => number,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::number::format_real;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn null_gives_null_for_every_affinity() {
        for affinity in [
            Affinity::Text,
            Affinity::Blob,
            Affinity::Integer,
            Affinity::Real,
            Affinity::Numeric,
        ] {
            assert_eq!(cast(Value::Null, affinity), Value::Null);
        }
    }

    #[test]
    fn text_cast_of_numbers_and_blobs() {
        assert_eq!(cast(Value::Integer(5), Affinity::Text), text("5"));
        assert_eq!(cast(Value::Real(1.5), Affinity::Text), text("1.5"));
        assert_eq!(
            cast(Value::Real(1e300), Affinity::Text),
            text(&format_real(1e300))
        );
        assert_eq!(
            cast(Value::Blob(b"ab".to_vec()), Affinity::Text),
            text("ab")
        );
        assert_eq!(cast(text("x"), Affinity::Text), text("x"));
    }

    #[test]
    fn blob_cast_of_text_and_numbers() {
        assert_eq!(
            cast(text("ab"), Affinity::Blob),
            Value::Blob(b"ab".to_vec())
        );
        assert_eq!(
            cast(Value::Integer(12), Affinity::Blob),
            Value::Blob(b"12".to_vec())
        );
        assert_eq!(
            cast(Value::Real(1.5), Affinity::Blob),
            Value::Blob(b"1.5".to_vec())
        );
        assert_eq!(
            cast(Value::Blob(b"\xff".to_vec()), Affinity::Blob),
            Value::Blob(b"\xff".to_vec())
        );
    }

    #[test]
    fn integer_cast_of_text_and_reals() {
        assert_eq!(cast(text("12abc"), Affinity::Integer), Value::Integer(12));
        assert_eq!(cast(text(" 3 "), Affinity::Integer), Value::Integer(3));
        assert_eq!(cast(text("1e3"), Affinity::Integer), Value::Integer(1));
        assert_eq!(cast(text("0x10"), Affinity::Integer), Value::Integer(0));
        assert_eq!(cast(text(""), Affinity::Integer), Value::Integer(0));
        assert_eq!(cast(text("abc"), Affinity::Integer), Value::Integer(0));
        assert_eq!(cast(text("1.5"), Affinity::Integer), Value::Integer(1));
        assert_eq!(cast(text("-1.9"), Affinity::Integer), Value::Integer(-1));
        assert_eq!(cast(Value::Real(1.9), Affinity::Integer), Value::Integer(1));
        assert_eq!(
            cast(Value::Real(-1.9), Affinity::Integer),
            Value::Integer(-1)
        );
        assert_eq!(
            cast(Value::Real(1e300), Affinity::Integer),
            Value::Integer(i64::MAX)
        );
        assert_eq!(
            cast(Value::Real(-1e300), Affinity::Integer),
            Value::Integer(i64::MIN)
        );
        assert_eq!(
            cast(text("9223372036854775808"), Affinity::Integer),
            Value::Integer(i64::MAX)
        );
        assert_eq!(
            cast(Value::Blob(b"1".to_vec()), Affinity::Integer),
            Value::Integer(1)
        );
    }

    #[test]
    fn real_cast_of_integers_and_text() {
        assert_eq!(cast(Value::Real(2.5), Affinity::Real), Value::Real(2.5));
        assert_eq!(
            cast(Value::Integer(5), Affinity::Integer),
            Value::Integer(5)
        );
        assert_eq!(cast(Value::Integer(3), Affinity::Real), Value::Real(3.0));
        assert_eq!(cast(text("2.5x"), Affinity::Real), Value::Real(2.5));
        assert_eq!(cast(text("abc"), Affinity::Real), Value::Real(0.0));
        assert_eq!(
            cast(Value::Blob(b"7".to_vec()), Affinity::Real),
            Value::Real(7.0)
        );
    }

    #[test]
    fn numeric_cast_of_text_and_reals() {
        assert_eq!(cast(text("1e3"), Affinity::Numeric), Value::Integer(1000));
        assert_eq!(cast(text("1.5"), Affinity::Numeric), Value::Real(1.5));
        assert_eq!(cast(text("12abc"), Affinity::Numeric), Value::Integer(12));
        assert_eq!(cast(text("abc"), Affinity::Numeric), Value::Integer(0));
        assert_eq!(cast(Value::Real(2.0), Affinity::Numeric), Value::Integer(2));
        assert_eq!(
            cast(Value::Real(1e300), Affinity::Numeric),
            Value::Real(1e300)
        );
        assert_eq!(
            cast(Value::Integer(5), Affinity::Numeric),
            Value::Integer(5)
        );
    }
}
