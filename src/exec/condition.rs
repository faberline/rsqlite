//! Conditions: `WHERE`, `ON`, `HAVING`, the `WHEN` of a trigger and of a
//! searched `CASE`. As in SQLite, `AND`, `OR` and `NOT` in a condition stop
//! as soon as their value is known, so a later operand does not run. This
//! matters for an operand with an effect, such as `RAISE` or an error.
//!
//! A term of a `WHERE` (an operand of its top-level `AND`) that reads no
//! column of the rows runs once, before the rows are read: see [`Filter`].

use super::compare::truth;
use super::expr::{against, eval, Bound, Row};
use crate::error::Result;
use crate::sql::CompareOp;

/// Whether the condition `bound` is true for `row`. NULL is not true.
pub(crate) fn holds(bound: &Bound, row: &Row) -> Result<bool> {
    Ok(!jumps(bound, row, false, true)?)
}

/// Whether the condition `bound` has the value `when` for `row`; with
/// `null`, a NULL value counts too. An operand runs only when the value of
/// the operands before it does not decide the answer.
fn jumps(bound: &Bound, row: &Row, when: bool, null: bool) -> Result<bool> {
    Ok(match bound {
        Bound::Not(inner) => jumps(inner, row, !when, null)?,
        // `a AND b` is false when one of them is false; `a OR b` is true
        // when one of them is true.
        Bound::And(left, right) if !when => {
            jumps(left, row, false, null)? || jumps(right, row, false, null)?
        }
        Bound::Or(left, right) if when => {
            jumps(left, row, true, null)? || jumps(right, row, true, null)?
        }
        // `a AND b` is true (or NULL) only when `a` is not false; `a OR b`
        // is false (or NULL) only when `a` is not true.
        Bound::And(left, right) => {
            !jumps(left, row, false, !null)? && jumps(right, row, true, null)?
        }
        Bound::Or(left, right) => {
            !jumps(left, row, true, !null)? && jumps(right, row, false, null)?
        }
        // `low <= value AND value <= high`, but the value runs one time.
        Bound::Between {
            negated,
            value,
            low,
            high,
        } => {
            let value = eval(value, row)?;
            let least = against(CompareOp::Ge, &value, low, row)?;
            if when == *negated {
                least.map_or(null, |least| !least)
                    || against(CompareOp::Le, &value, high, row)?.map_or(null, |most| !most)
            } else {
                least.unwrap_or(null) && against(CompareOp::Le, &value, high, row)?.unwrap_or(null)
            }
        }
        // `a IS TRUE` is never NULL; its operand runs as a condition too.
        Bound::IsTruth {
            negated,
            value,
            truth,
        } => (jumps(value, row, *truth, false)? != *negated) == when,
        _ => truth(&eval(bound, row)?).map_or(null, |value| value == when),
    })
}

/// Whether `bound` reads nothing of the row: no column, no rowid, no
/// aggregate and no subquery that runs for each row.
pub(crate) fn is_constant(bound: &Bound) -> bool {
    match bound {
        Bound::Literal(_) | Bound::Outer(..) | Bound::Folded(..) => true,
        Bound::Column(_) | Bound::Rowid(_) | Bound::Aggregate(_) | Bound::Subquery(..) => false,
        Bound::Not(inner)
        | Bound::Negate(inner)
        | Bound::BitNot(inner)
        | Bound::Plus(inner)
        | Bound::Cast(_, inner) => is_constant(inner),
        Bound::Compare(_, _, left, right)
        | Bound::And(left, right)
        | Bound::Or(left, right)
        | Bound::Binary(_, left, right) => is_constant(left) && is_constant(right),
        Bound::Pattern { value, pattern, .. } => is_constant(value) && is_constant(pattern),
        Bound::Between {
            value, low, high, ..
        } => is_constant(value) && is_constant(&low.1) && is_constant(&high.1),
        Bound::IsTruth { value, .. } => is_constant(value),
        Bound::InList(_, _, value, items) => is_constant(value) && items.iter().all(is_constant),
        Bound::Case {
            base,
            branches,
            otherwise,
        } => {
            base.as_deref().is_none_or(is_constant)
                && branches
                    .iter()
                    .all(|(_, when, then)| is_constant(when) && is_constant(then))
                && otherwise.as_deref().is_none_or(is_constant)
        }
        Bound::Function(_, args) => args.iter().all(is_constant),
        Bound::Raise(_, message) => message.as_deref().is_none_or(is_constant),
    }
}

/// The condition of a `WHERE`, split as SQLite runs it: the terms that read
/// nothing of the row run once, before the rows are read, and the others
/// run for each row.
#[derive(Debug, Default)]
pub(crate) struct Filter {
    /// The terms that read nothing of the row, in their order.
    pub(crate) constant: Vec<Bound>,
    /// The other terms, joined with `AND`.
    pub(crate) each_row: Option<Bound>,
}

impl Filter {
    /// Split the terms (each one a condition that must hold) into their
    /// top-level `AND` operands.
    pub(crate) fn new(terms: impl IntoIterator<Item = Bound>) -> Filter {
        let mut filter = Filter::default();
        for term in terms {
            filter.add(term);
        }
        filter
    }

    /// Add one term after the terms that are in the filter.
    pub(crate) fn add(&mut self, term: Bound) {
        match term {
            Bound::And(left, right) => {
                self.add(*left);
                self.add(*right);
            }
            term if is_constant(&term) => self.constant.push(term),
            term => {
                self.each_row = Some(match self.each_row.take() {
                    Some(before) => Bound::And(Box::new(before), Box::new(term)),
                    None => term,
                })
            }
        }
    }

    /// Run the terms that read nothing of the row. When this is false, no
    /// row passes.
    pub(crate) fn constant_holds(&self) -> Result<bool> {
        let row = Row {
            rowids: &[],
            values: &[],
            inner: None,
        };
        for term in &self.constant {
            if !holds(term, &row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `row` passes the terms that read the row.
    pub(crate) fn row_holds(&self, row: &Row) -> Result<bool> {
        match &self.each_row {
            Some(condition) => holds(condition, row),
            None => Ok(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::compare::Conversion;
    use crate::exec::expr::Test;
    use crate::exec::pattern::Escape;
    use crate::sql::{Affinity, BinaryOp, CompareOp, ConflictAction, PatternOp, Select};
    use crate::value::Value;

    fn one() -> Box<Bound> {
        Box::new(Bound::Literal(Value::Integer(1)))
    }

    fn column() -> Box<Bound> {
        Box::new(Bound::Column(0))
    }

    #[test]
    fn each_kind_of_expression_is_constant_only_without_the_row() {
        let outer = Bound::Outer(Value::Null, Affinity::Blob, None);
        let pattern = |value: Box<Bound>| Bound::Pattern {
            op: PatternOp::Like,
            negated: false,
            escape: Escape::None,
            value,
            pattern: one(),
        };
        let between = |value, low, high| Bound::Between {
            negated: false,
            value,
            low: (Conversion::None, low),
            high: (Conversion::None, high),
        };
        let case =
            |base: Option<Box<Bound>>, then: Bound, otherwise: Option<Box<Bound>>| Bound::Case {
                base,
                branches: vec![(Conversion::None, Bound::Literal(Value::Null), then)],
                otherwise,
            };
        let constant = [
            *one(),
            outer,
            Bound::Not(one()),
            Bound::Negate(one()),
            Bound::BitNot(one()),
            Bound::Plus(one()),
            Bound::IsTruth {
                negated: false,
                value: one(),
                truth: true,
            },
            Bound::Folded(Value::Integer(0), Box::new(Bound::And(one(), column()))),
            Bound::Cast(Affinity::Text, one()),
            Bound::Compare(CompareOp::Eq, Conversion::None, one(), one()),
            Bound::And(one(), one()),
            Bound::Or(one(), one()),
            Bound::Binary(BinaryOp::Add, one(), one()),
            pattern(one()),
            between(one(), one(), one()),
            Bound::InList(Conversion::None, false, one(), vec![*one()]),
            case(Some(one()), *one(), Some(one())),
            case(None, *one(), None),
            Bound::Function("abs".to_string(), vec![*one()]),
            Bound::Raise(ConflictAction::Ignore, None),
            Bound::Raise(ConflictAction::Abort, Some(one())),
        ];
        for bound in constant {
            assert!(is_constant(&bound), "{bound:?}");
        }
        let select = Box::new(Select::default());
        let not_constant = [
            *column(),
            Bound::Rowid(0),
            Bound::Aggregate(0),
            Bound::Subquery(Test::Exists, select),
            Bound::Not(column()),
            Bound::Plus(column()),
            Bound::IsTruth {
                negated: true,
                value: column(),
                truth: false,
            },
            Bound::Compare(CompareOp::Eq, Conversion::None, one(), column()),
            Bound::Binary(BinaryOp::Add, column(), one()),
            pattern(column()),
            between(column(), one(), one()),
            between(one(), column(), one()),
            between(one(), one(), column()),
            Bound::InList(Conversion::None, false, one(), vec![*column()]),
            case(Some(column()), *one(), None),
            case(None, *column(), None),
            case(None, *one(), Some(column())),
            Bound::Function("abs".to_string(), vec![*column()]),
            Bound::Raise(ConflictAction::Abort, Some(column())),
        ];
        for bound in not_constant {
            assert!(!is_constant(&bound), "{bound:?}");
        }
    }

    #[test]
    fn a_filter_splits_its_terms() {
        let terms = [
            Bound::And(one(), column()),
            *column(),
            Bound::Or(one(), column()),
        ];
        let filter = Filter::new(terms);
        assert_eq!(filter.constant, vec![*one()]);
        assert_eq!(
            filter.each_row,
            Some(Bound::And(
                Box::new(Bound::And(column(), column())),
                Box::new(Bound::Or(one(), column())),
            ))
        );
        let none = Filter::new(None);
        assert!(none.constant_holds().unwrap());
        let row = Row {
            rowids: &[],
            values: &[],
            inner: None,
        };
        assert!(none.row_holds(&row).unwrap());
    }
}
