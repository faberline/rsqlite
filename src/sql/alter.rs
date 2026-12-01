//! The parser of `ALTER TABLE`.
//!
//! Only `ALTER TABLE name RENAME TO new_name` is parsed. Every other form is
//! "unsupported", and a statement cut short is a syntax error.

use super::ast::{AlterAction, AlterTable};
use super::parser::{unsupported, Parser};
use crate::error::Result;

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
