//! The order of values, the type conversions and the three-valued logic.

use std::cmp::Ordering;

use crate::number::{format_real, parse_real};
use crate::sql::{Affinity, CompareOp};
use crate::value::Value;

/// Compare two reals. A stored real is never NaN, and -0.0 is equal to 0.0.
fn compare_reals(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

/// Compare an integer with a real, without a loss of precision.
fn compare_integer_real(integer: i64, real: f64) -> Ordering {
    if real < -9_223_372_036_854_775_808.0 {
        return Ordering::Greater;
    }
    if real >= 9_223_372_036_854_775_808.0 {
        return Ordering::Less;
    }
    let truncated = real as i64;
    integer
        .cmp(&truncated)
        .then_with(|| compare_reals(integer as f64, real))
}

/// The position of the storage class in the sort order.
fn class(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Integer(_) | Value::Real(_) => 1,
        Value::Text(_) => 2,
        Value::Blob(_) => 3,
    }
}

/// The sort order of SQLite: NULL, then the numbers, then text, then blobs.
/// Text is in the order of its bytes (the collation BINARY).
pub(crate) fn compare_values(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Integer(a), Value::Integer(b)) => a.cmp(b),
        (Value::Real(a), Value::Real(b)) => compare_reals(*a, *b),
        (Value::Integer(a), Value::Real(b)) => compare_integer_real(*a, *b),
        (Value::Real(a), Value::Integer(b)) => compare_integer_real(*b, *a).reverse(),
        (Value::Text(a), Value::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
        (Value::Blob(a), Value::Blob(b)) => a.cmp(b),
        _ => class(left).cmp(&class(right)),
    }
}

/// The conversion that a comparison does to its operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conversion {
    None,
    /// A number becomes text.
    Text,
    /// Text that is a number becomes that number.
    Numeric,
}

fn is_numeric(affinity: Affinity) -> bool {
    matches!(
        affinity,
        Affinity::Integer | Affinity::Real | Affinity::Numeric
    )
}

/// The conversion for a comparison, from the affinity of each operand.
/// An operand that is not a column has no affinity.
pub(crate) fn conversion(left: Option<Affinity>, right: Option<Affinity>) -> Conversion {
    let numeric = left.is_some_and(is_numeric) || right.is_some_and(is_numeric);
    match (left, right) {
        _ if numeric => Conversion::Numeric,
        (Some(_), Some(_)) => Conversion::None,
        (Some(Affinity::Text), _) | (_, Some(Affinity::Text)) => Conversion::Text,
        _ => Conversion::None,
    }
}

/// The number that a text is, if the complete text is one number.
pub(crate) fn text_to_number(text: &str) -> Option<Value> {
    let parsed = parse_real(text.as_bytes());
    if !parsed.pure {
        return None;
    }
    let end = text.find('\0').unwrap_or(text.len());
    let digits = text[..end].trim_matches(|c: char| " \t\n\r\x0b\x0c".contains(c));
    match digits.parse::<i64>() {
        Ok(integer) if !parsed.real_form => Some(Value::Integer(integer)),
        _ => Some(Value::Real(parsed.value)),
    }
}

/// The text of a number.
pub(crate) fn number_to_text(value: &Value) -> Option<String> {
    match value {
        Value::Integer(integer) => Some(integer.to_string()),
        Value::Real(real) => Some(format_real(*real)),
        _ => None,
    }
}

fn convert(value: Value, conversion: Conversion) -> Value {
    let converted = match (&value, conversion) {
        (Value::Text(text), Conversion::Numeric) => text_to_number(text),
        (_, Conversion::Text) => number_to_text(&value).map(Value::Text),
        _ => None,
    };
    converted.unwrap_or(value)
}

/// The probe value of an index search, after the affinity of the column.
pub(crate) fn convert_for_affinity(value: Value, affinity: Affinity) -> Value {
    let conversion = match affinity {
        Affinity::Integer | Affinity::Real | Affinity::Numeric => Conversion::Numeric,
        Affinity::Text => Conversion::Text,
        Affinity::Blob => Conversion::None,
    };
    convert(value, conversion)
}

/// The result of a comparison operator: 1, 0 or NULL.
pub(crate) fn compare(op: CompareOp, left: Value, right: Value, conversion: Conversion) -> Value {
    let null_aware = matches!(op, CompareOp::Is | CompareOp::IsNot);
    if !null_aware && (left == Value::Null || right == Value::Null) {
        return Value::Null;
    }
    let order = compare_values(&convert(left, conversion), &convert(right, conversion));
    let result = match op {
        CompareOp::Eq | CompareOp::Is => order == Ordering::Equal,
        CompareOp::Ne | CompareOp::IsNot => order != Ordering::Equal,
        CompareOp::Lt => order == Ordering::Less,
        CompareOp::Le => order != Ordering::Greater,
        CompareOp::Gt => order == Ordering::Greater,
        CompareOp::Ge => order != Ordering::Less,
    };
    Value::Integer(i64::from(result))
}

/// The truth of a value: `None` for NULL. Text and a blob are true when they
/// start with a number that is not zero.
pub(crate) fn truth(value: &Value) -> Option<bool> {
    match value {
        Value::Null => None,
        Value::Integer(integer) => Some(*integer != 0),
        Value::Real(real) => Some(*real != 0.0),
        Value::Text(text) => Some(parse_real(text.as_bytes()).value != 0.0),
        Value::Blob(blob) => Some(parse_real(blob).value != 0.0),
    }
}

/// A truth value as an SQL value.
pub(crate) fn from_truth(truth: Option<bool>) -> Value {
    truth.map_or(Value::Null, |t| Value::Integer(i64::from(t)))
}

/// `AND` of the three-valued logic.
pub(crate) fn and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// `OR` of the three-valued logic.
pub(crate) fn or(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    and(left.map(|t| !t), right.map(|t| !t)).map(|t| !t)
}

/// Give a value the affinity of the column that keeps it.
pub(crate) fn apply_affinity(value: Value, affinity: Affinity) -> Value {
    let number = match (&value, affinity) {
        (_, Affinity::Blob) => return value,
        (_, Affinity::Text) => return convert(value, Conversion::Text),
        (Value::Text(text), _) => text_to_number(text),
        _ => None,
    };
    match (number.unwrap_or(value), affinity) {
        (Value::Integer(integer), Affinity::Real) => Value::Real(integer as f64),
        (Value::Real(real), Affinity::Integer | Affinity::Numeric) => {
            // A real that is a whole number becomes an integer when the
            // integer gives the same real back.
            let integer = real as i64;
            let exact = integer as f64 == real && integer > i64::MIN && integer < i64::MAX;
            match exact {
                true => Value::Integer(integer),
                false => Value::Real(real),
            }
        }
        (other, _) => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Value {
        Value::Text(t.into())
    }

    #[test]
    fn an_integer_and_a_real_compare_without_a_loss() {
        let big = 9_007_199_254_740_993_i64;
        assert_eq!(
            compare_integer_real(big, 9_007_199_254_740_992.0),
            Ordering::Greater
        );
        assert_eq!(compare_integer_real(1, 1.0), Ordering::Equal);
        assert_eq!(compare_integer_real(0, -0.0), Ordering::Equal);
        assert_eq!(
            compare_values(&Value::Real(0.0), &Value::Real(-0.0)),
            Ordering::Equal
        );
        assert_eq!(compare_integer_real(1, 1.5), Ordering::Less);
        assert_eq!(compare_integer_real(-1, -1.5), Ordering::Greater);
        assert_eq!(compare_integer_real(i64::MAX, 1e19), Ordering::Less);
        assert_eq!(compare_integer_real(i64::MIN, -1e19), Ordering::Greater);
        assert_eq!(
            compare_integer_real(i64::MAX, 9_223_372_036_854_775_808.0),
            Ordering::Less
        );
        assert_eq!(
            compare_integer_real(i64::MIN, -9_223_372_036_854_775_808.0),
            Ordering::Equal
        );
    }

    #[test]
    fn the_classes_have_an_order() {
        let values = [
            Value::Null,
            Value::Real(-1.5),
            Value::Real(-0.0),
            Value::Real(0.5),
            Value::Integer(7),
            text(""),
            text("A"),
            text("a"),
            Value::Blob(vec![]),
            Value::Blob(vec![0]),
        ];
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                assert_eq!(compare_values(a, b), i.cmp(&j), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn the_affinities_give_the_conversion() {
        let (int, txt, blob) = (
            Some(Affinity::Integer),
            Some(Affinity::Text),
            Some(Affinity::Blob),
        );
        assert_eq!(conversion(None, None), Conversion::None);
        assert_eq!(conversion(int, None), Conversion::Numeric);
        assert_eq!(conversion(None, Some(Affinity::Real)), Conversion::Numeric);
        assert_eq!(
            conversion(txt, Some(Affinity::Numeric)),
            Conversion::Numeric
        );
        assert_eq!(conversion(txt, None), Conversion::Text);
        assert_eq!(conversion(None, txt), Conversion::Text);
        assert_eq!(conversion(txt, txt), Conversion::None);
        assert_eq!(conversion(txt, blob), Conversion::None);
        assert_eq!(conversion(blob, None), Conversion::None);
    }

    #[test]
    fn text_becomes_a_number_only_when_all_of_it_is_a_number() {
        assert_eq!(text_to_number(" 12 "), Some(Value::Integer(12)));
        assert_eq!(text_to_number("+12"), Some(Value::Integer(12)));
        assert_eq!(text_to_number("1.0"), Some(Value::Real(1.0)));
        assert_eq!(text_to_number("1e2"), Some(Value::Real(100.0)));
        assert_eq!(
            text_to_number("9223372036854775808"),
            Some(Value::Real(9_223_372_036_854_775_808.0))
        );
        assert_eq!(text_to_number("12\0x"), Some(Value::Integer(12)));
        assert_eq!(text_to_number("12x"), None);
        assert_eq!(text_to_number(""), None);
    }

    #[test]
    fn a_comparison_converts_its_operands() {
        let eq = |l: Value, r: Value, c| compare(CompareOp::Eq, l, r, c);
        assert_eq!(
            eq(text("5"), Value::Integer(5), Conversion::None),
            Value::Integer(0)
        );
        assert_eq!(
            eq(text("5"), Value::Integer(5), Conversion::Numeric),
            Value::Integer(1)
        );
        assert_eq!(
            eq(text("5"), Value::Integer(5), Conversion::Text),
            Value::Integer(1)
        );
        assert_eq!(
            eq(text("1.5"), Value::Real(1.5), Conversion::Text),
            Value::Integer(1)
        );
        assert_eq!(
            eq(text("x"), Value::Integer(5), Conversion::Numeric),
            Value::Integer(0)
        );
        assert_eq!(
            eq(Value::Blob(vec![0x35]), Value::Integer(5), Conversion::Text),
            Value::Integer(0)
        );
        assert_eq!(
            eq(Value::Null, Value::Integer(5), Conversion::None),
            Value::Null
        );
    }

    #[test]
    fn each_operator() {
        let run = |op, l: i64, r: i64| {
            compare(op, Value::Integer(l), Value::Integer(r), Conversion::None) == Value::Integer(1)
        };
        let results = |op| [run(op, 1, 2), run(op, 2, 2), run(op, 3, 2)];
        assert_eq!(results(CompareOp::Eq), [false, true, false]);
        assert_eq!(results(CompareOp::Is), [false, true, false]);
        assert_eq!(results(CompareOp::Ne), [true, false, true]);
        assert_eq!(results(CompareOp::IsNot), [true, false, true]);
        assert_eq!(results(CompareOp::Lt), [true, false, false]);
        assert_eq!(results(CompareOp::Le), [true, true, false]);
        assert_eq!(results(CompareOp::Gt), [false, false, true]);
        assert_eq!(results(CompareOp::Ge), [false, true, true]);
        let is = |op| compare(op, Value::Null, Value::Null, Conversion::None);
        assert_eq!(is(CompareOp::Is), Value::Integer(1));
        assert_eq!(is(CompareOp::IsNot), Value::Integer(0));
    }

    #[test]
    fn the_truth_of_each_class() {
        assert_eq!(truth(&Value::Null), None);
        assert_eq!(truth(&Value::Integer(0)), Some(false));
        assert_eq!(truth(&Value::Integer(-3)), Some(true));
        assert_eq!(truth(&Value::Real(0.0)), Some(false));
        assert_eq!(truth(&Value::Real(0.1)), Some(true));
        assert_eq!(truth(&text("abc")), Some(false));
        assert_eq!(truth(&text("1abc")), Some(true));
        assert_eq!(truth(&Value::Blob(b"1".to_vec())), Some(true));
        assert_eq!(truth(&Value::Blob(vec![])), Some(false));
        assert_eq!(from_truth(None), Value::Null);
        assert_eq!(from_truth(Some(true)), Value::Integer(1));
    }

    #[test]
    fn the_logic_has_three_values() {
        let all = [Some(true), Some(false), None];
        let table = |f: fn(Option<bool>, Option<bool>) -> Option<bool>| {
            all.iter()
                .flat_map(|a| all.iter().map(move |b| f(*a, *b)))
                .collect::<Vec<_>>()
        };
        let (t, f, n) = (Some(true), Some(false), None);
        assert_eq!(table(and), [t, f, n, f, f, f, n, f, n]);
        assert_eq!(table(or), [t, t, t, t, f, n, t, n, n]);
    }

    #[test]
    fn a_value_gets_the_affinity_of_its_column() {
        let apply = apply_affinity;
        assert_eq!(apply(Value::Integer(5), Affinity::Text), text("5"));
        assert_eq!(apply(Value::Real(1.5), Affinity::Text), text("1.5"));
        assert_eq!(apply(text("5"), Affinity::Blob), text("5"));
        assert_eq!(apply(text("5"), Affinity::Integer), Value::Integer(5));
        assert_eq!(apply(text("5.0"), Affinity::Numeric), Value::Integer(5));
        assert_eq!(apply(text("5.5"), Affinity::Integer), Value::Real(5.5));
        assert_eq!(apply(text("x"), Affinity::Integer), text("x"));
        assert_eq!(apply(text("5"), Affinity::Real), Value::Real(5.0));
        assert_eq!(apply(Value::Integer(5), Affinity::Real), Value::Real(5.0));
        assert_eq!(
            apply(Value::Real(2.0), Affinity::Integer),
            Value::Integer(2)
        );
        assert_eq!(
            apply(Value::Real(1e30), Affinity::Numeric),
            Value::Real(1e30)
        );
        assert_eq!(apply(Value::Null, Affinity::Integer), Value::Null);
        assert_eq!(
            apply(Value::Blob(vec![1]), Affinity::Numeric),
            Value::Blob(vec![1])
        );
    }
}
