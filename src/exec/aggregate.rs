//! The aggregate functions: one accumulator for each call of a `SELECT`.
//! They follow the rules of SQLite 3.54.1.

use super::arith::to_number;
use super::compare::compare_values;
use crate::error::{Error, Result};
use crate::sql::AggregateFunc;
use crate::value::Value;
use std::cmp::Ordering;

/// The state of one aggregate call over the rows of a group.
#[derive(Debug)]
pub(crate) struct Accumulator {
    func: AggregateFunc,
    /// The values that are counted: every row for `count(*)`, the values that
    /// are not NULL for the other calls.
    count: i64,
    /// The integer sum of the integers so far. It is exact until the sum
    /// becomes a real.
    int_sum: i64,
    /// An integer addition overflowed. `sum` reports it unless a real came.
    overflow: bool,
    /// The sum is a real: a value that is not an integer came, or the integer
    /// sum overflowed.
    approx: bool,
    /// A value that is not an integer came.
    non_integer: bool,
    /// The real sum, with the compensation term of Kahan-Babuska-Neumaier.
    real_sum: f64,
    compensation: f64,
    /// The smallest or the largest value, for `min` and `max`.
    extreme: Option<Value>,
}

/// The integer of a value that is an integer: an integer, or a text that is
/// an integer in full. Spaces around the text are allowed.
fn integer_of(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(i) => Some(*i),
        Value::Text(text) => {
            let spaces: &[char] = &[' ', '\t', '\n', '\r', '\x0b', '\x0c'];
            text.trim_matches(spaces).parse::<i64>().ok()
        }
        _ => None,
    }
}

impl Accumulator {
    pub(crate) fn new(func: AggregateFunc) -> Accumulator {
        Accumulator {
            func,
            count: 0,
            int_sum: 0,
            overflow: false,
            approx: false,
            non_integer: false,
            real_sum: 0.0,
            compensation: 0.0,
            extreme: None,
        }
    }

    /// Add one value. `None` is a row of `count(*)`. The result is true when
    /// the value is the new minimum or maximum; it is false for the other
    /// functions.
    pub(crate) fn add(&mut self, value: Option<&Value>) -> Result<bool> {
        let value = match value {
            None => {
                self.count += 1;
                return Ok(false);
            }
            Some(Value::Null) => return Ok(false),
            Some(value) => value,
        };
        match self.func {
            AggregateFunc::Count => {
                self.count += 1;
                Ok(false)
            }
            AggregateFunc::Min | AggregateFunc::Max => Ok(self.keep_extreme(value)),
            AggregateFunc::Sum | AggregateFunc::Total | AggregateFunc::Avg => {
                self.count += 1;
                self.add_number(value);
                Ok(false)
            }
        }
    }

    fn keep_extreme(&mut self, value: &Value) -> bool {
        self.count += 1;
        let wanted = match self.func {
            AggregateFunc::Min => Ordering::Less,
            _ => Ordering::Greater,
        };
        let replace = match &self.extreme {
            None => true,
            Some(kept) => compare_values(value, kept) == wanted,
        };
        if replace {
            self.extreme = Some(value.clone());
        }
        replace
    }

    /// Add a value of a sum. While every value is an integer, the sum is an
    /// exact integer. From the first real on, or from an overflow, the sum is
    /// a real that starts from the integer sum so far, as in SQLite.
    fn add_number(&mut self, value: &Value) {
        match integer_of(value) {
            Some(i) if !self.approx => match self.int_sum.checked_add(i) {
                Some(sum) => self.int_sum = sum,
                None => {
                    self.overflow = true;
                    self.start_real();
                    self.add_integer(i);
                }
            },
            Some(i) => self.add_integer(i),
            None => {
                self.non_integer = true;
                if !self.approx {
                    self.start_real();
                }
                // A text or a blob gives the number at its start.
                let real = match to_number(value) {
                    Some(Value::Integer(i)) => i as f64,
                    Some(Value::Real(r)) => r,
                    _ => 0.0,
                };
                self.add_real(real);
            }
        }
    }

    /// Start the real sum from the integer sum so far.
    fn start_real(&mut self) {
        self.approx = true;
        self.real_sum = 0.0;
        self.compensation = 0.0;
        let sum = self.int_sum;
        self.add_integer(sum);
    }

    /// An integer as the real sum takes it. A large one is added in two
    /// parts, so that each part is exact, as SQLite does.
    fn add_integer(&mut self, i: i64) {
        const LARGE: i64 = 1 << 52;
        if i <= -LARGE || i >= LARGE {
            let small = i % 16384;
            self.add_real((i - small) as f64);
            self.add_real(small as f64);
        } else {
            self.add_real(i as f64);
        }
    }

    /// Kahan-Babuska-Neumaier summation, as SQLite does it.
    fn add_real(&mut self, x: f64) {
        let sum = self.real_sum + x;
        if self.real_sum.abs() >= x.abs() {
            self.compensation += (self.real_sum - sum) + x;
        } else {
            self.compensation += (x - sum) + self.real_sum;
        }
        self.real_sum = sum;
    }

    /// The sum as a real. While the sum is an integer, it is that integer.
    fn sum_as_real(&self) -> f64 {
        if self.approx {
            self.real_sum + self.compensation
        } else {
            self.int_sum as f64
        }
    }

    /// The result of the call for the whole group.
    pub(crate) fn finish(&self) -> Result<Value> {
        Ok(match self.func {
            AggregateFunc::Count => Value::Integer(self.count),
            AggregateFunc::Min | AggregateFunc::Max => self.extreme.clone().unwrap_or(Value::Null),
            AggregateFunc::Total => Value::Real(self.sum_as_real()),
            AggregateFunc::Avg => match self.count {
                0 => Value::Null,
                n => Value::Real(self.sum_as_real() / n as f64),
            },
            AggregateFunc::Sum => match self.count {
                0 => Value::Null,
                _ if self.overflow && !self.non_integer => {
                    return Err(Error::Sql("integer overflow".into()));
                }
                _ if self.approx => Value::Real(self.sum_as_real()),
                _ => Value::Integer(self.int_sum),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(func: AggregateFunc, values: &[Value]) -> Value {
        let mut acc = Accumulator::new(func);
        for value in values {
            acc.add(Some(value)).unwrap();
        }
        acc.finish().unwrap()
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn count_star_and_count_value() {
        let values = [Value::Integer(1), Value::Null, Value::Integer(2)];
        let mut star = Accumulator::new(AggregateFunc::Count);
        for _ in 0..3 {
            star.add(None).unwrap();
        }
        assert_eq!(star.finish().unwrap(), Value::Integer(3));
        assert_eq!(run(AggregateFunc::Count, &values), Value::Integer(2));
    }

    #[test]
    fn sum_of_integers_is_an_integer() {
        let values = [Value::Integer(1), Value::Integer(2)];
        assert_eq!(run(AggregateFunc::Sum, &values), Value::Integer(3));
    }

    #[test]
    fn sum_overflow_is_an_error() {
        let values = [Value::Integer(i64::MAX), Value::Integer(1)];
        let mut acc = Accumulator::new(AggregateFunc::Sum);
        for value in &values {
            acc.add(Some(value)).unwrap();
        }
        let error = acc.finish().unwrap_err();
        assert_eq!(error.to_string(), "integer overflow");
        // total and avg never overflow.
        assert_eq!(
            run(AggregateFunc::Total, &values),
            Value::Real(9_223_372_036_854_775_808.0)
        );
    }

    #[test]
    fn sum_of_text_is_a_real() {
        assert_eq!(run(AggregateFunc::Sum, &[text("5abc")]), Value::Real(5.0));
        assert_eq!(run(AggregateFunc::Sum, &[text("5")]), Value::Integer(5));
        assert_eq!(run(AggregateFunc::Sum, &[text(" 5 ")]), Value::Integer(5));
    }

    #[test]
    fn total_of_nothing_is_zero_real() {
        assert_eq!(run(AggregateFunc::Total, &[]), Value::Real(0.0));
    }

    #[test]
    fn sum_of_nothing_is_null() {
        assert_eq!(run(AggregateFunc::Sum, &[]), Value::Null);
        assert_eq!(run(AggregateFunc::Sum, &[Value::Null]), Value::Null);
        assert_eq!(run(AggregateFunc::Avg, &[]), Value::Null);
        assert_eq!(run(AggregateFunc::Min, &[]), Value::Null);
        assert_eq!(run(AggregateFunc::Max, &[]), Value::Null);
    }

    #[test]
    fn avg_is_real() {
        let values = [Value::Integer(1), Value::Integer(2)];
        assert_eq!(run(AggregateFunc::Avg, &values), Value::Real(1.5));
    }

    #[test]
    fn min_max_ignore_null_and_use_the_sort_order() {
        let values = [Value::Null, Value::Integer(3), text("a"), Value::Real(2.5)];
        assert_eq!(run(AggregateFunc::Min, &values), Value::Real(2.5));
        assert_eq!(run(AggregateFunc::Max, &values), text("a"));
    }

    #[test]
    fn add_returns_true_for_a_new_extreme() {
        let mut min = Accumulator::new(AggregateFunc::Min);
        assert!(min.add(Some(&Value::Integer(5))).unwrap());
        assert!(!min.add(Some(&Value::Integer(7))).unwrap());
        assert!(min.add(Some(&Value::Integer(2))).unwrap());
        assert!(!min.add(Some(&Value::Null)).unwrap());
        let mut max = Accumulator::new(AggregateFunc::Max);
        assert!(max.add(Some(&Value::Integer(5))).unwrap());
        assert!(max.add(Some(&Value::Integer(7))).unwrap());
        assert!(!max.add(Some(&Value::Integer(2))).unwrap());
    }
}
