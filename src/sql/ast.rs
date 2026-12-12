//! The syntax tree of the SQL statements that rsqlite accepts.

use crate::value::Value;
use std::rc::Rc;

/// One SQL statement.
#[derive(Clone, Debug, PartialEq)]
pub enum Statement {
    Select(Select),
    Compound(Compound),
    CreateTable(CreateTable),
    CreateIndex(CreateIndex),
    DropIndex(DropIndex),
    DropTable(DropTable),
    CreateView(CreateView),
    DropView(DropView),
    CreateTrigger(CreateTrigger),
    DropTrigger(DropTrigger),
    AlterTable(AlterTable),
    Insert(Insert),
    Delete(Delete),
    Update(Update),
    Begin,
    Commit,
    Rollback,
    Vacuum,
    /// `PRAGMA name`, or `PRAGMA name = value` (also `name(value)`).
    Pragma {
        name: String,
        value: Option<String>,
    },
}

/// An expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Literal(Value),
    /// A column name, with the table name when the SQL gives one.
    Column {
        table: Option<String>,
        name: String,
    },
    Not(Box<Expr>),
    Compare(CompareOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    /// `left op right` for one of the arithmetic operators.
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// `-expr` where `expr` is not a number literal.
    Negate(Box<Expr>),
    /// `~expr`.
    BitNot(Box<Expr>),
    /// `+expr`. It gives the value of `expr`, but it has no affinity. The
    /// parser keeps it only before an expression that can have an affinity
    /// (a column, a `CAST`, a subquery), and before an integer that `AND`
    /// or `OR` must not fold (`+0`, `-0`, a parameter). Another `+` has no
    /// effect, so the parser drops it.
    Plus(Box<Expr>),
    /// CAST(value AS type). The type is kept as its affinity.
    Cast {
        value: Box<Expr>,
        affinity: Affinity,
    },
    /// `value [NOT] LIKE pattern [ESCAPE escape]` or `value [NOT] GLOB pattern`.
    Pattern {
        op: PatternOp,
        negated: bool,
        value: Box<Expr>,
        pattern: Box<Expr>,
        escape: Option<Box<Expr>>,
    },
    /// `func([DISTINCT] arg)`, or `count(*)` when `arg` is `None`.
    /// `separator` is the second argument of `group_concat(arg, separator)`;
    /// it is `None` for every other call.
    Aggregate {
        func: AggregateFunc,
        arg: Option<Box<Expr>>,
        distinct: bool,
        separator: Option<Box<Expr>>,
    },
    /// `value [NOT] BETWEEN low AND high`. `value` is here one time: a tree
    /// with a copy for each bound doubles with each link of a chain.
    Between {
        negated: bool,
        value: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
    },
    /// `value IS [NOT] TRUE` and `value IS [NOT] FALSE`, where the right
    /// side is the word. `truth` is the word. The result is 1 or 0, never
    /// NULL: whether the truth of `value` is `truth` (NULL is neither).
    IsTruth {
        negated: bool,
        value: Box<Expr>,
        truth: bool,
    },
    /// `value [NOT] IN (list)`.
    InList {
        negated: bool,
        value: Box<Expr>,
        list: Vec<Expr>,
    },
    /// `value [NOT] IN (SELECT ...)`.
    InSelect {
        negated: bool,
        value: Box<Expr>,
        select: Box<Select>,
    },
    /// `CASE [base] WHEN when THEN then ... [ELSE otherwise] END`. A branch
    /// is `(when, then)`.
    Case {
        base: Option<Box<Expr>>,
        branches: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    /// `name(args)` of a scalar function. `name` is as the SQL writes it.
    Function {
        name: String,
        args: Vec<Expr>,
    },
    /// `(SELECT ...)` as an expression: the first column of the first row.
    Subquery(Box<Select>),
    /// `EXISTS (SELECT ...)`. `NOT EXISTS` is `Not(Exists(..))`.
    Exists(Box<Select>),
    /// The value of a column of an outer query for its current row (`name` is
    /// the declared name of the column), or the value of a subquery whose
    /// result column has an affinity. A column of a view or a subquery can
    /// have no affinity. Only the executor makes it: the parser never gives
    /// it.
    Outer {
        value: Value,
        affinity: Option<Affinity>,
        name: Option<String>,
    },
    /// A subquery after the executor ran it once. `affinity` is the affinity
    /// of its result column. A correlated subquery runs again for each row.
    /// Only the executor makes it.
    Inner {
        test: SubqueryTest,
        affinity: Option<Affinity>,
        select: Box<Select>,
    },
    /// `RAISE(IGNORE)` (`message` is `None`) or
    /// `RAISE(ROLLBACK|ABORT|FAIL, message)`. `action` is never
    /// `ConflictAction::Replace`. Only a trigger has it.
    Raise {
        action: ConflictAction,
        message: Option<Box<Expr>>,
    },
}

/// What a subquery in an expression gives.
#[derive(Clone, Debug, PartialEq)]
pub enum SubqueryTest {
    /// `(SELECT ...)`: the first column of the first row, or NULL.
    Scalar,
    /// `EXISTS (SELECT ...)`.
    Exists,
    /// `value [NOT] IN (SELECT ...)`. `list` has the values of an
    /// uncorrelated subquery, which does not run again.
    In {
        negated: bool,
        value: Box<Expr>,
        list: Option<Vec<Value>>,
    },
}

/// An aggregate function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateFunc {
    Count,
    Sum,
    Total,
    Avg,
    Min,
    Max,
    GroupConcat,
}

impl AggregateFunc {
    /// The name of the function, in lower case.
    pub fn name(self) -> &'static str {
        match self {
            AggregateFunc::Count => "count",
            AggregateFunc::Sum => "sum",
            AggregateFunc::Total => "total",
            AggregateFunc::Avg => "avg",
            AggregateFunc::Min => "min",
            AggregateFunc::Max => "max",
            AggregateFunc::GroupConcat => "group_concat",
        }
    }
}

/// A comparison operator. `Is` and `IsNot` compare NULL as a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Is,
    IsNot,
}

/// The two pattern operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternOp {
    Like,
    Glob,
}

/// An arithmetic, text or bit operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    BitAnd,
    BitOr,
    ShiftLeft,
    ShiftRight,
}

/// One item of the result list of a `SELECT`.
#[derive(Clone, Debug, PartialEq)]
pub enum ResultColumn {
    /// `*`: all columns of the table.
    Star,
    Expr {
        expr: Expr,
        alias: Option<String>,
        /// The SQL text of the expression. It is the name of the result
        /// column when the expression is not a column and has no alias.
        text: String,
    },
}

/// One term of `ORDER BY`.
#[derive(Clone, Debug, PartialEq)]
pub struct OrderTerm {
    pub expr: Expr,
    pub descending: bool,
}

/// The tables of `FROM`: the first table, then the joins after it. A comma
/// is an inner join without a condition.
#[derive(Clone, Debug, PartialEq)]
pub struct FromClause {
    pub first: TableRef,
    pub joins: Vec<Join>,
}

/// The schema name before a table name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SchemaName {
    /// The SQL gives no schema name.
    #[default]
    Unspecified,
    /// `main`.
    Main,
    /// `temp` or `temporary`.
    Temp,
}

/// A table of `FROM`, with its other name when the SQL gives one.
#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    /// The schema name of the table.
    pub schema: SchemaName,
    /// The name of the table. For a subquery it is `SUBQUERY_NAME`, which no
    /// SQL text can write as a name.
    pub name: String,
    pub alias: Option<String>,
    /// The inner query of `FROM (SELECT ...)`. `None` for a table or a view.
    pub subquery: Option<Box<Select>>,
}

/// The `name` of a `TableRef` that is a subquery.
pub const SUBQUERY_NAME: &str = "(subquery)";

/// One join after the first table of `FROM`.
#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub kind: JoinKind,
    pub table: TableRef,
    /// The condition of `ON`. `None` when the SQL gives none.
    pub on: Option<Expr>,
}

/// The kind of a join. A comma, `CROSS JOIN` and `JOIN` without `ON` are
/// inner joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    /// `RIGHT [OUTER] JOIN`: a row of the right table with no match gets
    /// NULLs for the tables to its left.
    Right,
    /// `FULL [OUTER] JOIN`: a left join and a right join together.
    Full,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Select {
    /// The common table expressions of `WITH` before this select. `None`
    /// when the SQL gives none.
    pub with: Option<Rc<With>>,
    /// True for `SELECT DISTINCT`. `SELECT ALL` and `SELECT` give false.
    pub distinct: bool,
    pub columns: Vec<ResultColumn>,
    /// The tables of `FROM`. `None` for a `SELECT` without `FROM`.
    pub from: Option<FromClause>,
    pub where_clause: Option<Expr>,
    /// The terms of `GROUP BY`. Empty when the SQL gives none.
    pub group_by: Vec<Expr>,
    /// The condition of `HAVING`. `None` when the SQL gives none.
    pub having: Option<Expr>,
    pub order_by: Vec<OrderTerm>,
    /// The value of `LIMIT`. A negative value means no limit.
    pub limit: Option<i64>,
    /// The value of `OFFSET`. 0 when the SQL gives none.
    pub offset: i64,
    /// True for the `SELECT` of `EXISTS`: only the number of its rows
    /// counts, so its result columns are resolved but never run. The parser
    /// gives false.
    pub rows_only: bool,
}

/// The operator between two parts of a compound `SELECT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOp {
    Union,
    UnionAll,
    Intersect,
    Except,
}

impl SetOp {
    /// The SQL name of the operator, as the error text names it.
    pub fn name(self) -> &'static str {
        match self {
            SetOp::Union => "UNION",
            SetOp::UnionAll => "UNION ALL",
            SetOp::Intersect => "INTERSECT",
            SetOp::Except => "EXCEPT",
        }
    }
}

/// A compound `SELECT`: `first`, then each select of `rest` after its
/// operator. One `ORDER BY` and one `LIMIT` apply to the whole result.
///
/// The selects of `first` and `rest` have no `ORDER BY`, no `LIMIT` and an
/// offset of 0: those belong to the whole result. `rest` is never empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Compound {
    /// The common table expressions of `WITH` before the compound. The
    /// selects of `first` and `rest` have none.
    pub with: Option<Rc<With>>,
    pub first: Select,
    pub rest: Vec<(SetOp, Select)>,
    pub order_by: Vec<OrderTerm>,
    /// The value of `LIMIT`. A negative value means no limit.
    pub limit: Option<i64>,
    /// The value of `OFFSET`. 0 when the SQL gives none.
    pub offset: i64,
}

/// `WITH [RECURSIVE] name [(columns)] AS (query), ...`: tables that the
/// query after the clause can name in `FROM`.
#[derive(Clone, Debug, PartialEq)]
pub struct With {
    /// The SQL gives `RECURSIVE`.
    pub recursive: bool,
    /// The tables, in the order of the SQL. No two have the same name.
    pub tables: Vec<CommonTable>,
}

/// One common table expression of a `WITH` clause.
#[derive(Clone, Debug, PartialEq)]
pub struct CommonTable {
    pub name: String,
    /// The column names after the table name. Empty when the SQL gives none:
    /// then the columns have the names of the result columns of `query`.
    pub columns: Vec<String>,
    pub query: Query,
    /// True when the parser made the table, to put a compound in a place for
    /// one `SELECT`. The name does not show this: SQL text can write the same
    /// name in quotes.
    pub wrapper: bool,
}

/// A query that can be a compound: the body of a common table expression.
/// `VALUES` is a select for each row, joined with `UNION ALL`.
#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Select(Box<Select>),
    Compound(Box<Compound>),
}

impl From<Query> for Statement {
    fn from(query: Query) -> Statement {
        match query {
            Query::Select(select) => Statement::Select(*select),
            Query::Compound(compound) => Statement::Compound(*compound),
        }
    }
}

/// Where the rows of an `INSERT` come from.
#[derive(Clone, Debug, PartialEq)]
pub enum InsertSource {
    /// `VALUES (...), (...)`, or `DEFAULT VALUES` (one empty row).
    Values(Vec<Vec<Expr>>),
    /// `SELECT ...`.
    Select(Box<Select>),
}

/// What an `INSERT` does when a row conflicts with a constraint (`OR ...`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    /// Stop the statement with an error and undo its rows. The default.
    Abort,
    /// Delete the rows that conflict, then insert the new row.
    Replace,
    /// Stop with an error and keep the rows that the statement wrote before it.
    Fail,
    /// Skip the row that conflicts and go on with the next row.
    Ignore,
    /// Stop with an error and roll back the whole transaction.
    Rollback,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Insert {
    /// The schema name of the table.
    pub schema: SchemaName,
    pub table: String,
    /// The column list. `None` when the SQL gives none.
    pub columns: Option<Vec<String>>,
    pub source: InsertSource,
    /// The `OR` clause of the statement. `None` when it has none: then the
    /// `ON CONFLICT` clause of the violated constraint decides.
    pub conflict: Option<ConflictAction>,
    /// The `ON CONFLICT` clauses, in the order of the SQL. Empty when the SQL
    /// has none.
    pub upserts: Vec<Upsert>,
    /// The `RETURNING` list. `None` when the SQL has none.
    pub returning: Option<Vec<ResultColumn>>,
}

/// One `ON CONFLICT` clause of an `INSERT` (an upsert).
#[derive(Clone, Debug, PartialEq)]
pub struct Upsert {
    /// The column names of the target, in the order of the SQL. `None` for a
    /// clause without a target.
    pub target: Option<Vec<String>>,
    /// The `WHERE` after the target. Parsed and not used.
    pub target_where: Option<Expr>,
    pub action: UpsertAction,
}

/// What an `ON CONFLICT` clause does with a conflicting row.
#[derive(Clone, Debug, PartialEq)]
pub enum UpsertAction {
    /// `DO NOTHING`: skip the row.
    Nothing,
    /// `DO UPDATE SET ... [WHERE ...]`.
    Update {
        assignments: Vec<(String, Expr)>,
        where_clause: Option<Expr>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Delete {
    /// The schema name of the table.
    pub schema: SchemaName,
    pub table: String,
    pub where_clause: Option<Expr>,
    /// The `RETURNING` list. `None` when the SQL has none.
    pub returning: Option<Vec<ResultColumn>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    /// The schema name of the table.
    pub schema: SchemaName,
    pub table: String,
    pub assignments: Vec<(String, Expr)>,
    pub where_clause: Option<Expr>,
    /// The `OR` clause of the statement. `None` when it has none: then the
    /// `ON CONFLICT` clause of the violated constraint decides.
    pub conflict: Option<ConflictAction>,
    /// The `RETURNING` list. `None` when the SQL has none.
    pub returning: Option<Vec<ResultColumn>>,
}

/// The type affinity of a column: the storage class that the column prefers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affinity {
    Integer,
    Text,
    Blob,
    Real,
    Numeric,
}

/// The default value of a column.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnDefault {
    /// A constant. A column without `DEFAULT` has the constant NULL.
    Value(Value),
    /// `CURRENT_TIME`, `CURRENT_DATE` or `CURRENT_TIMESTAMP`, or a bracket
    /// expression that rsqlite cannot parse. rsqlite does not calculate it.
    Expression,
    /// A constant expression in brackets, for example `(1 + 2)`. rsqlite
    /// calculates it for each new row.
    Computed(Expr),
}

/// A `CHECK` constraint of a table or of a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// The name from `CONSTRAINT <name>`.
    pub name: Option<String>,
    pub expr: Expr,
    /// The source text between the brackets, with the spaces at its ends removed.
    pub text: String,
}

/// One column of `CREATE TABLE`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    /// The declared type, for example `INTEGER` or `VARCHAR`. It can be empty.
    pub type_name: String,
    pub not_null: bool,
    /// The action of the `ON CONFLICT` clause of `NOT NULL`. `None` when there is none.
    pub not_null_conflict: Option<ConflictAction>,
    pub default: ColumnDefault,
}

impl ColumnDef {
    /// The affinity that SQLite gives to the declared type.
    pub fn affinity(&self) -> Affinity {
        affinity_of(&self.type_name)
    }
}

/// The affinity that SQLite gives to a declared type name.
pub(crate) fn affinity_of(type_name: &str) -> Affinity {
    let name = type_name.to_ascii_uppercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    if has(&["INT"]) {
        Affinity::Integer
    } else if has(&["CHAR", "CLOB", "TEXT"]) {
        Affinity::Text
    } else if name.is_empty() || has(&["BLOB"]) {
        Affinity::Blob
    } else if has(&["REAL", "FLOA", "DOUB"]) {
        Affinity::Real
    } else {
        Affinity::Numeric
    }
}

/// A `CREATE TABLE` statement. The parser also reads the statements in the
/// schema of a database that SQLite wrote, so it accepts more than rsqlite
/// can do. The two lists of limits name the parts that rsqlite cannot do.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTable {
    /// The schema name: `Temp` for `CREATE TEMP TABLE`.
    pub schema: SchemaName,
    pub name: String,
    pub if_not_exists: bool,
    pub columns: Vec<ColumnDef>,
    /// The column that is another name of the rowid: `INTEGER PRIMARY KEY`.
    pub rowid_alias: Option<usize>,
    /// The table has an INTEGER PRIMARY KEY AUTOINCREMENT column.
    pub autoincrement: bool,
    /// The automatic indexes of the table, in order: the positions in `columns` of the key columns of each `UNIQUE` and each `PRIMARY KEY` that is not the rowid alias. A key that repeats the columns of an earlier key is not in the list.
    pub unique_keys: Vec<Vec<usize>>,
    /// The `ON CONFLICT` action of each key of `unique_keys`, in the same order.
    pub unique_conflicts: Vec<Option<ConflictAction>>,
    /// The `ON CONFLICT` action of the `PRIMARY KEY` that is the rowid alias.
    pub rowid_conflict: Option<ConflictAction>,
    /// The `CHECK` constraints of the table and of its columns, in the order of the statement.
    pub checks: Vec<Check>,
    /// The features of the table that stop a read and a write.
    pub read_limits: Vec<String>,
    /// The features of the table that stop a write.
    pub write_limits: Vec<String>,
    /// The statement as SQLite keeps it in the schema table.
    pub sql: String,
}

/// A `CREATE [UNIQUE] INDEX` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    /// The name of the index.
    pub name: String,
    /// The schema name of the indexed table.
    pub schema: SchemaName,
    /// The name of the indexed table.
    pub table: String,
    /// The index has `UNIQUE`.
    pub unique: bool,
    /// The statement has `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// The names of the indexed columns, in order.
    pub columns: Vec<String>,
    /// The statement as SQLite keeps it in the schema table: no `IF NOT EXISTS`.
    pub sql: String,
}

/// A `DROP INDEX` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct DropIndex {
    /// The name of the index.
    pub name: String,
    /// The statement has `IF EXISTS`.
    pub if_exists: bool,
}

/// A `DROP TABLE` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTable {
    /// The schema name of the table.
    pub schema: SchemaName,
    /// The name of the table.
    pub name: String,
    /// The statement has `IF EXISTS`.
    pub if_exists: bool,
}

/// A `CREATE VIEW` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateView {
    /// The name of the view.
    pub name: String,
    /// The statement has `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// The optional list of column names. Empty when the SQL gives none.
    pub columns: Vec<String>,
    /// The `SELECT` that the view runs when it is read.
    pub select: Select,
    /// The statement as SQLite keeps it in the schema table: `CREATE VIEW `
    /// and the text from the name to the last token, without `IF NOT EXISTS`.
    pub sql: String,
}

/// A `DROP VIEW` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct DropView {
    /// The name of the view.
    pub name: String,
    /// The statement has `IF EXISTS`.
    pub if_exists: bool,
}

/// When a trigger runs, relative to the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerTime {
    Before,
    After,
    /// `INSTEAD OF`: the trigger runs instead of a change of a view.
    Instead,
}

/// The change that fires a trigger.
#[derive(Clone, Debug, PartialEq)]
pub enum TriggerEvent {
    Insert,
    Delete,
    /// `UPDATE`, with the columns of `OF`. Empty when the SQL names none.
    Update(Vec<String>),
}

/// A `CREATE TRIGGER` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTrigger {
    /// The name of the trigger.
    pub name: String,
    /// The statement has `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// When the trigger runs.
    pub time: TriggerTime,
    /// The change that fires the trigger.
    pub event: TriggerEvent,
    /// The table that the trigger is on.
    pub table: String,
    /// The `WHEN` condition, when the SQL gives one.
    pub when: Option<Expr>,
    /// The statements of the body: `INSERT`, `UPDATE`, `DELETE` and `SELECT`.
    pub body: Vec<Statement>,
    /// The statement as SQLite keeps it in the schema table: `CREATE TRIGGER `
    /// and the text from the name to `END`, without `IF NOT EXISTS`.
    pub sql: String,
}

/// A `DROP TRIGGER` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTrigger {
    /// The name of the trigger.
    pub name: String,
    /// The statement has `IF EXISTS`.
    pub if_exists: bool,
}

/// An `ALTER TABLE` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    /// The schema name of the table.
    pub schema: SchemaName,
    /// The name of the table.
    pub table: String,
    /// The change to the table.
    pub action: AlterAction,
}

/// The change of an `ALTER TABLE` statement.
#[derive(Clone, Debug, PartialEq)]
pub enum AlterAction {
    /// `RENAME TO new_name`: the new name of the table.
    RenameTo(String),
    /// `ADD [COLUMN] column_def`: the column at the end of the table.
    AddColumn(AddColumn),
}

/// The column of `ALTER TABLE ... ADD COLUMN`.
#[derive(Clone, Debug, PartialEq)]
pub struct AddColumn {
    pub column: ColumnDef,
    /// The text of the column definition: from the column name to the end of
    /// the statement, as SQLite appends it to the schema `sql`.
    pub text: String,
    /// The definition has `PRIMARY KEY`.
    pub primary_key: bool,
    /// The definition has `UNIQUE`.
    pub unique: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_declared_type_gives_the_affinity() {
        let affinity = |type_name: &str| {
            ColumnDef {
                name: "c".into(),
                type_name: type_name.into(),
                not_null: false,
                not_null_conflict: None,
                default: ColumnDefault::Value(Value::Null),
            }
            .affinity()
        };
        for name in ["INTEGER", "int", "BIGINT", "POINT", "FLOATING POINT"] {
            assert_eq!(affinity(name), Affinity::Integer, "{name}");
        }
        for name in ["TEXT", "varchar", "NCHAR", "CLOB"] {
            assert_eq!(affinity(name), Affinity::Text, "{name}");
        }
        for name in ["", "BLOB", "blob sub_type"] {
            assert_eq!(affinity(name), Affinity::Blob, "{name}");
        }
        for name in ["REAL", "DOUBLE PRECISION", "float"] {
            assert_eq!(affinity(name), Affinity::Real, "{name}");
        }
        for name in ["NUMERIC", "DECIMAL", "BOOLEAN", "DATE", "STRING"] {
            assert_eq!(affinity(name), Affinity::Numeric, "{name}");
        }
    }
}
