//! The scalar functions `typeof`, `length`, `abs`, `coalesce`, `ifnull`,
//! `nullif`, `iif`, the text functions `upper`, `lower`, `substr`,
//! `substring`, `trim`, `ltrim`, `rtrim`, `replace`, `instr`, `hex`, `quote`,
//! `unicode`, `char`, and the functions `round`, `zeroblob`, and the scalar
//! `min` and `max` with two or more arguments, with the rules of SQLite
//! 3.54.1.

use std::cmp::Ordering;

use super::arith::to_number;
use super::compare::{compare, compare_values, number_to_text, truth, Conversion};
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
        "upper" | "lower" => (1, Some(1)),
        "substr" | "substring" => (2, Some(3)),
        "trim" | "ltrim" | "rtrim" => (1, Some(2)),
        "replace" => (3, Some(3)),
        "instr" => (2, Some(2)),
        "hex" | "quote" | "unicode" | "zeroblob" => (1, Some(1)),
        "round" => (1, Some(2)),
        "char" => (0, None),
        "min" | "max" => (2, None),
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
        "upper" => Ok(case(&args[0], true)),
        "lower" => Ok(case(&args[0], false)),
        "substr" | "substring" => Ok(substr(&args)),
        "trim" => Ok(trim(&args, true, true)),
        "ltrim" => Ok(trim(&args, true, false)),
        "rtrim" => Ok(trim(&args, false, true)),
        "replace" => Ok(replace(&args)),
        "instr" => Ok(instr(&args)),
        "hex" => Ok(hex(&args[0])),
        "quote" => Ok(quote(&args[0])),
        "round" => Ok(round(&args)),
        "unicode" => Ok(unicode(&args[0])),
        "char" => Ok(char_function(&args)),
        "zeroblob" => zeroblob(&args[0]),
        "min" => Ok(extreme(&args, false)),
        "max" => Ok(extreme(&args, true)),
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

/// The text of a value for the text functions. NULL gives `None`; a blob
/// reads as its bytes as text; a number gives its text form.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Text(text) => Some(text.clone()),
        Value::Blob(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        number => number_to_text(number),
    }
}

/// True when one argument is NULL. Most text functions then give NULL.
fn any_null(args: &[Value]) -> bool {
    args.contains(&Value::Null)
}

/// `upper` or `lower`. Only ASCII letters change case.
fn case(value: &Value, upper: bool) -> Value {
    match as_text(value) {
        None => Value::Null,
        Some(text) if upper => Value::Text(text.to_ascii_uppercase()),
        Some(text) => Value::Text(text.to_ascii_lowercase()),
    }
}

/// `substr(x, start[, len])`. Text counts characters; a blob counts bytes
/// and gives a blob. A position or a length that is not an integer is cut
/// toward zero.
fn substr(args: &[Value]) -> Value {
    if any_null(args) {
        return Value::Null;
    }
    let start = cut_to_integer(&args[1]);
    let len = args.get(2).map(cut_to_integer);
    match &args[0] {
        // The reference version gives NULL for an empty blob, and an empty
        // blob for a window that has no bytes.
        Value::Blob(bytes) if bytes.is_empty() => Value::Null,
        Value::Blob(bytes) => Value::Blob(window(bytes, start, len).to_vec()),
        value => {
            let chars: Vec<char> = as_text(value).unwrap_or_default().chars().collect();
            Value::Text(window(&chars, start, len).iter().collect())
        }
    }
}

/// The integer of a position or a length: a real is cut toward zero, as
/// `CAST(.. AS INTEGER)` does, and text gives its number at the start.
fn cut_to_integer(value: &Value) -> i64 {
    match to_number(value) {
        Some(Value::Integer(i)) => i,
        Some(Value::Real(r)) => r as i64,
        _ => 0,
    }
}

/// The part of `items` that `substr` gives. A positive `start` counts from
/// 1, a negative one from the end, and 0 starts before the first item. A
/// negative `len` takes its items before `start`. No `len` means to the end.
fn window<T>(items: &[T], start: i64, len: Option<i64>) -> &[T] {
    let n = items.len() as i64;
    let mut count = len.unwrap_or(i64::MAX);
    let negative = count < 0;
    if negative {
        count = count.saturating_neg();
    }
    let mut first = start;
    if first < 0 {
        first = first.saturating_add(n);
        if first < 0 {
            count = count.saturating_add(first).max(0);
            first = 0;
        }
    } else if first > 0 {
        first -= 1;
    } else if count > 0 {
        count -= 1;
    }
    if negative {
        first = first.saturating_sub(count);
        if first < 0 {
            count = count.saturating_add(first).max(0);
            first = 0;
        }
    }
    if first > n {
        return &[];
    }
    let count = count.clamp(0, n - first);
    &items[first as usize..(first + count) as usize]
}

/// `trim`, `ltrim` and `rtrim`. With one argument only spaces are removed;
/// with a second argument, each character of it is removed from the ends.
fn trim(args: &[Value], left: bool, right: bool) -> Value {
    if any_null(args) {
        return Value::Null;
    }
    let text = as_text(&args[0]).unwrap_or_default();
    let set = args
        .get(1)
        .map_or(" ".to_string(), |chars| as_text(chars).unwrap_or_default());
    let mut rest = text.as_str();
    if left {
        rest = rest.trim_start_matches(|c: char| set.contains(c));
    }
    if right {
        rest = rest.trim_end_matches(|c: char| set.contains(c));
    }
    Value::Text(rest.to_string())
}

/// `replace(x, from, to)`. Every match of `from` becomes `to`, from left to
/// right. An empty `from` gives `x` as text, and then `to` is not read: the
/// reference version gives text even when `to` is NULL.
fn replace(args: &[Value]) -> Value {
    let Some(text) = as_text(&args[0]) else {
        return Value::Null;
    };
    let Some(from) = as_text(&args[1]) else {
        return Value::Null;
    };
    if from.is_empty() {
        return Value::Text(text);
    }
    let Some(to) = as_text(&args[2]) else {
        return Value::Null;
    };
    Value::Text(text.replace(&from, &to))
}

/// `instr(x, y)`: the 1-based position of the first `y` in `x`, 0 when there
/// is none. Two blobs count bytes; otherwise the count is in characters.
fn instr(args: &[Value]) -> Value {
    if any_null(args) {
        return Value::Null;
    }
    let position = match (&args[0], &args[1]) {
        (Value::Blob(x), Value::Blob(y)) => find_position(x, y),
        _ => {
            let x: Vec<char> = as_text(&args[0]).unwrap_or_default().chars().collect();
            let y: Vec<char> = as_text(&args[1]).unwrap_or_default().chars().collect();
            find_position(&x, &y)
        }
    };
    Value::Integer(position)
}

/// The 1-based position of the first `needle` in `hay`, 0 when none. An
/// empty needle is at position 1.
fn find_position<T: PartialEq>(hay: &[T], needle: &[T]) -> i64 {
    if needle.is_empty() {
        return 1;
    }
    hay.windows(needle.len())
        .position(|window| window == needle)
        .map_or(0, |at| at as i64 + 1)
}

/// The upper-case hex of some bytes, two digits each.
fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// `hex(x)`: the hex of the bytes of the value. A number is hexed as its
/// text form; NULL gives an empty text.
fn hex(value: &Value) -> Value {
    let bytes = match value {
        Value::Null => Vec::new(),
        Value::Blob(bytes) => bytes.clone(),
        Value::Text(text) => text.as_bytes().to_vec(),
        number => number_to_text(number).unwrap_or_default().into_bytes(),
    };
    Value::Text(hex_upper(&bytes))
}

/// `quote(x)`: the SQL text of the value. NULL is the word `NULL`, text is in
/// single quotes, a blob is `X'..'`, and a real is written as `%!0.15g` does.
fn quote(value: &Value) -> Value {
    Value::Text(match value {
        Value::Null => "NULL".into(),
        Value::Integer(i) => i.to_string(),
        Value::Real(r) => quote_real(*r),
        Value::Text(text) => format!("'{}'", text.replace('\'', "''")),
        Value::Blob(bytes) => format!("X'{}'", hex_upper(bytes)),
    })
}

/// The text of a real for `quote`. The digits are the fifteen significant
/// digits of the value when they read back as the same real, else seventeen.
/// The layout is the fixed form for an exponent from -4 to 16, and the exponent
/// form otherwise. A decimal point is always written (`1.0`,
/// `1000000000000000.0`, `1.0e+100`).
fn quote_real(real: f64) -> String {
    if real.is_infinite() {
        return if real < 0.0 { "-9.0e+999" } else { "9.0e+999" }.into();
    }
    // As SQLite's printf: only a value below zero has a sign, so -0.0 is `0.0`.
    let sign = if real < 0.0 { "-" } else { "" };
    let magnitude = real.abs();
    if magnitude == 0.0 {
        return format!("{sign}0.0");
    }
    let fifteen = format!("{magnitude:.14e}");
    let text = if fifteen.parse::<f64>() == Ok(magnitude) {
        fifteen
    } else {
        format!("{magnitude:.16e}")
    };
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let all: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    // A non-zero value starts with a non-zero digit, so some digit is left.
    let digits = all.trim_end_matches('0');
    if !(-4..17).contains(&exponent) {
        let rest = if digits.len() > 1 { &digits[1..] } else { "0" };
        let sign_of_exponent = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{}.{rest}e{sign_of_exponent}{:02}",
            &digits[..1],
            exponent.abs()
        );
    }
    let fixed = if exponent < 0 {
        format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize))
    } else {
        let point = exponent as usize + 1;
        let mut padded = digits.to_string();
        while padded.len() < point {
            padded.push('0');
        }
        let (whole, fraction) = padded.split_at(point);
        let fraction = if fraction.is_empty() { "0" } else { fraction };
        format!("{whole}.{fraction}")
    };
    format!("{sign}{fixed}")
}

/// `round(x)` and `round(x, n)`: `x` with `n` decimals (0 to 30), halves
/// away from zero. The result is always a real. NULL in any argument gives NULL.
fn round(args: &[Value]) -> Value {
    if any_null(args) {
        return Value::Null;
    }
    let x = to_real(to_number(&args[0]));
    let places = args.get(1).map_or(0, cut_to_integer).clamp(0, 30);
    if places == 0 && x.abs() < 9.2e18 {
        // The integer path of SQLite: `x` plus one half, cut to an integer.
        let rounded = (x.abs() + 0.5) as i64 as f64;
        return Value::Real(if x < 0.0 { -rounded } else { rounded });
    }
    Value::Real(round_decimal(x, places as usize))
}

/// `x` rounded to `places` decimals, halves away from zero. The rounding reads
/// the 26 significant decimal digits of `x`, as SQLite's printf does, so a real
/// that is a little below a tie in binary (2.675) rounds down.
fn round_decimal(x: f64, places: usize) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let text = format!("{:.25e}", x.abs());
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    // The number of digits at or above 10^-places.
    let keep = exponent + 1 + places as i64;
    if keep >= digits.len() as i64 {
        return x;
    }
    if keep < 0 {
        return if x < 0.0 { -0.0 } else { 0.0 };
    }
    let keep = keep as usize;
    let mut kept: u128 = digits[..keep]
        .iter()
        .fold(0, |acc, digit| acc * 10 + u128::from(digit - b'0'));
    if digits[keep] >= b'5' {
        kept += 1;
    }
    let rounded: f64 = format!("{kept}e-{places}").parse().unwrap_or(0.0);
    if x < 0.0 {
        -rounded
    } else {
        rounded
    }
}

/// `unicode(x)`: the code point of the first character of the text. NULL
/// and the empty text give NULL.
fn unicode(value: &Value) -> Value {
    match as_text(value).and_then(|text| text.chars().next()) {
        Some(c) => Value::Integer(i64::from(u32::from(c))),
        None => Value::Null,
    }
}

/// `char(n, ...)`: the text of one character for each number. A code point
/// that is not a character (negative, above U+10FFFF or a surrogate) gives
/// U+FFFD. No argument gives the empty text.
fn char_function(args: &[Value]) -> Value {
    Value::Text(
        args.iter()
            .map(|value| {
                u32::try_from(cut_to_integer(value))
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('\u{FFFD}')
            })
            .collect(),
    )
}

/// The largest blob that `zeroblob` makes, as SQLite's default limit.
const MAX_BLOB_BYTES: i64 = 1_000_000_000;

/// `zeroblob(n)`: a blob of `n` zero bytes. A count below 0, or NULL, gives
/// an empty blob. A count above the limit is an error.
fn zeroblob(value: &Value) -> Result<Value> {
    let count = cut_to_integer(value).max(0);
    if count > MAX_BLOB_BYTES {
        return Err(Error::Sql("string or blob too big".into()));
    }
    Ok(Value::Blob(vec![0; count as usize]))
}

/// `min(a, b, ...)` and `max(a, b, ...)`: the smallest or the largest value,
/// by `compare_values`. NULL in any argument gives NULL. On a tie `min` keeps
/// the later value and `max` the earlier one, as SQLite does (`1` and `1.0`
/// are equal, so the type of the result depends on the order).
fn extreme(args: &[Value], largest: bool) -> Value {
    if any_null(args) {
        return Value::Null;
    }
    let mut best = &args[0];
    for value in &args[1..] {
        let ordering = compare_values(value, best);
        let replace = if largest {
            ordering == Ordering::Greater
        } else {
            ordering != Ordering::Greater
        };
        if replace {
            best = value;
        }
    }
    best.clone()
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
        assert_eq!(arity("hex"), Some((1, Some(1))));
        assert_eq!(arity("round"), Some((1, Some(2))));
        assert_eq!(arity("char"), Some((0, None)));
        assert_eq!(arity("min"), Some((2, None)));
        assert_eq!(arity("upper"), Some((1, Some(1))));
        assert_eq!(arity("substr"), Some((2, Some(3))));
        assert_eq!(arity("trim"), Some((1, Some(2))));
        assert_eq!(arity("replace"), Some((3, Some(3))));
        assert_eq!(arity("instr"), Some((2, Some(2))));
    }

    #[test]
    fn a_number_that_is_missing_reads_as_zero() {
        assert_eq!(to_real(None), 0.0);
    }

    #[test]
    fn an_unknown_name_is_an_error() {
        assert!(call("no_such_function", vec![text("a")]).is_err());
    }

    #[test]
    fn upper_and_lower_change_only_ascii_letters() {
        assert_eq!(call("upper", vec![text("abcé")]).unwrap(), text("ABCé"));
        assert_eq!(call("lower", vec![text("ABCÉ")]).unwrap(), text("abcÉ"));
        assert_eq!(call("upper", vec![Value::Null]).unwrap(), Value::Null);
        assert_eq!(call("upper", vec![int(12)]).unwrap(), text("12"));
        assert_eq!(
            call("upper", vec![Value::Blob(b"ab".to_vec())]).unwrap(),
            text("AB")
        );
    }

    #[test]
    fn substr_follows_the_reference_for_the_known_values() {
        let sub = |s: &str, start: i64, len: Option<i64>| {
            let mut args = vec![text(s), int(start)];
            args.extend(len.map(int));
            call("substr", args).unwrap()
        };
        assert_eq!(sub("abc", 0, None), text("abc"));
        assert_eq!(sub("abc", 0, Some(2)), text("a"));
        assert_eq!(sub("abc", 1, Some(2)), text("ab"));
        assert_eq!(sub("abc", 2, None), text("bc"));
        assert_eq!(sub("abc", -1, None), text("c"));
        assert_eq!(sub("abc", -2, Some(1)), text("b"));
        assert_eq!(sub("abc", -5, Some(3)), text("a"));
        assert_eq!(sub("abc", 2, Some(-1)), text("a"));
        assert_eq!(sub("abc", 3, Some(-2)), text("ab"));
        assert_eq!(sub("abc", 1, Some(0)), text(""));
        assert_eq!(sub("abc", 100, None), text(""));
        assert_eq!(sub("日本語", 2, Some(1)), text("本"));
        assert_eq!(
            call("substr", vec![Value::Blob(b"abc".to_vec()), int(2)]).unwrap(),
            Value::Blob(b"bc".to_vec())
        );
        assert_eq!(
            call("substr", vec![Value::Null, int(1)]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("substr", vec![text("abc"), Value::Null]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("substr", vec![text("abc"), int(1), Value::Null]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("substr", vec![text("abc"), Value::Real(2.9)]).unwrap(),
            text("bc")
        );
        assert_eq!(
            call("substr", vec![int(12345), int(2), int(3)]).unwrap(),
            text("234")
        );
    }

    #[test]
    fn trim_ltrim_and_rtrim_remove_spaces_or_the_given_characters() {
        assert_eq!(call("trim", vec![text("  abc  ")]).unwrap(), text("abc"));
        assert_eq!(call("ltrim", vec![text("  abc  ")]).unwrap(), text("abc  "));
        assert_eq!(call("rtrim", vec![text("  abc  ")]).unwrap(), text("  abc"));
        assert_eq!(call("trim", vec![text("\tabc")]).unwrap(), text("\tabc"));
        assert_eq!(
            call("trim", vec![text("aXbXc"), text("ac")]).unwrap(),
            text("XbX")
        );
        assert_eq!(
            call("trim", vec![text("日本語日"), text("日")]).unwrap(),
            text("本語")
        );
        assert_eq!(
            call("trim", vec![text("abc"), text("")]).unwrap(),
            text("abc")
        );
        assert_eq!(call("trim", vec![Value::Null]).unwrap(), Value::Null);
        assert_eq!(
            call("trim", vec![text("a"), Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn replace_changes_each_match_and_an_empty_from_changes_nothing() {
        assert_eq!(
            call("replace", vec![text("aXbXc"), text("X"), text("--")]).unwrap(),
            text("a--b--c")
        );
        assert_eq!(
            call("replace", vec![text("aaa"), text("aa"), text("b")]).unwrap(),
            text("ba")
        );
        assert_eq!(
            call("replace", vec![text("abc"), text(""), text("z")]).unwrap(),
            text("abc")
        );
        assert_eq!(
            call("replace", vec![int(12345), text("3"), text("x")]).unwrap(),
            text("12x45")
        );
        assert_eq!(
            call("replace", vec![Value::Null, text("a"), text("b")]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("replace", vec![text("a"), Value::Null, text("b")]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("replace", vec![text("a"), text("a"), Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn replace_with_an_empty_from_gives_x_as_text() {
        assert_eq!(
            call("replace", vec![int(12345), text(""), text("x")]).unwrap(),
            text("12345")
        );
        assert_eq!(
            call("replace", vec![text("abc"), text(""), Value::Null]).unwrap(),
            text("abc")
        );
        assert_eq!(
            call(
                "replace",
                vec![Value::Blob(b"abc".to_vec()), text(""), text("z")]
            )
            .unwrap(),
            text("abc")
        );
    }

    #[test]
    fn substr_of_an_empty_blob_is_null_and_of_an_empty_window_is_an_empty_blob() {
        assert_eq!(
            call("substr", vec![Value::Blob(b"abc".to_vec()), int(5)]).unwrap(),
            Value::Blob(vec![])
        );
        assert_eq!(
            call(
                "substr",
                vec![Value::Blob(b"abc".to_vec()), int(-3), int(-3)]
            )
            .unwrap(),
            Value::Blob(vec![])
        );
        assert_eq!(
            call("substr", vec![Value::Blob(vec![]), int(1), int(1)]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn instr_gives_a_character_or_a_byte_position() {
        assert_eq!(
            call("instr", vec![text("abcb"), text("b")]).unwrap(),
            int(2)
        );
        assert_eq!(call("instr", vec![text("abc"), text("z")]).unwrap(), int(0));
        assert_eq!(call("instr", vec![text("abc"), text("")]).unwrap(), int(1));
        assert_eq!(
            call("instr", vec![text("日本語"), text("語")]).unwrap(),
            int(3)
        );
        assert_eq!(
            call(
                "instr",
                vec![Value::Blob(b"abc".to_vec()), Value::Blob(b"c".to_vec())]
            )
            .unwrap(),
            int(3)
        );
        assert_eq!(call("instr", vec![int(12345), int(34)]).unwrap(), int(3));
        assert_eq!(
            call("instr", vec![Value::Null, text("a")]).unwrap(),
            Value::Null
        );
        assert_eq!(
            call("instr", vec![text("a"), Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn cut_to_integer_of_a_value_with_no_number_is_zero() {
        assert_eq!(cut_to_integer(&Value::Null), 0);
        assert_eq!(cut_to_integer(&Value::Real(-2.9)), -2);
        assert_eq!(cut_to_integer(&text("7x")), 7);
    }

    fn real(r: f64) -> Value {
        Value::Real(r)
    }

    fn blob(bytes: &[u8]) -> Value {
        Value::Blob(bytes.to_vec())
    }

    #[test]
    fn hex_gives_upper_case_bytes() {
        assert_eq!(
            call("hex", vec![blob(&[0xff, 0x01])]).unwrap(),
            text("FF01")
        );
        assert_eq!(call("hex", vec![text("é")]).unwrap(), text("C3A9"));
        assert_eq!(call("hex", vec![int(12)]).unwrap(), text("3132"));
        assert_eq!(call("hex", vec![Value::Null]).unwrap(), text(""));
    }

    #[test]
    fn quote_wraps_each_class() {
        assert_eq!(call("quote", vec![Value::Null]).unwrap(), text("NULL"));
        assert_eq!(call("quote", vec![text("a'b")]).unwrap(), text("'a''b'"));
        assert_eq!(call("quote", vec![blob(&[0xab])]).unwrap(), text("X'AB'"));
        assert_eq!(call("quote", vec![int(5)]).unwrap(), text("5"));
    }

    #[test]
    fn quote_of_an_infinite_or_a_tiny_real_uses_the_exponent_form() {
        assert_eq!(
            call("quote", vec![real(f64::INFINITY)]).unwrap(),
            text("9.0e+999")
        );
        assert_eq!(
            call("quote", vec![real(f64::NEG_INFINITY)]).unwrap(),
            text("-9.0e+999")
        );
        assert_eq!(call("quote", vec![real(1e-5)]).unwrap(), text("1.0e-05"));
        assert_eq!(call("quote", vec![real(-1e-5)]).unwrap(), text("-1.0e-05"));
    }

    #[test]
    fn round_keeps_zero_and_infinity_and_rounds_a_tiny_value_to_zero() {
        assert_eq!(call("round", vec![real(0.0), int(2)]).unwrap(), real(0.0));
        assert_eq!(
            call("round", vec![real(f64::INFINITY), int(2)]).unwrap(),
            real(f64::INFINITY)
        );
        assert_eq!(
            call("round", vec![real(0.0001), int(2)]).unwrap(),
            real(0.0)
        );
        // Thirty decimals of 0.1 are all the digits there are: nothing to round.
        assert_eq!(call("round", vec![real(0.1), int(30)]).unwrap(), real(0.1));
        let negative = call("round", vec![real(-0.0001), int(2)]).unwrap();
        assert!(matches!(negative, Value::Real(r) if r == 0.0 && r.is_sign_negative()));
    }

    #[test]
    fn zeroblob_above_the_limit_is_an_error() {
        assert!(call("zeroblob", vec![int(2_000_000_000)]).is_err());
    }

    #[test]
    fn quote_of_a_real_uses_fifteen_digits_and_a_decimal_point() {
        assert_eq!(call("quote", vec![real(1.0)]).unwrap(), text("1.0"));
        assert_eq!(call("quote", vec![real(0.1)]).unwrap(), text("0.1"));
        assert_eq!(call("quote", vec![real(-0.0)]).unwrap(), text("0.0"));
        assert_eq!(call("quote", vec![real(-0.5)]).unwrap(), text("-0.5"));
        assert_eq!(
            call("quote", vec![real(1e15)]).unwrap(),
            text("1000000000000000.0")
        );
        assert_eq!(call("quote", vec![real(1e100)]).unwrap(), text("1.0e+100"));
        assert_eq!(
            call("quote", vec![real(9223372036854775808.0)]).unwrap(),
            text("9.2233720368547758e+18")
        );
        // Fifteen digits do not read back: seventeen digits, exponent form.
        assert_eq!(
            call("quote", vec![real(0.1 + 0.2)]).unwrap(),
            text("0.30000000000000004")
        );
        assert_eq!(
            call("quote", vec![real("123456789.123456789".parse().unwrap())]).unwrap(),
            text("123456789.12345679")
        );
    }

    #[test]
    fn round_halves_go_away_from_zero() {
        assert_eq!(call("round", vec![real(2.5)]).unwrap(), real(3.0));
        assert_eq!(call("round", vec![real(-2.5)]).unwrap(), real(-3.0));
        assert_eq!(call("round", vec![real(0.5)]).unwrap(), real(1.0));
        assert_eq!(call("round", vec![Value::Null]).unwrap(), Value::Null);
        assert_eq!(call("round", vec![int(5), int(-3)]).unwrap(), real(5.0));
    }

    #[test]
    fn round_with_decimals_rounds_the_decimal_digits_of_the_value() {
        // 2.675 is a little below the tie in binary, so the decimal rounds down.
        assert_eq!(
            call("round", vec![real(2.675), int(2)]).unwrap(),
            real(2.67)
        );
        // An exact tie in binary rounds away from zero, not to even.
        assert_eq!(
            call("round", vec![real(0.125), int(2)]).unwrap(),
            real(0.13)
        );
        assert_eq!(
            call("round", vec![real(-0.125), int(2)]).unwrap(),
            real(-0.13)
        );
        assert_eq!(call("round", vec![real(1e15), int(2)]).unwrap(), real(1e15));
        assert_eq!(
            call("round", vec![real(2.5), Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn unicode_gives_the_first_code_point() {
        assert_eq!(call("unicode", vec![text("é")]).unwrap(), int(233));
        assert_eq!(call("unicode", vec![text("")]).unwrap(), Value::Null);
        assert_eq!(call("unicode", vec![Value::Null]).unwrap(), Value::Null);
    }

    #[test]
    fn char_makes_text_and_bad_code_points_are_replacement_characters() {
        assert_eq!(call("char", vec![int(65), int(233)]).unwrap(), text("Aé"));
        assert_eq!(call("char", vec![int(0x110000)]).unwrap(), text("\u{FFFD}"));
        assert_eq!(call("char", vec![int(-1)]).unwrap(), text("\u{FFFD}"));
        assert_eq!(call("char", vec![]).unwrap(), text(""));
    }

    #[test]
    fn zeroblob_makes_zero_bytes_and_a_negative_count_gives_none() {
        assert_eq!(call("zeroblob", vec![int(3)]).unwrap(), blob(&[0, 0, 0]));
        assert_eq!(call("zeroblob", vec![int(-1)]).unwrap(), blob(&[]));
    }

    #[test]
    fn min_and_max_take_the_extreme_value() {
        assert_eq!(call("min", vec![int(2), int(1), int(3)]).unwrap(), int(1));
        assert_eq!(call("max", vec![int(2), int(1), int(3)]).unwrap(), int(3));
        assert_eq!(call("min", vec![int(1), Value::Null]).unwrap(), Value::Null);
        assert_eq!(call("max", vec![text("a"), int(5)]).unwrap(), text("a"));
    }

    #[test]
    fn min_takes_the_last_equal_value_and_max_the_first() {
        // SQLite: on a tie, min keeps the later argument, max keeps the earlier.
        assert_eq!(call("min", vec![int(1), real(1.0)]).unwrap(), real(1.0));
        assert_eq!(call("min", vec![real(1.0), int(1)]).unwrap(), int(1));
        assert_eq!(call("max", vec![int(1), real(1.0)]).unwrap(), int(1));
        assert_eq!(call("max", vec![real(1.0), int(1)]).unwrap(), real(1.0));
    }
}
