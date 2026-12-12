//! The parser of expressions.
//!
//! The operator order is the order of SQLite, from the weakest: `OR`, `AND`,
//! `NOT`, the equality group (`=`, `!=`, `IS`, `LIKE`, `GLOB`), the order group (`<`, `<=`,
//! `>`, `>=`), the bit group (`&`, `|`, `<<`, `>>`), the sum group (`+`, `-`),
//! the product group (`*`, `/`, `%`), `||`, and a sign (`-`, `+`, `~`).

use super::ast::{
    affinity_of, Affinity, AggregateFunc, BinaryOp, CompareOp, ConflictAction, Expr, PatternOp,
};
use super::parser::{unsupported, Parser};
use super::token::Token;
use crate::error::{Error, Result};
use crate::exec::function;
use crate::value::Value;

const OPERATOR_WORDS: [&str; 3] = ["REGEXP", "MATCH", "COLLATE"];
const OTHER_EXPRESSIONS: [&str; 3] = ["CURRENT_TIME", "CURRENT_DATE", "CURRENT_TIMESTAMP"];
fn compare(op: CompareOp, left: Expr, right: Expr) -> Expr {
    Expr::Compare(op, Box::new(left), Box::new(right))
}

/// `+inner`. A `+` changes no value, and it takes the affinity away from a
/// column, a `CAST` and a subquery. Before another expression it has no
/// effect.
fn plus(inner: Expr) -> Expr {
    match inner {
        Expr::Column { .. } | Expr::Cast { .. } | Expr::Subquery(_) => Expr::Plus(Box::new(inner)),
        other => other,
    }
}

impl Parser<'_> {
    pub(super) fn expr(&mut self) -> Result<Expr> {
        self.nested(Self::or_expr)
    }

    /// The right operand of an operator whose left operand the parser made
    /// last. `operand` reads it.
    fn right(&mut self, operand: fn(&mut Self) -> Result<Expr>) -> Result<Box<Expr>> {
        let outer = self.open(self.height);
        let right = operand(self)?;
        self.close(outer)?;
        Ok(Box::new(right))
    }

    fn or_expr(&mut self) -> Result<Expr> {
        let mut left = self.and_expr()?;
        while self.at_keyword("OR") {
            left = self.not_folded(left)?;
            self.advance(1);
            left = Expr::Or(Box::new(left), self.right(Self::or_operand)?);
        }
        Ok(left)
    }

    fn or_operand(&mut self) -> Result<Expr> {
        let operand = self.and_expr()?;
        self.not_folded(operand)
    }

    fn and_expr(&mut self) -> Result<Expr> {
        let mut left = self.not_expr()?;
        while self.at_keyword("AND") {
            left = self.not_folded(left)?;
            self.advance(1);
            left = Expr::And(Box::new(left), self.right(Self::and_operand)?);
        }
        Ok(left)
    }

    fn and_operand(&mut self) -> Result<Expr> {
        let operand = self.not_expr()?;
        self.not_folded(operand)
    }

    /// An operand of `AND` or `OR`. `AND` and `OR` fold an integer that the
    /// text has as a plain number, but not one that a sign or a parameter
    /// made. So the tree has `+` before such an integer.
    fn not_folded(&mut self, operand: Expr) -> Result<Expr> {
        if matches!(operand, Expr::Literal(Value::Integer(_))) && self.not_folded_end == self.at {
            self.wrap()?;
            return Ok(Expr::Plus(Box::new(operand)));
        }
        Ok(operand)
    }

    /// `NOT`, any number of times, before an equality expression. A loop
    /// reads the words, so a long row of them does not use the stack.
    fn not_expr(&mut self) -> Result<Expr> {
        let mut count = 0;
        while self.keyword("NOT") {
            count += 1;
        }
        let mut expr = self.equality()?;
        for _ in 0..count {
            self.wrap()?;
            expr = Expr::Not(Box::new(expr));
        }
        Ok(expr)
    }

    /// Count a node with one child: the expression that the parser made
    /// last.
    fn wrap(&mut self) -> Result<()> {
        let outer = self.open(self.height);
        self.close(outer)
    }

    fn equality(&mut self) -> Result<Expr> {
        let mut left = self.relational()?;
        loop {
            let below = self.height;
            let outer = self.open(below);
            let null = Expr::Literal(Value::Null);
            if self.keyword("ISNULL") {
                left = compare(CompareOp::Is, left, null);
            } else if self.keyword("NOTNULL") {
                left = compare(CompareOp::IsNot, left, null);
            } else if self.at_keyword("NOT") && self.keyword_at(1, "NULL") {
                self.advance(2);
                left = compare(CompareOp::IsNot, left, null);
            } else if self.symbol("=") || self.symbol("==") {
                left = compare(CompareOp::Eq, left, self.relational()?);
            } else if self.symbol("!=") || self.symbol("<>") {
                left = compare(CompareOp::Ne, left, self.relational()?);
            } else if self.keyword("IS") {
                let op = match self.keyword("NOT") {
                    true => CompareOp::IsNot,
                    false => CompareOp::Is,
                };
                self.reject(&["DISTINCT"], "IS DISTINCT FROM")?;
                let first = self.at;
                let right = self.relational()?;
                left = match self.truth_word(first) {
                    Some(truth) => Expr::IsTruth {
                        negated: op == CompareOp::IsNot,
                        value: Box::new(left),
                        truth,
                    },
                    None => compare(op, left, right),
                };
            } else if let Some((op, negated)) = self.pattern_operator() {
                let pattern = Box::new(self.relational()?);
                let escape = if op == PatternOp::Like && self.keyword("ESCAPE") {
                    Some(Box::new(self.relational()?))
                } else {
                    None
                };
                left = Expr::Pattern {
                    op,
                    negated,
                    value: Box::new(left),
                    pattern,
                    escape,
                };
            } else if let Some((between, negated)) = self.range_operator() {
                left = if between {
                    self.between(left, negated)?
                } else {
                    self.in_list(left, negated)?
                };
            } else {
                self.height = below;
                self.tallest = outer;
                return Ok(left);
            }
            self.close(outer)?;
        }
    }

    /// Whether the tokens from `first` to the next one are only `TRUE` or
    /// only `FALSE`, with brackets around it. Then `IS` tests the truth.
    /// Gives the word: `true` for `TRUE`.
    fn truth_word(&self, first: usize) -> Option<bool> {
        let symbol =
            |at: usize, text| self.tokens.get(at).map(|t| &t.token) == Some(&Token::Symbol(text));
        let mut word = first;
        while symbol(word, "(") {
            word += 1;
        }
        let truth = match self.tokens.get(word).map(|t| &t.token) {
            Some(Token::Word(_)) if self.token_text(word).eq_ignore_ascii_case("TRUE") => true,
            Some(Token::Word(_)) if self.token_text(word).eq_ignore_ascii_case("FALSE") => false,
            _ => return None,
        };
        let opened = word - first;
        let bare = self.at == word + 1 + opened && (0..opened).all(|i| symbol(word + 1 + i, ")"));
        bare.then_some(truth)
    }

    /// `LIKE` or `GLOB`, with `NOT` before it. Takes the tokens when they are
    /// there, and gives the operator and whether `NOT` came first.
    fn pattern_operator(&mut self) -> Option<(PatternOp, bool)> {
        let not = usize::from(self.at_keyword("NOT"));
        let op = if self.keyword_at(not, "LIKE") {
            PatternOp::Like
        } else if self.keyword_at(not, "GLOB") {
            PatternOp::Glob
        } else {
            return None;
        };
        self.advance(not + 1);
        Some((op, not == 1))
    }

    /// `BETWEEN` or `IN`, with `NOT` before it. Gives whether it is `BETWEEN`
    /// and whether `NOT` came first.
    fn range_operator(&mut self) -> Option<(bool, bool)> {
        let not = usize::from(self.at_keyword("NOT"));
        let between = if self.keyword_at(not, "BETWEEN") {
            true
        } else if self.keyword_at(not, "IN") {
            false
        } else {
            return None;
        };
        self.advance(not + 1);
        Some((between, not == 1))
    }

    /// The bounds of `value [NOT] BETWEEN low AND high`. Each bound is a
    /// relational expression, so the `AND` is not the `AND` operator.
    fn between(&mut self, value: Expr, negated: bool) -> Result<Expr> {
        let low = self.relational()?;
        self.expect_keyword("AND")?;
        let high = self.relational()?;
        Ok(Expr::Between {
            negated,
            value: Box::new(value),
            low: Box::new(low),
            high: Box::new(high),
        })
    }

    /// The list or the subquery of `value [NOT] IN (...)`.
    fn in_list(&mut self, value: Expr, negated: bool) -> Result<Expr> {
        self.expect_symbol("(")?;
        if self.at_any_keyword(&["SELECT", "WITH", "VALUES"]) {
            let select = self.subquery()?;
            self.expect_symbol(")")?;
            return Ok(Expr::InSelect {
                negated,
                value: Box::new(value),
                select: Box::new(select),
            });
        }
        let mut list = Vec::new();
        if !self.symbol(")") {
            loop {
                list.push(self.expr()?);
                if self.symbol(",") {
                    continue;
                }
                self.expect_symbol(")")?;
                break;
            }
        }
        Ok(Expr::InList {
            negated,
            value: Box::new(value),
            list,
        })
    }

    /// `CASE [base] WHEN ... THEN ... [ELSE ...] END`. The `CASE` is the
    /// next token. A `CASE` needs at least one `WHEN`.
    fn case_expr(&mut self) -> Result<Expr> {
        self.advance(1);
        let base = if self.at_keyword("WHEN") {
            None
        } else if self.at_keyword("END") {
            return Err(self.syntax_error());
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut branches = Vec::new();
        while self.keyword("WHEN") {
            let when = self.expr()?;
            self.expect_keyword("THEN")?;
            branches.push((when, self.expr()?));
        }
        if branches.is_empty() {
            return Err(self.syntax_error());
        }
        let otherwise = if self.keyword("ELSE") {
            Some(Box::new(self.expr()?))
        } else {
            None
        };
        self.expect_keyword("END")?;
        Ok(Expr::Case {
            base,
            branches,
            otherwise,
        })
    }

    fn relational(&mut self) -> Result<Expr> {
        let mut left = self.bits()?;
        loop {
            let op = if self.symbol("<") {
                CompareOp::Lt
            } else if self.symbol("<=") {
                CompareOp::Le
            } else if self.symbol(">") {
                CompareOp::Gt
            } else if self.symbol(">=") {
                CompareOp::Ge
            } else {
                return Ok(left);
            };
            left = Expr::Compare(op, Box::new(left), self.right(Self::bits)?);
        }
    }

    /// `&`, `|`, `<<` and `>>` at one level, from left to right.
    fn bits(&mut self) -> Result<Expr> {
        let mut left = self.additive()?;
        loop {
            let op = if self.symbol("&") {
                BinaryOp::BitAnd
            } else if self.symbol("|") {
                BinaryOp::BitOr
            } else if self.symbol("<<") {
                BinaryOp::ShiftLeft
            } else if self.symbol(">>") {
                BinaryOp::ShiftRight
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), self.right(Self::additive)?);
        }
    }

    /// `+` and `-`, from left to right.
    fn additive(&mut self) -> Result<Expr> {
        let mut left = self.multiplicative()?;
        loop {
            let op = if self.symbol("+") {
                BinaryOp::Add
            } else if self.symbol("-") {
                BinaryOp::Sub
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), self.right(Self::multiplicative)?);
        }
    }

    /// `*`, `/` and `%`, from left to right.
    fn multiplicative(&mut self) -> Result<Expr> {
        let mut left = self.concat()?;
        loop {
            let op = if self.symbol("*") {
                BinaryOp::Mul
            } else if self.symbol("/") {
                BinaryOp::Div
            } else if self.symbol("%") {
                BinaryOp::Rem
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), self.right(Self::concat)?);
        }
    }

    /// `||`, from left to right.
    fn concat(&mut self) -> Result<Expr> {
        let mut left = self.operand()?;
        while self.symbol("||") {
            left = Expr::Binary(BinaryOp::Concat, Box::new(left), self.right(Self::operand)?);
        }
        Ok(left)
    }

    /// One operand: a unary expression. An operator after it that rsqlite
    /// does not have gives the error "unsupported".
    fn operand(&mut self) -> Result<Expr> {
        let expr = self.unary()?;
        let not = usize::from(self.at_keyword("NOT"));
        match self.tokens.get(self.at + not).map(|t| &t.token) {
            Some(Token::Word(w)) if OPERATOR_WORDS.iter().any(|o| w.eq_ignore_ascii_case(o)) => {
                Err(unsupported(&format!(
                    "the operator {}",
                    w.to_ascii_uppercase()
                )))
            }
            _ => Ok(expr),
        }
    }

    /// A primary expression after any number of the signs `-`, `+` and `~`.
    /// A loop reads the signs, so a long row of them does not use the stack.
    pub(super) fn unary(&mut self) -> Result<Expr> {
        let mut signs = Vec::new();
        while let Some(sign) = ["~", "-", "+"].into_iter().find(|s| self.symbol(s)) {
            signs.push(sign);
        }
        let signed = !signs.is_empty();
        // A `+` has no effect on a number, so only the sign before the `+`
        // signs counts here.
        let last = signs.iter().rposition(|sign| *sign != "+");
        let smallest = match last {
            Some(last) if signs[last] == "-" => self.smallest_integer()?,
            _ => None,
        };
        let mut expr = if let Some(end) = smallest {
            signs.truncate(last.unwrap_or(0));
            self.at = end;
            self.height = 0;
            self.wrap()?;
            Expr::Literal(Value::Integer(i64::MIN))
        } else if self.at_keyword("NOT") {
            self.not_expr()?
        } else {
            self.primary()?
        };
        while let Some(sign) = signs.pop() {
            self.wrap()?;
            expr = match (sign, expr) {
                ("~", inner) => Expr::BitNot(Box::new(inner)),
                ("+", inner) => plus(inner),
                (_, Expr::Literal(Value::Integer(i))) => match i.checked_neg() {
                    Some(negative) => Expr::Literal(Value::Integer(negative)),
                    None => Expr::Literal(Value::Real(-(i as f64))),
                },
                (_, Expr::Literal(Value::Real(r))) => Expr::Literal(Value::Real(-r)),
                (_, inner) => Expr::Negate(Box::new(inner)),
            };
        }
        if signed && matches!(expr, Expr::Literal(Value::Integer(_))) {
            self.not_folded_end = self.at;
        }
        Ok(expr)
    }

    /// The smallest integer, after a `-` sign that the parser read. It is
    /// the number `9223372036854775808` or the hex number `0x8000000000000000`
    /// with any number of `+` signs and of brackets around it. SQLite folds
    /// the sign into the number, so the result is an integer, and for the hex
    /// number an error. Gives the index of the token after the number and its
    /// closing brackets, or `None` when this is not the text.
    fn smallest_integer(&mut self) -> Result<Option<usize>> {
        const SMALLEST: &str = "9223372036854775808";
        let mut at = self.at;
        let mut opened = 0;
        while let Some(token) = self.tokens.get(at) {
            match token.token {
                Token::Symbol("(") => opened += 1,
                Token::Symbol("+") => {}
                _ => break,
            }
            at += 1;
        }
        let hex = match self.tokens.get(at).map(|token| &token.token) {
            Some(Token::Real(_)) if self.token_text(at) == SMALLEST => false,
            Some(Token::Integer(i64::MIN)) => true,
            _ => return Ok(None),
        };
        let number = at;
        at += 1;
        for _ in 0..opened {
            if self.tokens.get(at).map(|token| &token.token) != Some(&Token::Symbol(")")) {
                return Ok(None);
            }
            at += 1;
        }
        if hex {
            let text = self.token_text(number);
            return Err(Error::Syntax(format!("hex literal too big: -{text}")));
        }
        Ok(Some(at))
    }

    /// A primary expression: a literal, a name, a call, or an expression or
    /// a query in brackets.
    fn primary(&mut self) -> Result<Expr> {
        let outer = self.open(0);
        let primary = self.primary_parts()?;
        self.close(outer)?;
        Ok(primary)
    }

    fn primary_parts(&mut self) -> Result<Expr> {
        let value = match self.peek() {
            Some(Token::Integer(i)) => Value::Integer(*i),
            Some(Token::Real(r)) => Value::Real(*r),
            Some(Token::Text(t)) => Value::Text(t.clone()),
            Some(Token::Blob(b)) => Value::Blob(b.clone()),
            Some(Token::Symbol("(")) => return self.brackets(),
            Some(Token::Param(text)) => {
                let text = text.clone();
                self.advance(1);
                let param = self.param(&text)?;
                self.not_folded_end = self.at;
                return Ok(param);
            }
            Some(Token::Word(_)) | Some(Token::Quoted(_)) => return self.word(),
            _ => return Err(self.syntax_error()),
        };
        self.advance(1);
        Ok(Expr::Literal(value))
    }

    fn brackets(&mut self) -> Result<Expr> {
        self.advance(1);
        if self.at_any_keyword(&["SELECT", "WITH", "VALUES"]) {
            let select = self.subquery()?;
            self.expect_symbol(")")?;
            return Ok(Expr::Subquery(Box::new(select)));
        }
        let expr = self.expr()?;
        if self.at_symbol(",") {
            return Err(unsupported("a row value"));
        }
        let inside = self.at;
        self.expect_symbol(")")?;
        if self.not_folded_end == inside {
            self.not_folded_end = self.at;
        }
        Ok(expr)
    }

    /// An expression that starts with a word: a constant or a column.
    /// An aggregate call. The name and the `(` are the next two tokens.
    fn aggregate_call(&mut self, func: AggregateFunc) -> Result<Expr> {
        let name = self.token_text(self.at).to_ascii_lowercase();
        self.advance(2);
        if self.at_symbol("*") {
            if func != AggregateFunc::Count {
                return Err(wrong_arguments(&name));
            }
            self.advance(1);
            self.expect_symbol(")")?;
            return Ok(Expr::Aggregate {
                func,
                arg: None,
                distinct: false,
                separator: None,
            });
        }
        if self.symbol(")") {
            return match func {
                AggregateFunc::Count => Ok(Expr::Aggregate {
                    func,
                    arg: None,
                    distinct: false,
                    separator: None,
                }),
                _ => Err(wrong_arguments(&name)),
            };
        }
        let distinct = self.keyword("DISTINCT");
        if distinct && self.at_symbol(")") {
            return Err(distinct_error());
        }
        let arg = self.expr()?;
        let mut separator = None;
        if self.symbol(",") {
            match func {
                AggregateFunc::GroupConcat => {
                    if distinct {
                        return Err(distinct_error());
                    }
                    separator = Some(Box::new(self.expr()?));
                    if self.at_symbol(",") {
                        return Err(wrong_arguments(&name));
                    }
                }
                AggregateFunc::Min | AggregateFunc::Max => {
                    if distinct {
                        return Err(unsupported(&format!("the function {name}()")));
                    }
                    // Two or more arguments: the scalar function. One
                    // argument stays the aggregate, as the code below builds.
                    let mut args = vec![arg];
                    loop {
                        args.push(self.expr()?);
                        if !self.symbol(",") {
                            break;
                        }
                    }
                    self.expect_symbol(")")?;
                    return Ok(Expr::Function { name, args });
                }
                _ => return Err(wrong_arguments(&name)),
            }
        }
        self.expect_symbol(")")?;
        Ok(Expr::Aggregate {
            func,
            arg: Some(Box::new(arg)),
            distinct,
            separator,
        })
    }

    fn word(&mut self) -> Result<Expr> {
        let quoted = matches!(self.peek(), Some(Token::Quoted(_)));
        let constant = [
            ("NULL", Value::Null),
            ("TRUE", Value::Integer(1)),
            ("FALSE", Value::Integer(0)),
        ]
        .into_iter()
        .find(|(word, _)| !quoted && self.at_keyword(word));
        if let Some((_, value)) = constant {
            self.advance(1);
            return Ok(Expr::Literal(value));
        }
        if !quoted && self.at_keyword("CASE") {
            return self.case_expr();
        }
        if !quoted
            && self.at_keyword("CAST")
            && self
                .tokens
                .get(self.at + 1)
                .is_some_and(|t| t.token == Token::Symbol("("))
        {
            return self.cast_expr();
        }
        if !quoted
            && self.at_keyword("EXISTS")
            && self
                .tokens
                .get(self.at + 1)
                .is_some_and(|t| t.token == Token::Symbol("("))
        {
            self.advance(2);
            if !self.at_any_keyword(&["SELECT", "WITH", "VALUES"]) {
                return Err(self.syntax_error());
            }
            let select = self.subquery()?;
            self.expect_symbol(")")?;
            return Ok(Expr::Exists(Box::new(select)));
        }
        if !quoted
            && self.at_keyword("RAISE")
            && self
                .tokens
                .get(self.at + 1)
                .is_some_and(|t| t.token == Token::Symbol("("))
        {
            return self.raise_expr();
        }
        if !quoted && self.at_any_keyword(&OTHER_EXPRESSIONS) {
            let word = self.token_text(self.at).to_ascii_uppercase();
            return Err(unsupported(&format!("the expression {word}")));
        }
        if !quoted
            && self
                .tokens
                .get(self.at + 1)
                .is_some_and(|t| t.token == Token::Symbol("("))
        {
            let name = self.token_text(self.at).to_string();
            if let Some(func) = aggregate_func(&name) {
                return self.aggregate_call(func);
            }
            let lower = name.to_ascii_lowercase();
            let Some((least, most)) = function::arity(&lower) else {
                return Err(Error::Sql(format!("no such function: {name}")));
            };
            return self.function_call(name, least, most);
        }
        let first = self.name()?;
        if !self.symbol(".") {
            return Ok(Expr::Column {
                table: None,
                name: first,
            });
        }
        if self.at_symbol("*") {
            return Err(unsupported("all columns of one table: `table.*`"));
        }
        Ok(Expr::Column {
            table: Some(first),
            name: self.name()?,
        })
    }

    /// `name(args)` of a scalar function. The arguments are expressions,
    /// separated by commas. The count must be in the range of `arity`.
    fn function_call(&mut self, name: String, least: usize, most: Option<usize>) -> Result<Expr> {
        self.advance(2);
        let mut args = Vec::new();
        if !self.symbol(")") {
            loop {
                args.push(self.expr()?);
                if self.symbol(")") {
                    break;
                }
                self.expect_symbol(",")?;
            }
        }
        if args.len() < least || most.is_some_and(|most| args.len() > most) {
            return Err(wrong_arguments(&name));
        }
        Ok(Expr::Function { name, args })
    }

    /// `RAISE(IGNORE)` or `RAISE(ROLLBACK|ABORT|FAIL, message)`. The word
    /// and the `(` are the next two tokens. Only the `WHEN` and the body of a
    /// trigger can have it.
    fn raise_expr(&mut self) -> Result<Expr> {
        self.advance(2);
        let (action, message) = if self.keyword("IGNORE") {
            self.expect_symbol(")")?;
            (ConflictAction::Ignore, None)
        } else {
            let actions = [
                ("ROLLBACK", ConflictAction::Rollback),
                ("ABORT", ConflictAction::Abort),
                ("FAIL", ConflictAction::Fail),
            ];
            let Some(action) = actions
                .into_iter()
                .find_map(|(word, action)| self.keyword(word).then_some(action))
            else {
                return Err(self.syntax_error());
            };
            self.expect_symbol(",")?;
            let message = self.expr()?;
            self.expect_symbol(")")?;
            (action, Some(Box::new(message)))
        };
        if !self.in_trigger {
            let message = "RAISE() may only be used within a trigger-program";
            return Err(Error::Sql(message.to_string()));
        }
        Ok(Expr::Raise { action, message })
    }

    /// `CAST(value AS type)`. The type name is one or more words, with an
    /// optional `(n)` or `(n, m)` that is read and ignored.
    fn cast_expr(&mut self) -> Result<Expr> {
        self.advance(2);
        let value = self.expr()?;
        self.expect_keyword("AS")?;
        let mut words = Vec::new();
        while matches!(self.peek(), Some(Token::Word(_))) {
            words.push(self.token_text(self.at).to_string());
            self.advance(1);
        }
        if self.symbol("(") {
            self.signed_number()?;
            if self.symbol(",") {
                self.signed_number()?;
            }
            self.expect_symbol(")")?;
        }
        self.expect_symbol(")")?;
        // The reference accepts an empty type name (`CAST(1 AS )` is 1), so
        // an empty name gives NUMERIC rather than a syntax error.
        let affinity = if words.is_empty() {
            Affinity::Numeric
        } else {
            affinity_of(&words.join(" "))
        };
        Ok(Expr::Cast {
            value: Box::new(value),
            affinity,
        })
    }

    /// A number with an optional sign, as in the length of a type name.
    fn signed_number(&mut self) -> Result<()> {
        if !self.symbol("-") {
            self.symbol("+");
        }
        match self.peek() {
            Some(Token::Integer(_)) | Some(Token::Real(_)) => {
                self.advance(1);
                Ok(())
            }
            _ => Err(self.syntax_error()),
        }
    }

    /// A bound parameter: its number, and its value as a literal. `?` takes
    /// the next number, `?NNN` has its own number, and a name has the number
    /// of its first use.
    pub(super) fn param(&mut self, text: &str) -> Result<Expr> {
        let Some(params) = self.params else {
            return Err(unsupported("a bound parameter"));
        };
        let number = if text == "?" {
            self.next_number + 1
        } else if let Some(digits) = text.strip_prefix('?') {
            match digits.parse::<usize>() {
                Ok(n) if (1..=MAX_PARAMETER).contains(&n) => n,
                _ => {
                    return Err(Error::Sql(format!(
                        "variable number must be between ?1 and ?{MAX_PARAMETER}"
                    )))
                }
            }
        } else {
            match self.names.iter().find(|(name, _)| name == text) {
                Some((_, number)) => *number,
                None => {
                    let number = self.next_number + 1;
                    self.names.push((text.to_string(), number));
                    number
                }
            }
        };
        self.next_number = self.next_number.max(number);
        Ok(Expr::Literal(match params.get(number - 1) {
            Some(Value::Real(r)) if r.is_nan() => Value::Null,
            Some(value) => value.clone(),
            None => Value::Null,
        }))
    }

    /// An integer constant, for `LIMIT` and `OFFSET`. A bound parameter is
    /// a constant too, and its value is read the way the reference reads it.
    pub(super) fn integer(&mut self) -> Result<i64> {
        match self.expr()? {
            Expr::Literal(value) => {
                limit_integer(&value).ok_or_else(|| Error::Sql("datatype mismatch".into()))
            }
            _ => Err(unsupported(
                "a LIMIT or OFFSET that is not an integer constant",
            )),
        }
    }
}

/// The highest parameter number that `?NNN` can have.
const MAX_PARAMETER: usize = 32766;

/// The integer that `LIMIT` or `OFFSET` takes from a value, or `None` when
/// the reference refuses the value with "datatype mismatch".
fn limit_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(i) => Some(*i),
        Value::Real(r) => whole_real(*r),
        Value::Text(text) => {
            let text = text.trim();
            match text.parse::<i64>() {
                Ok(i) => Some(i),
                Err(_) => text.parse::<f64>().ok().and_then(whole_real),
            }
        }
        Value::Null | Value::Blob(_) => None,
    }
}

/// The integer of a real that is a whole number of the integer range.
fn whole_real(r: f64) -> Option<i64> {
    (r.is_finite() && r.fract() == 0.0 && r.abs() < 9.2e18).then_some(r as i64)
}

/// The aggregate function with this name, in any letter case.
fn aggregate_func(name: &str) -> Option<AggregateFunc> {
    Some(match name.to_ascii_lowercase().as_str() {
        "count" => AggregateFunc::Count,
        "sum" => AggregateFunc::Sum,
        "total" => AggregateFunc::Total,
        "avg" => AggregateFunc::Avg,
        "min" => AggregateFunc::Min,
        "max" => AggregateFunc::Max,
        "group_concat" => AggregateFunc::GroupConcat,
        _ => return None,
    })
}

/// The error of a call with the wrong number of arguments.
fn wrong_arguments(name: &str) -> crate::error::Error {
    crate::error::Error::Sql(format!("wrong number of arguments to function {name}()"))
}

/// The error of `DISTINCT` with other than one argument.
fn distinct_error() -> crate::error::Error {
    crate::error::Error::Sql("DISTINCT aggregates must have exactly one argument".into())
}
