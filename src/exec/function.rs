//! The scalar functions: their argument counts and their results.

use super::arith::to_number;
use super::compare::{compare, truth, Conversion};
use super::number_to_text;
use crate::error::{Error, Result};
use crate::sql::CompareOp;
use crate::value::Value;

/// The least and the most arguments of the function `name`, in lower case.
/// The most is `None` when the function has no limit. `None` for a name that
/// the functions do not have.
pub(crate) fn arity(name: &str) -> Option<(usize, Option<usize>)> {
    Some(match name {
        "typeof" | "length" | "abs" => (1, Some(1)),
        "coalesce" => (2, None),
        "ifnull" | "nullif" => (2, Some(2)),
        "iif" => (3, Some(3)),
        _ => return None,
    })
}

/// The result of the function `name`, in lower case, for its arguments. The
/// caller checks the argument count with [`arity`] first.
pub(crate) fn call(name: &str, args: Vec<Value>) -> Result<Value> {
    match name {
        "typeof" => Ok(Value::Text(type_name(&args[0]).into())),
        "length" => Ok(length(&args[0])),
        "abs" => abs(&args[0]),
        "coalesce" | "ifnull" => Ok(args
            .into_iter()
            .find(|value| *value != Value::Null)
            .unwrap_or(Value::Null)),
        "nullif" => {
            let (left, right) = (args[0].clone(), args[1].clone());
            if compare(CompareOp::Eq, left.clone(), right, Conversion::None) == Value::Integer(1) {
                Ok(Value::Null)
            } else {
                Ok(left)
            }
        }
        "iif" => Ok(if truth(&args[0]) == Some(true) {
            args[1].clone()
        } else {
            args[2].clone()
        }),
        _ => Err(Error::Sql(format!("no such function: {name}"))),
    }
}

/// The name of the storage class of a value, as `typeof` gives it.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Integer(_) => "integer",
        Value::Real(_) => "real",
        Value::Text(_) => "text",
        Value::Blob(_) => "blob",
    }
}

/// The length of a value: characters of text before its first NUL, bytes of
/// a blob, and characters of the text form of a number.
fn length(value: &Value) -> Value {
    let chars = match value {
        Value::Null => return Value::Null,
        Value::Text(text) => text.split('\0').next().unwrap_or("").chars().count(),
        Value::Blob(bytes) => return Value::Integer(bytes.len() as i64),
        number => number_to_text(number).map_or(0, |text| text.chars().count()),
    };
    Value::Integer(chars as i64)
}

/// The absolute value. An integer keeps its type; text and a blob give the
/// number at their start, as a real.
fn abs(value: &Value) -> Result<Value> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::Integer(i) => match i.checked_abs() {
            Some(abs) => Value::Integer(abs),
            None => return Err(Error::Sql("integer overflow".into())),
        },
        Value::Real(r) => Value::Real(r.abs()),
        Value::Text(_) | Value::Blob(_) => Value::Real(text_as_real(value).abs()),
    })
}

/// The number at the start of a text or a blob, as a real.
fn text_as_real(value: &Value) -> f64 {
    match to_number(value) {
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

    fn run(name: &str, args: &[Value]) -> Value {
        call(name, args.to_vec()).unwrap()
    }

    #[test]
    fn arity_of_each_function() {
        assert_eq!(arity("typeof"), Some((1, Some(1))));
        assert_eq!(arity("length"), Some((1, Some(1))));
        assert_eq!(arity("abs"), Some((1, Some(1))));
        assert_eq!(arity("coalesce"), Some((2, None)));
        assert_eq!(arity("ifnull"), Some((2, Some(2))));
        assert_eq!(arity("nullif"), Some((2, Some(2))));
        assert_eq!(arity("iif"), Some((3, Some(3))));
        assert_eq!(arity("foo"), None);
    }

    #[test]
    fn iif_picks_the_branch_by_truth() {
        assert_eq!(run("iif", &[int(1), text("a"), text("b")]), text("a"));
        assert_eq!(run("iif", &[int(0), text("a"), text("b")]), text("b"));
        assert_eq!(run("iif", &[Value::Null, text("a"), text("b")]), text("b"));
    }

    #[test]
    fn unknown_name_is_an_error() {
        let error = call("foo", vec![]).unwrap_err();
        assert!(matches!(error, Error::Sql(ref m) if m == "no such function: foo"));
    }

    #[test]
    fn typeof_of_each_kind() {
        assert_eq!(run("typeof", &[Value::Null]), text("null"));
        assert_eq!(run("typeof", &[int(1)]), text("integer"));
        assert_eq!(run("typeof", &[Value::Real(1.5)]), text("real"));
        assert_eq!(run("typeof", &[text("a")]), text("text"));
        assert_eq!(run("typeof", &[Value::Blob(vec![1])]), text("blob"));
    }

    #[test]
    fn length_of_each_kind() {
        assert_eq!(run("length", &[Value::Null]), Value::Null);
        assert_eq!(run("length", &[text("日本é")]), int(3));
        assert_eq!(run("length", &[text("ab\0cd")]), int(2));
        assert_eq!(run("length", &[Value::Blob(vec![1, 2])]), int(2));
        assert_eq!(run("length", &[int(12)]), int(2));
        assert_eq!(run("length", &[Value::Real(1.5)]), int(3));
    }

    #[test]
    fn abs_of_each_kind() {
        assert_eq!(run("abs", &[int(-3)]), int(3));
        assert_eq!(run("abs", &[Value::Real(-2.5)]), Value::Real(2.5));
        assert_eq!(run("abs", &[Value::Null]), Value::Null);
        assert_eq!(run("abs", &[text("abc")]), Value::Real(0.0));
        assert_eq!(run("abs", &[text("-12abc")]), Value::Real(12.0));
        assert_eq!(run("abs", &[Value::Blob(b"-4".to_vec())]), Value::Real(4.0));
    }

    #[test]
    fn abs_of_the_smallest_integer_overflows() {
        let error = call("abs", vec![int(i64::MIN)]).unwrap_err();
        assert!(matches!(error, Error::Sql(ref m) if m == "integer overflow"));
    }

    #[test]
    fn coalesce_and_ifnull() {
        assert_eq!(run("coalesce", &[Value::Null, Value::Null, int(3)]), int(3));
        assert_eq!(run("coalesce", &[Value::Null, Value::Null]), Value::Null);
        assert_eq!(run("ifnull", &[Value::Null, int(2)]), int(2));
        assert_eq!(run("ifnull", &[int(1), int(2)]), int(1));
    }

    #[test]
    fn nullif_returns_null_only_when_equal() {
        assert_eq!(run("nullif", &[int(1), int(1)]), Value::Null);
        assert_eq!(run("nullif", &[int(1), int(2)]), int(1));
    }
}
