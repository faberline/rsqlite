//! The parser of `CREATE INDEX`, `DROP INDEX` and `DROP TABLE`.
//!
//! An index is a list of columns of one table. A part that rsqlite cannot
//! do (a descending column, a collation, a partial index) is "unsupported".

use super::ast::{CreateIndex, DropIndex, DropTable, SchemaName};
use super::parser::{unsupported, Parser};
use crate::error::Result;

impl Parser<'_> {
    /// The statement after the keyword `CREATE`, when the next word is
    /// `UNIQUE` or `INDEX`.
    pub(super) fn create_index(&mut self) -> Result<CreateIndex> {
        let unique = self.keyword("UNIQUE");
        self.expect_keyword("INDEX")?;
        let if_not_exists = self.keyword("IF");
        if if_not_exists {
            self.expect_keyword("NOT")?;
            self.expect_keyword("EXISTS")?;
        }
        let mut name_at = self.at;
        let mut name = self.name()?;
        let mut main = false;
        if self.at_symbol(".") {
            if !name.eq_ignore_ascii_case("main") {
                return Err(unsupported("a schema name before an index name"));
            }
            self.expect_symbol(".")?;
            name_at = self.at;
            name = self.name()?;
            main = true;
        }
        self.expect_keyword("ON")?;
        let (mut schema, table) = self.table_name()?;
        if main && schema == SchemaName::Unspecified {
            schema = SchemaName::Main;
        }
        self.expect_symbol("(")?;
        let mut columns = Vec::new();
        loop {
            if self.at_symbol("(") {
                return Err(unsupported("an expression in an index"));
            }
            columns.push(self.name()?);
            let _ = self.keyword("ASC");
            if self.keyword("DESC") {
                return Err(unsupported("a descending index column"));
            }
            if self.at_keyword("COLLATE") {
                return Err(unsupported("COLLATE in an index"));
            }
            if !self.at_symbol(",") && !self.at_symbol(")") {
                return Err(unsupported("an expression in an index"));
            }
            if !self.symbol(",") {
                break;
            }
        }
        self.expect_symbol(")")?;
        self.reject(&["WHERE"], "a partial index")?;
        // The text of the statement as SQLite keeps it: from the name to the
        // last token, without `IF NOT EXISTS`.
        let start = self.tokens[name_at].start;
        let end = self.tokens[self.at - 1].end;
        let prefix = if unique {
            "CREATE UNIQUE INDEX "
        } else {
            "CREATE INDEX "
        };
        let sql = format!("{prefix}{}", &self.sql[start..end]);
        Ok(CreateIndex {
            name,
            schema,
            table,
            unique,
            if_not_exists,
            columns,
            sql,
        })
    }

    /// The statement after the words `DROP INDEX`.
    pub(super) fn drop_index(&mut self) -> Result<DropIndex> {
        let if_exists = self.keyword("IF");
        if if_exists {
            self.expect_keyword("EXISTS")?;
        }
        let name = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported("a schema name before an index name"));
        }
        Ok(DropIndex { name, if_exists })
    }

    /// The statement after the words `DROP TABLE`.
    pub(super) fn drop_table(&mut self) -> Result<DropTable> {
        let if_exists = self.keyword("IF");
        if if_exists {
            self.expect_keyword("EXISTS")?;
        }
        let (schema, name) = self.table_name()?;
        Ok(DropTable {
            schema,
            name,
            if_exists,
        })
    }
}
