//! The SQL text: the tokenizer, the syntax tree and the parser.

mod alter;
mod ast;
mod create;
mod expr;
mod index;
mod parser;
mod statements;
mod tables;
mod token;
mod trigger;
mod view;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_alter;
#[cfg(test)]
mod tests_create;
#[cfg(test)]
mod tests_errors;
#[cfg(test)]
mod tests_index;
#[cfg(test)]
mod tests_tables;
#[cfg(test)]
mod tests_trigger;

pub(crate) use alter::rename_table_in_sql;
pub use ast::{
    AddColumn, Affinity, AggregateFunc, AlterAction, AlterTable, BinaryOp, Check, ColumnDefault,
    CommonTable, CompareOp, Compound, ConflictAction, CreateIndex, CreateTable, CreateTrigger,
    CreateView, Delete, DropIndex, DropTable, DropTrigger, DropView, Expr, Insert, InsertSource,
    JoinKind, OrderTerm, PatternOp, Query, ResultColumn, SchemaName, Select, SetOp, Statement,
    SubqueryTest, TableRef, TriggerEvent, TriggerTime, Update, Upsert, UpsertAction, With,
};
#[cfg(test)]
pub use ast::{ColumnDef, FromClause, Join};
#[cfg(test)]
pub use parser::parse;
pub use parser::{parse_statement, parse_statement_with};
pub(crate) use tables::{
    compound_tables, count_names, delete_tables, insert_tables, select_tables, update_tables,
    TableName,
};
