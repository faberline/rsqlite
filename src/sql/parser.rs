//! The parser of statements: tokens into a syntax tree.

use super::ast::{ConflictAction, SchemaName, Statement};
use super::token::{tokenize_statement, Spanned, Token};
use crate::error::{Error, Result};
use crate::value::Value;

/// The words that cannot be a name without quote marks.
const RESERVED: [&str; 58] = [
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "AUTOINCREMENT",
    "BETWEEN",
    "CASE",
    "CHECK",
    "COLLATE",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "DEFAULT",
    "DEFERRABLE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOREIGN",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LIMIT",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "PRIMARY",
    "REFERENCES",
    "RETURNING",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
];

/// The statements that SQLite has and rsqlite does not.
const OTHER_STATEMENTS: [&str; 9] = [
    "ANALYZE",
    "ATTACH",
    "DETACH",
    "DROP",
    "EXPLAIN",
    "REINDEX",
    "RELEASE",
    "REPLACE",
    "SAVEPOINT",
];

/// The most levels of expressions and queries, one in the other. A deeper
/// statement gives the error "Recursion limit", as the reference does at a
/// depth that changes with the statement. The limit keeps the stack of the
/// parser and of the executor small.
pub(super) const MAX_NESTING: usize = 100;

/// The largest height of the tree of one expression. The reference has
/// the same error at the height 1000.
pub(super) const MAX_HEIGHT: usize = 500;

pub(super) fn unsupported(feature: &str) -> Error {
    Error::Unsupported(feature.to_string())
}

pub(super) fn is_reserved(word: &str) -> bool {
    RESERVED.iter().any(|r| word.eq_ignore_ascii_case(r))
}

/// The parser of one statement.
pub(super) struct Parser<'a> {
    pub(super) sql: &'a str,
    pub(super) tokens: Vec<Spanned>,
    pub(super) at: usize,
    /// The values of the bound parameters. `None` where a parameter is not
    /// allowed, as in `CREATE TABLE`.
    pub(super) params: Option<&'a [Value]>,
    /// The largest parameter number so far.
    pub(super) next_number: usize,
    /// The names of the parameters so far, with their numbers.
    pub(super) names: Vec<(String, usize)>,
    /// The statement names the temp database.
    pub(super) temp: bool,
    /// The count of expressions and queries that the parser is in.
    pub(super) nesting: usize,
    /// The height of the expression that the parser made last.
    pub(super) height: usize,
    /// The largest height of an expression since the last `open`.
    pub(super) tallest: usize,
    /// The parser reads the `WHEN` or the body of a trigger: `RAISE` is allowed.
    pub(super) in_trigger: bool,
    /// The token after the last integer that a sign or a parameter made.
    pub(super) not_folded_end: usize,
}

impl Parser<'_> {
    pub(super) fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|t| &t.token)
    }

    /// Go `count` tokens forward, and not past the end.
    pub(super) fn advance(&mut self, count: usize) {
        self.at = (self.at + count).min(self.tokens.len());
    }

    /// True if the token `ahead` tokens after the next one is the keyword.
    pub(super) fn keyword_at(&self, ahead: usize, word: &str) -> bool {
        let token = self.tokens.get(self.at + ahead).map(|t| &t.token);
        matches!(token, Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    pub(super) fn at_keyword(&self, word: &str) -> bool {
        self.keyword_at(0, word)
    }

    pub(super) fn at_any_keyword(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.at_keyword(word))
    }

    /// Take the keyword if it is the next token.
    pub(super) fn keyword(&mut self, word: &str) -> bool {
        let hit = self.at_keyword(word);
        self.advance(usize::from(hit));
        hit
    }

    pub(super) fn at_symbol(&self, symbol: &str) -> bool {
        matches!(self.peek(), Some(Token::Symbol(s)) if *s == symbol)
    }

    /// Take the symbol if it is the next token.
    pub(super) fn symbol(&mut self, symbol: &str) -> bool {
        let hit = self.at_symbol(symbol);
        self.advance(usize::from(hit));
        hit
    }

    /// The SQL text of the token with the index `index`.
    pub(super) fn token_text(&self, index: usize) -> &str {
        let token = &self.tokens[index];
        &self.sql[token.start..token.end]
    }

    /// Run `parse` one level deeper. Each expression and each query is a
    /// level.
    pub(super) fn nested<T>(&mut self, parse: fn(&mut Self) -> Result<T>) -> Result<T> {
        if self.nesting == MAX_NESTING {
            return Err(Error::Syntax("Recursion limit".to_string()));
        }
        self.nesting += 1;
        let parsed = parse(self);
        self.nesting -= 1;
        parsed
    }

    /// Start a node of an expression that has a child of the height
    /// `child`, or 0 for no child. Gives the value for `close`.
    pub(super) fn open(&mut self, child: usize) -> usize {
        std::mem::replace(&mut self.tallest, child)
    }

    /// End the node that `open` started: its height is one more than its
    /// tallest child, where a child is each expression since the `open`.
    pub(super) fn close(&mut self, outer: usize) -> Result<()> {
        self.height = self.tallest + 1;
        self.tallest = outer.max(self.height);
        if self.height > MAX_HEIGHT {
            let message = format!("Expression tree is too large (maximum depth {MAX_HEIGHT})");
            return Err(Error::Syntax(message));
        }
        Ok(())
    }

    /// The error for the next token, with the words of SQLite.
    pub(super) fn syntax_error(&self) -> Error {
        if self.at < self.tokens.len() {
            let text = self.token_text(self.at);
            return Error::Syntax(format!("near \"{text}\": syntax error"));
        }
        Error::Syntax("incomplete input".to_string())
    }

    pub(super) fn expect_keyword(&mut self, word: &str) -> Result<()> {
        if self.keyword(word) {
            return Ok(());
        }
        Err(self.syntax_error())
    }

    pub(super) fn expect_symbol(&mut self, symbol: &str) -> Result<()> {
        if self.symbol(symbol) {
            return Ok(());
        }
        Err(self.syntax_error())
    }

    /// The error "unsupported" if the next token is one of the keywords.
    pub(super) fn reject(&self, words: &[&str], feature: &str) -> Result<()> {
        if self.at_any_keyword(words) {
            return Err(unsupported(feature));
        }
        Ok(())
    }

    /// True if the next token can be a name.
    pub(super) fn at_name(&self) -> bool {
        match self.peek() {
            Some(Token::Word(w)) => !is_reserved(w),
            Some(Token::Quoted(_)) => true,
            _ => false,
        }
    }

    /// Take a name: a word that is not reserved, or a quoted name.
    pub(super) fn name(&mut self) -> Result<String> {
        let name = match self.peek() {
            Some(Token::Word(word)) if !is_reserved(word) => word.clone(),
            Some(Token::Quoted(name)) => name.clone(),
            _ => return Err(self.syntax_error()),
        };
        self.advance(1);
        Ok(name)
    }

    /// Take the name of a table with its optional schema name: `main`,
    /// `temp` or `temporary` (not case sensitive). Any other schema name is
    /// an error.
    pub(super) fn table_name(&mut self) -> Result<(SchemaName, String)> {
        self.schema_table_name(false)
    }

    /// Take the name of a table with its optional schema name. `creating`
    /// is true for `CREATE TABLE`, which reports an unknown schema name as
    /// `unknown database`; other statements report `no such table`.
    pub(super) fn schema_table_name(&mut self, creating: bool) -> Result<(SchemaName, String)> {
        let name = self.name()?;
        if !self.symbol(".") {
            return Ok((SchemaName::Unspecified, name));
        }
        match name.to_ascii_lowercase().as_str() {
            "main" => Ok((SchemaName::Main, self.name()?)),
            "temp" | "temporary" => {
                self.temp = true;
                Ok((SchemaName::Temp, self.name()?))
            }
            _ => {
                let table = self.name()?;
                if creating {
                    Err(Error::Sql(format!("unknown database {name}")))
                } else {
                    Err(Error::Sql(format!("no such table: {name}.{table}")))
                }
            }
        }
    }

    fn statement(&mut self) -> Result<Statement> {
        if self.at_any_keyword(&["SELECT", "VALUES"]) {
            return self.query_after(None).map(Statement::from);
        }
        if self.keyword("WITH") {
            let with = self.with_clause()?;
            if self.at_any_keyword(&["INSERT", "UPDATE", "DELETE", "REPLACE"]) {
                return Err(unsupported("WITH before INSERT, UPDATE or DELETE"));
            }
            return self.query_after(Some(with)).map(Statement::from);
        }
        if self.keyword("CREATE") {
            self.params = None;
            if self.at_keyword("VIEW") {
                return self.create_view().map(Statement::CreateView);
            }
            if self.at_keyword("TRIGGER") {
                return self.create_trigger().map(Statement::CreateTrigger);
            }
            if self.at_any_keyword(&["INDEX", "UNIQUE"]) {
                return self.create_index().map(Statement::CreateIndex);
            }
            return self.create_table().map(Statement::CreateTable);
        }
        if self.keyword("REPLACE") {
            return self
                .insert_with(Some(ConflictAction::Replace))
                .map(Statement::Insert);
        }
        if self.keyword("INSERT") {
            return self.insert().map(Statement::Insert);
        }
        if self.keyword("DELETE") {
            return self.delete().map(Statement::Delete);
        }
        if self.keyword("UPDATE") {
            return self.update().map(Statement::Update);
        }
        if self.keyword("BEGIN") {
            let _ = self.keyword("DEFERRED") || self.keyword("IMMEDIATE");
            let _ = self.keyword("EXCLUSIVE");
            let _ = self.keyword("TRANSACTION");
            return Ok(Statement::Begin);
        }
        if self.keyword("COMMIT") || self.keyword("END") {
            let _ = self.keyword("TRANSACTION");
            return Ok(Statement::Commit);
        }
        if self.keyword("ROLLBACK") {
            let _ = self.keyword("TRANSACTION");
            self.reject(&["TO"], "ROLLBACK TO a savepoint")?;
            return Ok(Statement::Rollback);
        }
        if self.keyword("PRAGMA") {
            return self.pragma();
        }
        if self.keyword("VACUUM") {
            self.reject(&["INTO"], "VACUUM INTO")?;
            if self.at_name() {
                return Err(unsupported("VACUUM with a schema name"));
            }
            return Ok(Statement::Vacuum);
        }
        if self.at_keyword("DROP") && self.keyword_at(1, "INDEX") {
            self.advance(2);
            return self.drop_index().map(Statement::DropIndex);
        }
        if self.at_keyword("DROP") && self.keyword_at(1, "TABLE") {
            self.advance(2);
            return self.drop_table().map(Statement::DropTable);
        }
        if self.at_keyword("DROP") && self.keyword_at(1, "VIEW") {
            self.advance(2);
            return self.drop_view().map(Statement::DropView);
        }
        if self.at_keyword("DROP") && self.keyword_at(1, "TRIGGER") {
            self.advance(2);
            return self.drop_trigger().map(Statement::DropTrigger);
        }
        if self.keyword("ALTER") {
            return self.alter_table().map(Statement::AlterTable);
        }
        if self.at_any_keyword(&OTHER_STATEMENTS) {
            let word = self.token_text(self.at).to_ascii_uppercase();
            return Err(unsupported(&format!("the statement {word}")));
        }
        Err(self.syntax_error())
    }
}

/// Parse the first statement of `sql` at or after the byte `from`. Returns
/// the statement and the byte after it. Returns `None` when only white space,
/// comments and `;` are left. A bound parameter is NULL.
pub fn parse_statement(sql: &str, from: usize) -> Result<Option<(Statement, usize)>> {
    parse_statement_with(sql, from, &[])
}

/// As [`parse_statement`], with the values `params` for the bound
/// parameters. Parameter number 1 is `params[0]`; a number with no value
/// is NULL.
pub fn parse_statement_with(
    sql: &str,
    from: usize,
    params: &[Value],
) -> Result<Option<(Statement, usize)>> {
    Ok(parse_statement_temp(sql, from, params)?.map(|(statement, next, _)| (statement, next)))
}

/// As [`parse_statement_with`], and the bool is true when the statement
/// names the temp database.
pub fn parse_statement_temp(
    sql: &str,
    mut from: usize,
    params: &[Value],
) -> Result<Option<(Statement, usize, bool)>> {
    loop {
        let (tokens, next) = tokenize_statement(sql, from)?;
        if tokens.is_empty() && next >= sql.len() {
            return Ok(None);
        }
        from = next;
        if tokens.is_empty() {
            continue;
        }
        let mut parser = Parser {
            sql,
            tokens,
            at: 0,
            params: Some(params),
            next_number: 0,
            names: Vec::new(),
            temp: false,
            nesting: 0,
            height: 0,
            tallest: 0,
            in_trigger: false,
            not_folded_end: usize::MAX,
        };
        let statement = parser.statement()?;
        if parser.peek().is_some() {
            return Err(parser.syntax_error());
        }
        return Ok(Some((statement, next, parser.temp)));
    }
}

/// Parse all statements of `sql`.
#[cfg(test)]
pub fn parse(sql: &str) -> Result<Vec<Statement>> {
    let mut statements = Vec::new();
    let mut from = 0;
    while let Some((statement, next)) = parse_statement(sql, from)? {
        statements.push(statement);
        from = next;
    }
    Ok(statements)
}
