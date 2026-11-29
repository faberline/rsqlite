//! The pattern operators `LIKE` and `GLOB`.

use super::arith::text_of;
use crate::error::{Error, Result};
use crate::sql::PatternOp;
use crate::value::Value;

/// What the `ESCAPE` clause of a `LIKE` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Escape {
    /// No `ESCAPE` clause (always so for `GLOB`).
    None,
    /// `ESCAPE NULL`: the result is NULL.
    Null,
    /// `ESCAPE` with a one-character text.
    Char(char),
}

/// The escape of a constant after `ESCAPE`. NULL gives NULL; a number gives
/// its text, so `ESCAPE 1` is the character `1`. The text must have one
/// character.
pub(crate) fn escape_of(value: &Value) -> Result<Escape> {
    if *value == Value::Null {
        return Ok(Escape::Null);
    }
    if let Value::Blob(_) = value {
        return Err(Error::Unsupported("an ESCAPE that is a blob".into()));
    }
    let text = text_of(value).unwrap_or_default();
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Escape::Char(c)),
        _ => Err(Error::Sql(
            "ESCAPE expression must be a single character".into(),
        )),
    }
}

/// The result of `value [NOT] LIKE pattern` or `value [NOT] GLOB pattern`.
/// NULL on either side gives NULL, also with `NOT`. A number or a blob is
/// used as its text.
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
    let escape_char = match escape {
        Escape::Char(c) => Some(c),
        Escape::None | Escape::Null => None,
    };
    let hit = match op {
        PatternOp::Like => like_match(&text, &pattern, escape_char),
        PatternOp::Glob => glob_match(&text, &pattern),
    };
    Value::Integer(i64::from(hit != negated))
}

/// One element of a pattern that takes one character.
#[derive(Clone, Debug, PartialEq)]
enum Matcher {
    /// `_` in `LIKE`, `?` in `GLOB`.
    AnyChar,
    /// A character. `LIKE` ignores the case of ASCII letters.
    Lit(char),
    /// `[...]` or `[^...]` in `GLOB`.
    Set { invert: bool, items: Vec<SetItem> },
}

#[derive(Clone, Debug, PartialEq)]
enum SetItem {
    Char(char),
    Range(char, char),
}

/// One element of a pattern.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    /// `%` in `LIKE`, `*` in `GLOB`: any run of characters, also empty.
    Star,
    Single(Matcher),
}

fn matches_one(matcher: &Matcher, ch: char, ignore_case: bool) -> bool {
    match matcher {
        Matcher::AnyChar => true,
        Matcher::Lit(c) => *c == ch || (ignore_case && c.eq_ignore_ascii_case(&ch)),
        Matcher::Set { invert, items } => {
            let inside = items.iter().any(|item| match item {
                SetItem::Char(c) => *c == ch,
                SetItem::Range(low, high) => (*low..=*high).contains(&ch),
            });
            inside != *invert
        }
    }
}

/// Match the characters of a text with the pieces of a pattern. The last
/// `*` is the only backtrack point: each failure lets it take one more
/// character. That is enough for patterns with `*`, and it is linear in
/// the usual case.
fn run(text: &[char], pieces: &[Piece], ignore_case: bool) -> bool {
    let (mut i, mut j) = (0, 0);
    // The piece after the last `*`, and the text position where it stopped.
    let mut star: Option<(usize, usize)> = None;
    loop {
        if j == pieces.len() && i == text.len() {
            return true;
        }
        match pieces.get(j) {
            Some(Piece::Star) => {
                star = Some((j + 1, i));
                j += 1;
            }
            Some(Piece::Single(one))
                if i < text.len() && matches_one(one, text[i], ignore_case) =>
            {
                i += 1;
                j += 1;
            }
            _ => match star {
                Some((next, taken)) if taken < text.len() => {
                    star = Some((next, taken + 1));
                    i = taken + 1;
                    j = next;
                }
                _ => return false,
            },
        }
    }
}

/// The pieces of a `LIKE` pattern. The escape character takes the next
/// character as a literal, also `%`, `_` and itself. It is checked before
/// the wildcards. An escape at the end of the pattern gives no pieces.
fn like_pieces(pattern: &str, escape: Option<char>) -> Option<Vec<Piece>> {
    let mut chars = pattern.chars();
    let mut pieces = Vec::new();
    while let Some(c) = chars.next() {
        let piece = if Some(c) == escape {
            Piece::Single(Matcher::Lit(chars.next()?))
        } else {
            match c {
                '%' => Piece::Star,
                '_' => Piece::Single(Matcher::AnyChar),
                _ => Piece::Single(Matcher::Lit(c)),
            }
        };
        pieces.push(piece);
    }
    Some(pieces)
}

/// The pieces of a `GLOB` pattern. A `[` without its `]` gives no pieces.
fn glob_pieces(pattern: &str) -> Option<Vec<Piece>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut pieces = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        let piece = match c {
            '*' => Piece::Star,
            '?' => Piece::Single(Matcher::AnyChar),
            '[' => {
                let invert = chars.get(at) == Some(&'^');
                if invert {
                    at += 1;
                }
                let mut items = Vec::new();
                // A `]` first in the set is a member.
                if chars.get(at) == Some(&']') {
                    items.push(SetItem::Char(']'));
                    at += 1;
                }
                let mut prior: Option<char> = None;
                loop {
                    let c2 = *chars.get(at)?;
                    at += 1;
                    if c2 == ']' {
                        break;
                    }
                    // `low-high` is a range when `low` is a member and a
                    // character follows the `-` that is not `]`.
                    if let ('-', Some(low), Some(&high)) = (c2, prior, chars.get(at)) {
                        if high != ']' {
                            at += 1;
                            items.push(SetItem::Range(low, high));
                            prior = None;
                            continue;
                        }
                    }
                    items.push(SetItem::Char(c2));
                    prior = Some(c2);
                }
                Piece::Single(Matcher::Set { invert, items })
            }
            other => Piece::Single(Matcher::Lit(other)),
        };
        pieces.push(piece);
    }
    Some(pieces)
}

fn like_match(text: &str, pattern: &str, escape: Option<char>) -> bool {
    let Some(pieces) = like_pieces(pattern, escape) else {
        return false;
    };
    run(&text.chars().collect::<Vec<char>>(), &pieces, true)
}

fn glob_match(text: &str, pattern: &str) -> bool {
    let Some(pieces) = glob_pieces(pattern) else {
        return false;
    };
    run(&text.chars().collect::<Vec<char>>(), &pieces, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_matches_the_reference() {
        let cases: &[(&str, &str, Option<char>, bool)] = &[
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
            ("éa", "éé_", Some('é'), true),
        ];
        for &(text, pattern, escape, want) in cases {
            assert_eq!(
                like_match(text, pattern, escape),
                want,
                "{text:?} LIKE {pattern:?} ESCAPE {escape:?}"
            );
        }
    }

    #[test]
    fn glob_matches_the_reference() {
        let cases: &[(&str, &str, bool)] = &[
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
            ("abc", "ABC", false),
            ("abc", "a?", false),
        ];
        for &(text, pattern, want) in cases {
            assert_eq!(glob_match(text, pattern), want, "{text:?} GLOB {pattern:?}");
        }
    }

    #[test]
    fn a_null_operand_gives_null_also_with_not() {
        for negated in [false, true] {
            let null = pattern_value(
                PatternOp::Like,
                negated,
                Escape::None,
                &Value::Null,
                &Value::Text("a".into()),
            );
            assert_eq!(null, Value::Null);
            let null = pattern_value(
                PatternOp::Glob,
                negated,
                Escape::None,
                &Value::Text("a".into()),
                &Value::Null,
            );
            assert_eq!(null, Value::Null);
        }
    }

    #[test]
    fn a_null_escape_gives_null() {
        let value = pattern_value(
            PatternOp::Like,
            false,
            Escape::Null,
            &Value::Text("a".into()),
            &Value::Text("a".into()),
        );
        assert_eq!(value, Value::Null);
    }

    #[test]
    fn numbers_and_blobs_are_used_as_text() {
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(
            pattern_value(
                PatternOp::Like,
                false,
                Escape::None,
                &Value::Integer(12),
                &text("1_")
            ),
            Value::Integer(1)
        );
        assert_eq!(
            pattern_value(
                PatternOp::Like,
                false,
                Escape::None,
                &Value::Blob(b"ab".to_vec()),
                &text("a%")
            ),
            Value::Integer(1)
        );
        assert_eq!(
            pattern_value(
                PatternOp::Glob,
                false,
                Escape::None,
                &Value::Real(1.5),
                &text("1.?")
            ),
            Value::Integer(1)
        );
    }

    #[test]
    fn not_flips_the_result() {
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(
            pattern_value(
                PatternOp::Like,
                true,
                Escape::None,
                &text("abc"),
                &text("a%")
            ),
            Value::Integer(0)
        );
        assert_eq!(
            pattern_value(
                PatternOp::Like,
                true,
                Escape::None,
                &text("abc"),
                &text("x%")
            ),
            Value::Integer(1)
        );
    }

    #[test]
    fn the_escape_of_a_constant() {
        assert_eq!(escape_of(&Value::Null).unwrap(), Escape::Null);
        assert_eq!(
            escape_of(&Value::Text("\\".into())).unwrap(),
            Escape::Char('\\')
        );
        assert_eq!(escape_of(&Value::Integer(1)).unwrap(), Escape::Char('1'));
        let single = Error::Sql("ESCAPE expression must be a single character".into());
        for bad in [
            Value::Text(String::new()),
            Value::Text("ab".into()),
            Value::Integer(12),
            Value::Real(1.5),
        ] {
            assert_eq!(escape_of(&bad).unwrap_err(), single, "{bad:?}");
        }
        assert!(matches!(
            escape_of(&Value::Blob(b"a".to_vec())),
            Err(Error::Unsupported(_))
        ));
    }
}
