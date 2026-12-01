//! The parser of `ALTER TABLE`.
//!
//! Only `ALTER TABLE name RENAME TO new_name` is parsed. Every other form is
//! "unsupported", and a statement cut short is a syntax error.

use super::ast::{AlterAction, AlterTable};
use super::parser::{unsupported, Parser};
use super::token::{tokenize_statement, Token};
use crate::error::{Error, Result};

/// The text of a schema row (`CREATE TABLE` or `CREATE INDEX`) with the name
/// of its table replaced by `new_name`, as a quoted name. The rest of the text
/// does not change.
pub(crate) fn rename_table_in_sql(sql: &str, new_name: &str) -> Result<String> {
    let (tokens, _) = tokenize_statement(sql, 0)?;
    let is_word = |token: &Token, word: &str| matches!(token, Token::Word(text) if text.eq_ignore_ascii_case(word));
    let corrupt = || Error::Corrupt("cannot find the table name in the schema text".into());
    // The name follows `TABLE` (of a table) or `ON` (of an index).
    let keyword = tokens
        .iter()
        .position(|t| is_word(&t.token, "TABLE") || is_word(&t.token, "ON"))
        .ok_or_else(corrupt)?;
    let mut at = keyword + 1;
    let after_table = is_word(&tokens[keyword].token, "TABLE");
    let if_not_exists = ["IF", "NOT", "EXISTS"];
    let skip = after_table
        && if_not_exists
            .iter()
            .enumerate()
            .all(|(n, word)| tokens.get(at + n).is_some_and(|t| is_word(&t.token, word)));
    if skip {
        at += if_not_exists.len();
    }
    let name = tokens.get(at).ok_or_else(corrupt)?;
    if !matches!(name.token, Token::Word(_) | Token::Quoted(_)) {
        return Err(corrupt());
    }
    let quoted = format!("\"{}\"", new_name.replace('"', "\"\""));
    Ok(format!(
        "{}{}{}",
        &sql[..name.start],
        quoted,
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
