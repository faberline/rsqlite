//! The aggregate functions: the state of each call, and its result for the
//! values of a group. The rules are the ones of SQLite 3.54.1.

use std::cmp::Ordering;

use super::arith::to_real;
use super::compare::compare_values;
use crate::error::{Error, Result};
use crate::sql::AggregateFunc;
use crate::value::Value;

/// The state of one aggregate call over the rows of a group.
pub(crate) struct Accumulator {
    func: AggregateFunc,
    /// The rows that the call counts: every row for `count(*)`, the values
    /// that are not NULL for the other calls.
    count: i64,
    /// The integer sum. `None` after an overflow.
    int_sum: Option<i64>,
    /// The real sum, and the compensation that keeps its last digits.
    real_sum: f64,
    real_err: f64,
    /// False when a value is not an integer.
    all_int: bool,
    /// The smallest or largest value so far, for `min` and `max`.
    best: Option<Value>,
}

/// The integer that a text is, when the whole text is an integer. Spaces
/// around it are allowed. `'5.0'` and `'5abc'` are not integers.
fn whole_integer(text: &str) -> Option<i64> {
    text.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r'))
        .parse()
        .ok()
}

impl Accumulator {
    pub(crate) fn new(func: AggregateFunc) -> Accumulator {
        Accumulator {
            func,
            count: 0,
            int_sum: Some(0),
            real_sum: 0.0,
            real_err: 0.0,
            all_int: true,
            best: None,
        }
    }

    /// Add one value. `None` is the argument of `count(*)`: it counts the
    /// row. The result is true when the value is the new minimum or maximum;
    /// it is always false for the other functions.
    pub(crate) fn add(&mut self, value: Option<&Value>) -> Result<bool> {
        let value = match value {
            None => {
                self.count += 1;
                return Ok(false);
            }
            Some(Value::Null) => return Ok(false),
            Some(value) => value,
        };
        self.count += 1;
        match self.func {
            AggregateFunc::Count => Ok(false),
            AggregateFunc::Min | AggregateFunc::Max => Ok(self.keep_extreme(value)),
            AggregateFunc::Sum | AggregateFunc::Total | AggregateFunc::Avg => {
                self.add_number(value);
                Ok(false)
            }
        }
    }

    /// Add a value to the sums. A text that is an integer in full is on the
    /// integer path; every other value adds its number to the real sum.
    fn add_number(&mut self, value: &Value) {
        let integer = match value {
            Value::Integer(i) => Some(*i),
            Value::Text(text) => whole_integer(text),
            _ => None,
        };
        match integer {
            Some(i) => {
                self.int_sum = self.int_sum.and_then(|sum| sum.checked_add(i));
                self.kahan(i as f64);
            }
            None => {
                self.all_int = false;
                self.kahan(to_real(value));
            }
        }
    }

    /// Add to the real sum with Kahan-Babuska-Neumaier compensation.
    fn kahan(&mut self, value: f64) {
        let sum = self.real_sum;
        let total = sum + value;
        self.real_err += if sum.abs() > value.abs() {
            (sum - total) + value
        } else {
            (value - total) + sum
        };
        self.real_sum = total;
    }

    /// Keep `value` when it is a new minimum (`min`) or maximum (`max`).
    fn keep_extreme(&mut self, value: &Value) -> bool {
        let replace = match &self.best {
            None => true,
            Some(best) => match self.func {
                AggregateFunc::Min => compare_values(value, best) == Ordering::Less,
                _ => compare_values(value, best) == Ordering::Greater,
            },
        };
        if replace {
            self.best = Some(value.clone());
        }
        replace
    }

    /// The result of the call for the whole group.
    pub(crate) fn finish(&self) -> Result<Value> {
        let real = self.real_sum + self.real_err;
        Ok(match self.func {
            AggregateFunc::Count => Value::Integer(self.count),
            AggregateFunc::Total => Value::Real(real),
            AggregateFunc::Sum if self.count == 0 => Value::Null,
            AggregateFunc::Sum if self.all_int => Value::Integer(
                self.int_sum
                    .ok_or_else(|| Error::Sql("integer overflow".into()))?,
            ),
            AggregateFunc::Sum => Value::Real(real),
            AggregateFunc::Avg if self.count == 0 => Value::Null,
            AggregateFunc::Avg => Value::Real(real / self.count as f64),
            AggregateFunc::Min | AggregateFunc::Max => self.best.clone().unwrap_or(Value::Null),
        })
    }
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

    fn text(t: &str) -> Value {
        Value::Text(t.into())
    }

    /// The result of `func` over `values`.
    fn run(func: AggregateFunc, values: &[Value]) -> Result<Value> {
        let mut acc = Accumulator::new(func);
        for value in values {
            acc.add(Some(value))?;
        }
        acc.finish()
    }

    #[test]
    fn count_star_and_count_value() {
        let values = [int(1), Value::Null, int(3)];
        let mut star = Accumulator::new(AggregateFunc::Count);
        for _ in &values {
            star.add(None).unwrap();
        }
        assert_eq!(star.finish().unwrap(), int(3));
        assert_eq!(run(AggregateFunc::Count, &values).unwrap(), int(2));
        assert_eq!(run(AggregateFunc::Count, &[]).unwrap(), int(0));
    }

    #[test]
    fn sum_of_integers_is_an_integer() {
        assert_eq!(run(AggregateFunc::Sum, &[int(1), int(2)]).unwrap(), int(3));
        assert_eq!(
            run(AggregateFunc::Sum, &[int(1), real(0.5)]).unwrap(),
            real(1.5)
        );
    }

    #[test]
    fn sum_overflow_is_an_error() {
        let result = run(AggregateFunc::Sum, &[int(i64::MAX), int(1)]);
        assert!(
            matches!(&result, Err(Error::Sql(m)) if m == "integer overflow"),
            "{result:?}"
        );
        // A real value later in the group makes the result a real.
        let result = run(AggregateFunc::Sum, &[int(i64::MAX), int(1), real(0.5)]);
        assert_eq!(result.unwrap(), real(9_223_372_036_854_775_808.0 + 0.5));
    }

    #[test]
    fn sum_of_text_is_a_real_unless_it_is_an_integer() {
        assert_eq!(run(AggregateFunc::Sum, &[text("5abc")]).unwrap(), real(5.0));
        assert_eq!(run(AggregateFunc::Sum, &[text("5")]).unwrap(), int(5));
        assert_eq!(run(AggregateFunc::Sum, &[text(" 5 ")]).unwrap(), int(5));
        assert_eq!(run(AggregateFunc::Sum, &[text("5.0")]).unwrap(), real(5.0));
        assert_eq!(run(AggregateFunc::Sum, &[text("abc")]).unwrap(), real(0.0));
    }

    #[test]
    fn total_of_nothing_is_zero_real() {
        assert_eq!(run(AggregateFunc::Total, &[]).unwrap(), real(0.0));
        assert_eq!(run(AggregateFunc::Total, &[int(2)]).unwrap(), real(2.0));
        // `total` never overflows.
        let big = [int(i64::MAX), int(1)];
        assert_eq!(
            run(AggregateFunc::Total, &big).unwrap(),
            real(9_223_372_036_854_775_808.0)
        );
    }

    #[test]
    fn sum_of_nothing_is_null() {
        assert_eq!(run(AggregateFunc::Sum, &[]).unwrap(), Value::Null);
        assert_eq!(
            run(AggregateFunc::Sum, &[Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn avg_is_real() {
        assert_eq!(
            run(AggregateFunc::Avg, &[int(1), int(2)]).unwrap(),
            real(1.5)
        );
        assert_eq!(run(AggregateFunc::Avg, &[]).unwrap(), Value::Null);
        // A text counts as its numeric prefix.
        assert_eq!(
            run(AggregateFunc::Avg, &[text("abc"), int(2)]).unwrap(),
            real(1.0)
        );
    }

    #[test]
    fn sums_of_reals_are_compensated() {
        let tenths = vec![real(0.1); 10];
        assert_eq!(run(AggregateFunc::Sum, &tenths).unwrap(), real(1.0));
        assert_eq!(run(AggregateFunc::Total, &tenths).unwrap(), real(1.0));
        assert_eq!(run(AggregateFunc::Avg, &tenths).unwrap(), real(0.1));
    }

    #[test]
    fn min_and_max_ignore_null_and_use_the_sort_order() {
        let values = [Value::Null, int(3), text("a"), real(2.5)];
        assert_eq!(run(AggregateFunc::Min, &values).unwrap(), real(2.5));
        assert_eq!(run(AggregateFunc::Max, &values).unwrap(), text("a"));
        assert_eq!(
            run(AggregateFunc::Min, &[Value::Null]).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn add_returns_true_for_a_new_extreme() {
        let mut min = Accumulator::new(AggregateFunc::Min);
        assert!(min.add(Some(&int(5))).unwrap());
        assert!(!min.add(Some(&int(7))).unwrap());
        assert!(min.add(Some(&int(2))).unwrap());
        assert!(!min.add(Some(&Value::Null)).unwrap());
        let mut max = Accumulator::new(AggregateFunc::Max);
        assert!(max.add(Some(&int(5))).unwrap());
        assert!(max.add(Some(&int(7))).unwrap());
        assert!(!max.add(Some(&int(2))).unwrap());
        // Other functions never report a new extreme.
        let mut sum = Accumulator::new(AggregateFunc::Sum);
        assert!(!sum.add(Some(&int(5))).unwrap());
    }
}
