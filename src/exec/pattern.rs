//! The pattern operators `LIKE` and `GLOB`.
//!
//! Both operators turn the pattern into tokens, then match the text against
//! the tokens. A `LIKE` ignores the case of ASCII letters; a `GLOB` does not.

use super::arith::text_of;
use crate::error::{Error, Result};
use crate::sql::PatternOp;
use crate::value::Value;

/// What the `ESCAPE` clause of a `LIKE` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Escape {
    /// No `ESCAPE` clause. Always so for `GLOB`.
    None,
    /// `ESCAPE NULL`: the result is NULL.
    Null,
    /// `ESCAPE` with a text of one character.
    Char(char),
}

/// One item of a `[...]` set of a `GLOB` pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SetItem {
    Char(char),
    Range(char, char),
}

/// One token of a pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    /// `%` or `*`: any run of characters, also an empty one.
    Any,
    /// `_` or `?`: any one character.
    One,
    /// One character. A `LIKE` compares ASCII letters without their case.
    Lit(char),
    /// A `GLOB` set: `[...]`, or `[^...]` when `invert` is true.
    Set { invert: bool, items: Vec<SetItem> },
}

/// The value of the `ESCAPE` operand: a text of one character.
pub(crate) fn escape_of(value: &Value) -> Result<Escape> {
    match value {
        Value::Null => Ok(Escape::Null),
        Value::Blob(_) => Err(Error::Unsupported("an ESCAPE that is a blob".into())),
        _ => {
            let text = text_of(value).unwrap_or_default();
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(Escape::Char(c)),
                _ => Err(Error::Sql(
                    "ESCAPE expression must be a single character".into(),
                )),
            }
        }
    }
}

/// The result of `value [NOT] LIKE pattern` or `value [NOT] GLOB pattern`.
/// NULL when the value, the pattern or the escape is NULL.
pub(crate) fn pattern_value(
    op: PatternOp,
    negated: bool,
    escape: Escape,
    value: &Value,
    pattern: &Value,
) -> Value {
    if escape == Escape::Null {
        return Value::Null;
    }
    let (Some(text), Some(pattern)) = (text_of(value), text_of(pattern)) else {
        return Value::Null;
    };
    let hit = match op {
        PatternOp::Like => {
            let escape = match escape {
                Escape::Char(c) => Some(c),
                _ => None,
            };
            like_match(&text, &pattern, escape)
        }
        PatternOp::Glob => glob_match(&text, &pattern),
    };
    Value::Integer(i64::from(hit != negated))
}

/// Whether `text` matches the `LIKE` pattern. `escape` is the character that
/// makes the next character of the pattern a literal.
fn like_match(text: &str, pattern: &str, escape: Option<char>) -> bool {
    match like_tokens(pattern, escape) {
        Some(tokens) => run(&text.chars().collect::<Vec<_>>(), &tokens, true),
        None => false,
    }
}

/// The tokens of a `LIKE` pattern. `None` when the escape is the last
/// character of the pattern: such a pattern matches nothing.
fn like_tokens(pattern: &str, escape: Option<char>) -> Option<Vec<Token>> {
    let mut chars = pattern.chars();
    let mut tokens = Vec::new();
    while let Some(c) = chars.next() {
        // The escape is checked first, so `ESCAPE '%'` makes `%` a literal.
        tokens.push(if Some(c) == escape {
            Token::Lit(chars.next()?)
        } else if c == '%' {
            Token::Any
        } else if c == '_' {
            Token::One
        } else {
            Token::Lit(c)
        });
    }
    Some(tokens)
}

/// Whether `text` matches the `GLOB` pattern. A pattern with a `[` that is
/// not closed matches nothing.
fn glob_match(text: &str, pattern: &str) -> bool {
    match glob_tokens(pattern) {
        Some(tokens) => run(&text.chars().collect::<Vec<_>>(), &tokens, false),
        None => false,
    }
}

/// The tokens of a `GLOB` pattern. `None` when a `[` has no `]`.
fn glob_tokens(pattern: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        tokens.push(match c {
            '*' => Token::Any,
            '?' => Token::One,
            '[' => {
                let (set, next) = glob_set(&chars, at)?;
                at = next;
                set
            }
            c => Token::Lit(c),
        });
    }
    Some(tokens)
}

/// The set that starts at `at`, just after its `[`. Returns the set and the
/// position after its `]`. `None` when the pattern ends before the `]`.
fn glob_set(chars: &[char], mut at: usize) -> Option<(Token, usize)> {
    let mut invert = false;
    if chars.get(at) == Some(&'^') {
        invert = true;
        at += 1;
    }
    let mut items = Vec::new();
    // A `]` first in the set is one of its characters.
    if chars.get(at) == Some(&']') {
        items.push(SetItem::Char(']'));
        at += 1;
    }
    let mut prior: Option<char> = None;
    loop {
        let c = *chars.get(at)?;
        at += 1;
        if c == ']' {
            return Some((Token::Set { invert, items }, at));
        }
        match (c, prior, chars.get(at)) {
            // `low-high`: a range, when there is a character after the `-`
            // and it is not the `]` that ends the set.
            ('-', Some(low), Some(&high)) if high != ']' => {
                items.push(SetItem::Range(low, high));
                at += 1;
                prior = None;
            }
            _ => {
                items.push(SetItem::Char(c));
                prior = Some(c);
            }
        }
    }
}

/// Whether one token matches one character. `fold` is true for `LIKE`.
fn single(token: &Token, ch: char, fold: bool) -> bool {
    match token {
        Token::Any => false,
        Token::One => true,
        Token::Lit(c) => *c == ch || (fold && c.eq_ignore_ascii_case(&ch)),
        Token::Set { invert, items } => {
            let hit = items.iter().any(|item| match item {
                SetItem::Char(c) => *c == ch,
                SetItem::Range(low, high) => *low <= ch && ch <= *high,
            });
            hit != *invert
        }
    }
}

/// Match the characters of `text` against the tokens. `Any` tokens take the
/// characters that the rest of the pattern does not, with one backtrack
/// point: the last `Any` takes one more character when the rest fails.
fn run(text: &[char], tokens: &[Token], fold: bool) -> bool {
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    loop {
        if i == text.len() && j == tokens.len() {
            return true;
        }
        if j < tokens.len() && tokens[j] == Token::Any {
            star = Some((j + 1, i));
            j += 1;
        } else if i < text.len() && j < tokens.len() && single(&tokens[j], text[i], fold) {
            i += 1;
            j += 1;
        } else {
            match star {
                Some((star_j, star_i)) if star_i < text.len() => {
                    star = Some((star_j, star_i + 1));
                    i = star_i + 1;
                    j = star_j;
                }
                _ => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_matches_the_reference() {
        let cases: [(&str, &str, Option<char>, bool); 30] = [
            ("abc", "a%", None, true),
            ("abc", "%c", None, true),
            ("abc", "a_c", None, true),
            ("abc", "%", None, true),
            ("", "%", None, true),
            ("", "", None, true),
            ("", "_", None, false),
            ("abc", "", None, false),
            ("a", "A", None, true),
            ("é", "É", None, false),
            ("日本", "__", None, true),
            ("日本", "_", None, false),
            ("abc", "%%c", None, true),
            ("abc", "a%b%c", None, true),
            ("abc", "a%d", None, false),
            ("abc", "ABC", None, true),
            ("a%c", "a\\%c", Some('\\'), true),
            ("abc", "a\\%c", Some('\\'), false),
            ("a_c", "a\\_c", Some('\\'), true),
            ("abc", "a\\_c", Some('\\'), false),
            ("a\\c", "a\\\\c", Some('\\'), true),
            ("a", "a\\", Some('\\'), false),
            ("abc", "a%", Some('%'), false),
            ("a%c", "a%%c", Some('%'), true),
            ("abc", "a_c", Some('_'), false),
            ("a_c", "a_c", Some('_'), false),
            ("a_c", "a__c", Some('_'), true),
            ("A", "a", Some('a'), false),
            ("aB", "aab", Some('a'), true),
            ("é", "é", Some('é'), false),
        ];
        for (text, pattern, escape, want) in cases {
            assert_eq!(
                like_match(text, pattern, escape),
                want,
                "{text:?} {pattern:?} {escape:?}"
            );
        }
    }

    #[test]
    fn glob_matches_the_reference() {
        let cases: [(&str, &str, bool); 40] = [
            ("abc", "a*", true),
            ("abc", "*c", true),
            ("abc", "a?c", true),
            ("abc", "*", true),
            ("", "*", true),
            ("", "", true),
            ("", "?", false),
            ("a", "A", false),
            ("日本", "??", true),
            ("日本", "?", false),
            ("b", "[a-c]", true),
            ("d", "[a-c]", false),
            ("b", "[^a]", true),
            ("a", "[^a]", false),
            ("a", "[a", false),
            ("a", "[", false),
            ("", "[a]", false),
            ("]", "[]a]", true),
            ("a", "[]a]", true),
            ("a", "[^]a]", false),
            ("b", "[^]a]", true),
            ("-", "[a-]", true),
            ("-", "[-a]", true),
            ("a*", "a[*]", true),
            ("ab", "a[*]", false),
            ("c", "[c-a]", true),
            ("b", "[c-a]", false),
            ("b", "[a-c-e]", true),
            ("d", "[a-c-e]", false),
            ("e", "[a-c-e]", true),
            ("-", "[a-c-e]", true),
            ("é", "[à-ü]", true),
            ("a", "[a-a]", true),
            ("^", "[a^]", true),
            ("^", "[^^]", false),
            ("abc", "a[b-c]c", true),
            ("abc", "*b*", true),
            ("abcabc", "*c*c", true),
            ("aab", "*ab", true),
            ("abc", "a*b*c*", true),
        ];
        for (text, pattern, want) in cases {
            assert_eq!(glob_match(text, pattern), want, "{text:?} {pattern:?}");
        }
    }

    #[test]
    fn a_pattern_value_follows_the_null_rules() {
        let text = |s: &str| Value::Text(s.into());
        let run = |op, negated, escape, value: &Value, pattern: &Value| {
            pattern_value(op, negated, escape, value, pattern)
        };
        // NULL on either side, or in the escape, gives NULL, also with NOT.
        assert_eq!(
            run(
                PatternOp::Like,
                false,
                Escape::None,
                &Value::Null,
                &text("a%")
            ),
            Value::Null
        );
        assert_eq!(
            run(
                PatternOp::Glob,
                true,
                Escape::None,
                &text("a"),
                &Value::Null
            ),
            Value::Null
        );
        assert_eq!(
            run(PatternOp::Like, true, Escape::Null, &text("a"), &text("a")),
            Value::Null
        );
        // A number is used as its text, and a blob as its bytes.
        assert_eq!(
            run(
                PatternOp::Like,
                false,
                Escape::None,
                &Value::Integer(12),
                &text("1_")
            ),
            Value::Integer(1)
        );
        assert_eq!(
            run(
                PatternOp::Like,
                false,
                Escape::None,
                &Value::Blob(b"ab".to_vec()),
                &text("a%")
            ),
            Value::Integer(1)
        );
        assert_eq!(
            run(
                PatternOp::Glob,
                false,
                Escape::None,
                &Value::Real(1.5),
                &text("1.?")
            ),
            Value::Integer(1)
        );
        // NOT flips the result.
        assert_eq!(
            run(
                PatternOp::Like,
                true,
                Escape::None,
                &text("abc"),
                &text("a%")
            ),
            Value::Integer(0)
        );
        assert_eq!(
            run(
                PatternOp::Glob,
                true,
                Escape::None,
                &text("abc"),
                &text("x*")
            ),
            Value::Integer(1)
        );
    }

    #[test]
    fn an_escape_is_one_character() {
        assert_eq!(escape_of(&Value::Null), Ok(Escape::Null));
        assert_eq!(escape_of(&Value::Text("\\".into())), Ok(Escape::Char('\\')));
        assert_eq!(escape_of(&Value::Integer(1)), Ok(Escape::Char('1')));
        for value in [
            Value::Text(String::new()),
            Value::Text("ab".into()),
            Value::Integer(12),
            Value::Real(1.5),
        ] {
            assert_eq!(
                escape_of(&value),
                Err(Error::Sql(
                    "ESCAPE expression must be a single character".into()
                ))
            );
        }
        assert_eq!(
            escape_of(&Value::Blob(vec![b'a'])),
            Err(Error::Unsupported("an ESCAPE that is a blob".into()))
        );
    }
}
