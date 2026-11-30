//! The aggregate functions `count`, `sum`, `total`, `avg`, `min`, `max` and
//! `group_concat`, with the rules of SQLite 3.54.1.

use super::arith::to_number;
use super::compare::{compare_values, number_to_text};
use crate::error::{Error, Result};
use crate::sql::AggregateFunc;
use crate::value::Value;
use std::cmp::Ordering;

/// `2^52`. An integer from this size on is not always exact as a real, so
/// it is added in two parts.
const EXACT_LIMIT: i64 = 1 << 52;

/// The state of one aggregate over the rows of a group.
pub(crate) struct Accumulator {
    func: AggregateFunc,
    /// The rows counted: every row for `count(*)`, the non-NULL values otherwise.
    count: i64,
    /// The exact sum of the integers, while the real sum is not in use.
    int_sum: i64,
    /// The real sum is in use. It starts from the exact integer sum.
    approx: bool,
    /// The exact integer sum overflowed.
    overflow: bool,
    /// A value came that is not an integer.
    inexact: bool,
    /// The real sum, and the error term of the compensated sum.
    real_sum: f64,
    real_error: f64,
    /// The smallest or the largest value so far (`min` and `max`).
    extreme: Option<Value>,
    /// `DISTINCT`: a value counts once, and this keeps the values counted.
    distinct: bool,
    seen: Vec<Value>,
    /// The text of `group_concat` so far; `None` until a value comes.
    joined: Option<String>,
}

impl Accumulator {
    pub(crate) fn new(func: AggregateFunc, distinct: bool) -> Accumulator {
        Accumulator {
            func,
            count: 0,
            int_sum: 0,
            approx: false,
            overflow: false,
            inexact: false,
            real_sum: 0.0,
            real_error: 0.0,
            extreme: None,
            distinct,
            seen: Vec::new(),
            joined: None,
        }
    }

    /// Add one row. `value` is `None` for `count(*)`. `separator` is the
    /// separator of the row for `group_concat`, `None` when there is none.
    /// The result is true when the value becomes the new `min` or `max`, the
    /// first value included.
    pub(crate) fn add(&mut self, value: Option<&Value>, separator: Option<&Value>) -> Result<bool> {
        let value = match value {
            None => {
                self.count += 1;
                return Ok(false);
            }
            Some(Value::Null) => return Ok(false),
            Some(value) => value,
        };
        if self.distinct {
            if self
                .seen
                .iter()
                .any(|kept| compare_values(kept, value) == Ordering::Equal)
            {
                return Ok(false);
            }
            self.seen.push(value.clone());
        }
        self.count += 1;
        Ok(match self.func {
            AggregateFunc::Count => false,
            AggregateFunc::Min | AggregateFunc::Max => self.keep_extreme(value),
            AggregateFunc::GroupConcat => {
                self.concat(value, separator);
                false
            }
            _ => {
                self.add_number(value);
                false
            }
        })
    }

    /// Append a value to the text of `group_concat`. The separator of this
    /// row goes before the value. Without a separator it is `,`.
    fn concat(&mut self, value: &Value, separator: Option<&Value>) {
        let piece = text_of(value);
        if let Some(joined) = self.joined.as_mut() {
            joined.push_str(&separator.map_or(",".to_string(), text_of));
            joined.push_str(&piece);
        } else {
            self.joined = Some(piece);
        }
    }

    /// The value of the aggregate for all rows added.
    pub(crate) fn finish(&self) -> Result<Value> {
        Ok(match self.func {
            AggregateFunc::Count => Value::Integer(self.count),
            AggregateFunc::Min | AggregateFunc::Max => self.extreme.clone().unwrap_or(Value::Null),
            AggregateFunc::Sum => {
                if self.count == 0 {
                    Value::Null
                } else if self.overflow && !self.inexact {
                    return Err(Error::Sql("integer overflow".into()));
                } else {
                    self.sum()
                }
            }
            AggregateFunc::Total => Value::Real(self.total()),
            AggregateFunc::Avg => {
                if self.count == 0 {
                    Value::Null
                } else {
                    Value::Real(self.total() / self.count as f64)
                }
            }
            AggregateFunc::GroupConcat => self.joined.clone().map_or(Value::Null, Value::Text),
        })
    }

    /// `min` keeps the smallest value and `max` the largest, by the order of
    /// `ORDER BY`. NULL is not a candidate.
    fn keep_extreme(&mut self, value: &Value) -> bool {
        let replace = match &self.extreme {
            None => true,
            Some(kept) => {
                let order = compare_values(value, kept);
                match self.func {
                    AggregateFunc::Min => order == Ordering::Less,
                    _ => order == Ordering::Greater,
                }
            }
        };
        if replace {
            self.extreme = Some(value.clone());
        }
        replace
    }

    /// Add a number to the sums. An integer stays exact while it fits.
    fn add_number(&mut self, value: &Value) {
        let Some(integer) = whole_integer(value) else {
            self.inexact = true;
            self.start_real();
            self.kahan(real_of(value));
            return;
        };
        if self.approx {
            self.add_integer_to_real(integer);
            return;
        }
        match self.int_sum.checked_add(integer) {
            Some(sum) => self.int_sum = sum,
            None => {
                self.overflow = true;
                self.start_real();
                self.add_integer_to_real(integer);
            }
        }
    }

    /// Start the real sum from the exact integer sum so far.
    fn start_real(&mut self) {
        if self.approx {
            return;
        }
        self.approx = true;
        let (sum, error) = split(self.int_sum);
        self.real_sum = sum;
        self.real_error = error;
    }

    fn add_integer_to_real(&mut self, integer: i64) {
        let (high, low) = split(integer);
        self.kahan(high);
        self.kahan(low);
    }

    /// The compensated sum step (Kahan-Babuska-Neumaier).
    fn kahan(&mut self, value: f64) {
        let sum = self.real_sum;
        let total = sum + value;
        if sum.abs() > value.abs() {
            self.real_error += (sum - total) + value;
        } else {
            self.real_error += (value - total) + sum;
        }
        self.real_sum = total;
    }

    /// The real value of the sum: the integer sum, or the real one.
    fn real_total(&self) -> f64 {
        if self.approx {
            self.real_sum + self.real_error
        } else {
            self.int_sum as f64
        }
    }

    /// `sum` of the rows that are not NULL.
    fn sum(&self) -> Value {
        if self.approx {
            Value::Real(self.real_total())
        } else {
            Value::Integer(self.int_sum)
        }
    }

    /// `total`, and the sum for `avg`: always a real.
    fn total(&self) -> f64 {
        self.real_total()
    }
}

/// The two parts of an integer as reals, the second one exact: the high part
/// is a multiple of 16384, and the low part is the rest. An integer that is
/// small enough is one part, with no low part.
fn split(integer: i64) -> (f64, f64) {
    if integer <= -EXACT_LIMIT || integer >= EXACT_LIMIT {
        let low = integer % 16384;
        ((integer - low) as f64, low as f64)
    } else {
        (integer as f64, 0.0)
    }
}

/// The integer of a value that is an integer in full: an integer, or text
/// that is only an integer, with spaces around it.
fn whole_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(integer) => Some(*integer),
        Value::Text(text) => text
            .trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r'))
            .parse()
            .ok(),
        _ => None,
    }
}

/// The text of a value for `group_concat`. NULL is empty text, and a number
/// is written as `number_to_text` writes it.
fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Text(text) => text.clone(),
        Value::Integer(_) | Value::Real(_) => number_to_text(value).unwrap_or_default(),
        Value::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The number at the start of a value, as a real. Text that is not a number
/// counts as 0, as in arithmetic.
fn real_of(value: &Value) -> f64 {
    match to_number(value) {
        Some(Value::Integer(integer)) => integer as f64,
        Some(Value::Real(real)) => real,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(func: AggregateFunc, values: &[Value]) -> Result<Value> {
        let rows: Vec<(Value, Option<Value>)> = values.iter().map(|v| (v.clone(), None)).collect();
        run_rows(func, false, &rows)
    }

    /// Add each value with its separator (`group_concat` only), and finish.
    fn run_rows(
        func: AggregateFunc,
        distinct: bool,
        rows: &[(Value, Option<Value>)],
    ) -> Result<Value> {
        let mut accumulator = Accumulator::new(func, distinct);
        for (value, separator) in rows {
            accumulator.add(Some(value), separator.as_ref())?;
        }
        accumulator.finish()
    }

    /// Run `func` on `values` with `DISTINCT`.
    fn run_distinct(func: AggregateFunc, values: &[Value]) -> Result<Value> {
        let rows: Vec<(Value, Option<Value>)> = values.iter().map(|v| (v.clone(), None)).collect();
        run_rows(func, true, &rows)
    }

    fn int(i: i64) -> Value {
        Value::Integer(i)
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn count_star_and_count_value() {
        let values = [int(1), Value::Null, text("a")];
        let mut star = Accumulator::new(AggregateFunc::Count, false);
        for _ in &values {
            star.add(None, None).unwrap();
        }
        assert_eq!(star.finish().unwrap(), int(3));
        assert_eq!(run(AggregateFunc::Count, &values).unwrap(), int(2));
        assert_eq!(run(AggregateFunc::Count, &[]).unwrap(), int(0));
    }

    #[test]
    fn sum_of_integers_is_an_integer() {
        assert_eq!(run(AggregateFunc::Sum, &[int(1), int(2)]).unwrap(), int(3));
        assert_eq!(
            run(AggregateFunc::Sum, &[text(" 5 "), int(2)]).unwrap(),
            int(7)
        );
    }

    #[test]
    fn sum_overflow_is_an_error() {
        let error = run(AggregateFunc::Sum, &[int(i64::MAX), int(1)]).unwrap_err();
        assert_eq!(error, Error::Sql("integer overflow".into()));
    }

    #[test]
    fn sum_of_text_is_a_real_unless_it_is_an_integer() {
        assert_eq!(
            run(AggregateFunc::Sum, &[text("5abc")]).unwrap(),
            Value::Real(5.0)
        );
        assert_eq!(run(AggregateFunc::Sum, &[text("5")]).unwrap(), int(5));
        assert_eq!(
            run(AggregateFunc::Sum, &[text("5.0")]).unwrap(),
            Value::Real(5.0)
        );
        assert_eq!(
            run(AggregateFunc::Sum, &[text("abc")]).unwrap(),
            Value::Real(0.0)
        );
        // Too large for 64 bits: the text is a real.
        assert_eq!(
            run(AggregateFunc::Sum, &[text("99999999999999999999")]).unwrap(),
            Value::Real(1e20)
        );
    }

    #[test]
    fn total_and_sum_of_nothing() {
        assert_eq!(run(AggregateFunc::Total, &[]).unwrap(), Value::Real(0.0));
        assert_eq!(run(AggregateFunc::Sum, &[]).unwrap(), Value::Null);
        assert_eq!(
            run(AggregateFunc::Sum, &[Value::Null]).unwrap(),
            Value::Null
        );
        assert_eq!(run(AggregateFunc::Avg, &[]).unwrap(), Value::Null);
    }

    #[test]
    fn avg_is_real() {
        assert_eq!(
            run(AggregateFunc::Avg, &[int(1), int(2)]).unwrap(),
            Value::Real(1.5)
        );
    }

    #[test]
    fn min_max_ignore_null_and_use_the_sort_order() {
        let values = [Value::Null, int(3), text("a"), Value::Real(2.5)];
        assert_eq!(run(AggregateFunc::Min, &values).unwrap(), Value::Real(2.5));
        assert_eq!(run(AggregateFunc::Max, &values).unwrap(), text("a"));
        assert_eq!(
            run(AggregateFunc::Min, &[Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn add_returns_true_for_a_new_extreme() {
        let mut min = Accumulator::new(AggregateFunc::Min, false);
        assert!(!min.add(Some(&Value::Null), None).unwrap());
        assert!(min.add(Some(&int(5)), None).unwrap());
        assert!(!min.add(Some(&int(7)), None).unwrap());
        assert!(min.add(Some(&int(1)), None).unwrap());
        let mut max = Accumulator::new(AggregateFunc::Max, false);
        assert!(max.add(Some(&int(5)), None).unwrap());
        assert!(!max.add(Some(&int(1)), None).unwrap());
        assert!(max.add(Some(&int(9)), None).unwrap());
        // `sum` never reports an extreme.
        let mut sum = Accumulator::new(AggregateFunc::Sum, false);
        assert!(!sum.add(Some(&int(1)), None).unwrap());
        assert!(!sum.add(None, None).unwrap());
    }

    #[test]
    fn real_sum_is_compensated() {
        let tenths = vec![Value::Real(0.1); 10];
        assert_eq!(
            run(AggregateFunc::Total, &tenths).unwrap(),
            Value::Real(1.0)
        );
        assert_eq!(run(AggregateFunc::Sum, &tenths).unwrap(), Value::Real(1.0));
    }

    #[test]
    fn a_real_after_large_integers_starts_from_their_exact_sum() {
        let big = (1i64 << 60) + 1;
        // Positive: the integer is split in two parts before the real comes.
        let positive = run(AggregateFunc::Sum, &[int(big), Value::Real(0.5)]).unwrap();
        assert_eq!(positive, Value::Real((1i64 << 60) as f64));
        // Negative: the same split, with a negative high part.
        let negative = run(AggregateFunc::Sum, &[int(-big), Value::Real(0.5)]).unwrap();
        assert_eq!(negative, Value::Real(-((1i64 << 60) as f64)));
        // A small integer stays one part, and a real before it adds in one step.
        assert_eq!(
            run(AggregateFunc::Sum, &[int(3), Value::Real(0.5)]).unwrap(),
            Value::Real(3.5)
        );
        assert_eq!(
            run(AggregateFunc::Sum, &[Value::Real(0.5), int(3)]).unwrap(),
            Value::Real(3.5)
        );
        // A large integer after a real is split too.
        assert_eq!(
            run(AggregateFunc::Sum, &[Value::Real(0.5), int(-big)]).unwrap(),
            Value::Real(-((1i64 << 60) as f64))
        );
    }

    #[test]
    fn total_and_avg_of_integers_are_exact_reals() {
        let big = (1i64 << 60) + 1;
        assert_eq!(
            run(AggregateFunc::Total, &[int(big)]).unwrap(),
            Value::Real((1i64 << 60) as f64)
        );
        assert_eq!(
            run(AggregateFunc::Avg, &[int(1), int(2), int(3)]).unwrap(),
            Value::Real(2.0)
        );
    }

    #[test]
    fn an_overflow_followed_by_integers_is_a_real_for_total() {
        let values = [int(i64::MAX), int(1), int(5)];
        assert_eq!(
            run(AggregateFunc::Total, &values).unwrap(),
            Value::Real(9223372036854775808.0)
        );
        assert_eq!(
            run(AggregateFunc::Avg, &values).unwrap(),
            Value::Real(9223372036854775808.0 / 3.0)
        );
        // A text after the overflow makes the sum a real, with no error.
        assert_eq!(
            run(AggregateFunc::Sum, &[int(i64::MAX), int(1), text("x")]).unwrap(),
            Value::Real(9223372036854775808.0)
        );
    }

    #[test]
    fn the_names_are_in_lower_case() {
        let funcs = [
            AggregateFunc::Count,
            AggregateFunc::Sum,
            AggregateFunc::Total,
            AggregateFunc::Avg,
            AggregateFunc::Min,
            AggregateFunc::Max,
            AggregateFunc::GroupConcat,
        ];
        let names = funcs.map(AggregateFunc::name);
        assert_eq!(
            names,
            ["count", "sum", "total", "avg", "min", "max", "group_concat"]
        );
    }

    #[test]
    fn a_null_counts_as_zero_in_a_real() {
        assert_eq!(real_of(&Value::Null), 0.0);
    }

    #[test]
    fn group_concat_joins_text() {
        let values = [
            text("a"),
            int(1),
            Value::Real(1.5),
            Value::Null,
            Value::Blob(b"x".to_vec()),
        ];
        assert_eq!(
            run(AggregateFunc::GroupConcat, &values).unwrap(),
            text("a,1,1.5,x")
        );
        assert_eq!(run(AggregateFunc::GroupConcat, &[]).unwrap(), Value::Null);
        assert_eq!(
            run(AggregateFunc::GroupConcat, &[Value::Null]).unwrap(),
            Value::Null
        );
        assert_eq!(
            run(AggregateFunc::GroupConcat, &[text("")]).unwrap(),
            text("")
        );
    }

    #[test]
    fn group_concat_uses_the_separator_of_the_current_row() {
        // The separator of a row goes before its value. The first row's
        // separator is never used. A NULL separator is empty text.
        let rows = [
            (int(1), Some(text(","))),
            (int(2), Some(Value::Null)),
            (int(3), Some(int(5))),
            (int(4), Some(text("-"))),
        ];
        assert_eq!(
            run_rows(AggregateFunc::GroupConcat, false, &rows).unwrap(),
            text("1253-4")
        );
    }

    #[test]
    fn distinct_counts_each_value_once() {
        let values = [
            int(1),
            Value::Real(1.0),
            text("1"),
            int(1),
            Value::Null,
            text("1"),
            text("a"),
        ];
        assert_eq!(run_distinct(AggregateFunc::Count, &values).unwrap(), int(3));
        assert_eq!(
            run_distinct(AggregateFunc::Sum, &[int(2), int(2), int(3)]).unwrap(),
            int(5)
        );
        assert_eq!(
            run_distinct(AggregateFunc::Total, &[int(2), int(2), int(3)]).unwrap(),
            Value::Real(5.0)
        );
        assert_eq!(
            run_distinct(AggregateFunc::Avg, &[int(2), int(2), int(4)]).unwrap(),
            Value::Real(3.0)
        );
        assert_eq!(
            run_distinct(
                AggregateFunc::GroupConcat,
                &[text("a"), text("a"), text("b")]
            )
            .unwrap(),
            text("a,b")
        );
        assert_eq!(
            run_distinct(AggregateFunc::Min, &[int(3), int(3), int(1)]).unwrap(),
            int(1)
        );
    }
}
