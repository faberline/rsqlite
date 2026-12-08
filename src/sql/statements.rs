//! The parsers of `SELECT`, `INSERT`, `DELETE` and `UPDATE`.

use super::ast::{
    Compound, Delete, Expr, FromClause, Insert, InsertSource, Join, JoinKind, OrderTerm,
    ResultColumn, SchemaName, Select, SetOp, Statement, TableRef, Update, SUBQUERY_NAME,
};
use super::parser::{unsupported, Cte, Parser};
use super::token::Token;
use crate::error::{Error, Result};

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
    /// A statement that starts with `SELECT`: one select, or a compound of
    /// selects with one `ORDER BY` and one `LIMIT` for the whole result.
    pub(super) fn select_statement(&mut self) -> Result<Statement> {
        let first = self.select_core()?;
        let mut rest = Vec::new();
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
            self.expect_keyword("SELECT")?;
            rest.push((op, self.select_core()?));
        }
        let (order_by, limit, offset) = self.select_tail()?;
        if rest.is_empty() {
            return Ok(Statement::Select(Select {
                order_by,
                limit,
                offset,
                ..first
            }));
        }
        Ok(Statement::Compound(Compound {
            first,
            rest,
            order_by,
            limit,
            offset,
        }))
    }

    /// A `SELECT` that a view body or a view must not extend with `UNION`.
    /// The compound operators are refused here.
    /// The `WITH` clause, after the keyword `WITH` was taken. It pushes each
    /// CTE on `self.ctes`; the caller takes them away again.
    pub(super) fn with_clause(&mut self) -> Result<()> {
        if self.at_keyword("RECURSIVE") {
            return Err(unsupported("WITH RECURSIVE"));
        }
        let first = self.ctes.len();
        loop {
            let name = self.name()?;
            let mut names = Vec::new();
            if self.symbol("(") {
                loop {
                    names.push(self.name()?);
                    if !self.symbol(",") {
                        break;
                    }
                }
                self.expect_symbol(")")?;
            }
            self.expect_keyword("AS")?;
            self.reject(&["NOT", "MATERIALIZED"], "a MATERIALIZED hint")?;
            self.expect_symbol("(")?;
            if !self.keyword("SELECT") {
                return Err(unsupported("a subquery"));
            }
            self.defining.push(name.clone());
            let body = self.select();
            self.defining.pop();
            let mut select = body?;
            self.expect_symbol(")")?;
            if self.ctes[first..]
                .iter()
                .any(|cte| cte.name.eq_ignore_ascii_case(&name))
            {
                return Err(Error::Sql(format!("duplicate WITH table name: {name}")));
            }
            if !names.is_empty() {
                if select
                    .columns
                    .iter()
                    .any(|c| matches!(c, ResultColumn::Star))
                {
                    return Err(unsupported("a column list on a CTE with *"));
                }
                if select.columns.len() != names.len() {
                    return Err(Error::Sql(format!(
                        "table {name} has {} values for {} columns",
                        select.columns.len(),
                        names.len()
                    )));
                }
                for (column, alias) in select.columns.iter_mut().zip(names) {
                    if let ResultColumn::Expr { alias: slot, .. } = column {
                        *slot = Some(alias);
                    }
                }
            }
            // Pushed after the body: a CTE does not see itself.
            self.ctes.push(Cte { name, select });
            if !self.symbol(",") {
                return Ok(());
            }
        }
    }

    /// The statement after a `WITH` clause: `SELECT`, `INSERT`, `DELETE` or `UPDATE`.
    pub(super) fn with_body(&mut self) -> Result<Statement> {
        if self.keyword("SELECT") {
            return self.select_statement();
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
        Err(self.syntax_error())
    }

    /// The query in brackets, after the `(` was taken: a `SELECT`, or a
    /// `WITH` clause and a `SELECT`. The caller takes the `)`. Returns `None`
    /// when the brackets hold no query.
    pub(super) fn query_in_brackets(&mut self) -> Result<Option<Select>> {
        if self.keyword("SELECT") {
            return self.select().map(Some);
        }
        if self.keyword("WITH") {
            let mark = self.ctes.len();
            let result = self.with_clause().and_then(|()| {
                self.expect_keyword("SELECT")?;
                self.select()
            });
            self.ctes.truncate(mark);
            return result.map(Some);
        }
        Ok(None)
    }

    pub(super) fn select(&mut self) -> Result<Select> {
        let mut select = self.select_core()?;
        self.reject(&["UNION", "EXCEPT", "INTERSECT"], "a compound SELECT")?;
        let (order_by, limit, offset) = self.select_tail()?;
        select.order_by = order_by;
        select.limit = limit;
        select.offset = offset;
        Ok(select)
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
            order_by: Vec::new(),
            limit: None,
            offset: 0,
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
            } else if self.at_any_keyword(&["RIGHT", "FULL", "NATURAL"]) {
                return Err(unsupported("RIGHT, FULL and NATURAL joins"));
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
        let mut cte_name = None;
        let (schema, name, subquery) = if self.at_symbol("(") {
            self.advance(1);
            // `VALUES` and a join in the parentheses are not yet supported.
            let Some(select) = self.query_in_brackets()? else {
                return Err(unsupported("a subquery in FROM"));
            };
            self.expect_symbol(")")?;
            (
                SchemaName::Unspecified,
                SUBQUERY_NAME.to_string(),
                Some(Box::new(select)),
            )
        } else {
            let (schema, name) = self.table_name()?;
            if schema == SchemaName::Unspecified
                && self.defining.iter().any(|d| d.eq_ignore_ascii_case(&name))
            {
                return Err(Error::Sql(format!("circular reference: {name}")));
            }
            // A CTE name is a table of the statement, and it hides a table
            // or a view of the same name. A qualified name is never a CTE.
            let found = match schema {
                SchemaName::Unspecified => self
                    .ctes
                    .iter()
                    .rev()
                    .find(|cte| cte.name.eq_ignore_ascii_case(&name)),
                _ => None,
            };
            match found {
                Some(cte) => {
                    cte_name = Some(cte.name.clone());
                    (
                        SchemaName::Unspecified,
                        SUBQUERY_NAME.to_string(),
                        Some(Box::new(cte.select.clone())),
                    )
                }
                None => (schema, name, None),
            }
        };
        // `AS` makes the name required; without it, a name that is not a word
        // of the table's end is another name.
        let has_alias = self.keyword("AS") || (self.at_name() && !self.at_any_keyword(&ALIAS_STOP));
        let alias = match has_alias {
            true => Some(self.name()?),
            false => None,
        };
        // A CTE without an alias is named by its own name, as in SQLite.
        let alias = alias.or(cte_name);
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

    pub(super) fn insert(&mut self) -> Result<Insert> {
        self.reject(&["OR"], "INSERT OR with a conflict action")?;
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
            return Ok(Insert {
                schema,
                table,
                columns: Some(Vec::new()),
                source: InsertSource::Values(vec![Vec::new()]),
            });
        }
        if self.keyword("SELECT") {
            let select = self.select()?;
            return Ok(Insert {
                schema,
                table,
                columns,
                source: InsertSource::Select(Box::new(select)),
            });
        }
        self.reject(&["WITH"], "INSERT with a WITH clause")?;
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
                return Ok(Insert {
                    schema,
                    table,
                    columns,
                    source: InsertSource::Values(rows),
                });
            }
        }
    }

    pub(super) fn delete(&mut self) -> Result<Delete> {
        self.expect_keyword("FROM")?;
        let (schema, table) = self.table_name()?;
        let where_clause = self.where_clause()?;
        Ok(Delete {
            schema,
            table,
            where_clause,
        })
    }

    pub(super) fn update(&mut self) -> Result<Update> {
        self.reject(&["OR"], "UPDATE OR with a conflict action")?;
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
        Ok(Update {
            schema,
            table,
            assignments,
            where_clause,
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
