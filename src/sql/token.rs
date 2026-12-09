//! The tokenizer: SQL text into tokens.

use crate::error::{Error, Result};
use crate::number::parse_real;

/// One token of SQL text.
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// A keyword or a name without quote marks. The case is kept.
    Word(String),
    /// A name in `"..."`, `[...]` or `` `...` ``.
    Quoted(String),
    Integer(i64),
    Real(f64),
    /// A string in `'...'`.
    Text(String),
    /// A blob in `x'...'`.
    Blob(Vec<u8>),
    /// An operator or a punctuation mark.
    Symbol(&'static str),
    /// A bound parameter as written: `?`, `?NNN`, `:name`, `@name` or `$name`.
    Param(String),
}

/// A token and the bytes of the SQL text that it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Spanned {
    pub token: Token,
    pub start: usize,
    pub end: usize,
}

/// The symbols. A longer symbol comes before its prefix.
const SYMBOLS: [&str; 24] = [
    "||", "<<", ">>", "<=", ">=", "<>", "==", "!=", "(", ")", ",", ";", "*", ".", "=", "<", ">",
    "+", "-", "/", "%", "&", "|", "~",
];

fn unrecognized(text: &str) -> Error {
    Error::Syntax(format!("unrecognized token: \"{text}\""))
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// The number of bytes at the start of `text` that are word characters.
fn word_len(text: &str) -> usize {
    text.find(|c| !is_word_char(c)).unwrap_or(text.len())
}

/// True when `tokens` are the start of `CREATE [TEMP|TEMPORARY] TRIGGER ...`,
/// the body has begun (`BEGIN`) and the last two tokens are not `;` `END`:
/// then a `;` is part of the statement.
fn trigger_body_open(tokens: &[Spanned]) -> bool {
    let word = |at: usize, text: &str| {
        matches!(tokens.get(at), Some(Spanned { token: Token::Word(w), .. })
            if w.eq_ignore_ascii_case(text))
    };
    if !word(0, "CREATE") {
        return false;
    }
    let trigger_at = if word(1, "TEMP") || word(1, "TEMPORARY") {
        2
    } else {
        1
    };
    if !word(trigger_at, "TRIGGER") {
        return false;
    }
    let begun = tokens
        .iter()
        .any(|t| matches!(&t.token, Token::Word(w) if w.eq_ignore_ascii_case("BEGIN")));
    if !begun {
        return false;
    }
    let len = tokens.len();
    let closed = len >= 2 && word(len - 1, "END") && tokens[len - 2].token == Token::Symbol(";");
    !closed
}

/// The content of a quoted token at the start of `rest`, and the length of
/// the token. Two quote marks in the content mean one.
fn quoted(rest: &str, quote: char) -> Result<(String, usize)> {
    let mut text = String::new();
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c != quote {
            text.push(c);
        } else if chars.next_if(|(_, next)| *next == quote).is_some() {
            text.push(quote);
        } else {
            return Ok((text, i + 1));
        }
    }
    Err(unrecognized(rest))
}

fn blob(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
        .collect()
}

/// The number at the start of `rest`, and its length.
fn number(rest: &str) -> Result<(Token, usize)> {
    let bytes = rest.as_bytes();
    let digits = |from: usize| {
        let tail = bytes.get(from..).unwrap_or(&[]);
        tail.iter().take_while(|b| b.is_ascii_digit()).count()
    };
    let hex_digits = bytes[1..]
        .iter()
        .skip(1)
        .take_while(|b| b.is_ascii_hexdigit())
        .count();
    let is_hex = matches!(bytes.get(1), Some(b'x' | b'X')) && bytes[0] == b'0' && hex_digits > 0;
    let mut len = digits(0);
    let mut real = false;
    if is_hex {
        len = 2 + hex_digits;
    } else {
        if bytes.get(len) == Some(&b'.') {
            real = true;
            len += 1 + digits(len + 1);
        }
        if matches!(bytes.get(len), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(bytes.get(len + 1), Some(b'+' | b'-')));
            let exponent = digits(len + 1 + sign);
            real |= exponent > 0;
            len += if exponent > 0 { 1 + sign + exponent } else { 0 };
        }
    }
    let tail = word_len(&rest[len..]);
    let text = &rest[..len];
    if tail > 0 {
        return Err(unrecognized(&rest[..len + tail]));
    }
    if is_hex {
        return match u64::from_str_radix(&text[2..], 16) {
            Ok(bits) => Ok((Token::Integer(bits as i64), len)),
            Err(_) => Err(Error::Syntax(format!("hex literal too big: {text}"))),
        };
    }
    let token = match text.parse::<i64>() {
        Ok(i) if !real => Token::Integer(i),
        // An integer that is too large for 64 bits becomes a real.
        _ => Token::Real(parse_real(text.as_bytes()).value),
    };
    Ok((token, len))
}

/// The tokens of one statement: from byte `from` to the first `;` or to the
/// end of the text. Returns the tokens without the `;`, and the byte after
/// the statement.
pub fn tokenize_statement(sql: &str, from: usize) -> Result<(Vec<Spanned>, usize)> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut at = from;
    while at < bytes.len() {
        let rest = &sql[at..];
        let first = bytes[at];
        let next = bytes.get(at + 1).copied();
        let (token, len) = match first {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0c => {
                at += 1;
                continue;
            }
            b'-' if next == Some(b'-') => {
                at += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if next == Some(b'*') => {
                at += rest[2..].find("*/").map_or(rest.len(), |n| n + 4);
                continue;
            }
            b';' if !trigger_body_open(&tokens) => return Ok((tokens, at + 1)),
            // A `;` inside the body of a trigger is a part of the statement.
            b';' => (Token::Symbol(";"), 1),
            b'\'' => {
                let (text, len) = quoted(rest, '\'')?;
                (Token::Text(text), len)
            }
            b'"' | b'`' => {
                let (text, len) = quoted(rest, first as char)?;
                (Token::Quoted(text), len)
            }
            b'[' => {
                let end = rest.find(']').ok_or_else(|| unrecognized(rest))?;
                (Token::Quoted(rest[1..end].to_string()), end + 1)
            }
            b'x' | b'X' if next == Some(b'\'') => {
                let (hex, len) = quoted(&rest[1..], '\'')?;
                let bytes = blob(&hex).ok_or_else(|| unrecognized(&rest[..len + 1]))?;
                (Token::Blob(bytes), len + 1)
            }
            b'0'..=b'9' => number(rest)?,
            b'.' if next.is_some_and(|b| b.is_ascii_digit()) => number(rest)?,
            _ if first.is_ascii_alphabetic() || first == b'_' || !first.is_ascii() => {
                let len = word_len(rest);
                (Token::Word(rest[..len].to_string()), len)
            }
            b'?' => {
                let digits = rest.as_bytes()[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                let len = 1 + digits;
                (Token::Param(rest[..len].to_string()), len)
            }
            b':' | b'@' | b'$' if rest[1..].chars().next().is_some_and(is_word_char) => {
                let len = 1 + word_len(&rest[1..]);
                (Token::Param(rest[..len].to_string()), len)
            }
            _ => match SYMBOLS.iter().find(|symbol| rest.starts_with(**symbol)) {
                Some(symbol) => (Token::Symbol(symbol), symbol.len()),
                None => return Err(unrecognized(&rest[..1])),
            },
        };
        tokens.push(Spanned {
            token,
            start: at,
            end: at + len,
        });
        at += len;
    }
    Ok((tokens, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(sql: &str) -> Vec<Token> {
        let (tokens, _) = tokenize_statement(sql, 0).unwrap();
        tokens.into_iter().map(|t| t.token).collect()
    }

    fn error(sql: &str) -> String {
        tokenize_statement(sql, 0).unwrap_err().to_string()
    }

    fn word(text: &str) -> Token {
        Token::Word(text.to_string())
    }

    #[test]
    fn words_and_quoted_names() {
        assert_eq!(
            tokens("select Größe _a1$ \"a \"\"b\"\"\" [c d] `e``f`"),
            vec![
                word("select"),
                word("Größe"),
                word("_a1$"),
                Token::Quoted("a \"b\"".into()),
                Token::Quoted("c d".into()),
                Token::Quoted("e`f".into()),
            ]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(
            tokens("0 42 9223372036854775807 9223372036854775808 1.5 .5 5. 1e3 1.5E-2 2e+2 0x1F 0XffffFFFFffffFFFF"),
            vec![
                Token::Integer(0),
                Token::Integer(42),
                Token::Integer(i64::MAX),
                Token::Real(9_223_372_036_854_775_808.0),
                Token::Real(1.5),
                Token::Real(0.5),
                Token::Real(5.0),
                Token::Real(1000.0),
                Token::Real(0.015),
                Token::Real(200.0),
                Token::Integer(31),
                Token::Integer(-1),
            ]
        );
        // A dot with no digit after it is a symbol.
        assert_eq!(
            tokens("t.a"),
            vec![word("t"), Token::Symbol("."), word("a")]
        );
    }

    #[test]
    fn strings_and_blobs() {
        assert_eq!(
            tokens("'it''s' '' x'00fF' X'' 'é\n'"),
            vec![
                Token::Text("it's".into()),
                Token::Text(String::new()),
                Token::Blob(vec![0, 255]),
                Token::Blob(Vec::new()),
                Token::Text("é\n".into()),
            ]
        );
    }

    #[test]
    fn symbols_and_comments() {
        let text = "a<=b -- note ; x\n<> /* c ; */ == != || << >> >= ( ) , * . = < > + - / % & | ~";
        let symbols: Vec<Token> = [
            "<=", "<>", "==", "!=", "||", "<<", ">>", ">=", "(", ")", ",", "*", ".", "=", "<", ">",
            "+", "-", "/", "%", "&", "|", "~",
        ]
        .into_iter()
        .map(Token::Symbol)
        .collect();
        let mut want = vec![word("a"), symbols[0].clone(), word("b")];
        want.extend_from_slice(&symbols[1..]);
        assert_eq!(tokens(text), want);
        assert_eq!(tokens("a -- to the end"), vec![word("a")]);
        assert_eq!(tokens("a /* no end"), vec![word("a")]);
    }

    #[test]
    fn parameters_are_tokens() {
        assert_eq!(
            tokens("? ?7 :a @b $c ?"),
            vec![
                Token::Param("?".into()),
                Token::Param("?7".into()),
                Token::Param(":a".into()),
                Token::Param("@b".into()),
                Token::Param("$c".into()),
                Token::Param("?".into()),
            ]
        );
        // A mark with no name is not a token.
        assert_eq!(error("a:"), "unrecognized token: \":\"");
        assert_eq!(error("a: b"), "unrecognized token: \":\"");
    }

    #[test]
    fn a_statement_ends_at_the_semicolon() {
        let sql = "a b ; c";
        let (first, next) = tokenize_statement(sql, 0).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!((first[1].start, first[1].end, next), (2, 3, 5));
        let (second, next) = tokenize_statement(sql, next).unwrap();
        assert_eq!(second[0].token, word("c"));
        assert_eq!(next, sql.len());
        assert_eq!(tokenize_statement(sql, next).unwrap(), (Vec::new(), next));
    }

    #[test]
    fn a_trigger_statement_keeps_its_semicolons() {
        let sql = "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END; SELECT 3";
        let (first, next) = tokenize_statement(sql, 0).unwrap();
        assert_eq!(first.last().map(|t| &t.token), Some(&word("END")));
        assert_eq!(&sql[next - 1..next], ";");
        assert_eq!(sql[next..].trim_start(), "SELECT 3");
    }

    #[test]
    fn a_temp_trigger_keeps_its_semicolons() {
        for head in ["CREATE TEMP TRIGGER", "CREATE TEMPORARY TRIGGER"] {
            let sql = format!("{head} g BEGIN SELECT 1; END; SELECT 2");
            let (tokens, next) = tokenize_statement(&sql, 0).unwrap();
            assert_eq!(tokens.last().map(|t| &t.token), Some(&word("END")));
            assert_eq!(&sql[next..].trim_start(), &"SELECT 2");
        }
        // A view with `;` is not a trigger: the first `;` ends it.
        let (_, next) = tokenize_statement("CREATE TEMP VIEW v AS SELECT 1; SELECT 2", 0).unwrap();
        assert_eq!(next, 31);
    }

    #[test]
    fn a_case_end_does_not_close_a_trigger() {
        let sql = "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT CASE WHEN 1 THEN 2 END; END";
        let (tokens, next) = tokenize_statement(sql, 0).unwrap();
        assert_eq!(tokens.last().map(|t| &t.token), Some(&word("END")));
        assert_eq!(next, sql.len());
    }

    #[test]
    fn a_semicolon_before_begin_ends_the_statement() {
        let sql = "CREATE TRIGGER g; SELECT 1";
        let (tokens, next) = tokenize_statement(sql, 0).unwrap();
        assert_eq!(tokens.len(), 3);
        assert_eq!(next, 17);
        assert_eq!(&sql[next..], " SELECT 1");
    }

    #[test]
    fn bad_tokens_are_syntax_errors() {
        assert_eq!(error("'abc"), "unrecognized token: \"'abc\"");
        assert_eq!(error("\"abc"), "unrecognized token: \"\"abc\"");
        assert_eq!(error("[abc"), "unrecognized token: \"[abc\"");
        assert_eq!(error("x'0'"), "unrecognized token: \"x'0'\"");
        assert_eq!(error("x'zz'"), "unrecognized token: \"x'zz'\"");
        assert_eq!(error("x'éé'"), "unrecognized token: \"x'éé'\"");
        assert_eq!(error("x'00"), "unrecognized token: \"'00\"");
        assert_eq!(error("12ab"), "unrecognized token: \"12ab\"");
        assert_eq!(error("0x"), "unrecognized token: \"0x\"");
        assert_eq!(error("1e"), "unrecognized token: \"1e\"");
        assert_eq!(
            error("0x11112222333344445"),
            "hex literal too big: 0x11112222333344445"
        );
        assert_eq!(error("a @ b"), "unrecognized token: \"@\"");
        assert_eq!(error("a ! b"), "unrecognized token: \"!\"");
        assert_eq!(error("$ a"), "unrecognized token: \"$\"");
    }
}
