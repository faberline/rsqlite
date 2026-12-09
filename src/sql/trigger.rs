//! The parser of `CREATE TRIGGER` and `DROP TRIGGER`.
//!
//! A trigger is stored as a schema row. A part that rsqlite cannot do
//! (`INSTEAD OF`, a schema name, a `WITH` in the body) is "unsupported".

use super::ast::{
    ConflictAction, CreateTrigger, DropTrigger, Insert, InsertSource, SchemaName, Statement,
    TriggerEvent, TriggerTime,
};
use super::parser::{unsupported, Parser};
use crate::error::{Error, Result};

/// The body of a trigger names its tables without a schema name.
fn unqualified(schema: SchemaName) -> Result<()> {
    if schema == SchemaName::Unspecified {
        return Ok(());
    }
    let message =
        "qualified table names are not allowed on INSERT, UPDATE, and DELETE statements within triggers";
    Err(Error::Sql(message.to_string()))
}

impl Parser<'_> {
    /// The statement after the words `CREATE TRIGGER`.
    pub(super) fn create_trigger(&mut self) -> Result<CreateTrigger> {
        self.expect_keyword("TRIGGER")?;
        let if_not_exists = self.keyword("IF");
        if if_not_exists {
            self.expect_keyword("NOT")?;
            self.expect_keyword("EXISTS")?;
        }
        let name_at = self.at;
        let name = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported("a schema name before a trigger name"));
        }
        let time = if self.keyword("BEFORE") {
            TriggerTime::Before
        } else if self.keyword("AFTER") {
            TriggerTime::After
        } else if self.at_keyword("INSTEAD") {
            return Err(unsupported("INSTEAD OF triggers"));
        } else {
            // SQLite reads a missing time as BEFORE.
            TriggerTime::Before
        };
        let event = if self.keyword("INSERT") {
            TriggerEvent::Insert
        } else if self.keyword("DELETE") {
            TriggerEvent::Delete
        } else if self.keyword("UPDATE") {
            let mut columns = Vec::new();
            if self.keyword("OF") {
                loop {
                    columns.push(self.name()?);
                    if !self.symbol(",") {
                        break;
                    }
                }
            }
            TriggerEvent::Update(columns)
        } else {
            return Err(self.syntax_error());
        };
        self.expect_keyword("ON")?;
        let table = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported(
                "a schema name before a table name in CREATE TRIGGER",
            ));
        }
        if self.keyword("FOR") {
            self.expect_keyword("EACH")?;
            self.expect_keyword("ROW")?;
        }
        // `RAISE` is allowed from here to `END`.
        self.in_trigger = true;
        let when = if self.keyword("WHEN") {
            Some(self.expr()?)
        } else {
            None
        };
        self.expect_keyword("BEGIN")?;
        let mut body = Vec::new();
        loop {
            body.push(self.trigger_statement()?);
            self.expect_symbol(";")?;
            if self.keyword("END") {
                break;
            }
        }
        self.in_trigger = false;
        // The text of the statement as SQLite keeps it: from the name to
        // `END`, without `IF NOT EXISTS`.
        let start = self.tokens[name_at].start;
        let end = self.tokens[self.at - 1].end;
        let sql = format!("CREATE TRIGGER {}", &self.sql[start..end]);
        Ok(CreateTrigger {
            name,
            if_not_exists,
            time,
            event,
            table,
            when,
            body,
            sql,
        })
    }

    /// One statement of a trigger body.
    fn trigger_statement(&mut self) -> Result<Statement> {
        if self.at_any_keyword(&["SELECT", "VALUES"]) {
            return self.query_after(None).map(Statement::from);
        }
        if self.keyword("WITH") {
            return Err(unsupported("WITH in a trigger body"));
        }
        let start = self.at;
        if self.keyword("INSERT") {
            let insert = self.insert()?;
            return self.trigger_insert(start, insert);
        }
        if self.keyword("REPLACE") {
            let insert = self.insert_with(Some(ConflictAction::Replace))?;
            return self.trigger_insert(start, insert);
        }
        if self.keyword("UPDATE") {
            let update = self.update()?;
            if update.returning.is_some() {
                return Err(self.syntax_error_at_word(start, "RETURNING"));
            }
            unqualified(update.schema)?;
            return Ok(Statement::Update(update));
        }
        if self.keyword("DELETE") {
            let delete = self.delete()?;
            if delete.returning.is_some() {
                return Err(self.syntax_error_at_word(start, "RETURNING"));
            }
            unqualified(delete.schema)?;
            return Ok(Statement::Delete(delete));
        }
        Err(self.syntax_error())
    }

    /// Check an `INSERT` or `REPLACE` of a trigger body that starts at the
    /// token `start`. The trigger grammar of SQLite has no `DEFAULT VALUES`
    /// (a syntax error at `DEFAULT`) and no `RETURNING`.
    fn trigger_insert(&self, start: usize, insert: Insert) -> Result<Statement> {
        // Only `DEFAULT VALUES` makes one row with no values.
        let default_values = matches!(
            &insert.source,
            InsertSource::Values(rows) if rows.len() == 1 && rows[0].is_empty()
        );
        if default_values {
            return Err(self.syntax_error_at_word(start, "DEFAULT"));
        }
        if insert.returning.is_some() {
            return Err(Error::Sql("cannot use RETURNING in a trigger".to_string()));
        }
        unqualified(insert.schema)?;
        Ok(Statement::Insert(insert))
    }

    /// The syntax error of SQLite at the first keyword `word` from the token
    /// `start` on, with the word as it is written.
    fn syntax_error_at_word(&self, start: usize, word: &str) -> Error {
        let found = (start..self.at).find(|i| self.token_text(*i).eq_ignore_ascii_case(word));
        match found {
            Some(index) => {
                Error::Syntax(format!("near \"{}\": syntax error", self.token_text(index)))
            }
            None => self.syntax_error(),
        }
    }

    /// The statement after the words `DROP TRIGGER`.
    pub(super) fn drop_trigger(&mut self) -> Result<DropTrigger> {
        let if_exists = self.keyword("IF");
        if if_exists {
            self.expect_keyword("EXISTS")?;
        }
        let name = self.name()?;
        if self.at_symbol(".") {
            return Err(unsupported("a schema name before a trigger name"));
        }
        Ok(DropTrigger { name, if_exists })
    }
}
