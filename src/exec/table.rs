//! A table as the executor sees it: its columns and how to read a row.

use super::compare::apply_affinity;
use super::expr::{bind, eval, Row};
use crate::error::{Error, Result};
use crate::schema::{ObjectKind, SchemaEntry, SCHEMA_ROOT_PAGE};
use crate::sql::{
    parse_statement, Affinity, Check, ColumnDefault, ConflictAction, CreateTable, Expr, Statement,
    TriggerTime,
};
use crate::value::Value;

/// The write limit that a trigger gives its table: `None` for an AFTER
/// trigger that rsqlite parses. rsqlite does not fire a BEFORE trigger yet,
/// and it cannot fire a trigger that it cannot parse.
fn trigger_write_limit(sql: Option<&str>) -> Option<String> {
    match sql.map(|sql| parse_statement(sql, 0)) {
        Some(Ok(Some((Statement::CreateTrigger(create), _)))) => match create.time {
            TriggerTime::After => None,
            TriggerTime::Before => Some("a BEFORE trigger".to_string()),
        },
        _ => Some("a trigger that rsqlite cannot read".to_string()),
    }
}

/// One column of a table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) affinity: Affinity,
    /// The constant default value with the affinity of the column. `None`
    /// when the default is an expression.
    pub(crate) default: Option<Value>,
    /// The constant expression of the default, calculated for each new row.
    pub(crate) default_expr: Option<Expr>,
    /// The column has `NOT NULL`.
    pub(crate) not_null: bool,
    /// The action of the `ON CONFLICT` clause of `NOT NULL`, if the column has one.
    pub(crate) not_null_conflict: Option<ConflictAction>,
}

impl Column {
    /// The value of the column for a row that has no value for it.
    pub(crate) fn default_value(&self) -> Result<Value> {
        if let Some(value) = &self.default {
            return Ok(value.clone());
        }
        let Some(expr) = &self.default_expr else {
            return Err(unsupported("a default value that is an expression"));
        };
        let no_row = Row {
            rowids: &[],
            values: &[],
            inner: None,
        };
        let value = eval(&bind(expr, &[])?, &no_row)?;
        Ok(apply_affinity(value, self.affinity))
    }
}

/// An index of a table that rsqlite keeps correct: made by `CREATE INDEX`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableIndex {
    pub(crate) root_page: u32,
    /// The positions in `Table::columns` of the indexed columns, in order.
    pub(crate) columns: Vec<usize>,
    pub(crate) unique: bool,
    /// The action of the `ON CONFLICT` clause of the key, if it has one.
    pub(crate) conflict: Option<ConflictAction>,
}

/// A table that a statement can read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Table {
    pub(crate) name: String,
    pub(crate) root_page: u32,
    pub(crate) columns: Vec<Column>,
    /// The column that is another name of the rowid.
    pub(crate) rowid_alias: Option<usize>,
    /// The table has an AUTOINCREMENT column.
    pub(crate) autoincrement: bool,
    /// The indexes that a change keeps correct, in the order of creation.
    /// `schema_table` has none.
    pub(crate) indexes: Vec<TableIndex>,
    /// The `CHECK` constraints that a change keeps correct.
    pub(crate) checks: Vec<Check>,
    /// The action of the `ON CONFLICT` clause of the rowid key, if it has one.
    pub(crate) rowid_conflict: Option<ConflictAction>,
    /// The error that a change to the table gives. `None` for a table that
    /// rsqlite can change.
    pub(crate) write_error: Option<Error>,
}

fn unsupported(feature: &str) -> Error {
    Error::Unsupported(feature.to_string())
}

/// The columns that `create` makes.
pub(crate) fn columns_of(create: &CreateTable) -> Vec<Column> {
    create
        .columns
        .iter()
        .map(|column| {
            let (default, default_expr) = match &column.default {
                ColumnDefault::Value(value) => {
                    (Some(apply_affinity(value.clone(), column.affinity())), None)
                }
                ColumnDefault::Computed(expr) => (None, Some(expr.clone())),
                ColumnDefault::Expression => (None, None),
            };
            Column {
                name: column.name.clone(),
                affinity: column.affinity(),
                default,
                default_expr,
                not_null: column.not_null,
                not_null_conflict: column.not_null_conflict,
            }
        })
        .collect()
}

/// The names of the schema table of the temp database.
pub(crate) fn is_temp_schema_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("sqlite_temp_schema")
        || name.eq_ignore_ascii_case("sqlite_temp_master")
}

/// The names of the schema table: `sqlite_schema`, `sqlite_master` and the
/// two names of the temp schema table. The case of ASCII letters is ignored.
pub(crate) fn is_schema_table_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("sqlite_schema")
        || name.eq_ignore_ascii_case("sqlite_master")
        || is_temp_schema_name(name)
}

/// The schema table. Each database has it, and no row describes it.
fn schema_table(name: &str) -> Table {
    let column = |name: &str, affinity| Column {
        name: name.to_string(),
        affinity,
        default: Some(Value::Null),
        default_expr: None,
        not_null: false,
        not_null_conflict: None,
    };
    Table {
        name: name.to_string(),
        root_page: SCHEMA_ROOT_PAGE,
        columns: vec![
            column("type", Affinity::Text),
            column("name", Affinity::Text),
            column("tbl_name", Affinity::Text),
            column("rootpage", Affinity::Integer),
            column("sql", Affinity::Text),
        ],
        rowid_alias: None,
        autoincrement: false,
        indexes: Vec::new(),
        checks: Vec::new(),
        rowid_conflict: None,
        write_error: Some(Error::Sql(format!("table {name} may not be modified"))),
    }
}

/// The index that `sql` creates on `table`, when rsqlite can keep it correct.
fn readable_index(table: &Table, root_page: u32, sql: &str) -> Option<TableIndex> {
    let Ok(Some((Statement::CreateIndex(create), _))) = parse_statement(sql, 0) else {
        return None;
    };
    let columns = create
        .columns
        .iter()
        .map(|name| table.column_index(name))
        .collect::<Option<Vec<usize>>>()?;
    Some(TableIndex {
        root_page,
        columns,
        unique: create.unique,
        conflict: None,
    })
}

impl Table {
    /// The columns of a view, a subquery in `FROM` or a common table, for a
    /// query that reads it. Each column has the affinity of the result column
    /// of its query, or none. Such a table has no pages and no rowid, and a
    /// change of it is an error.
    pub(crate) fn view(name: &str, columns: &[String], affinities: &[Option<Affinity>]) -> Table {
        Table {
            name: name.to_string(),
            root_page: 0,
            columns: columns
                .iter()
                .zip(affinities)
                .map(|(column, affinity)| Column {
                    name: column.clone(),
                    affinity: affinity.unwrap_or(Affinity::Blob),
                    default: Some(Value::Null),
                    default_expr: None,
                    not_null: false,
                    not_null_conflict: None,
                })
                .collect(),
            rowid_alias: None,
            autoincrement: false,
            indexes: Vec::new(),
            checks: Vec::new(),
            rowid_conflict: None,
            write_error: Some(Error::Sql(format!(
                "cannot modify {name} because it is a view"
            ))),
        }
    }

    /// Whether the table has a rowid: a view, a subquery in `FROM` and a
    /// common table have none.
    pub(crate) fn has_rowid(&self) -> bool {
        self.root_page != 0
    }

    /// Find the table `name` that a change writes to. A view is refused
    /// first, with the error of SQLite.
    pub(crate) fn find_for_change(entries: &[SchemaEntry], name: &str) -> Result<Table> {
        let view = entries
            .iter()
            .find(|entry| entry.kind == ObjectKind::View && entry.name.eq_ignore_ascii_case(name));
        if let Some(entry) = view {
            let message = format!("cannot modify {} because it is a view", entry.name);
            return Err(Error::Sql(message));
        }
        Table::find(entries, name)
    }

    /// Find the table `name` in the rows of the schema table.
    pub(crate) fn find(entries: &[SchemaEntry], name: &str) -> Result<Table> {
        if is_schema_table_name(name) {
            return Ok(schema_table(name));
        }
        let kinds = [ObjectKind::Table, ObjectKind::View];
        let entry = entries
            .iter()
            .find(|entry| kinds.contains(&entry.kind) && entry.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::Sql(format!("no such table: {name}")))?;
        if entry.kind == ObjectKind::View {
            return Err(unsupported("a view"));
        }
        if entry.root_page == 0 {
            return Err(unsupported("a virtual table"));
        }
        let corrupt = || Error::Corrupt(format!("the table {name} has no CREATE TABLE statement"));
        let sql = entry.sql.as_deref().ok_or_else(corrupt)?;
        let Some((Statement::CreateTable(create), _)) = parse_statement(sql, 0)? else {
            return Err(corrupt());
        };
        if let Some(limit) = create.read_limits.first() {
            return Err(unsupported(limit));
        }
        let mut table = Table {
            name: entry.name.clone(),
            root_page: entry.root_page,
            columns: columns_of(&create),
            rowid_alias: create.rowid_alias,
            autoincrement: create.autoincrement,
            indexes: Vec::new(),
            checks: create.checks.clone(),
            rowid_conflict: create.rowid_conflict,
            write_error: None,
        };
        // rsqlite fires only AFTER triggers that it can parse, and it changes
        // an index only when it can read the index's columns from its SQL text.
        let mut unreadable = false;
        let mut automatic: Vec<u32> = Vec::new();
        let mut explicit = Vec::new();
        let mut trigger_limit = None;
        let related = entries.iter().filter(|other| {
            other.kind != ObjectKind::Table && other.table_name.eq_ignore_ascii_case(&entry.name)
        });
        for other in related {
            match (other.kind, other.sql.as_deref()) {
                (ObjectKind::Index, Some(sql)) => {
                    match readable_index(&table, other.root_page, sql) {
                        Some(index) => explicit.push(index),
                        None => unreadable = true,
                    }
                }
                // An automatic index has no SQL text.
                (ObjectKind::Index, None) => automatic.push(other.root_page),
                (ObjectKind::Trigger, sql) if trigger_limit.is_none() => {
                    trigger_limit = trigger_write_limit(sql);
                }
                _ => {}
            }
        }
        // The automatic indexes are in the order of the keys of the table. A
        // different count means that SQLite made another set of indexes.
        if automatic.len() == create.unique_keys.len() {
            let keys = create.unique_keys.iter().zip(&create.unique_conflicts);
            for (root_page, (key, conflict)) in automatic.iter().zip(keys) {
                table.indexes.push(TableIndex {
                    root_page: *root_page,
                    columns: key.clone(),
                    unique: true,
                    conflict: *conflict,
                });
            }
        } else {
            unreadable = true;
        }
        // `indexes` is in the order of creation: the automatic indexes come
        // with the table, the other indexes come later, in schema order.
        table.indexes.extend(explicit);
        let limit = match create.write_limits.first() {
            Some(limit) => Some(limit.clone()),
            None if unreadable => Some("an index that rsqlite cannot change".to_string()),
            None => trigger_limit,
        };
        table.write_error =
            limit.map(|limit| unsupported(&format!("a change to a table with {limit}")));
        Ok(table)
    }

    /// The `ON CONFLICT` action of the key of the columns `columns`, or of
    /// the rowid when `columns` is `None`. A key is the first `UNIQUE` index
    /// with these columns.
    pub(crate) fn conflict_of(&self, columns: Option<&[usize]>) -> Option<ConflictAction> {
        match columns {
            None => self.rowid_conflict,
            Some(columns) => self
                .indexes
                .iter()
                .find(|index| index.unique && index.columns == columns)
                .and_then(|index| index.conflict),
        }
    }

    /// True when a key, the rowid or a `NOT NULL` column has the action `REPLACE`.
    /// A statement with no `OR` clause then needs the rows of the table in its checks.
    pub(crate) fn can_replace(&self) -> bool {
        let replace = Some(ConflictAction::Replace);
        self.rowid_conflict == replace
            || self.indexes.iter().any(|index| index.conflict == replace)
            || self
                .columns
                .iter()
                .any(|column| column.not_null_conflict == replace)
    }

    /// The error for a table that rsqlite cannot change.
    pub(crate) fn check_writable(&self) -> Result<()> {
        match &self.write_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    /// The index of the column `name`. The case of ASCII letters is ignored.
    pub(crate) fn column_index(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(name))
    }

    /// The values of the columns of one row, from the values of its record.
    pub(crate) fn row(&self, rowid: i64, mut record: Vec<Value>) -> Result<Vec<Value>> {
        record.truncate(self.columns.len());
        // A row from before `ALTER TABLE ADD COLUMN` has fewer values.
        for column in &self.columns[record.len()..] {
            record.push(column.default_value()?);
        }
        for (value, column) in record.iter_mut().zip(&self.columns) {
            if let (Value::Integer(integer), Affinity::Real) = (&value, column.affinity) {
                *value = Value::Real(*integer as f64);
            }
        }
        if let Some(alias) = self.rowid_alias {
            record[alias] = Value::Integer(rowid);
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: ObjectKind, name: &str, root_page: u32, sql: Option<&str>) -> SchemaEntry {
        SchemaEntry {
            rowid: 1,
            kind,
            name: name.into(),
            table_name: name.into(),
            root_page,
            sql: sql.map(str::to_string),
        }
    }

    fn find(entry: SchemaEntry) -> Result<Table> {
        let name = entry.name.to_ascii_uppercase();
        Table::find(&[entry], &name)
    }

    #[test]
    fn a_table_from_its_statement() {
        let sql =
            "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT DEFAULT 5, r REAL, x DEFAULT (1+1))";
        let table = find(entry(ObjectKind::Table, "t", 2, Some(sql))).unwrap();
        assert_eq!((table.name.as_str(), table.root_page), ("t", 2));
        assert_eq!(table.rowid_alias, Some(0));
        assert_eq!(table.column_index("N"), Some(1));
        assert_eq!(table.column_index("nope"), None);
        assert_eq!(table.columns[1].default, Some(Value::Text("5".into())));
        assert_eq!(table.columns[3].default, None);
        assert_eq!(table.columns[3].default_value().unwrap(), Value::Integer(2));

        let full = vec![
            Value::Null,
            Value::Text("a".into()),
            Value::Integer(2),
            Value::Null,
        ];
        assert_eq!(
            table.row(7, full).unwrap(),
            vec![
                Value::Integer(7),
                Value::Text("a".into()),
                Value::Real(2.0),
                Value::Null
            ]
        );
        let short = table.row(8, vec![Value::Null, Value::Null]);
        assert_eq!(
            short.unwrap(),
            vec![
                Value::Integer(8),
                Value::Null,
                Value::Null,
                Value::Integer(2)
            ]
        );
    }

    #[test]
    fn a_short_row_gets_the_default_values() {
        let sql = "CREATE TABLE t(a, b TEXT DEFAULT 5, c DEFAULT 'x')";
        let table = find(entry(ObjectKind::Table, "t", 2, Some(sql))).unwrap();
        let row = table.row(1, vec![Value::Integer(1)]).unwrap();
        let text = |t: &str| Value::Text(t.into());
        assert_eq!(row, vec![Value::Integer(1), text("5"), text("x")]);
        // A record with more values than the table has columns.
        let long = vec![Value::Null; 5];
        assert_eq!(table.row(1, long).unwrap().len(), 3);
    }

    #[test]
    fn a_table_that_rsqlite_cannot_change() {
        let table = entry(
            ObjectKind::Table,
            "t",
            2,
            Some("CREATE TABLE t(a NOT NULL)"),
        );
        let mut index = entry(ObjectKind::Index, "i", 3, Some("CREATE INDEX i ON t(a)"));
        index.table_name = "T".into();
        let mut trigger = entry(ObjectKind::Trigger, "tr", 0, None);
        trigger.table_name = "t".into();
        let other = entry(ObjectKind::Table, "o", 4, Some("CREATE TABLE o(a)"));
        let plain = Table::find(&[other.clone(), table.clone()], "t").unwrap();
        assert!(plain.columns[0].not_null);
        assert_eq!(plain.check_writable(), Ok(()));
        // An index on a column of the table is kept correct, so it is writable.
        let found = Table::find(&[other.clone(), table.clone(), index], "t").unwrap();
        assert_eq!(found.indexes.len(), 1);
        assert_eq!(found.indexes[0].columns, vec![0]);
        assert_eq!(found.check_writable(), Ok(()));
        let found = Table::find(&[other.clone(), table.clone(), trigger], "t").unwrap();
        let error = unsupported("a change to a table with a trigger that rsqlite cannot read");
        assert_eq!(found.check_writable(), Err(error));
        // An automatic index (no SQL text) with no key of the table is not
        // a key that rsqlite can keep correct.
        let automatic = entry(ObjectKind::Index, "sqlite_autoindex_t_1", 5, None);
        let mut automatic = automatic;
        automatic.table_name = "t".into();
        let found = Table::find(&[other.clone(), table.clone(), automatic], "t").unwrap();
        let error = unsupported("a change to a table with an index that rsqlite cannot change");
        assert_eq!(found.check_writable(), Err(error));
        // An index that rsqlite cannot read (an expression) gives its own limit.
        let mut expression = entry(ObjectKind::Index, "e", 6, Some("CREATE INDEX e ON t(a+1)"));
        expression.table_name = "t".into();
        let found = Table::find(&[other.clone(), table.clone(), expression], "t").unwrap();
        let error = unsupported("a change to a table with an index that rsqlite cannot change");
        assert_eq!(found.check_writable(), Err(error));
        let unique = entry(ObjectKind::Table, "u", 2, Some("CREATE TABLE u(a UNIQUE)"));
        assert!(find(unique.clone()).unwrap().check_writable().is_err());
        // The automatic index of the key is kept correct, so the table is writable.
        let mut autoindex = entry(ObjectKind::Index, "sqlite_autoindex_u_1", 5, None);
        autoindex.table_name = "u".into();
        let found = Table::find(&[unique, autoindex], "u").unwrap();
        assert_eq!(found.check_writable(), Ok(()));
        assert_eq!(
            found.indexes,
            [TableIndex {
                root_page: 5,
                columns: vec![0],
                unique: true,
                conflict: None,
            }]
        );
        let schema = Table::find(&[], "sqlite_schema").unwrap();
        assert!(schema.check_writable().is_err());
    }

    #[test]
    fn a_table_with_conflict_clauses_is_writable() {
        let sql = "CREATE TABLE u(a UNIQUE ON CONFLICT REPLACE, b NOT NULL ON CONFLICT IGNORE, \
            id INTEGER PRIMARY KEY ON CONFLICT FAIL)";
        let unique = entry(ObjectKind::Table, "u", 2, Some(sql));
        let mut autoindex = entry(ObjectKind::Index, "sqlite_autoindex_u_1", 5, None);
        autoindex.table_name = "u".into();
        let table = Table::find(&[unique, autoindex], "u").unwrap();
        assert_eq!(table.check_writable(), Ok(()));
        assert_eq!(
            table.columns[1].not_null_conflict,
            Some(ConflictAction::Ignore)
        );
        assert_eq!(table.rowid_conflict, Some(ConflictAction::Fail));
        assert_eq!(table.indexes[0].conflict, Some(ConflictAction::Replace));
        assert_eq!(table.conflict_of(None), Some(ConflictAction::Fail));
        assert_eq!(
            table.conflict_of(Some(&[0usize][..])),
            Some(ConflictAction::Replace)
        );
        assert_eq!(table.conflict_of(Some(&[1usize][..])), None);
        assert!(table.can_replace());
        let plain = entry(ObjectKind::Table, "p", 2, Some("CREATE TABLE p(a UNIQUE)"));
        let mut plain_index = entry(ObjectKind::Index, "sqlite_autoindex_p_1", 5, None);
        plain_index.table_name = "p".into();
        let plain = Table::find(&[plain, plain_index], "p").unwrap();
        assert!(!plain.can_replace());
    }

    #[test]
    fn the_schema_table_is_always_there() {
        for name in ["sqlite_schema", "SQLITE_MASTER"] {
            let table = Table::find(&[], name).unwrap();
            assert_eq!((table.name.as_str(), table.root_page), (name, 1));
            assert_eq!(table.columns.len(), 5);
            assert_eq!(table.column_index("rootpage"), Some(3));
        }
    }

    #[test]
    fn the_objects_that_are_not_a_readable_table() {
        let error = |entry| find(entry).unwrap_err();
        assert_eq!(
            Table::find(&[], "nope").unwrap_err(),
            Error::Sql("no such table: nope".into())
        );
        let index = entry(ObjectKind::Index, "i", 3, None);
        assert_eq!(error(index), Error::Sql("no such table: I".into()));
        let view = entry(ObjectKind::View, "v", 0, Some("CREATE VIEW v AS SELECT 1"));
        assert_eq!(error(view), unsupported("a view"));
        let virtual_table = entry(
            ObjectKind::Table,
            "f",
            0,
            Some("CREATE VIRTUAL TABLE f USING x"),
        );
        assert_eq!(error(virtual_table), unsupported("a virtual table"));
        let no_sql = entry(ObjectKind::Table, "t", 2, None);
        assert!(matches!(error(no_sql), Error::Corrupt(_)));
        let other_sql = entry(ObjectKind::Table, "t", 2, Some("SELECT 1"));
        assert!(matches!(error(other_sql), Error::Corrupt(_)));
        let empty_sql = entry(ObjectKind::Table, "t", 2, Some(""));
        assert!(matches!(error(empty_sql), Error::Corrupt(_)));
        let bad_sql = entry(ObjectKind::Table, "t", 2, Some("CREATE TABLE"));
        assert!(matches!(error(bad_sql), Error::Syntax(_)));
        let without_rowid = "CREATE TABLE t(a PRIMARY KEY) WITHOUT ROWID";
        let limited = entry(ObjectKind::Table, "t", 2, Some(without_rowid));
        assert!(matches!(error(limited), Error::Unsupported(_)));
    }

    #[test]
    fn a_computed_default_gives_each_row_its_value() {
        let sql = "CREATE TABLE t(a DEFAULT (1+1), b DEFAULT CURRENT_TIMESTAMP)";
        let table = find(entry(ObjectKind::Table, "t", 2, Some(sql))).unwrap();
        assert!(matches!(
            table.columns[1].default_value(),
            Err(Error::Unsupported(_))
        ));
        let one = find(entry(
            ObjectKind::Table,
            "t",
            2,
            Some("CREATE TABLE t(a DEFAULT (1+1))"),
        ))
        .unwrap();
        assert_eq!(one.row(1, Vec::new()).unwrap(), vec![Value::Integer(2)]);
    }

    #[test]
    fn the_temp_schema_table_names_find_the_schema_table() {
        for name in ["sqlite_temp_schema", "SQLITE_TEMP_MASTER"] {
            let table = Table::find(&[], name).unwrap();
            assert_eq!(table.name, name);
            assert_eq!(table.root_page, 1);
            assert_eq!(table.columns.len(), 5);
        }
        assert!(!is_temp_schema_name("sqlite_schema"));
    }
}
