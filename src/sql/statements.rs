//! The parsers of `SELECT`, `INSERT`, `DELETE` and `UPDATE`.

use super::ast::{Delete, Expr, Insert, OrderTerm, ResultColumn, Select, Update};
use super::parser::{unsupported, Parser};
use crate::error::Result;

impl Parser<'_> {
    pub(super) fn select(&mut self) -> Result<Select> {
        self.reject(&["DISTINCT"], "SELECT DISTINCT")?;
        let _ = self.keyword("ALL");
        let mut columns = vec![self.result_column()?];
        while self.symbol(",") {
            columns.push(self.result_column()?);
        }
        let from = match self.keyword("FROM") {
            true => Some(self.table_source()?),
            false => None,
        };
        let where_clause = self.where_clause()?;
        self.reject(&["GROUP", "HAVING"], "GROUP BY and HAVING")?;
        self.reject(&["WINDOW"], "a window definition")?;
        self.reject(&["UNION", "EXCEPT", "INTERSECT"], "a compound SELECT")?;
        let mut order_by = Vec::new();
        if self.keyword("ORDER") {
            self.expect_keyword("BY")?;
            order_by.push(self.order_term()?);
            while self.symbol(",") {
                order_by.push(self.order_term()?);
            }
        }
        let (limit, offset) = self.limit()?;
        Ok(Select {
            columns,
            from,
            where_clause,
            order_by,
            limit,
            offset,
        })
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

    /// The table of `FROM`: one table, without another name.
    fn table_source(&mut self) -> Result<String> {
        if self.at_symbol("(") {
            return Err(unsupported("a subquery in FROM"));
        }
        let table = self.table_name()?;
        let join_words = ["JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL"];
        if self.at_symbol(",") || self.at_any_keyword(&join_words) {
            return Err(unsupported("a join"));
        }
        if self.at_keyword("AS") || (self.at_name() && !self.at_keyword("WINDOW")) {
            return Err(unsupported("another name for the table in FROM"));
        }
        Ok(table)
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
        let table = self.table_name()?;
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
                table,
                columns: Some(Vec::new()),
                rows: vec![Vec::new()],
            });
        }
        self.reject(&["SELECT", "WITH"], "INSERT with a SELECT")?;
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
                    table,
                    columns,
                    rows,
                });
            }
        }
    }

    pub(super) fn delete(&mut self) -> Result<Delete> {
        self.expect_keyword("FROM")?;
        let table = self.table_name()?;
        let where_clause = self.where_clause()?;
        Ok(Delete {
            table,
            where_clause,
        })
    }

    pub(super) fn update(&mut self) -> Result<Update> {
        self.reject(&["OR"], "UPDATE OR with a conflict action")?;
        let table = self.table_name()?;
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
            table,
            assignments,
            where_clause,
        })
    }
}
