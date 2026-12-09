//! The parser of `ALTER TABLE`.
//!
//! Only `ALTER TABLE name RENAME TO new_name` and `ALTER TABLE name ADD
//! [COLUMN] column_def` are parsed. Every other form is "unsupported", and a
//! statement cut short is a syntax error.

use super::ast::{AddColumn, AlterAction, AlterTable, CreateTable, SchemaName};
use super::parser::{unsupported, Parser};
use super::token::{tokenize_statement, Spanned, Token};
use crate::error::{Error, Result};

/// The text of a `CREATE TABLE` or `CREATE INDEX` statement with the table
/// `old` renamed to `new`. The name after `TABLE` or `ON` is replaced, and so
/// is each other reference to the table: `old.column` and `REFERENCES old`.
/// The new name is quoted, and each `"` in it is doubled. The rest of the text
/// does not change.
pub(crate) fn rename_table_in_sql(sql: &str, old: &str, new: &str) -> Result<String> {
    let (tokens, _) = tokenize_statement(sql, 0)?;
    let corrupt = || Error::Corrupt("cannot find the table name in the schema text".into());
    let keyword = tokens
        .iter()
        .position(|t| is_word(&t.token, "TABLE") || is_word(&t.token, "ON"))
        .ok_or_else(corrupt)?;
    let mut name = keyword + 1;
    if is_word_at(&tokens, name, "IF")
        && is_word_at(&tokens, name + 1, "NOT")
        && is_word_at(&tokens, name + 2, "EXISTS")
    {
        name += 3;
    }
    let name_token = tokens.get(name).ok_or_else(corrupt)?;
    if !matches!(name_token.token, Token::Word(_) | Token::Quoted(_)) {
        return Err(corrupt());
    }
    let mut spans = vec![(name_token.start, name_token.end)];
    for (at, spanned) in tokens.iter().enumerate() {
        let is_old = matches!(&spanned.token, Token::Word(w) | Token::Quoted(w) if w.eq_ignore_ascii_case(old));
        if at == name || !is_old {
            continue;
        }
        let before_dot =
            matches!(tokens.get(at + 1), Some(next) if next.token == Token::Symbol("."));
        let after_references = at > 0 && is_word_at(&tokens, at - 1, "REFERENCES");
        if before_dot || after_references {
            spans.push((spanned.start, spanned.end));
        }
    }
    // The last span first: the earlier byte offsets stay valid.
    spans.sort_unstable_by_key(|span| std::cmp::Reverse(span.0));
    let quoted = format!("\"{}\"", new.replace('"', "\"\""));
    let mut renamed = sql.to_string();
    for (start, end) in spans {
        renamed.replace_range(start..end, &quoted);
    }
    Ok(renamed)
}

fn is_word(token: &Token, word: &str) -> bool {
    matches!(token, Token::Word(w) if w.eq_ignore_ascii_case(word))
}

fn is_word_at(tokens: &[Spanned], at: usize, word: &str) -> bool {
    tokens.get(at).is_some_and(|t| is_word(&t.token, word))
}

impl Parser<'_> {
    /// The statement after the keyword `ALTER`.
    pub(super) fn alter_table(&mut self) -> Result<AlterTable> {
        self.expect_keyword("TABLE")?;
        let (schema, table) = self.table_name()?;
        if self.keyword("ADD") {
            return self.add_column(schema, table);
        }
        if self.keyword("RENAME") {
            if self.keyword("TO") {
                // The reference rejects a schema name on the new name.
                let new_name = self.name()?;
                if self.at_symbol(".") {
                    return Err(unsupported("a schema name before a table name"));
                }
                return Ok(AlterTable {
                    schema,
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

    /// The column definition after `ADD` (the word `COLUMN` is optional).
    /// The definition is parsed as in `CREATE TABLE`; the parts that rsqlite
    /// cannot keep in an added column are "unsupported".
    fn add_column(&mut self, schema: SchemaName, table: String) -> Result<AlterTable> {
        let _ = self.keyword("COLUMN");
        let start = self.at;
        if self.peek().is_none() {
            return Err(self.syntax_error());
        }
        let mut scratch = CreateTable {
            schema: SchemaName::Unspecified,
            name: String::new(),
            if_not_exists: false,
            columns: Vec::new(),
            rowid_alias: None,
            autoincrement: false,
            unique_keys: Vec::new(),
            unique_conflicts: Vec::new(),
            rowid_conflict: None,
            checks: Vec::new(),
            read_limits: Vec::new(),
            write_limits: Vec::new(),
            sql: String::new(),
        };
        self.column_def(&mut scratch)?;
        if self.peek().is_some() {
            return Err(self.syntax_error());
        }
        let text = self.sql[self.tokens[start].start..self.tokens[self.at - 1].end].to_string();
        let definition = &self.tokens[start + 1..self.at];
        let has_word = |word: &str| {
            definition
                .iter()
                .any(|t| matches!(&t.token, Token::Word(w) if w.eq_ignore_ascii_case(word)))
        };
        let (primary_key, unique) = (has_word("PRIMARY"), has_word("UNIQUE"));
        if let Some(read_limit) = scratch.read_limits.first() {
            return Err(unsupported(read_limit));
        }
        if !scratch.checks.is_empty() {
            return Err(unsupported("a CHECK constraint on an added column"));
        }
        // `column_def` adds exactly one column when it succeeds.
        let column = scratch.columns.remove(0);
        Ok(AlterTable {
            schema,
            table,
            action: AlterAction::AddColumn(AddColumn {
                column,
                text,
                primary_key,
                unique,
            }),
        })
    }
}
