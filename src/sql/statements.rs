//! The parsers of `SELECT`, `INSERT`, `DELETE` and `UPDATE`.

use super::ast::{
    CommonTable, Compound, ConflictAction, Delete, Expr, FromClause, Insert, InsertSource, Join,
    JoinKind, OrderTerm, Query, ResultColumn, SchemaName, Select, SetOp, Statement, TableRef,
    Update, Upsert, UpsertAction, With, SUBQUERY_NAME,
};
use super::parser::{unsupported, Parser};
use super::token::Token;
use crate::error::{Error, Result};
use std::rc::Rc;

/// The words that end a table in `FROM` and are not another name for it.
/// The reserved words are not in this list: they are never a name.
const ALIAS_STOP: [&str; 19] = [
    "WHERE",
    "ORDER",
    "LIMIT",
    "GROUP",
    "HAVING",
    "WINDOW",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "CROSS",
    "NATURAL",
    "ON",
    "USING",
    "OFFSET",
];

impl Parser<'_> {
    /// A query: an optional `WITH`, then one `SELECT` or `VALUES`, or a
    /// compound of them with one `ORDER BY` and one `LIMIT` for the whole
    /// result. The next token is `WITH`, `SELECT` or `VALUES`.
    pub(super) fn query(&mut self) -> Result<Query> {
        self.nested(Self::query_from_with)
    }

    fn query_from_with(&mut self) -> Result<Query> {
        let with = match self.keyword("WITH") {
            true => Some(self.with_clause()?),
            false => None,
        };
        self.query_after(with)
    }

    /// A query after its `WITH` clause, if any.
    pub(super) fn query_after(&mut self, with: Option<Rc<With>>) -> Result<Query> {
        let (mut parts, mut values) = self.query_part()?;
        let first = parts.remove(0);
        let mut rest: Vec<(SetOp, Select)> = parts
            .into_iter()
            .map(|row| (SetOp::UnionAll, row))
            .collect();
        loop {
            let op = if self.keyword("UNION") {
                match self.keyword("ALL") {
                    true => SetOp::UnionAll,
                    false => SetOp::Union,
                }
            } else if self.keyword("INTERSECT") {
                SetOp::Intersect
            } else if self.keyword("EXCEPT") {
                SetOp::Except
            } else {
                break;
            };
            let (mut part, is_values) = self.query_part()?;
            values = is_values;
            // A `VALUES` with more than one row is one operand: its rows
            // are a subquery.
            let select = match part.len() {
                1 => part.remove(0),
                _ => wrap(Query::Compound(Box::new(compound(part)))),
            };
            rest.push((op, select));
        }
        // The reference version refuses `ORDER BY` and `LIMIT` after `VALUES`.
        if values && self.at_any_keyword(&["ORDER", "LIMIT"]) {
            return Err(self.syntax_error());
        }
        let (order_by, limit, offset) = self.select_tail()?;
        if rest.is_empty() {
            return Ok(Query::Select(Box::new(Select {
                with,
                order_by,
                limit,
                offset,
                ..first
            })));
        }
        Ok(Query::Compound(Box::new(Compound {
            with,
            first,
            rest,
            order_by,
            limit,
            offset,
        })))
    }

    /// A query in a place that takes one `SELECT`: a subquery, a view body
    /// or the `SELECT` of `INSERT ... SELECT`. A compound is a select of all
    /// columns of a common table that is the compound.
    pub(super) fn subquery(&mut self) -> Result<Select> {
        Ok(wrap(self.query()?))
    }

    /// One operand of a compound: a `SELECT` up to its end, or the rows of
    /// `VALUES`, one select for each row. The flag is true for `VALUES`.
    fn query_part(&mut self) -> Result<(Vec<Select>, bool)> {
        if self.keyword("SELECT") {
            return Ok((vec![self.select_core()?], false));
        }
        self.expect_keyword("VALUES")?;
        let mut rows: Vec<Select> = Vec::new();
        loop {
            self.expect_symbol("(")?;
            let mut columns = Vec::new();
            loop {
                let start = self.at;
                let expr = self.expr()?;
                let text =
                    self.sql[self.tokens[start].start..self.tokens[self.at - 1].end].to_string();
                let alias = Some(format!("column{}", columns.len() + 1));
                columns.push(ResultColumn::Expr { expr, alias, text });
                if !self.symbol(",") {
                    break;
                }
            }
            self.expect_symbol(")")?;
            if rows
                .first()
                .is_some_and(|row| row.columns.len() != columns.len())
            {
                let message = "all VALUES must have the same number of terms";
                return Err(Error::Sql(message.to_string()));
            }
            rows.push(Select {
                columns,
                ..Select::default()
            });
            if !self.symbol(",") {
                return Ok((rows, true));
            }
        }
    }

    /// `[RECURSIVE] name [(columns)] AS [[NOT] MATERIALIZED] (query), ...`
    /// after the word `WITH`.
    pub(super) fn with_clause(&mut self) -> Result<Rc<With>> {
        let recursive = self.keyword("RECURSIVE");
        let mut tables: Vec<CommonTable> = Vec::new();
        loop {
            let name = self.name()?;
            let mut columns = Vec::new();
            if self.symbol("(") {
                columns.push(self.name()?);
                while self.symbol(",") {
                    columns.push(self.name()?);
                }
                self.expect_symbol(")")?;
            }
            self.expect_keyword("AS")?;
            if self.keyword("NOT") {
                self.expect_keyword("MATERIALIZED")?;
            } else {
                let _ = self.keyword("MATERIALIZED");
            }
            self.expect_symbol("(")?;
            let query = self.query()?;
            self.expect_symbol(")")?;
            if tables.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                return Err(Error::Sql(format!("duplicate WITH table name: {name}")));
            }
            tables.push(CommonTable {
                name,
                columns,
                query,
                wrapper: false,
            });
            if !self.symbol(",") {
                return Ok(Rc::new(With { recursive, tables }));
            }
        }
    }

    /// One `SELECT` up to, not including, `ORDER BY` and `LIMIT`. Its
    /// `order_by`, `limit` and `offset` are empty: `select_tail` fills them
    /// for the statement.
    fn select_core(&mut self) -> Result<Select> {
        let distinct = self.keyword("DISTINCT");
        if !distinct {
            let _ = self.keyword("ALL");
        }
        let mut columns = vec![self.result_column()?];
        while self.symbol(",") {
            columns.push(self.result_column()?);
        }
        let from = match self.keyword("FROM") {
            true => Some(self.table_source()?),
            false => None,
        };
        let where_clause = self.where_clause()?;
        let mut group_by = Vec::new();
        if self.keyword("GROUP") {
            self.expect_keyword("BY")?;
            group_by.push(self.expr()?);
            while self.symbol(",") {
                group_by.push(self.expr()?);
            }
        }
        let having = match self.keyword("HAVING") {
            true => Some(self.expr()?),
            false => None,
        };
        self.reject(&["WINDOW"], "a window definition")?;
        Ok(Select {
            distinct,
            columns,
            from,
            where_clause,
            group_by,
            having,
            ..Select::default()
        })
    }

    /// `ORDER BY` and `LIMIT`, the end of a statement or of a compound.
    fn select_tail(&mut self) -> Result<(Vec<OrderTerm>, Option<i64>, i64)> {
        let mut order_by = Vec::new();
        if self.keyword("ORDER") {
            self.expect_keyword("BY")?;
            order_by.push(self.order_term()?);
            while self.symbol(",") {
                order_by.push(self.order_term()?);
            }
        }
        let (limit, offset) = self.limit()?;
        Ok((order_by, limit, offset))
    }

    fn result_column(&mut self) -> Result<ResultColumn> {
        if self.symbol("*") {
            return Ok(ResultColumn::Star);
        }
        let start = self.at;
        let expr = self.expr()?;
        let text = self.sql[self.tokens[start].start..self.tokens[self.at - 1].end].to_string();
        let alias = match self.keyword("AS") || self.at_name() {
            true => Some(self.name()?),
            false => None,
        };
        Ok(ResultColumn::Expr { expr, alias, text })
    }

    /// The tables of `FROM`: the first table, then the joins after it.
    fn table_source(&mut self) -> Result<FromClause> {
        let first = self.table_ref()?;
        let mut joins = Vec::new();
        loop {
            if self.symbol(",") {
                let table = self.table_ref()?;
                joins.push(Join {
                    kind: JoinKind::Inner,
                    table,
                    on: None,
                });
            } else if self.at_keyword("NATURAL") {
                return Err(unsupported("NATURAL joins"));
            } else if self.keyword("INNER") || self.keyword("CROSS") {
                self.expect_keyword("JOIN")?;
                joins.push(self.inner_join()?);
            } else if self.keyword("JOIN") {
                joins.push(self.inner_join()?);
            } else if self.keyword("LEFT") {
                let _ = self.keyword("OUTER");
                self.expect_keyword("JOIN")?;
                let table = self.table_ref()?;
                let on = self.optional_on()?.ok_or_else(|| self.syntax_error())?;
                joins.push(Join {
                    kind: JoinKind::Left,
                    table,
                    on: Some(on),
                });
            } else if self.at_any_keyword(&["RIGHT", "FULL"]) {
                let kind = match self.keyword("RIGHT") {
                    true => JoinKind::Right,
                    false => {
                        self.advance(1);
                        JoinKind::Full
                    }
                };
                let _ = self.keyword("OUTER");
                self.expect_keyword("JOIN")?;
                let table = self.table_ref()?;
                let on = self.optional_on()?;
                joins.push(Join { kind, table, on });
            } else {
                return Ok(FromClause { first, joins });
            }
        }
    }

    /// The table and the optional `ON` of an inner join.
    fn inner_join(&mut self) -> Result<Join> {
        let table = self.table_ref()?;
        let on = self.optional_on()?;
        Ok(Join {
            kind: JoinKind::Inner,
            table,
            on,
        })
    }

    /// The `ON` of a join, when the SQL gives one. `USING` is not supported.
    fn optional_on(&mut self) -> Result<Option<Expr>> {
        self.reject(&["USING"], "JOIN ... USING")?;
        match self.keyword("ON") {
            true => Ok(Some(self.expr()?)),
            false => Ok(None),
        }
    }

    /// A table with its other name: `t`, `t AS x` or `t x`.
    fn table_ref(&mut self) -> Result<TableRef> {
        let (schema, name, subquery) = if self.at_symbol("(") {
            self.advance(1);
            // A join in the parentheses is not yet supported.
            if !self.at_any_keyword(&["SELECT", "WITH", "VALUES"]) {
                return Err(unsupported("a subquery in FROM"));
            }
            let select = self.subquery()?;
            self.expect_symbol(")")?;
            (
                SchemaName::Unspecified,
                SUBQUERY_NAME.to_string(),
                Some(Box::new(select)),
            )
        } else {
            let (schema, name) = self.table_name()?;
            (schema, name, None)
        };
        // `AS` makes the name required; without it, a name that is not a word
        // of the table's end is another name.
        let has_alias = self.keyword("AS") || (self.at_name() && !self.at_any_keyword(&ALIAS_STOP));
        let alias = match has_alias {
            true => Some(self.name()?),
            false => None,
        };
        Ok(TableRef {
            schema,
            name,
            alias,
            subquery,
        })
    }

    fn where_clause(&mut self) -> Result<Option<Expr>> {
        match self.keyword("WHERE") {
            true => Ok(Some(self.expr()?)),
            false => Ok(None),
        }
    }

    fn order_term(&mut self) -> Result<OrderTerm> {
        let expr = self.expr()?;
        let descending = self.keyword("DESC");
        let _ = self.keyword("ASC");
        self.reject(&["NULLS"], "NULLS FIRST and NULLS LAST")?;
        Ok(OrderTerm { expr, descending })
    }

    /// `LIMIT n`, `LIMIT n OFFSET m` and `LIMIT m, n`.
    fn limit(&mut self) -> Result<(Option<i64>, i64)> {
        if !self.keyword("LIMIT") {
            return Ok((None, 0));
        }
        let first = self.integer()?;
        if self.keyword("OFFSET") {
            return Ok((Some(first), self.integer()?));
        }
        if self.symbol(",") {
            return Ok((Some(self.integer()?), first));
        }
        Ok((Some(first), 0))
    }

    /// The `INSERT` after the keyword: an optional `OR <action>`, then the rest.
    pub(super) fn insert(&mut self) -> Result<Insert> {
        let conflict = match self.keyword("OR") {
            true => Some(self.conflict_action()?),
            false => None,
        };
        self.insert_with(conflict)
    }

    /// The conflict action that follows `OR` in an `INSERT`.
    pub(super) fn conflict_action(&mut self) -> Result<ConflictAction> {
        let actions = [
            ("ABORT", ConflictAction::Abort),
            ("FAIL", ConflictAction::Fail),
            ("IGNORE", ConflictAction::Ignore),
            ("REPLACE", ConflictAction::Replace),
            ("ROLLBACK", ConflictAction::Rollback),
        ];
        for (word, action) in actions {
            if self.keyword(word) {
                return Ok(action);
            }
        }
        Err(self.syntax_error())
    }

    /// The `INTO` part of an `INSERT` with the `OR` clause `conflict`, or
    /// `None` when the statement has no `OR` clause. `REPLACE INTO` starts
    /// here with `Some(ConflictAction::Replace)`.
    pub(super) fn insert_with(&mut self, conflict: Option<ConflictAction>) -> Result<Insert> {
        self.expect_keyword("INTO")?;
        let (schema, table) = self.table_name()?;
        let mut columns = None;
        if self.symbol("(") {
            let mut names = vec![self.name()?];
            while self.symbol(",") {
                names.push(self.name()?);
            }
            self.expect_symbol(")")?;
            columns = Some(names);
        }
        if self.keyword("DEFAULT") {
            self.expect_keyword("VALUES")?;
            let returning = self.returning()?;
            return Ok(Insert {
                schema,
                table,
                columns: Some(Vec::new()),
                source: InsertSource::Values(vec![Vec::new()]),
                conflict,
                upserts: Vec::new(),
                returning,
            });
        }
        if self.at_any_keyword(&["SELECT", "WITH"]) {
            let query = self.query()?;
            let ends_with_from = ends_with_from(&query);
            let select = wrap(query);
            let (upserts, do_at) = self.upserts(schema, &table)?;
            if let (true, Some(at)) = (ends_with_from, do_at) {
                // As in SQLite: after `FROM s`, `ON CONFLICT` is a join condition.
                let text = self.token_text(at);
                return Err(Error::Syntax(format!("near \"{text}\": syntax error")));
            }
            let returning = self.returning()?;
            return Ok(Insert {
                schema,
                table,
                columns,
                source: InsertSource::Select(Box::new(select)),
                conflict,
                upserts,
                returning,
            });
        }
        self.expect_keyword("VALUES")?;
        let mut rows = Vec::new();
        loop {
            self.expect_symbol("(")?;
            let mut row = vec![self.expr()?];
            while self.symbol(",") {
                row.push(self.expr()?);
            }
            self.expect_symbol(")")?;
            rows.push(row);
            if !self.symbol(",") {
                let (upserts, _) = self.upserts(schema, &table)?;
                let returning = self.returning()?;
                return Ok(Insert {
                    schema,
                    table,
                    columns,
                    source: InsertSource::Values(rows),
                    conflict,
                    upserts,
                    returning,
                });
            }
        }
    }

    /// The `ON CONFLICT` clauses of an `INSERT` into `table` of `schema`, and
    /// the token position of the `DO` of the first clause (`None` with no
    /// clause).
    fn upserts(&mut self, schema: SchemaName, table: &str) -> Result<(Vec<Upsert>, Option<usize>)> {
        let mut upserts = Vec::new();
        let mut first_do = None;
        while self.keyword("ON") {
            self.expect_keyword("CONFLICT")?;
            let (target, target_where) = match self.symbol("(") {
                true => {
                    let mut names = vec![self.upsert_term(schema, table)?];
                    while self.symbol(",") {
                        names.push(self.upsert_term(schema, table)?);
                    }
                    self.expect_symbol(")")?;
                    (Some(names), self.where_clause()?)
                }
                false => (None, None),
            };
            let do_at = self.at;
            self.expect_keyword("DO")?;
            first_do = first_do.or(Some(do_at));
            let action = if self.keyword("NOTHING") {
                UpsertAction::Nothing
            } else {
                self.expect_keyword("UPDATE")?;
                self.expect_keyword("SET")?;
                let mut assignments = Vec::new();
                loop {
                    let column = self.name()?;
                    self.expect_symbol("=")?;
                    assignments.push((column, self.expr()?));
                    if !self.symbol(",") {
                        break;
                    }
                }
                let where_clause = self.where_clause()?;
                UpsertAction::Update {
                    assignments,
                    where_clause,
                }
            };
            // A clause without a target must be the last clause.
            if target.is_none() && self.at_keyword("ON") {
                return Err(self.syntax_error());
            }
            upserts.push(Upsert {
                target,
                target_where,
                action,
            });
        }
        Ok((upserts, first_do))
    }

    /// One term of an `ON CONFLICT` target: a column name, with the table
    /// name `table` (and the name of its schema `schema`) or none, and an
    /// optional `ASC` or `DESC`.
    fn upsert_term(&mut self, schema: SchemaName, table: &str) -> Result<String> {
        let (qualifier, name) = match self.expr()? {
            Expr::Column { table, name } => (table, name),
            _ => return Err(unsupported("an expression in an ON CONFLICT target")),
        };
        // `<schema>.<table>.<column>`: the expression ends after two names.
        let (schema_name, qualifier, name) = match qualifier {
            Some(first) if self.symbol(".") => (Some(first), Some(name), self.name()?),
            qualifier => (None, qualifier, name),
        };
        let schema_matches = schema_name.as_deref().is_none_or(|word| match schema {
            SchemaName::Temp => word.eq_ignore_ascii_case("temp"),
            SchemaName::Main | SchemaName::Unspecified => word.eq_ignore_ascii_case("main"),
        });
        if let Some(qualifier) = &qualifier {
            if !schema_matches || !qualifier.eq_ignore_ascii_case(table) {
                let prefix = schema_name.map_or(String::new(), |word| format!("{word}."));
                let message = format!("no such column: {prefix}{qualifier}.{name}");
                return Err(Error::Sql(message));
            }
        }
        if !self.keyword("ASC") {
            self.keyword("DESC");
        }
        Ok(name)
    }

    pub(super) fn delete(&mut self) -> Result<Delete> {
        self.expect_keyword("FROM")?;
        let (schema, table) = self.table_name()?;
        let where_clause = self.where_clause()?;
        let returning = self.returning()?;
        Ok(Delete {
            schema,
            table,
            where_clause,
            returning,
        })
    }

    /// The `RETURNING` list, when the keyword `RETURNING` comes next.
    fn returning(&mut self) -> Result<Option<Vec<ResultColumn>>> {
        if !self.keyword("RETURNING") {
            return Ok(None);
        }
        let mut items = vec![self.returning_column()?];
        while self.symbol(",") {
            items.push(self.returning_column()?);
        }
        Ok(Some(items))
    }

    /// One item of a `RETURNING` list. `TABLE.*` is not allowed there.
    fn returning_column(&mut self) -> Result<ResultColumn> {
        let token = |ahead: usize| self.tokens.get(self.at + ahead).map(|t| &t.token);
        let qualified_star = self.at_name()
            && token(1) == Some(&Token::Symbol("."))
            && token(2) == Some(&Token::Symbol("*"));
        if qualified_star {
            let message = "RETURNING may not use \"TABLE.*\" wildcards";
            return Err(Error::Sql(message.to_string()));
        }
        // Before the expression: the parser rejects an unknown function
        // name such as `row_number` first.
        if let Some(name) = self.window_call_name() {
            return Err(Error::Sql(format!("misuse of window function {name}()")));
        }
        self.result_column()
    }

    /// The name of the first `f(...) OVER (` in this item. The scan stops at
    /// a `,` or `;` outside brackets, which ends the item.
    fn window_call_name(&self) -> Option<String> {
        let mut depth = 0usize;
        for index in self.at..self.tokens.len() {
            match &self.tokens[index].token {
                Token::Symbol("(") => depth += 1,
                Token::Symbol(")") => depth = depth.saturating_sub(1),
                Token::Symbol("," | ";") if depth == 0 => return None,
                Token::Word(word) if index > self.at && word.eq_ignore_ascii_case("OVER") => {
                    let opens = self.tokens.get(index + 1).map(|t| &t.token);
                    if opens == Some(&Token::Symbol("(")) {
                        return self.call_name(index - 1);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The name of the call whose closing `)` is the token `close`: walks
    /// back over the nested brackets to the `(` and reads the word before it.
    fn call_name(&self, close: usize) -> Option<String> {
        if self.tokens.get(close)?.token != Token::Symbol(")") {
            return None;
        }
        let mut depth = 0usize;
        let mut index = close;
        loop {
            match self.tokens.get(index)?.token {
                Token::Symbol(")") => depth += 1,
                Token::Symbol("(") => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index = index.checked_sub(1)?;
        }
        match &self.tokens.get(index.checked_sub(1)?)?.token {
            Token::Word(name) | Token::Quoted(name) => Some(name.clone()),
            _ => None,
        }
    }

    pub(super) fn update(&mut self) -> Result<Update> {
        let conflict = match self.keyword("OR") {
            true => Some(self.conflict_action()?),
            false => None,
        };
        let (schema, table) = self.table_name()?;
        self.expect_keyword("SET")?;
        let mut assignments = Vec::new();
        loop {
            let column = self.name()?;
            self.expect_symbol("=")?;
            assignments.push((column, self.expr()?));
            if !self.symbol(",") {
                break;
            }
        }
        let where_clause = self.where_clause()?;
        let returning = self.returning()?;
        Ok(Update {
            schema,
            table,
            assignments,
            where_clause,
            conflict,
            returning,
        })
    }

    /// `PRAGMA name`, `PRAGMA name = value` or `PRAGMA name(value)`. The
    /// name keeps its case; the executor compares it without case.
    pub(super) fn pragma(&mut self) -> Result<Statement> {
        let name = self.name()?;
        let value = if self.symbol("=") {
            Some(self.pragma_value()?)
        } else if self.symbol("(") {
            let value = self.pragma_value()?;
            self.expect_symbol(")")?;
            Some(value)
        } else {
            None
        };
        Ok(Statement::Pragma { name, value })
    }

    /// The value of a pragma: a word, a quoted name, a string, or a number.
    fn pragma_value(&mut self) -> Result<String> {
        let value = match self.peek() {
            Some(Token::Word(text) | Token::Quoted(text) | Token::Text(text)) => text.clone(),
            Some(Token::Integer(number)) => number.to_string(),
            Some(Token::Real(number)) => number.to_string(),
            _ => return Err(self.syntax_error()),
        };
        self.advance(1);
        Ok(value)
    }
}

/// A compound of `selects` joined with `UNION ALL`: the rows of `VALUES`.
/// `selects` has two or more.
fn compound(mut selects: Vec<Select>) -> Compound {
    let first = selects.remove(0);
    Compound {
        with: None,
        first,
        rest: selects.into_iter().map(|s| (SetOp::UnionAll, s)).collect(),
        order_by: Vec::new(),
        limit: None,
        offset: 0,
    }
}

/// Whether the last select of `query` ends with its `FROM` clause: it has
/// a `FROM` whose last table has no `ON` condition, and no `WHERE`,
/// `GROUP BY`, `HAVING`, `ORDER BY` or `LIMIT`. Then SQLite reads an `ON`
/// after it as a join condition.
fn ends_with_from(query: &Query) -> bool {
    let (last, order_by, limit) = match query {
        Query::Select(select) => (select.as_ref(), &select.order_by, select.limit),
        Query::Compound(compound) => {
            let last = compound.rest.last().map_or(&compound.first, |(_, s)| s);
            (last, &compound.order_by, compound.limit)
        }
    };
    last.from
        .as_ref()
        .is_some_and(|from| from.joins.last().is_none_or(|join| join.on.is_none()))
        && last.where_clause.is_none()
        && last.group_by.is_empty()
        && last.having.is_none()
        && order_by.is_empty()
        && limit.is_none()
}

/// `query` as one select. A compound becomes `SELECT *` from a common table
/// whose query is the compound. The table has the name `SUBQUERY_NAME`,
/// which the SQL cannot give without quotes.
fn wrap(query: Query) -> Select {
    let compound = match query {
        Query::Select(select) => return *select,
        compound => compound,
    };
    let table = CommonTable {
        name: SUBQUERY_NAME.to_string(),
        columns: Vec::new(),
        query: compound,
        wrapper: true,
    };
    Select {
        with: Some(Rc::new(With {
            recursive: false,
            tables: vec![table],
        })),
        columns: vec![ResultColumn::Star],
        from: Some(FromClause {
            first: TableRef {
                schema: SchemaName::Unspecified,
                name: SUBQUERY_NAME.to_string(),
                alias: None,
                subquery: None,
            },
            joins: Vec::new(),
        }),
        ..Select::default()
    }
}
