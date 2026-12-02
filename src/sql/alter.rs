//! The parser of `ALTER TABLE`.
//!
//! Only `ALTER TABLE name RENAME TO new_name` is parsed. Every other form is
//! "unsupported", and a statement cut short is a syntax error.

use super::ast::{AlterAction, AlterTable};
use super::parser::{unsupported, Parser};
use super::token::{tokenize_statement, Spanned, Token};
use crate::error::{Error, Result};

/// The text of a `CREATE TABLE` or `CREATE INDEX` statement after its table
/// `old` is renamed to `new_name`, in double quotes. The table name is the
/// token after `TABLE` (after `IF NOT EXISTS` too) or after `ON`. The text
/// also names the table in `old.column` and after `REFERENCES`; those names
/// change too, as in the reference. Any other word that equals the name (a
/// column, for example) stays. The rest of the text does not change.
pub(crate) fn rename_table_in_sql(sql: &str, old: &str, new_name: &str) -> Result<String> {
    let corrupt = || Error::Corrupt("cannot find the table name in the schema text".into());
    let (tokens, _) = tokenize_statement(sql, 0)?;
    let is = |spanned: &Spanned, word: &str| matches!(&spanned.token, Token::Word(text) if text.eq_ignore_ascii_case(word));
    let keyword = tokens
        .iter()
        .position(|t| is(t, "TABLE") || is(t, "ON"))
        .ok_or_else(corrupt)?;
    let mut at = keyword + 1;
    let if_not_exists = tokens
        .get(at..at + 3)
        .is_some_and(|t| is(&t[0], "IF") && is(&t[1], "NOT") && is(&t[2], "EXISTS"));
    if if_not_exists {
        at += 3;
    }
    let name_at = at;
    tokens
        .get(name_at)
        .filter(|t| matches!(t.token, Token::Word(_) | Token::Quoted(_)))
        .ok_or_else(corrupt)?;
    let mut spans = Vec::new();
    for (index, spanned) in tokens.iter().enumerate() {
        let names_table = match &spanned.token {
            Token::Word(text) | Token::Quoted(text) => text.eq_ignore_ascii_case(old),
            _ => false,
        };
        let before_dot = tokens
            .get(index + 1)
            .is_some_and(|next| matches!(next.token, Token::Symbol(".")));
        let after_references = index > 0 && is(&tokens[index - 1], "REFERENCES");
        if index == name_at || (names_table && (before_dot || after_references)) {
            spans.push((spanned.start, spanned.end));
        }
    }
    // Replace from the last span to the first, so the offsets of the others
    // stay valid.
    let quoted = format!("\"{}\"", new_name.replace('"', "\"\""));
    let mut text = sql.to_string();
    for (start, end) in spans.into_iter().rev() {
        text.replace_range(start..end, &quoted);
    }
    Ok(text)
}

impl Parser<'_> {
    /// The statement after the keyword `ALTER`.
    pub(super) fn alter_table(&mut self) -> Result<AlterTable> {
        self.expect_keyword("TABLE")?;
        let table = self.table_name()?;
        if self.keyword("RENAME") {
            if self.keyword("TO") {
                // The reference rejects a schema name on the new name.
                let new_name = self.name()?;
                if self.at_symbol(".") {
                    return Err(unsupported("a schema name before a table name"));
                }
                return Ok(AlterTable {
                    table,
                    action: AlterAction::RenameTo(new_name),
                });
            }
            if self.peek().is_none() {
                return Err(self.syntax_error());
            }
            return Err(unsupported("this form of ALTER TABLE"));
        }
        if self.peek().is_none() {
            return Err(self.syntax_error());
        }
        Err(unsupported("this form of ALTER TABLE"))
    }
}
