//! The arithmetic operators, with the results of SQLite 3.54.1.

use super::compare::number_to_text;
use crate::number::parse_real;
use crate::sql::BinaryOp;
use crate::value::Value;

/// A number that an operand gives: an integer or a real.
enum Number {
    Int(i64),
    Real(f64),
}

impl Number {
    fn as_f64(&self) -> f64 {
        match *self {
            Number::Int(i) => i as f64,
            Number::Real(r) => r,
        }
    }

    /// A real is cut to an integer; the cut saturates, as in Rust.
    fn as_i64(&self) -> i64 {
        match *self {
            Number::Int(i) => i,
            Number::Real(r) => r as i64,
        }
    }
}

/// The result of `left op right`.
pub(crate) fn arith(op: BinaryOp, left: Value, right: Value) -> Value {
    // `||` and the bit operators do not turn their operands into numbers
    // first: `||` joins texts, and a bit operator cuts to integers.
    match op {
        BinaryOp::Concat => concat(left, right),
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::ShiftLeft | BinaryOp::ShiftRight => {
            bits(op, &left, &right)
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
            numeric(op, &left, &right)
        }
    }
}

/// `+`, `-`, `*`, `/` and `%`: both operands become numbers. NULL on
/// either side gives NULL.
fn numeric(op: BinaryOp, left: &Value, right: &Value) -> Value {
    let (Some(l), Some(r)) = (number(left), number(right)) else {
        return Value::Null;
    };
    match op {
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => add_sub_mul(op, l, r),
        BinaryOp::Div => divide(l, r),
        _ => remainder(left, right, l, r),
    }
}

/// `||`: both operands become text. NULL on either side gives NULL.
fn concat(left: Value, right: Value) -> Value {
    match (text_of(&left), text_of(&right)) {
        (Some(l), Some(r)) => Value::Text(l + &r),
        _ => Value::Null,
    }
}

/// The text of a non-NULL operand of `||`.
pub(super) fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Text(text) => Some(text.clone()),
        Value::Blob(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        number => Some(number_to_text(number).unwrap_or_default()),
    }
}

/// `&`, `|`, `<<` and `>>`: both operands are cut to integers. NULL on
/// either side gives NULL.
fn bits(op: BinaryOp, left: &Value, right: &Value) -> Value {
    let (Some(l), Some(r)) = (number(left), number(right)) else {
        return Value::Null;
    };
    let (a, b) = (cut(left, &l), cut(right, &r));
    match op {
        BinaryOp::BitAnd => Value::Integer(a & b),
        BinaryOp::BitOr => Value::Integer(a | b),
        BinaryOp::ShiftLeft => Value::Integer(shift(a, b, true)),
        _ => Value::Integer(shift(a, b, false)),
    }
}

/// An arithmetic shift of `value` by `count`. A negative count shifts the
/// other way by `-count`. A count of 64 or more gives 0, or -1 for a
/// negative value shifted right.
fn shift(value: i64, count: i64, left: bool) -> i64 {
    let (left, count) = if count < 0 {
        (!left, if count > -64 { -count } else { 64 })
    } else {
        (left, count)
    };
    if count >= 64 {
        return if left || value >= 0 { 0 } else { -1 };
    }
    if left {
        ((value as u64) << count) as i64
    } else {
        value >> count
    }
}

/// `~value`: the bitwise not of the integer. NULL gives NULL.
pub(crate) fn bit_not(value: Value) -> Value {
    match number(&value) {
        None => Value::Null,
        Some(n) => Value::Integer(!cut(&value, &n)),
    }
}

/// The result of `-value`.
pub(crate) fn negate(value: Value) -> Value {
    match number(&value) {
        None => Value::Null,
        Some(Number::Int(i64::MIN)) => Value::Real(9_223_372_036_854_775_808.0),
        Some(Number::Int(i)) => Value::Integer(-i),
        Some(Number::Real(r)) => real(-r),
    }
}

/// A real result. SQLite gives NULL for a result that is not a number.
fn real(value: f64) -> Value {
    if value.is_nan() {
        Value::Null
    } else {
        Value::Real(value)
    }
}

/// `+`, `-` and `*`: an integer that overflows gives a real.
fn add_sub_mul(op: BinaryOp, left: Number, right: Number) -> Value {
    match (left, right) {
        (Number::Int(a), Number::Int(b)) => {
            let exact = match op {
                BinaryOp::Add => a.checked_add(b),
                BinaryOp::Sub => a.checked_sub(b),
                _ => a.checked_mul(b),
            };
            match exact {
                Some(value) => Value::Integer(value),
                None => real(float_op(op, a as f64, b as f64)),
            }
        }
        (left, right) => real(float_op(op, left.as_f64(), right.as_f64())),
    }
}

fn float_op(op: BinaryOp, x: f64, y: f64) -> f64 {
    match op {
        BinaryOp::Add => x + y,
        BinaryOp::Sub => x - y,
        _ => x * y,
    }
}

/// `/`: a zero divisor gives NULL.
fn divide(left: Number, right: Number) -> Value {
    if let (Number::Int(a), Number::Int(b)) = (&left, &right) {
        let (a, b) = (*a, *b);
        return if b == 0 {
            Value::Null
        } else if a == i64::MIN && b == -1 {
            Value::Real(9_223_372_036_854_775_808.0)
        } else {
            Value::Integer(a / b)
        };
    }
    let (x, y) = (left.as_f64(), right.as_f64());
    if y == 0.0 {
        Value::Null
    } else {
        real(x / y)
    }
}

/// `%`: both operands are cut to integers. A text or a blob is cut to its
/// integer prefix, so `'1e3'` is 1. A zero divisor gives NULL.
fn remainder(left: &Value, right: &Value, l: Number, r: Number) -> Value {
    let both_int = matches!((&l, &r), (Number::Int(_), Number::Int(_)));
    let (a, b) = (cut(left, &l), cut(right, &r));
    if b == 0 {
        return Value::Null;
    }
    // Rust panics on `i64::MIN % -1`; the remainder by -1 is always 0.
    let rem = if b == -1 { 0 } else { a % b };
    if both_int {
        Value::Integer(rem)
    } else {
        Value::Real(rem as f64)
    }
}

/// The integer that an operand of `%` gives.
fn cut(value: &Value, number: &Number) -> i64 {
    match value {
        Value::Text(text) => integer_prefix(text.as_bytes()),
        Value::Blob(bytes) => integer_prefix(bytes),
        _ => number.as_i64(),
    }
}

/// The integer at the start of a text or a blob, saturated to the range of
/// `i64`. Leading spaces are skipped and a zero byte ends the text.
pub(crate) fn integer_prefix(bytes: &[u8]) -> i64 {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = &bytes[..end];
    let mut i = 0;
    while i < text.len() && is_space(text[i]) {
        i += 1;
    }
    let negative = text.get(i) == Some(&b'-');
    if matches!(text.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut value: i64 = 0;
    while let Some(digit) = text.get(i).filter(|b| b.is_ascii_digit()) {
        let d = i64::from(digit - b'0');
        value = if negative {
            value.saturating_mul(10).saturating_sub(d)
        } else {
            value.saturating_mul(10).saturating_add(d)
        };
        i += 1;
    }
    value
}

/// The number that a value gives in arithmetic. NULL gives no number.
/// The number of a value as a value: an integer or a real. `None` for NULL.
/// Text and blobs give the number at their start, as in arithmetic.
pub(crate) fn to_number(value: &Value) -> Option<Value> {
    Some(match number(value)? {
        Number::Int(i) => Value::Integer(i),
        Number::Real(r) => Value::Real(r),
    })
}

fn number(value: &Value) -> Option<Number> {
    Some(match value {
        Value::Null => return None,
        Value::Integer(i) => Number::Int(*i),
        Value::Real(r) => Number::Real(*r),
        Value::Text(text) => number_of_bytes(text.as_bytes()),
        Value::Blob(bytes) => number_of_bytes(bytes),
    })
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// The number at the start of a text or a blob: leading spaces are skipped,
/// a zero byte ends the text, and no number at all gives 0.
fn number_of_bytes(bytes: &[u8]) -> Number {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = &bytes[..end];
    let digit = |i: usize| text.get(i).is_some_and(u8::is_ascii_digit);
    let mut i = 0;
    while i < text.len() && is_space(text[i]) {
        i += 1;
    }
    let start = i;
    if matches!(text.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while digit(i) {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut has_dot = false;
    if text.get(i) == Some(&b'.') {
        let mut j = i + 1;
        while digit(j) {
            j += 1;
        }
        let frac_digits = j - (i + 1);
        if int_digits > 0 || frac_digits > 0 {
            has_dot = true;
            i = j;
        }
    }
    if int_digits == 0 && !has_dot {
        return Number::Int(0);
    }
    let mut has_exponent = false;
    if matches!(text.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(text.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_start = j;
        while digit(j) {
            j += 1;
        }
        if j > exp_start {
            has_exponent = true;
            i = j;
        }
    }
    let prefix = &text[start..i];
    if !has_dot && !has_exponent {
        if let Ok(int) = std::str::from_utf8(prefix).unwrap_or("").parse::<i64>() {
            return Number::Int(int);
        }
    }
    Number::Real(parse_real(prefix).value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(i: i64) -> Value {
        Value::Integer(i)
    }

    fn real(r: f64) -> Value {
        Value::Real(r)
    }

    fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    #[test]
    fn null_in_gives_null_out() {
        let null = || Value::Null;
        for op in [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Rem,
        ] {
            assert_eq!(arith(op, null(), int(1)), null(), "{op:?}");
            assert_eq!(arith(op, int(1), null()), null(), "{op:?}");
            assert_eq!(arith(op, null(), int(0)), null(), "{op:?}");
        }
        assert_eq!(negate(null()), null());
        // A result that is not a number is NULL.
        let inf = || real(f64::INFINITY);
        assert_eq!(arith(BinaryOp::Sub, inf(), inf()), null());
    }

    #[test]
    fn integers_stay_integers() {
        assert_eq!(arith(BinaryOp::Add, int(3), int(4)), int(7));
        assert_eq!(arith(BinaryOp::Sub, int(3), int(4)), int(-1));
        assert_eq!(arith(BinaryOp::Mul, int(3), int(4)), int(12));
        assert_eq!(arith(BinaryOp::Div, int(7), int(2)), int(3));
        assert_eq!(arith(BinaryOp::Div, int(-7), int(2)), int(-3));
        assert_eq!(arith(BinaryOp::Rem, int(7), int(3)), int(1));
        assert_eq!(arith(BinaryOp::Rem, int(-7), int(3)), int(-1));
        assert_eq!(arith(BinaryOp::Rem, int(7), int(-3)), int(1));
        assert_eq!(negate(int(5)), int(-5));
    }

    #[test]
    fn an_integer_overflow_gives_a_real() {
        assert_eq!(
            arith(BinaryOp::Add, int(i64::MAX), int(1)),
            real(9_223_372_036_854_775_808.0)
        );
        assert_eq!(
            arith(BinaryOp::Sub, int(i64::MIN), int(1)),
            real(-9_223_372_036_854_775_808.0)
        );
        assert_eq!(
            arith(BinaryOp::Mul, int(i64::MAX), int(2)),
            real(18_446_744_073_709_551_616.0)
        );
        assert_eq!(
            arith(BinaryOp::Div, int(i64::MIN), int(-1)),
            real(9_223_372_036_854_775_808.0)
        );
        assert_eq!(negate(int(i64::MIN)), real(9_223_372_036_854_775_808.0));
    }

    #[test]
    fn a_real_operand_gives_a_real() {
        assert_eq!(arith(BinaryOp::Add, int(1), real(0.5)), real(1.5));
        assert_eq!(arith(BinaryOp::Add, real(1.0), int(1)), real(2.0));
        assert_eq!(arith(BinaryOp::Div, int(7), real(2.0)), real(3.5));
        assert_eq!(arith(BinaryOp::Rem, real(7.5), int(2)), real(1.0));
        assert_eq!(arith(BinaryOp::Rem, real(-7.5), int(2)), real(-1.0));
        assert_eq!(
            arith(BinaryOp::Mul, real(1e308), int(10)),
            real(f64::INFINITY)
        );
        assert_eq!(negate(real(1.5)), real(-1.5));
    }

    #[test]
    fn division_and_remainder_by_zero_give_null() {
        let null = Value::Null;
        assert_eq!(arith(BinaryOp::Div, int(1), int(0)), null);
        assert_eq!(arith(BinaryOp::Div, int(1), real(0.0)), null);
        assert_eq!(arith(BinaryOp::Rem, int(1), int(0)), null);
        assert_eq!(arith(BinaryOp::Rem, real(1.5), real(0.5)), null);
        assert_eq!(arith(BinaryOp::Rem, real(1.0), int(0)), null);
        assert_eq!(arith(BinaryOp::Rem, int(5), int(-1)), int(0));
        // A text operand is cut to its integer prefix: `1e3` is 1.
        assert_eq!(arith(BinaryOp::Rem, int(1), text("1e3")), real(0.0));
        assert_eq!(arith(BinaryOp::Rem, int(i64::MIN), int(-1)), int(0));
    }

    #[test]
    fn a_text_or_blob_operand_becomes_its_number_prefix() {
        let add1 = |v: Value| arith(BinaryOp::Add, v, int(1));
        assert_eq!(add1(text("12")), int(13));
        assert_eq!(add1(text("  12  ")), int(13));
        assert_eq!(add1(text("+12")), int(13));
        assert_eq!(add1(text("12abc")), int(13));
        assert_eq!(add1(text("abc")), int(1));
        assert_eq!(add1(text("")), int(1));
        assert_eq!(add1(text("1.5")), real(2.5));
        assert_eq!(add1(text("1e3")), real(1001.0));
        assert_eq!(add1(text(".5")), real(1.5));
        assert_eq!(add1(text("1.")), real(2.0));
        assert_eq!(add1(text("1e")), int(2));
        assert_eq!(add1(text("1e+3")), real(1001.0));
        assert_eq!(
            arith(BinaryOp::Add, text("9223372036854775807"), int(0)),
            int(i64::MAX)
        );
        assert_eq!(
            arith(BinaryOp::Add, text("9223372036854775808"), int(0)),
            real(9_223_372_036_854_775_808.0)
        );
        assert_eq!(add1(Value::Blob(b"7".to_vec())), int(8));
        assert_eq!(negate(text("abc")), int(0));
        assert_eq!(negate(text("5")), int(-5));
        assert_eq!(add1(text("1\u{0}2")), int(2));
    }

    #[test]
    fn concatenation_makes_text() {
        assert_eq!(arith(BinaryOp::Concat, text("a"), text("b")), text("ab"));
        assert_eq!(arith(BinaryOp::Concat, int(1), int(2)), text("12"));
        assert_eq!(arith(BinaryOp::Concat, real(1.5), int(2)), text("1.52"));
        assert_eq!(
            arith(BinaryOp::Concat, Value::Blob(b"hi".to_vec()), text("!")),
            text("hi!")
        );
        assert_eq!(arith(BinaryOp::Concat, Value::Null, text("a")), Value::Null);
        assert_eq!(arith(BinaryOp::Concat, text("a"), Value::Null), Value::Null);
    }

    #[test]
    fn bit_operators_use_integers() {
        assert_eq!(arith(BinaryOp::BitAnd, int(12), int(10)), int(8));
        assert_eq!(arith(BinaryOp::BitOr, int(12), int(10)), int(14));
        assert_eq!(arith(BinaryOp::BitAnd, real(5.9), int(3)), int(1));
        assert_eq!(arith(BinaryOp::BitOr, text("12abc"), int(1)), int(13));
        assert_eq!(arith(BinaryOp::BitAnd, text("abc"), int(7)), int(0));
        assert_eq!(arith(BinaryOp::BitAnd, Value::Null, int(1)), Value::Null);
        assert_eq!(arith(BinaryOp::BitOr, int(1), Value::Null), Value::Null);
        // A text or a blob with a sign, and a blob, are cut to their prefix.
        assert_eq!(arith(BinaryOp::BitAnd, text("-12"), int(0xff)), int(244));
        assert_eq!(arith(BinaryOp::BitOr, text("+5"), int(0)), int(5));
        assert_eq!(arith(BinaryOp::BitAnd, text("  7 "), int(3)), int(3));
        assert_eq!(
            arith(BinaryOp::BitOr, Value::Blob(b"-1".to_vec()), int(0)),
            int(-1)
        );
        assert_eq!(
            arith(BinaryOp::BitAnd, Value::Blob(b"9".to_vec()), int(7)),
            int(1)
        );
    }

    #[test]
    fn shifts() {
        let shl = |a: i64, b: i64| arith(BinaryOp::ShiftLeft, int(a), int(b));
        let shr = |a: i64, b: i64| arith(BinaryOp::ShiftRight, int(a), int(b));
        assert_eq!(shl(1, 3), int(8));
        assert_eq!(shr(-8, 1), int(-4));
        assert_eq!(shl(1, 63), int(i64::MIN));
        assert_eq!(shl(1, 64), int(0));
        assert_eq!(shr(8, 64), int(0));
        assert_eq!(shr(-8, 64), int(-1));
        assert_eq!(shr(-8, 1000), int(-1));
        assert_eq!(shl(5, 0), int(5));
        assert_eq!(shl(8, -1), int(4));
        assert_eq!(shr(8, -1), int(16));
        assert_eq!(shl(1, -64), int(0));
        assert_eq!(shr(-1, -64), int(0));
        assert_eq!(shl(5, i64::MIN), int(0));
        assert_eq!(shr(-5, i64::MIN), int(0));
    }

    #[test]
    fn bit_not_gives_the_complement() {
        assert_eq!(bit_not(int(5)), int(-6));
        assert_eq!(bit_not(real(5.5)), int(-6));
        assert_eq!(bit_not(Value::Null), Value::Null);
        assert_eq!(bit_not(text("7")), int(-8));
    }
}
