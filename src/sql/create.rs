//! The parser of `CREATE TABLE`.
//!
//! It reads the statements that SQLite keeps in the schema table, so it
//! accepts the full syntax of the column and table constraints. A part that
//! rsqlite cannot do goes to the lists of limits of the table.

use super::ast::{ColumnDef, ColumnDefault, CreateTable, Expr};
use super::parser::{unsupported, Parser};
use super::token::Token;
use crate::error::Result;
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
const OTHER_OBJECTS: [&str; 7] = [
    "INDEX",
    "UNIQUE",
    "VIEW",
    "TRIGGER",
    "VIRTUAL",
    "TEMP",
    "TEMPORARY",
];
const NOT_ROWID: &str = "a PRIMARY KEY that is not the rowid";

impl Parser<'_> {
    /// The statement after the keyword `CREATE`.
    pub(super) fn create_table(&mut self) -> Result<CreateTable> {
        if self.at_any_keyword(&OTHER_OBJECTS) {
            let word = self.token_text(self.at).to_ascii_uppercase();
            return Err(unsupported(&format!("the statement CREATE {word}")));
        }
        self.expect_keyword("TABLE")?;
        let if_not_exists = self.keyword("IF");
        if if_not_exists {
            self.expect_keyword("NOT")?;
            self.expect_keyword("EXISTS")?;
        }
        let name_at = self.at;
        let mut table = CreateTable {
            name: self.table_name()?,
            if_not_exists,
            columns: Vec::new(),
            rowid_alias: None,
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

    fn column_def(&mut self, table: &mut CreateTable) -> Result<()> {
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
            default: ColumnDefault::Value(Value::Null),
        };
        loop {
            if self.keyword("CONSTRAINT") {
                self.name()?;
            } else if self.keyword("PRIMARY") {
                self.expect_keyword("KEY")?;
                let descending = self.keyword("DESC");
                let _ = self.keyword("ASC");
                self.conflict_clause(table)?;
                if self.keyword("AUTOINCREMENT") {
                    table.write_limits.push("AUTOINCREMENT".to_string());
                }
                match is_integer && !descending {
                    true => table.rowid_alias = Some(table.columns.len()),
                    false => table.write_limits.push(NOT_ROWID.to_string()),
                }
            } else if self.keyword("NOT") {
                self.expect_keyword("NULL")?;
                self.conflict_clause(table)?;
                column.not_null = true;
            } else if self.keyword("NULL") {
                self.conflict_clause(table)?;
            } else if self.keyword("UNIQUE") {
                self.conflict_clause(table)?;
                table.write_limits.push("a UNIQUE constraint".to_string());
            } else if self.keyword("CHECK") {
                self.skip_brackets()?;
                table.write_limits.push("a CHECK constraint".to_string());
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
            self.skip_brackets()?;
            return Ok(ColumnDefault::Expression);
        }
        match self.unary()? {
            Expr::Literal(value) => Ok(ColumnDefault::Value(value)),
            // SQLite reads a name in this place as a string.
            Expr::Column { table: None, name } => Ok(ColumnDefault::Value(Value::Text(name))),
            _ => Err(self.syntax_error()),
        }
    }

    /// `ON CONFLICT <action>` after a constraint.
    fn conflict_clause(&mut self, table: &mut CreateTable) -> Result<()> {
        if self.keyword("ON") {
            self.expect_keyword("CONFLICT")?;
            self.name()?;
            table.write_limits.push("an ON CONFLICT clause".to_string());
        }
        Ok(())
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
        if self.keyword("CONSTRAINT") {
            self.name()?;
        }
        if self.keyword("PRIMARY") {
            self.expect_keyword("KEY")?;
            let open = self.at;
            self.skip_brackets()?;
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
            self.conflict_clause(table)?;
            match column {
                Some(_) => table.rowid_alias = column,
                None => table.write_limits.push(NOT_ROWID.to_string()),
            }
        } else if self.keyword("UNIQUE") {
            self.skip_brackets()?;
            self.conflict_clause(table)?;
            table.write_limits.push("a UNIQUE constraint".to_string());
        } else if self.keyword("CHECK") {
            self.skip_brackets()?;
            table.write_limits.push("a CHECK constraint".to_string());
        } else {
            self.expect_keyword("FOREIGN")?;
            self.expect_keyword("KEY")?;
            self.skip_brackets()?;
            self.expect_keyword("REFERENCES")?;
            self.foreign_key_clause()?;
        }
        Ok(())
    }

    /// True if the token with the index `index` is the keyword.
    fn keyword_at_index(&self, index: usize, word: &str) -> bool {
        matches!(&self.tokens[index].token, Token::Word(w) if w.eq_ignore_ascii_case(word))
    }
}
