//! The parser of `CREATE TABLE`.
//!
//! It reads the statements that SQLite keeps in the schema table, so it
//! accepts the full syntax of the column and table constraints. A part that
//! rsqlite cannot do goes to the lists of limits of the table.

use super::ast::{Check, ColumnDef, ColumnDefault, ConflictAction, CreateTable, Expr, SchemaName};
use super::parser::{unsupported, Parser};
use super::token::{Spanned, Token};
use crate::error::{Error, Result};
use crate::value::Value;

/// The words that start a column constraint. A declared type ends there.
const CONSTRAINT_WORDS: [&str; 10] = [
    "CONSTRAINT",
    "PRIMARY",
    "NOT",
    "NULL",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "COLLATE",
    "REFERENCES",
    "GENERATED",
];
const TABLE_CONSTRAINT_WORDS: [&str; 5] = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"];
const OTHER_OBJECTS: [&str; 2] = ["TRIGGER", "VIRTUAL"];
const NOT_ROWID: &str = "a PRIMARY KEY that is not the rowid";

/// The error of `AUTOINCREMENT` on a key that is not an `INTEGER PRIMARY KEY`.
const AUTOINCREMENT_ERROR: &str = "AUTOINCREMENT is only allowed on an INTEGER PRIMARY KEY";

/// Add the key of an automatic index with its `ON CONFLICT` action. A key
/// that repeats an earlier key keeps the first one. Two different actions
/// for the same key are an error; a clause on the repeat fills an empty one.
fn add_unique_key(
    table: &mut CreateTable,
    key: Vec<usize>,
    conflict: Option<ConflictAction>,
) -> Result<()> {
    match table.unique_keys.iter().position(|other| *other == key) {
        Some(position) => {
            let kept = &mut table.unique_conflicts[position];
            match (*kept, conflict) {
                (Some(first), Some(second)) if first != second => {
                    let message = "conflicting ON CONFLICT clauses specified";
                    return Err(Error::Sql(message.to_string()));
                }
                (None, _) => *kept = conflict,
                _ => {}
            }
        }
        None => {
            table.unique_keys.push(key);
            table.unique_conflicts.push(conflict);
        }
    }
    Ok(())
}

impl Parser<'_> {
    /// The statement after the keyword `CREATE`.
    pub(super) fn create_table(&mut self) -> Result<CreateTable> {
        let temp_at = self.at;
        let temp = self.keyword("TEMP") || self.keyword("TEMPORARY");
        if self.at_any_keyword(&OTHER_OBJECTS) || (temp && !self.at_keyword("TABLE")) {
            // `CREATE TEMP VIEW` and `CREATE TEMP INDEX` name the word TEMP or TEMPORARY.
            let at = if temp { temp_at } else { self.at };
            let word = self.token_text(at).to_ascii_uppercase();
            return Err(unsupported(&format!("the statement CREATE {word}")));
        }
        self.expect_keyword("TABLE")?;
        let if_not_exists = self.keyword("IF");
        if if_not_exists {
            self.expect_keyword("NOT")?;
            self.expect_keyword("EXISTS")?;
        }
        let (schema, name) = self.schema_table_name(true)?;
        if temp && schema == SchemaName::Main {
            return Err(Error::Sql(
                "temporary table name must be unqualified".to_string(),
            ));
        }
        let schema = if temp {
            self.temp = true;
            SchemaName::Temp
        } else {
            schema
        };
        // The stored SQL text starts at the table name, not at a schema name.
        let name_at = self.at - 1;
        let mut table = CreateTable {
            schema,
            name,
            if_not_exists,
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
        self.reject(&["AS"], "CREATE TABLE with AS SELECT")?;
        self.expect_symbol("(")?;
        loop {
            match self.at_any_keyword(&TABLE_CONSTRAINT_WORDS) {
                true => self.table_constraint(&mut table)?,
                false => self.column_def(&mut table)?,
            }
            if !self.symbol(",") {
                break;
            }
        }
        self.expect_symbol(")")?;
        loop {
            if self.keyword("WITHOUT") {
                self.expect_keyword("ROWID")?;
                table.read_limits.push("a WITHOUT ROWID table".to_string());
            } else if self.keyword("STRICT") {
                table.read_limits.push("a STRICT table".to_string());
            }
            if !self.symbol(",") {
                break;
            }
        }
        // SQLite keeps the text from the table name to the last token.
        let start = self.tokens[name_at].start;
        let end = self.tokens[self.at - 1].end;
        table.sql = format!("CREATE TABLE {}", &self.sql[start..end]);
        Ok(table)
    }

    pub(super) fn column_def(&mut self, table: &mut CreateTable) -> Result<()> {
        let name = self.name()?;
        let mut type_words = Vec::new();
        while let Some(Token::Word(word)) = self.peek() {
            if self.at_any_keyword(&CONSTRAINT_WORDS) || self.at_keyword("AS") {
                break;
            }
            type_words.push(word.clone());
            self.advance(1);
        }
        if self.at_symbol("(") {
            self.skip_brackets()?;
        }
        let type_name = type_words.join(" ");
        let is_integer = type_name.eq_ignore_ascii_case("INTEGER");
        let mut column = ColumnDef {
            name,
            type_name,
            not_null: false,
            not_null_conflict: None,
            default: ColumnDefault::Value(Value::Null),
        };
        // The name of a `CONSTRAINT <name>` goes to the constraint after it.
        let mut pending: Option<String> = None;
        loop {
            let named = pending.take();
            if self.keyword("CONSTRAINT") {
                pending = Some(self.name()?);
            } else if self.keyword("PRIMARY") {
                self.expect_keyword("KEY")?;
                let descending = self.keyword("DESC");
                let _ = self.keyword("ASC");
                let conflict = self.conflict_clause()?;
                if self.keyword("AUTOINCREMENT") {
                    if !(is_integer && !descending) {
                        return Err(Error::Sql(AUTOINCREMENT_ERROR.to_string()));
                    }
                    table.autoincrement = true;
                }
                let position = table.columns.len();
                match (is_integer, descending) {
                    (true, false) => {
                        table.rowid_alias = Some(position);
                        table.rowid_conflict = conflict;
                    }
                    (_, true) => table.write_limits.push(NOT_ROWID.to_string()),
                    (false, false) => add_unique_key(table, vec![position], conflict)?,
                }
            } else if self.keyword("NOT") {
                self.expect_keyword("NULL")?;
                column.not_null_conflict = self.conflict_clause()?;
                column.not_null = true;
            } else if self.keyword("NULL") {
                self.conflict_clause()?;
            } else if self.keyword("UNIQUE") {
                let conflict = self.conflict_clause()?;
                add_unique_key(table, vec![table.columns.len()], conflict)?;
            } else if self.keyword("CHECK") {
                self.check_constraint(table, named)?;
            } else if self.keyword("DEFAULT") {
                column.default = self.default_value()?;
            } else if self.keyword("COLLATE") {
                let collation = self.name()?;
                if !collation.eq_ignore_ascii_case("BINARY") {
                    table.read_limits.push(format!("the collation {collation}"));
                }
            } else if self.keyword("REFERENCES") {
                self.foreign_key_clause()?;
            } else if self.keyword("GENERATED") || self.at_keyword("AS") {
                let _ = self.keyword("ALWAYS");
                self.expect_keyword("AS")?;
                self.skip_brackets()?;
                let _ = self.keyword("STORED") || self.keyword("VIRTUAL");
                table.read_limits.push("a generated column".to_string());
            } else {
                break;
            }
        }
        if column.default == ColumnDefault::Expression {
            table
                .write_limits
                .push("a default value that is an expression".to_string());
        }
        table.columns.push(column);
        Ok(())
    }

    /// The value after `DEFAULT`: a constant, or an expression in brackets.
    fn default_value(&mut self) -> Result<ColumnDefault> {
        let time_words = ["CURRENT_TIME", "CURRENT_DATE", "CURRENT_TIMESTAMP"];
        if self.at_any_keyword(&time_words) {
            self.advance(1);
            return Ok(ColumnDefault::Expression);
        }
        if self.at_symbol("(") {
            return self.default_expression();
        }
        match self.unary()? {
            Expr::Literal(value) => Ok(ColumnDefault::Value(value)),
            // SQLite reads a name in this place as a string.
            Expr::Column { table: None, name } => Ok(ColumnDefault::Value(Value::Text(name))),
            _ => Err(self.syntax_error()),
        }
    }

    /// The expression in brackets after `DEFAULT`. A constant expression
    /// that the parser reads is calculated for each row. Another one (for
    /// example one that rsqlite cannot parse) stays a read-only limit.
    fn default_expression(&mut self) -> Result<ColumnDefault> {
        let open = self.at;
        self.expect_symbol("(")?;
        if let Ok(expr) = self.expr() {
            if self.at_symbol(")") {
                self.advance(1);
                return Ok(ColumnDefault::Computed(expr));
            }
        }
        self.at = open;
        self.skip_brackets()?;
        Ok(ColumnDefault::Expression)
    }

    /// The `( expr )` after `CHECK`. The cursor is at the `(`. A check that the
    /// parser reads is kept. Another one stays a write limit.
    fn check_constraint(&mut self, table: &mut CreateTable, name: Option<String>) -> Result<()> {
        let open = self.at;
        self.expect_symbol("(")?;
        match self.expr() {
            Ok(expr) if self.at_symbol(")") => {
                let close = self.at;
                self.advance(1);
                let text = self.sql[self.tokens[open].end..self.tokens[close].start]
                    .trim()
                    .to_string();
                table.checks.push(Check { name, expr, text });
            }
            _ => {
                self.at = open;
                self.skip_brackets()?;
                table.write_limits.push("a CHECK constraint".to_string());
            }
        }
        Ok(())
    }

    /// `ON CONFLICT <action>` after a constraint, when the constraint has one.
    fn conflict_clause(&mut self) -> Result<Option<ConflictAction>> {
        if self.keyword("ON") {
            self.expect_keyword("CONFLICT")?;
            return Ok(Some(self.conflict_action()?));
        }
        Ok(None)
    }

    /// Go past `( ... )` with all brackets in it.
    fn skip_brackets(&mut self) -> Result<()> {
        self.expect_symbol("(")?;
        let mut depth = 1;
        while depth > 0 {
            if self.peek().is_none() {
                return Err(self.syntax_error());
            }
            depth += usize::from(self.at_symbol("("));
            depth -= usize::from(self.at_symbol(")"));
            self.advance(1);
        }
        Ok(())
    }

    /// The part of a foreign key after `REFERENCES`. rsqlite does not
    /// enforce a foreign key. SQLite does not enforce it by default.
    fn foreign_key_clause(&mut self) -> Result<()> {
        self.name()?;
        if self.at_symbol("(") {
            self.skip_brackets()?;
        }
        loop {
            if self.keyword("ON") {
                // `ON DELETE|UPDATE` and the action. The actions `SET NULL`,
                // `SET DEFAULT` and `NO ACTION` have two words.
                self.advance(1);
                let two_words = self.at_keyword("SET") || self.at_keyword("NO");
                self.advance(1 + usize::from(two_words));
            } else if self.keyword("MATCH") || self.keyword("INITIALLY") {
                self.advance(1);
            } else if self.at_keyword("NOT") && self.keyword_at(1, "DEFERRABLE") {
                self.advance(2);
            } else if !self.keyword("DEFERRABLE") {
                return Ok(());
            }
        }
    }

    fn table_constraint(&mut self, table: &mut CreateTable) -> Result<()> {
        let named = if self.keyword("CONSTRAINT") {
            Some(self.name()?)
        } else {
            None
        };
        if self.keyword("PRIMARY") {
            self.expect_keyword("KEY")?;
            let open = self.at;
            let key = self.key_columns(table)?;
            // One column of the type INTEGER is another name of the rowid.
            let direction = self.at == open + 4
                && (self.keyword_at_index(open + 2, "ASC")
                    || self.keyword_at_index(open + 2, "DESC"));
            let column = match (
                &self.tokens[open + 1].token,
                self.at == open + 3 || direction,
            ) {
                (Token::Word(name) | Token::Quoted(name), true) => {
                    table.columns.iter().position(|c| {
                        c.name.eq_ignore_ascii_case(name)
                            && c.type_name.eq_ignore_ascii_case("INTEGER")
                    })
                }
                _ => None,
            };
            let conflict = self.conflict_clause()?;
            match (column, key) {
                (Some(_), _) => {
                    table.rowid_alias = column;
                    table.rowid_conflict = conflict;
                }
                (None, Some(key)) => add_unique_key(table, key, conflict)?,
                (None, None) => table.write_limits.push(NOT_ROWID.to_string()),
            }
        } else if self.keyword("UNIQUE") {
            let key = self.key_columns(table)?;
            let conflict = self.conflict_clause()?;
            match key {
                Some(key) => add_unique_key(table, key, conflict)?,
                None => table.write_limits.push("a UNIQUE constraint".to_string()),
            }
        } else if self.keyword("CHECK") {
            self.check_constraint(table, named)?;
            // SQLite reads the clause after a table CHECK and gives it no action.
            self.conflict_clause()?;
        } else {
            self.expect_keyword("FOREIGN")?;
            self.expect_keyword("KEY")?;
            self.skip_brackets()?;
            self.expect_keyword("REFERENCES")?;
            self.foreign_key_clause()?;
        }
        Ok(())
    }

    /// The key of a `( name [ASC] {, name [ASC]} )` after `UNIQUE` or
    /// `PRIMARY KEY`, as the positions of its columns. `None` for a key that
    /// rsqlite cannot index (an expression, `DESC`, `COLLATE`, no column); the
    /// cursor goes past the `)` in both cases. A name that is not a column of
    /// the table is an error.
    fn key_columns(&mut self, table: &CreateTable) -> Result<Option<Vec<usize>>> {
        let open = self.at;
        self.skip_brackets()?;
        let inner = &self.tokens[open + 1..self.at - 1];
        let mut names = Vec::new();
        let mut plain = true;
        for item in inner.split(|t| t.token == Token::Symbol(",")) {
            match item {
                [Spanned {
                    token: Token::Word(name) | Token::Quoted(name),
                    ..
                }] => names.push(name.clone()),
                [Spanned {
                    token: Token::Word(name) | Token::Quoted(name),
                    ..
                }, Spanned {
                    token: Token::Word(order),
                    ..
                }] if order.eq_ignore_ascii_case("ASC") => names.push(name.clone()),
                _ => plain = false,
            }
        }
        if names.is_empty() || !plain {
            return Ok(None);
        }
        let mut positions = Vec::new();
        for name in names {
            match table
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&name))
            {
                Some(position) => positions.push(position),
                None => return Err(Error::Sql(format!("no such column: {name}"))),
            }
        }
        Ok(Some(positions))
    }

    /// True if the token with the index `index` is the keyword.
    fn keyword_at_index(&self, index: usize, word: &str) -> bool {
        matches!(&self.tokens[index].token, Token::Word(w) if w.eq_ignore_ascii_case(word))
    }
}
