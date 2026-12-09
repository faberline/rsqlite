//! The parser of `CREATE TRIGGER` and `DROP TRIGGER`.
//!
//! A trigger has one time (`BEFORE` or `AFTER`, `BEFORE` when none is
//! given), one event, a table and a body of `INSERT`, `UPDATE`, `DELETE` and
//! `SELECT` statements. A part that rsqlite cannot do (`INSTEAD OF`, a schema
//! name, `WITH` in the body) is "unsupported".

use super::ast::{
    ConflictAction, CreateTrigger, DropTrigger, SchemaName, Statement, TriggerEvent, TriggerTime,
};
use super::parser::{unsupported, Parser};
use crate::error::{Error, Result};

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
        // The text of the statement as SQLite keeps it: from the name to the
        // last token, without `IF NOT EXISTS`.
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

    /// One statement of a trigger body. The table of a change has no schema
    /// name, as SQLite requires.
    fn trigger_statement(&mut self) -> Result<Statement> {
        if self.at_any_keyword(&["SELECT", "VALUES"]) {
            return self.query_after(None).map(Statement::from);
        }
        if self.keyword("WITH") {
            return Err(unsupported("WITH in a trigger body"));
        }
        if self.keyword("INSERT") {
            let insert = self.insert()?;
            unqualified(&insert.schema)?;
            return Ok(Statement::Insert(insert));
        }
        if self.keyword("REPLACE") {
            let insert = self.insert_with(ConflictAction::Replace)?;
            unqualified(&insert.schema)?;
            return Ok(Statement::Insert(insert));
        }
        if self.keyword("UPDATE") {
            let update = self.update()?;
            unqualified(&update.schema)?;
            return Ok(Statement::Update(update));
        }
        if self.keyword("DELETE") {
            let delete = self.delete()?;
            unqualified(&delete.schema)?;
            return Ok(Statement::Delete(delete));
        }
        Err(self.syntax_error())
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

/// The table of a statement in a trigger body has no schema name.
fn unqualified(schema: &SchemaName) -> Result<()> {
    if *schema == SchemaName::Unspecified {
        return Ok(());
    }
    Err(Error::Sql(
        "qualified table names are not allowed on INSERT, UPDATE, and DELETE statements within triggers"
            .into(),
    ))
}
