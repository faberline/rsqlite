//! The parser of `ALTER TABLE`.
//!
//! Only `ALTER TABLE name RENAME TO new_name` is parsed. Every other form is
//! "unsupported", and a statement cut short is a syntax error.

use super::ast::{AlterAction, AlterTable};
use super::parser::{unsupported, Parser};
use super::token::{tokenize_statement, Spanned, Token};
use crate::error::{Error, Result};

/// The text of a `CREATE TABLE` or `CREATE INDEX` statement with the name of
/// its table replaced by `new_name`, in double quotes. The table name is the
/// token after `TABLE` (after `IF NOT EXISTS` too) or after `ON`. The rest of
/// the text does not change.
pub(crate) fn rename_table_in_sql(sql: &str, new_name: &str) -> Result<String> {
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
    let name = tokens
        .get(at)
        .filter(|t| matches!(t.token, Token::Word(_) | Token::Quoted(_)))
        .ok_or_else(corrupt)?;
    let quoted = format!("\"{}\"", new_name.replace('"', "\"\""));
    Ok(format!(
        "{}{quoted}{}",
        &sql[..name.start],
        &sql[name.end..]
    ))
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
