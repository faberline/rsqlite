//! The parser of `CREATE VIEW` and `DROP VIEW`.
//!
//! A view is a stored `SELECT` with a name. A part that rsqlite cannot do
//! (a schema name, a `TEMP` view, a compound `SELECT`) is "unsupported".

use super::ast::{CreateView, DropView};
use super::parser::{unsupported, Parser};
use crate::error::Result;

impl Parser<'_> {
    /// The statement after the keyword `CREATE`, when the next word is `VIEW`.
    pub(super) fn create_view(&mut self) -> Result<CreateView> {
        self.expect_keyword("VIEW")?;
        let if_not_exists = self.keyword("IF");
        if if_not_exists {
            self.expect_keyword("NOT")?;
            self.expect_keyword("EXISTS")?;
        }
        let name_at = self.at;
        let name = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported("a schema name before a view name"));
        }
        let mut columns = Vec::new();
        if self.symbol("(") {
            loop {
                columns.push(self.name()?);
                if !self.symbol(",") {
                    break;
                }
            }
            self.expect_symbol(")")?;
        }
        self.expect_keyword("AS")?;
        self.expect_keyword("SELECT")?;
        // A view is one `SELECT`: a compound body is still refused.
        let mut select = self.select_core()?;
        self.reject(&["UNION", "EXCEPT", "INTERSECT"], "a compound SELECT")?;
        (select.order_by, select.limit, select.offset) = self.select_tail()?;
        // The text of the statement as SQLite keeps it: from the name to the
        // last token, without `IF NOT EXISTS`.
        let start = self.tokens[name_at].start;
        let end = self.tokens[self.at - 1].end;
        let sql = format!("CREATE VIEW {}", &self.sql[start..end]);
        Ok(CreateView {
            name,
            if_not_exists,
            columns,
            select,
            sql,
        })
    }

    /// The statement after the words `DROP VIEW`.
    pub(super) fn drop_view(&mut self) -> Result<DropView> {
        let if_exists = self.keyword("IF");
        if if_exists {
            self.expect_keyword("EXISTS")?;
        }
        let name = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported("a schema name before a view name"));
        }
        Ok(DropView { name, if_exists })
    }
}
