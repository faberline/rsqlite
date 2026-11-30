//! The scalar functions `typeof`, `length`, `abs`, `coalesce`, `ifnull`,
//! `nullif` and `iif`, with the rules of SQLite 3.54.1.

use super::arith::to_number;
use super::compare::{compare, number_to_text, truth, Conversion};
use crate::error::{Error, Result};
use crate::sql::CompareOp;
use crate::value::Value;

/// The least and the most arguments of a known function (`None` for no
/// most). `name` is in lower case. An unknown name gives `None`.
pub(crate) fn arity(name: &str) -> Option<(usize, Option<usize>)> {
    Some(match name {
        "typeof" | "length" | "abs" => (1, Some(1)),
        "ifnull" | "nullif" => (2, Some(2)),
        "coalesce" => (2, None),
        "iif" => (2, None),
        _ => return None,
    })
}

/// Calls the function `name` (in lower case) with its evaluated arguments.
/// The parser checks the count of the arguments with `arity`.
pub(crate) fn call(name: &str, args: Vec<Value>) -> Result<Value> {
    match name {
        "typeof" => Ok(Value::Text(type_name(&args[0]).into())),
        "length" => Ok(length(&args[0])),
        "abs" => abs(&args[0]),
        "coalesce" => Ok(args
            .into_iter()
            .find(|value| *value != Value::Null)
            .unwrap_or(Value::Null)),
        "ifnull" => Ok(if args[0] == Value::Null {
            args[1].clone()
        } else {
            args[0].clone()
        }),
        "nullif" => Ok(
            if compare(
                CompareOp::Eq,
                args[0].clone(),
                args[1].clone(),
                Conversion::None,
            ) == Value::Integer(1)
            {
                Value::Null
            } else {
                args[0].clone()
            },
        ),
        "iif" => Ok(iif(&args)),
        _ => Err(Error::Sql(format!("no such function: {name}"))),
    }
}

/// `iif(c1, v1, c2, v2, ..., else)`: the value of the first pair whose
/// condition is true. An odd count ends with the `else` value; an even count
/// with no true condition gives NULL.
fn iif(args: &[Value]) -> Value {
    let mut at = 0;
    while at + 1 < args.len() {
        if truth(&args[at]) == Some(true) {
            return args[at + 1].clone();
        }
        at += 2;
    }
    if args.len() % 2 == 1 {
        args[args.len() - 1].clone()
    } else {
        Value::Null
    }
}

/// The storage class of a value, as `typeof` gives it.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Integer(_) => "integer",
        Value::Real(_) => "real",
        Value::Text(_) => "text",
        Value::Blob(_) => "blob",
    }
}

/// The number of characters of text before its first NUL, the number of
/// bytes of a blob, and the characters of the text of a number.
fn length(value: &Value) -> Value {
    let count = match value {
        Value::Null => return Value::Null,
        Value::Text(text) => text
            .find('\0')
            .map_or(text.as_str(), |at| &text[..at])
            .chars()
            .count(),
        Value::Blob(bytes) => bytes.len(),
        number => number_to_text(number).unwrap_or_default().chars().count(),
    };
    Value::Integer(count as i64)
}

/// The absolute value. An integer that has no positive form is an error.
/// Text and a blob give the real of the number at their start.
fn abs(value: &Value) -> Result<Value> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::Integer(i) => Value::Integer(
            i.checked_abs()
                .ok_or_else(|| Error::Sql("integer overflow".into()))?,
        ),
        Value::Real(r) => Value::Real(r.abs()),
        Value::Text(_) | Value::Blob(_) => Value::Real(to_real(to_number(value)).abs()),
    })
}

/// The real of a number. No number gives 0.0.
fn to_real(number: Option<Value>) -> f64 {
    match number {
        Some(Value::Integer(i)) => i as f64,
        Some(Value::Real(r)) => r,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(i: i64) -> Value {
        Value::Integer(i)
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn typeof_gives_the_five_storage_classes() {
        assert_eq!(call("typeof", vec![Value::Null]).unwrap(), text("null"));
        assert_eq!(call("typeof", vec![int(1)]).unwrap(), text("integer"));
        assert_eq!(
            call("typeof", vec![Value::Real(1.5)]).unwrap(),
            text("real")
        );
        assert_eq!(call("typeof", vec![text("a")]).unwrap(), text("text"));
        assert_eq!(
            call("typeof", vec![Value::Blob(vec![1])]).unwrap(),
            text("blob")
        );
    }

    #[test]
    fn length_counts_characters_bytes_and_text_of_numbers() {
        assert_eq!(call("length", vec![Value::Null]).unwrap(), Value::Null);
        assert_eq!(call("length", vec![text("日本é")]).unwrap(), int(3));
        assert_eq!(call("length", vec![text("ab\0cd")]).unwrap(), int(2));
        assert_eq!(
            call("length", vec![Value::Blob(vec![1, 2])]).unwrap(),
            int(2)
        );
        assert_eq!(call("length", vec![int(12)]).unwrap(), int(2));
        assert_eq!(call("length", vec![Value::Real(1.5)]).unwrap(), int(3));
    }

    #[test]
    fn abs_of_numbers_text_and_blobs() {
        assert_eq!(call("abs", vec![int(-3)]).unwrap(), int(3));
        assert_eq!(
            call("abs", vec![Value::Real(-2.5)]).unwrap(),
            Value::Real(2.5)
        );
        assert_eq!(call("abs", vec![Value::Null]).unwrap(), Value::Null);
        assert_eq!(call("abs", vec![text("abc")]).unwrap(), Value::Real(0.0));
        assert_eq!(
            call("abs", vec![text("-12abc")]).unwrap(),
            Value::Real(12.0)
        );
        assert_eq!(call("abs", vec![text("-2.5x")]).unwrap(), Value::Real(2.5));
        assert_eq!(
            call("abs", vec![Value::Blob(b"-7".to_vec())]).unwrap(),
            Value::Real(7.0)
        );
    }

    #[test]
    fn abs_of_the_smallest_integer_overflows() {
        assert_eq!(
            call("abs", vec![int(i64::MIN)]).unwrap_err().to_string(),
            "integer overflow"
        );
    }

    #[test]
    fn coalesce_gives_the_first_value_that_is_not_null() {
        assert_eq!(
            call("coalesce", vec![Value::Null, Value::Null, int(3)]).unwrap(),
            int(3)
        );
        assert_eq!(
            call("coalesce", vec![Value::Null, Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn ifnull_gives_the_second_value_only_for_null() {
        assert_eq!(call("ifnull", vec![Value::Null, int(2)]).unwrap(), int(2));
        assert_eq!(call("ifnull", vec![int(1), int(2)]).unwrap(), int(1));
    }

    #[test]
    fn nullif_is_null_for_equal_values() {
        assert_eq!(call("nullif", vec![int(1), int(1)]).unwrap(), Value::Null);
        assert_eq!(call("nullif", vec![int(1), int(2)]).unwrap(), int(1));
    }

    #[test]
    fn iif_chooses_by_the_truth_of_the_condition() {
        assert_eq!(
            call("iif", vec![int(1), text("a"), text("b")]).unwrap(),
            text("a")
        );
        assert_eq!(
            call("iif", vec![int(0), text("a"), text("b")]).unwrap(),
            text("b")
        );
        assert_eq!(
            call("iif", vec![Value::Null, text("a"), text("b")]).unwrap(),
            text("b")
        );
    }

    #[test]
    fn iif_with_two_arguments_gives_null_when_the_condition_is_false() {
        assert_eq!(call("iif", vec![int(1), text("a")]).unwrap(), text("a"));
        assert_eq!(call("iif", vec![int(0), text("a")]).unwrap(), Value::Null);
    }

    #[test]
    fn iif_with_pairs_takes_the_first_true_condition() {
        // iif(c1, v1, c2, v2, else): the first true condition gives its value.
        let pairs = |c1, c2| vec![int(c1), text("a"), int(c2), text("b"), text("e")];
        assert_eq!(call("iif", pairs(0, 1)).unwrap(), text("b"));
        assert_eq!(call("iif", pairs(1, 0)).unwrap(), text("a"));
        assert_eq!(call("iif", pairs(0, 0)).unwrap(), text("e"));
    }

    #[test]
    fn iif_with_an_even_count_and_no_true_condition_gives_null() {
        let args = vec![int(0), text("a"), int(0), text("b")];
        assert_eq!(call("iif", args).unwrap(), Value::Null);
    }

    #[test]
    fn arity_gives_the_argument_counts() {
        assert_eq!(arity("abs"), Some((1, Some(1))));
        assert_eq!(arity("coalesce"), Some((2, None)));
        assert_eq!(arity("ifnull"), Some((2, Some(2))));
        assert_eq!(arity("iif"), Some((2, None)));
        assert_eq!(arity("upper"), None);
    }

    #[test]
    fn a_number_that_is_missing_reads_as_zero() {
        assert_eq!(to_real(None), 0.0);
    }

    #[test]
    fn an_unknown_name_is_an_error() {
        assert!(call("upper", vec![text("a")]).is_err());
    }
}
