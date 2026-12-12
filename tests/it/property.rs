//! Random statements on tables and indexes, checked against a model, against
//! the reference program, and against the rules of the file format.
//!
//! A case is a page size, a schema and 20 to 200 statements, all made from
//! one seed. rsqlite runs the statements on one file, and the reference
//! program runs them on another file. A model in the test (a `BTreeMap` from
//! rowid to row for each table, with the `UNIQUE` rules) follows the same
//! statements. The reference program is the judge of each statement: it
//! must accept or refuse it as the model does, and rsqlite must do the same.
//!
//! After each 10 statements (outside a transaction) and at the end:
//! - a scan by rsqlite gives the rows of the model;
//! - `WHERE column = value` on the indexed columns gives the rows of the
//!   model that have the value;
//! - the reference program reads the file of rsqlite: `PRAGMA
//!   integrity_check` is `ok` (this finds a page that is lost or used two
//!   times), and the rows and the lookups are the same.
//!
//! At the end, `DELETE` of all rows and `VACUUM` run on both files: the
//! file of rsqlite is not larger than the other file, plus 2 pages. (`VACUUM`
//! makes the file again, so this tests the size of the result of `VACUUM`. A
//! page that no tree needs is found by `integrity_check` before it.)
//!
//! In each case with pages of 512 bytes, a statement with many rows that have
//! overflow pages and a `DELETE` of all rows free more pages than one trunk
//! page of the free list holds. The test checks that the free list had two
//! trunk pages. The trees of a case are shallow: the deep trees are made in
//! `src/btree/tests_property.rs`.
//!
//! A panic in rsqlite is a failure too, with the same report.
//!
//! A failure prints the seed, the page size and the statements as SQL text,
//! after a try to make the list shorter. Variables:
//! - `RSQLITE_PROPERTY_CASES=<n>`: run n cases from a new start seed (the
//!   start seed is printed). Without it, a fixed list of seeds runs.
//! - `RSQLITE_PROPERTY_SEED=<seed>`: run the one case of this seed again.
//!
//! Left out of the generator:
//! - A `VACUUM` of a table with no rowid alias gives the rows new rowids in
//!   the reference program (1, 2, 3 and so on), when they are not these
//!   already. rsqlite keeps the rowids. SQLite allows this for a table with
//!   no `INTEGER PRIMARY KEY`. Then only rsqlite runs the `VACUUM`, so the
//!   two files keep the same rowids.
//! - An `INSERT` without a rowid in a table that has the rowid
//!   9223372036854775807. README.md names it: rsqlite says "unsupported", and
//!   the reference program tries other rowids. Nobody runs the statement.
//! - `UPDATE OR REPLACE` and `UPDATE OR IGNORE` of more than one row. The
//!   model does not follow the order in which a statement of many rows
//!   removes rows. These two forms only have the filter `rowid = x`.

use crate::random::Rng;
use crate::reference::{self, parse_quote_output, to_val, Sqlite3, TempDir, Val};
use rsqlite::Database;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The page sizes. The seed picks one: `seed % 4`.
const PAGE_SIZES: [usize; 4] = [512, 1024, 4096, 65536];

/// The number of cases of `cargo test` without a variable.
const FIXED_CASES: u64 = 12;

/// The number of tries of the shortener.
const SHORTEN_TRIES: usize = 200;

// ---------------------------------------------------------------------
// The schema

/// The declared type of a column. Each one has another affinity.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Decl {
    Integer,
    Text,
    Blob,
    Real,
    Numeric,
}

impl Decl {
    fn name(self) -> &'static str {
        match self {
            Decl::Integer => "INTEGER",
            Decl::Text => "TEXT",
            Decl::Blob => "BLOB",
            Decl::Real => "REAL",
            Decl::Numeric => "NUMERIC",
        }
    }

    /// A column that can hold a text or a blob of any size.
    fn is_long(self) -> bool {
        matches!(self, Decl::Text | Decl::Blob)
    }
}

/// A table `t<n>`: the columns `c0`, `c1` and so on, and a rowid alias `id`
/// when `alias` is true. `uniques` are the `UNIQUE` constraints.
#[derive(Clone, Debug)]
struct TableDef {
    alias: bool,
    cols: Vec<Decl>,
    uniques: Vec<Vec<usize>>,
}

#[derive(Clone, Debug)]
struct IndexDef {
    name: String,
    table: usize,
    cols: Vec<usize>,
    unique: bool,
}

#[derive(Clone, Debug)]
struct Case {
    seed: u64,
    page_size: usize,
    tables: Vec<TableDef>,
    indexes: Vec<IndexDef>,
}

fn table_name(table: usize) -> String {
    format!("t{table}")
}

fn column_list(cols: &[usize]) -> String {
    let names: Vec<String> = cols.iter().map(|c| format!("c{c}")).collect();
    names.join(", ")
}

impl IndexDef {
    fn sql(&self) -> String {
        format!(
            "CREATE {}INDEX {} ON {} ({})",
            if self.unique { "UNIQUE " } else { "" },
            self.name,
            table_name(self.table),
            column_list(&self.cols)
        )
    }
}

impl Case {
    /// The SQL that makes the schema. The reference program runs it on the
    /// two files, because rsqlite cannot set the page size.
    fn setup_sql(&self) -> String {
        let mut sql = format!("PRAGMA page_size = {};\n", self.page_size);
        for (t, table) in self.tables.iter().enumerate() {
            let mut parts = Vec::new();
            if table.alias {
                parts.push("id INTEGER PRIMARY KEY".to_string());
            }
            for (c, decl) in table.cols.iter().enumerate() {
                let single = table.uniques.iter().any(|u| u == &[c]);
                let unique = if single { " UNIQUE" } else { "" };
                parts.push(format!("c{c} {}{unique}", decl.name()));
            }
            for unique in table.uniques.iter().filter(|u| u.len() > 1) {
                parts.push(format!("UNIQUE ({})", column_list(unique)));
            }
            sql += &format!("CREATE TABLE {} ({});\n", table_name(t), parts.join(", "));
        }
        for index in &self.indexes {
            sql += &format!("{};\n", index.sql());
        }
        sql
    }

    fn scan_sql(&self, table: usize) -> String {
        let all: Vec<usize> = (0..self.tables[table].cols.len()).collect();
        format!(
            "SELECT rowid, {} FROM {} ORDER BY rowid",
            column_list(&all),
            table_name(table)
        )
    }
}

// ---------------------------------------------------------------------
// Statements

#[derive(Clone, Copy, Debug, PartialEq)]
enum Conflict {
    Abort,
    Replace,
    Ignore,
}

#[derive(Clone, Debug)]
enum Filter {
    All,
    Rowid(i64),
    Between(i64, i64),
    Eq(usize, Val),
}

#[derive(Clone, Debug)]
enum Target {
    Col(usize, Val),
    Rowid(i64),
}

#[derive(Clone, Debug)]
enum Stmt {
    Insert {
        table: usize,
        conflict: Conflict,
        rows: Vec<(Option<i64>, Vec<Val>)>,
    },
    Update {
        table: usize,
        conflict: Conflict,
        target: Target,
        filter: Filter,
    },
    Delete {
        table: usize,
        filter: Filter,
    },
    CreateIndex(IndexDef),
    DropIndex(String),
    Begin,
    Commit,
    Rollback,
    Vacuum,
}

/// A value as an SQL literal.
fn literal(value: &Val) -> String {
    match value {
        Val::Null => "NULL".to_string(),
        Val::Int(i64::MIN) => "-9223372036854775808".to_string(),
        Val::Int(i) => i.to_string(),
        Val::Real(r) => format!("{r:?}"),
        Val::Text(t) => format!("'{}'", t.replace('\'', "''")),
        Val::Blob(b) => {
            let hex: String = b.iter().map(|byte| format!("{byte:02X}")).collect();
            format!("X'{hex}'")
        }
    }
}

impl Conflict {
    fn sql(self) -> &'static str {
        match self {
            Conflict::Abort => "",
            Conflict::Replace => " OR REPLACE",
            Conflict::Ignore => " OR IGNORE",
        }
    }
}

impl Filter {
    fn sql(&self) -> String {
        match self {
            Filter::All => String::new(),
            Filter::Rowid(r) => format!(" WHERE rowid = {}", literal(&Val::Int(*r))),
            Filter::Between(a, b) => format!(
                " WHERE rowid BETWEEN {} AND {}",
                literal(&Val::Int(*a)),
                literal(&Val::Int(*b))
            ),
            Filter::Eq(c, v) => format!(" WHERE c{c} = {}", literal(v)),
        }
    }
}

impl Stmt {
    /// The SQL text of the statement.
    fn sql(&self, case: &Case) -> String {
        match self {
            Stmt::Insert {
                table,
                conflict,
                rows,
            } => {
                let all: Vec<usize> = (0..case.tables[*table].cols.len()).collect();
                let rows: Vec<String> = rows
                    .iter()
                    .map(|(rowid, values)| {
                        let rowid = rowid.map_or("NULL".to_string(), |r| literal(&Val::Int(r)));
                        let values: Vec<String> = values.iter().map(literal).collect();
                        format!("({rowid}, {})", values.join(", "))
                    })
                    .collect();
                format!(
                    "INSERT{} INTO {} (rowid, {}) VALUES {}",
                    conflict.sql(),
                    table_name(*table),
                    column_list(&all),
                    rows.join(", ")
                )
            }
            Stmt::Update {
                table,
                conflict,
                target,
                filter,
            } => {
                let set = match target {
                    Target::Col(c, v) => format!("c{c} = {}", literal(v)),
                    Target::Rowid(r) => format!("rowid = {}", literal(&Val::Int(*r))),
                };
                format!(
                    "UPDATE{} {} SET {set}{}",
                    conflict.sql(),
                    table_name(*table),
                    filter.sql()
                )
            }
            Stmt::Delete { table, filter } => {
                format!("DELETE FROM {}{}", table_name(*table), filter.sql())
            }
            Stmt::CreateIndex(index) => index.sql(),
            Stmt::DropIndex(name) => format!("DROP INDEX {name}"),
            Stmt::Begin => "BEGIN".to_string(),
            Stmt::Commit => "COMMIT".to_string(),
            Stmt::Rollback => "ROLLBACK".to_string(),
            Stmt::Vacuum => "VACUUM".to_string(),
        }
    }
}

// ---------------------------------------------------------------------
// The model

type Rows = BTreeMap<i64, Vec<Val>>;

/// What the model says about a statement.
#[derive(Debug, PartialEq)]
enum Verdict {
    /// Nobody runs the statement (see the top of this file).
    Skip,
    /// Only rsqlite runs the statement: a `VACUUM` of a table with no rowid
    /// alias and rowids that are not 1, 2, 3 and so on. The reference program
    /// then gives the rows new rowids, and rsqlite keeps them.
    OursOnly,
    Ok,
    /// An error. The text is what the reference program must say.
    Err(&'static str),
}

#[derive(Clone)]
struct Model {
    defs: Vec<TableDef>,
    rows: Vec<Rows>,
    indexes: Vec<IndexDef>,
    in_tx: bool,
    saved: Option<Box<Model>>,
}

/// The words of the messages of the reference program, for each error that
/// the generator makes.
const UNIQUE_FAILED: &str = "UNIQUE constraint failed";
const BEGIN_IN_TX: &str = "cannot start a transaction within a transaction";
const COMMIT_NO_TX: &str = "cannot commit - no transaction is active";
const ROLLBACK_NO_TX: &str = "cannot rollback - no transaction is active";
const VACUUM_IN_TX: &str = "cannot VACUUM from within a transaction";
const NO_SUCH_INDEX: &str = "no such index";

impl Model {
    fn new(case: &Case) -> Model {
        Model {
            defs: case.tables.clone(),
            rows: vec![Rows::new(); case.tables.len()],
            indexes: case.indexes.clone(),
            in_tx: false,
            saved: None,
        }
    }

    /// The column sets that must be different: the constraints and the
    /// `UNIQUE` indexes of the table.
    fn unique_sets(&self, table: usize) -> Vec<Vec<usize>> {
        let mut sets = self.defs[table].uniques.clone();
        for index in &self.indexes {
            if index.unique && index.table == table {
                sets.push(index.cols.clone());
            }
        }
        sets
    }

    /// The other rows that stop a row with this rowid and these values. A
    /// `NULL` is different from each value.
    fn conflicts(&self, table: usize, rowid: i64, row: &[Val], own: Option<i64>) -> Vec<i64> {
        let mut found = Vec::new();
        if Some(rowid) != own && self.rows[table].contains_key(&rowid) {
            found.push(rowid);
        }
        for set in self.unique_sets(table) {
            if set.iter().any(|c| row[*c] == Val::Null) {
                continue;
            }
            for (other, values) in &self.rows[table] {
                let same = set.iter().all(|c| values[*c] == row[*c]);
                if same && Some(*other) != own && !found.contains(other) {
                    found.push(*other);
                }
            }
        }
        found
    }

    /// The rowids that a filter selects, in order.
    fn select(&self, table: usize, filter: &Filter) -> Vec<i64> {
        let rows = &self.rows[table];
        match filter {
            Filter::All => rows.keys().copied().collect(),
            Filter::Rowid(r) => rows.keys().copied().filter(|k| k == r).collect(),
            Filter::Between(a, b) => rows.keys().copied().filter(|k| a <= k && k <= b).collect(),
            Filter::Eq(c, v) => rows
                .iter()
                .filter(|(_, row)| row[*c] == *v)
                .map(|(k, _)| *k)
                .collect(),
        }
    }

    /// Run a statement on the model.
    fn apply(&mut self, stmt: &Stmt) -> Verdict {
        match stmt {
            Stmt::Begin if self.in_tx => Verdict::Err(BEGIN_IN_TX),
            Stmt::Begin => {
                let mut saved = self.clone();
                saved.saved = None;
                self.saved = Some(Box::new(saved));
                self.in_tx = true;
                Verdict::Ok
            }
            Stmt::Commit if !self.in_tx => Verdict::Err(COMMIT_NO_TX),
            Stmt::Rollback if !self.in_tx => Verdict::Err(ROLLBACK_NO_TX),
            Stmt::Commit => {
                self.saved = None;
                self.in_tx = false;
                Verdict::Ok
            }
            Stmt::Rollback => {
                *self = *self.saved.take().expect("a transaction has a saved model");
                Verdict::Ok
            }
            Stmt::Vacuum if self.in_tx => Verdict::Err(VACUUM_IN_TX),
            Stmt::Vacuum => {
                let renumbered = self.defs.iter().zip(&self.rows).any(|(def, rows)| {
                    !def.alias && rows.keys().copied().ne(1..=rows.len() as i64)
                });
                if renumbered {
                    Verdict::OursOnly
                } else {
                    Verdict::Ok
                }
            }
            Stmt::CreateIndex(index) => {
                if index.unique {
                    let mut seen: Vec<Vec<&Val>> = Vec::new();
                    for row in self.rows[index.table].values() {
                        let key: Vec<&Val> = index.cols.iter().map(|c| &row[*c]).collect();
                        if key.contains(&&Val::Null) {
                            continue;
                        }
                        if seen.contains(&key) {
                            return Verdict::Err(UNIQUE_FAILED);
                        }
                        seen.push(key);
                    }
                }
                self.indexes.push(index.clone());
                Verdict::Ok
            }
            Stmt::DropIndex(name) => {
                let before = self.indexes.len();
                self.indexes.retain(|index| &index.name != name);
                if self.indexes.len() == before {
                    return Verdict::Err(NO_SUCH_INDEX);
                }
                Verdict::Ok
            }
            Stmt::Delete { table, filter } => {
                for rowid in self.select(*table, filter) {
                    self.rows[*table].remove(&rowid);
                }
                Verdict::Ok
            }
            Stmt::Insert {
                table,
                conflict,
                rows,
            } => self.insert(*table, *conflict, rows),
            Stmt::Update {
                table,
                conflict,
                target,
                filter,
            } => self.update(*table, *conflict, target, filter),
        }
    }

    fn insert(
        &mut self,
        table: usize,
        conflict: Conflict,
        rows: &[(Option<i64>, Vec<Val>)],
    ) -> Verdict {
        let before = self.rows[table].clone();
        for (rowid, values) in rows {
            let rowid = match rowid {
                Some(rowid) => *rowid,
                None => match self.rows[table].keys().next_back().copied() {
                    // The reference program tries other rowids here and
                    // rsqlite says "unsupported" (see the top of this
                    // file): nobody runs the statement.
                    Some(i64::MAX) => {
                        self.rows[table] = before;
                        return Verdict::Skip;
                    }
                    Some(max) => max + 1,
                    None => 1,
                },
            };
            let found = self.conflicts(table, rowid, values, None);
            if !found.is_empty() {
                match conflict {
                    Conflict::Abort => {
                        self.rows[table] = before;
                        return Verdict::Err(UNIQUE_FAILED);
                    }
                    Conflict::Ignore => continue,
                    Conflict::Replace => {
                        for other in found {
                            self.rows[table].remove(&other);
                        }
                    }
                }
            }
            self.rows[table].insert(rowid, values.clone());
        }
        Verdict::Ok
    }

    fn update(
        &mut self,
        table: usize,
        conflict: Conflict,
        target: &Target,
        filter: &Filter,
    ) -> Verdict {
        let before = self.rows[table].clone();
        for rowid in self.select(table, filter) {
            let mut row = self.rows[table][&rowid].clone();
            let new_rowid = match target {
                Target::Col(c, v) => {
                    row[*c] = v.clone();
                    rowid
                }
                Target::Rowid(r) => *r,
            };
            let found = self.conflicts(table, new_rowid, &row, Some(rowid));
            if !found.is_empty() {
                match conflict {
                    Conflict::Abort => {
                        self.rows[table] = before;
                        return Verdict::Err(UNIQUE_FAILED);
                    }
                    Conflict::Ignore => continue,
                    Conflict::Replace => {
                        for other in found {
                            self.rows[table].remove(&other);
                        }
                    }
                }
            }
            self.rows[table].remove(&rowid);
            self.rows[table].insert(new_rowid, row);
        }
        Verdict::Ok
    }
}

// ---------------------------------------------------------------------
// The size of a record

fn varint_len(n: u64) -> usize {
    match n {
        0..=0x7f => 1,
        0x80..=0x3fff => 2,
        0x4000..=0x1f_ffff => 3,
        _ => 4,
    }
}

/// The serial type of a value and the size of its bytes in a record.
fn serial(value: &Val) -> (u64, usize) {
    match value {
        Val::Null => (0, 0),
        Val::Int(0) => (8, 0),
        Val::Int(1) => (9, 0),
        Val::Int(i) => {
            let (bytes, code) = if i8::try_from(*i).is_ok() {
                (1, 1)
            } else if i16::try_from(*i).is_ok() {
                (2, 2)
            } else if (-(1 << 23)..1 << 23).contains(i) {
                (3, 3)
            } else if i32::try_from(*i).is_ok() {
                (4, 4)
            } else if (-(1 << 47)..1 << 47).contains(i) {
                (6, 5)
            } else {
                (8, 6)
            };
            (code, bytes)
        }
        Val::Real(_) => (7, 8),
        Val::Blob(b) => (12 + 2 * b.len() as u64, b.len()),
        Val::Text(t) => (13 + 2 * t.len() as u64, t.len()),
    }
}

/// The size of the record of a row: the header and the values. A rowid
/// alias column is `NULL` in the record.
fn record_len(alias: bool, values: &[Val]) -> usize {
    let mut header = 1;
    let mut body = 0;
    let alias_null = if alias { Some(Val::Null) } else { None };
    for value in alias_null.iter().chain(values) {
        let (code, bytes) = serial(value);
        header += varint_len(code);
        body += bytes;
    }
    if header > 127 {
        header += 1;
    }
    header + body
}

// ---------------------------------------------------------------------
// The generator

/// A small value that fits the declared type, so a value stays as it is
/// after the affinity of the column. A real is never a whole number: `1`
/// and `1.0` would be equal keys, and the model compares the types.
fn small_value(rng: &mut Rng, decl: Decl) -> Val {
    const TEXTS: [&str; 8] = ["", "a", "b", "ab", "abc", "it's", "zz", "A"];
    if rng.chance(12) {
        return Val::Null;
    }
    let int = |rng: &mut Rng| {
        if rng.chance(75) {
            Val::Int(rng.between(-1, 4))
        } else {
            const WIDE: [i64; 10] = [
                127,
                -129,
                32768,
                8_388_608,
                2_147_483_648,
                -2_147_483_649,
                140_737_488_355_328,
                1 << 60,
                i64::MAX,
                i64::MIN,
            ];
            Val::Int(*rng.pick(&WIDE))
        }
    };
    let real = |rng: &mut Rng| Val::Real(rng.between(-3, 6) as f64 + 0.5);
    let text = |rng: &mut Rng| {
        if rng.chance(70) {
            Val::Text(rng.pick(&TEXTS).to_string())
        } else {
            let letter = char::from(b'a' + rng.below(3) as u8);
            Val::Text(letter.to_string().repeat(rng.below(40)))
        }
    };
    match decl {
        Decl::Integer => int(rng),
        Decl::Real => real(rng),
        Decl::Text => text(rng),
        Decl::Numeric => {
            if rng.chance(60) {
                int(rng)
            } else {
                real(rng)
            }
        }
        Decl::Blob => match rng.below(4) {
            0 => int(rng),
            1 => real(rng),
            2 => text(rng),
            _ => Val::Blob((0..rng.below(8)).map(|_| rng.below(4) as u8).collect()),
        },
    }
}

/// A blob or a text of `length` bytes.
fn long_value_of(blob: bool, length: usize) -> Val {
    if blob {
        Val::Blob(vec![b'a'; length])
    } else {
        Val::Text("a".repeat(length))
    }
}

/// A value of `length` bytes for a column that holds a text or a blob. The
/// letter changes, so a few big values are equal and most are not.
fn long_value(decl: Decl, rng: &mut Rng, length: usize) -> Val {
    let letter = b'a' + rng.below(3) as u8;
    if decl == Decl::Blob && rng.chance(50) {
        Val::Blob(vec![letter; length])
    } else {
        Val::Text(char::from(letter).to_string().repeat(length))
    }
}

/// A row. A row that is `big` has a text or a blob of a size at one of the
/// limits of the page: the payload that is one byte below, equal and one
/// byte over the limit of a table leaf; a key near the limit of an index
/// page; and a payload of one, two or three overflow pages, one byte below,
/// equal and over the size that makes the last overflow page full.
fn make_row(rng: &mut Rng, page_size: usize, def: &TableDef, big: bool) -> Vec<Val> {
    let mut row: Vec<Val> = def.cols.iter().map(|d| small_value(rng, *d)).collect();
    let longs: Vec<usize> = (0..row.len()).filter(|c| def.cols[*c].is_long()).collect();
    if !big || longs.is_empty() {
        return row;
    }
    let col = *rng.pick(&longs);
    let max_local = page_size - 35;
    let min_local = (page_size - 12) * 32 / 255 - 23;
    let index_local = (page_size - 12) * 64 / 255 - 23;
    let delta = rng.between(-1, 1);
    let target = match rng.below(3) {
        0 => max_local as i64 + delta,
        1 => 0,
        _ => {
            let most = if page_size > 4096 { 2 } else { 3 };
            (min_local + rng.between(1, most) as usize * (page_size - 4)) as i64 + delta
        }
    };
    let decl = def.cols[col];
    if target == 0 {
        // A key of an index on this column: the text, a rowid of one byte.
        let length = (index_local as i64 - 4 + rng.between(-2, 2)) as usize;
        row[col] = long_value(decl, rng, length);
        return row;
    }
    // The record has a header too: the longest value that does not make the
    // record larger than the target gives exactly the target.
    let as_blob = decl == Decl::Blob && rng.chance(50);
    let mut best = 0;
    for length in (0..=target as usize).rev() {
        row[col] = long_value_of(as_blob, length);
        if record_len(def.alias, &row) as i64 <= target {
            best = length;
            break;
        }
    }
    row[col] = long_value_of(as_blob, best);
    row
}

/// A rowid. It is an existing one, a dense one, one near 0, one near the
/// limits of 64 bits or a sparse one.
fn pick_rowid(rng: &mut Rng, model: &Model, table: usize) -> i64 {
    let rows = &model.rows[table];
    match rng.below(100) {
        0..=29 if !rows.is_empty() => *rows.keys().nth(rng.below(rows.len())).unwrap(),
        0..=54 => rng.between(1, 300),
        55..=64 => rng.between(-3, 3),
        65..=74 => i64::MIN + rng.between(0, 3),
        75..=79 => i64::MAX - rng.between(0, 3),
        80..=89 => rng.next() as i64,
        _ => rng.between(0, 40) << rng.below(40),
    }
}

fn pick_conflict(rng: &mut Rng) -> Conflict {
    match rng.below(100) {
        0..=69 => Conflict::Abort,
        70..=84 => Conflict::Replace,
        _ => Conflict::Ignore,
    }
}

fn pick_filter(rng: &mut Rng, model: &Model, table: usize, all_chance: usize) -> Filter {
    let rows = &model.rows[table];
    let some_row = |rng: &mut Rng| {
        let at = rng.below(rows.len());
        (
            rows.keys().nth(at).copied().unwrap(),
            rows.values().nth(at).unwrap(),
        )
    };
    match rng.below(100) {
        n if n < all_chance => Filter::All,
        n if n < all_chance + 25 => Filter::Rowid(pick_rowid(rng, model, table)),
        n if n < all_chance + 55 && !rows.is_empty() => {
            // A range of existing rowids: a part of the table.
            let (a, _) = some_row(rng);
            let (b, _) = some_row(rng);
            Filter::Between(a.min(b), a.max(b))
        }
        n if n < all_chance + 65 => {
            let (a, b) = (pick_rowid(rng, model, table), pick_rowid(rng, model, table));
            Filter::Between(a.min(b), a.max(b))
        }
        _ if !rows.is_empty() => {
            let (rowid, row) = some_row(rng);
            let c = rng.below(row.len());
            if row[c] == Val::Null {
                Filter::Rowid(rowid)
            } else {
                Filter::Eq(c, row[c].clone())
            }
        }
        _ => Filter::All,
    }
}

/// The statements of one case, made with a model that follows them, so the
/// statements use rows that exist.
fn make_statements(rng: &mut Rng, case: &Case) -> Vec<Stmt> {
    let count = 20 + rng.below(181);
    let mut model = Model::new(case);
    let mut out = Vec::new();
    let mut next_index = 0;
    let mut bulk_done = case.page_size != BULK_PAGE;
    while out.len() < count {
        if !bulk_done && out.len() >= count / 2 {
            // Many pages become free at one time, outside a transaction.
            bulk_done = true;
            for stmt in make_bulk(rng, case) {
                model.apply(&stmt);
                out.push(stmt);
            }
            continue;
        }
        let phase = out.len() * 3 / count;
        if rng.chance(9) {
            // A transaction with one to five statements.
            out.push(Stmt::Begin);
            model.apply(&Stmt::Begin);
            for _ in 0..1 + rng.below(5) {
                let stmt = make_statement(rng, case, &model, phase, &mut next_index, true);
                model.apply(&stmt);
                out.push(stmt);
            }
            let end = if rng.chance(50) {
                Stmt::Commit
            } else {
                Stmt::Rollback
            };
            model.apply(&end);
            out.push(end);
        } else {
            let stmt = make_statement(rng, case, &model, phase, &mut next_index, false);
            model.apply(&stmt);
            out.push(stmt);
        }
    }
    out
}

/// The page size that has the bulk phase. A trunk page of the free list
/// holds about 120 page numbers with pages of 512 bytes. A larger page needs
/// many more rows to fill two trunk pages, and the report of a failure would
/// be very long.
const BULK_PAGE: usize = 512;

/// A statement with many rows that have overflow pages, and then `DELETE` of
/// all rows of the table. The free list then has two trunk pages at least
/// (the run checks this). Each row has `NULL` in the other columns, so no
/// `UNIQUE` rule stops the statement.
fn make_bulk(rng: &mut Rng, case: &Case) -> Vec<Stmt> {
    let table = rng.below(case.tables.len());
    let def = &case.tables[table];
    let long = (0..def.cols.len())
        .find(|c| def.cols[*c].is_long())
        .unwrap();
    // A row has three overflow pages, and ten rows share a leaf page. So 60
    // rows free about 185 pages: more than one trunk page holds.
    let (length, count) = (1500, 60);
    let rows = (0..count)
        .map(|i| {
            let mut row = vec![Val::Null; def.cols.len()];
            row[long] = Val::Text(format!("{i:05}{}", "a".repeat(length)));
            (Some(1_000_000 + i as i64), row)
        })
        .collect();
    vec![
        Stmt::Insert {
            table,
            conflict: Conflict::Replace,
            rows,
        },
        Stmt::Delete {
            table,
            filter: Filter::All,
        },
    ]
}

/// One statement. The table grows in the first third, then it grows and
/// shrinks, then it shrinks. A case has 200 statements at most, so its
/// trees stay shallow (mostly two levels). The deep trees are made by
/// `src/btree/tests_property.rs`.
fn make_statement(
    rng: &mut Rng,
    case: &Case,
    model: &Model,
    phase: usize,
    next_index: &mut usize,
    in_tx: bool,
) -> Stmt {
    let table = rng.below(case.tables.len());
    let def = &case.tables[table];
    let (insert, update, delete) = [(62, 80, 88), (40, 62, 88), (18, 34, 90)][phase];
    let roll = rng.below(100);
    if roll < insert {
        make_insert(rng, case, model, table)
    } else if roll < update {
        let conflict = pick_conflict(rng);
        let rowid_target = rng.chance(25);
        let (target, filter) = if rowid_target || conflict != Conflict::Abort {
            let filter = Filter::Rowid(pick_rowid(rng, model, table));
            let target = if rowid_target {
                Target::Rowid(pick_rowid(rng, model, table))
            } else {
                let c = rng.below(def.cols.len());
                Target::Col(c, small_value(rng, def.cols[c]))
            };
            (target, filter)
        } else {
            let c = rng.below(def.cols.len());
            let big = rng.chance(8);
            let row = make_row(rng, case.page_size, def, big);
            (
                Target::Col(c, row[c].clone()),
                pick_filter(rng, model, table, 5),
            )
        };
        let conflict = if matches!(filter, Filter::Rowid(_)) {
            conflict
        } else {
            Conflict::Abort
        };
        Stmt::Update {
            table,
            conflict,
            target,
            filter,
        }
    } else if roll < delete {
        let all = if phase == 2 { 12 } else { 4 };
        Stmt::Delete {
            table,
            filter: pick_filter(rng, model, table, all),
        }
    } else if roll < 97 || in_tx {
        if !model.indexes.is_empty() && rng.chance(45) {
            Stmt::DropIndex(rng.pick(&model.indexes).name.clone())
        } else {
            *next_index += 1;
            Stmt::CreateIndex(make_index(rng, case, format!("n{next_index}")))
        }
    } else {
        Stmt::Vacuum
    }
}

fn make_insert(rng: &mut Rng, case: &Case, model: &Model, table: usize) -> Stmt {
    let def = &case.tables[table];
    let count = match rng.below(100) {
        0..=54 => 1,
        55..=84 => 2 + rng.below(7),
        _ => 10 + rng.below(if case.page_size < 4096 { 110 } else { 250 }),
    };
    // A big row is rare in a statement with many rows, and in a big page.
    let big_chance = if count > 1 || case.page_size > 4096 {
        3
    } else {
        10
    };
    let mode = rng.below(100);
    let base = pick_rowid(rng, model, table);
    let rows = (0..count)
        .map(|i| {
            let rowid = match mode {
                0..=39 => None,
                40..=64 => Some(base.saturating_add(i as i64)),
                _ => Some(pick_rowid(rng, model, table)),
            };
            let big = rng.chance(big_chance);
            (rowid, make_row(rng, case.page_size, def, big))
        })
        .collect();
    Stmt::Insert {
        table,
        conflict: pick_conflict(rng),
        rows,
    }
}

fn make_index(rng: &mut Rng, case: &Case, name: String) -> IndexDef {
    let table = rng.below(case.tables.len());
    let width = case.tables[table].cols.len();
    let first = rng.below(width);
    let mut cols = vec![first];
    if rng.chance(40) {
        cols.push((first + 1 + rng.below(width - 1)) % width);
    }
    IndexDef {
        name,
        table,
        cols,
        unique: rng.chance(30),
    }
}

fn make_case(seed: u64) -> Case {
    let mut rng = Rng::from_seed(seed);
    let page_size = PAGE_SIZES[(seed % 4) as usize];
    let mut tables = Vec::new();
    for _ in 0..1 + rng.below(2) {
        let width = 2 + rng.below(3);
        let mut cols: Vec<Decl> = (0..width)
            .map(|_| {
                *rng.pick(&[
                    Decl::Integer,
                    Decl::Text,
                    Decl::Blob,
                    Decl::Real,
                    Decl::Numeric,
                ])
            })
            .collect();
        if !cols.iter().any(|d| d.is_long()) {
            cols[0] = Decl::Text;
        }
        let mut uniques = Vec::new();
        if rng.chance(30) {
            uniques.push(vec![rng.below(width)]);
        }
        if rng.chance(15) {
            uniques.push(vec![0, 1]);
        }
        tables.push(TableDef {
            alias: rng.chance(50),
            cols,
            uniques,
        });
    }
    let case = Case {
        seed,
        page_size,
        tables,
        indexes: Vec::new(),
    };
    let mut indexes = Vec::new();
    for n in 0..rng.below(4) {
        indexes.push(make_index(&mut rng, &case, format!("i{n}")));
    }
    Case { indexes, ..case }
}

// ---------------------------------------------------------------------
// The run

/// Run SQL queries on the reference program, one process for all of them.
/// Returns the rows of each query.
fn query_all(db: &Path, queries: &[String]) -> Result<Vec<Vec<Vec<Val>>>, String> {
    let mut script = String::new();
    for (index, query) in queries.iter().enumerate() {
        script += &format!("SELECT '#query', {index};\n{query};\n");
    }
    let mut out: Vec<Vec<Vec<Val>>> = Vec::new();
    for row in reference::query(db, &script)? {
        if row == [Val::Text("#query".into()), Val::Int(out.len() as i64)] {
            out.push(Vec::new());
        } else {
            out.last_mut().expect("the first row is a marker").push(row);
        }
    }
    Ok(out)
}

/// The two values must be equal: the error says what and shows both.
fn same<T: PartialEq + std::fmt::Debug>(what: &str, got: &T, want: &T) -> Result<(), String> {
    if got == want {
        return Ok(());
    }
    Err(format!("{what}:\n  got:  {got:?}\n  want: {want:?}"))
}

/// The rows of the model of a table, as a scan gives them.
fn model_rows(model: &Model, table: usize) -> Vec<Vec<Val>> {
    model.rows[table]
        .iter()
        .map(|(rowid, row)| {
            let mut out = vec![Val::Int(*rowid)];
            out.extend(row.iter().cloned());
            out
        })
        .collect()
}

/// `WHERE column = value` on the first columns of each index (and of each
/// `UNIQUE` constraint): the SQL, and the rowids that the model gives.
fn lookups(model: &Model, case: &Case) -> Vec<(String, Vec<Vec<Val>>)> {
    let mut sets: Vec<(usize, Vec<usize>)> = Vec::new();
    for (t, def) in case.tables.iter().enumerate() {
        sets.extend(def.uniques.iter().map(|u| (t, u.clone())));
    }
    sets.extend(model.indexes.iter().map(|i| (i.table, i.cols.clone())));
    let mut out = Vec::new();
    for (table, cols) in sets {
        let rows = &model.rows[table];
        if rows.is_empty() {
            continue;
        }
        // The first, the middle and the last row, and a value that no row has.
        let mut probes: Vec<Vec<Val>> = [0, rows.len() / 2, rows.len() - 1]
            .iter()
            .map(|at| {
                let row = rows.values().nth(*at).unwrap();
                cols.iter().map(|c| row[*c].clone()).collect()
            })
            .collect();
        probes.push(vec![Val::Text("none".into()); cols.len()]);
        for probe in probes {
            if probe.contains(&Val::Null) {
                continue;
            }
            let terms: Vec<String> = cols
                .iter()
                .zip(&probe)
                .map(|(c, v)| format!("c{c} = {}", literal(v)))
                .collect();
            let sql = format!(
                "SELECT rowid FROM {} WHERE {} ORDER BY rowid",
                table_name(table),
                terms.join(" AND ")
            );
            let want = rows
                .iter()
                .filter(|(_, row)| cols.iter().zip(&probe).all(|(c, v)| row[*c] == *v))
                .map(|(rowid, _)| vec![Val::Int(*rowid)])
                .collect();
            out.push((sql, want));
        }
    }
    out
}

struct Run<'a> {
    case: &'a Case,
    model: Model,
    /// The files: rsqlite changes `ours`, the reference program `theirs`.
    ours_path: std::path::PathBuf,
    theirs_path: std::path::PathBuf,
    ours: Database,
    theirs: Sqlite3,
    /// The number of statements since the last check.
    since_check: usize,
    /// The most free pages that the file of rsqlite had after a statement
    /// outside a transaction.
    max_free: u32,
    _dir: TempDir,
}

impl<'a> Run<'a> {
    fn start(case: &'a Case) -> Result<Run<'a>, String> {
        let dir = TempDir::new("property");
        let (ours_path, theirs_path) = (dir.file("ours.db"), dir.file("theirs.db"));
        reference::exec(&ours_path, &case.setup_sql())?;
        reference::exec(&theirs_path, &case.setup_sql())?;
        let ours = Database::open(&ours_path).map_err(|e| format!("open: {e}"))?;
        let mut theirs = Sqlite3::open(&theirs_path);
        theirs.run(".mode quote --escape off");
        Ok(Run {
            case,
            model: Model::new(case),
            ours_path,
            theirs_path,
            ours,
            theirs,
            since_check: 0,
            max_free: 0,
            _dir: dir,
        })
    }

    /// Run one statement in the three places. The reference program must
    /// accept it or refuse it as the model says, and rsqlite as well.
    fn step(&mut self, stmt: &Stmt) -> Result<(), String> {
        let sql = stmt.sql(self.case);
        let verdict = self.model.apply(stmt);
        if verdict == Verdict::Skip {
            return Ok(());
        }
        let theirs = if verdict == Verdict::OursOnly {
            String::new()
        } else {
            self.theirs.run(&format!("{sql};"))
        };
        let theirs_ok = theirs.trim().is_empty();
        let ours = self.ours.query(&sql).map(|_| ());
        let ours_ok = ours.is_ok();
        let model_ok = matches!(verdict, Verdict::Ok | Verdict::OursOnly);
        let detail = format!(
            "{sql}\n  reference: {:?}\n  rsqlite: {ours:?}",
            theirs.trim()
        );
        same(
            &format!("the reference program accepts: {detail}"),
            &theirs_ok,
            &model_ok,
        )?;
        same(&format!("rsqlite accepts: {detail}"), &ours_ok, &model_ok)?;
        if let Verdict::Err(word) = &verdict {
            let want = reference_message(&theirs);
            same(
                &format!("the message of the reference program has the words: {detail}"),
                &want.contains(word),
                &true,
            )?;
            if let Err(e) = &ours {
                same(
                    &format!("rsqlite gives the message of the reference program: {detail}"),
                    &e.to_string(),
                    &want,
                )?;
            }
        }
        self.since_check += 1;
        if !self.model.in_tx {
            self.max_free = self.max_free.max(free_pages(&self.ours_path));
        }
        Ok(())
    }

    /// All the checks of the top of this file.
    fn check(&mut self) -> Result<(), String> {
        self.since_check = 0;
        let case = self.case;
        let tables = case.tables.len();
        let lookups = lookups(&self.model, case);
        let mut queries = vec!["PRAGMA integrity_check".to_string()];
        queries.extend((0..tables).map(|t| case.scan_sql(t)));
        queries.extend(lookups.iter().map(|(sql, _)| sql.clone()));
        let mut want: Vec<Vec<Vec<Val>>> = vec![vec![vec![Val::Text("ok".into())]]];
        want.extend((0..tables).map(|t| model_rows(&self.model, t)));
        want.extend(lookups.iter().map(|(_, rows)| rows.clone()));
        // The reference program reads the file of rsqlite.
        let got = query_all(&self.ours_path, &queries)?;
        for (i, query) in queries.iter().enumerate() {
            same(
                &format!("the reference program reads the file of rsqlite: {query}"),
                &got[i],
                &want[i],
            )?;
        }
        // rsqlite reads its own file.
        for (query, want) in queries.iter().zip(&want).skip(1) {
            let result = self
                .ours
                .query(query)
                .map_err(|e| format!("{query}: {e}"))?;
            let rows: Vec<Vec<Val>> = result
                .rows
                .iter()
                .map(|row| row.iter().map(to_val).collect())
                .collect();
            same(&format!("rsqlite reads its file: {query}"), &rows, want)?;
        }
        // The file of the reference program is the model too.
        for (t, rows) in want.iter().skip(1).take(tables).enumerate() {
            let out = self.theirs.run(&format!("{};", case.scan_sql(t)));
            let theirs = parse_quote_output(&out)?;
            same("the reference program reads its own file", &theirs, rows)?;
        }
        Ok(())
    }

    /// Run the statements, with a check after each 10 of them (outside a
    /// transaction), and then the checks at the end.
    /// Returns the most free pages that the file of rsqlite had after a
    /// statement.
    fn run(&mut self, stmts: &[Stmt], fault: Fault) -> Result<u32, String> {
        for stmt in stmts {
            self.step(stmt)?;
            if fault == Fault::Model && self.since_check == 3 {
                // A fault in the model: a row that the model forgets.
                let rows = &mut self.model.rows[0];
                if let Some(first) = rows.keys().next().copied() {
                    rows.remove(&first);
                }
            }
            if fault == Fault::Panic && self.since_check == 3 {
                panic!("a fault on purpose: a panic after three statements");
            }
            if self.since_check >= 10 && !self.model.in_tx {
                self.check()?;
            }
        }
        if self.model.in_tx {
            self.step(&Stmt::Commit)?;
        }
        self.check()?;
        // No rows and a `VACUUM`: the file is made again. It must be as small
        // as the file that the reference program makes. (This does not find a
        // page that no tree needs: `VACUUM` drops it. The checks before it
        // find such a page, with `integrity_check`.)
        for table in 0..self.case.tables.len() {
            self.step(&Stmt::Delete {
                table,
                filter: Filter::All,
            })?;
        }
        self.step(&Stmt::Vacuum)?;
        self.check()?;
        let size = |path: &Path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let page = self.case.page_size as u64;
        let (ours, theirs) = (size(&self.ours_path), size(&self.theirs_path));
        same(
            &format!("the file of rsqlite ({ours} bytes) is larger than the other file ({theirs} bytes) plus 2 pages"),
            &(ours <= theirs + 2 * page),
            &true,
        )?;
        Ok(self.max_free)
    }
}

/// A fault that a test puts in a run, to test the report of a failure.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The model forgets a row.
    Model,
    /// The run panics, as a panic in rsqlite would.
    Panic,
}

/// The count of free pages in the header of the file (bytes 36 to 39).
fn free_pages(path: &Path) -> u32 {
    use std::io::Read;
    let mut header = [0u8; 40];
    let mut file = std::fs::File::open(path).expect("open the file of rsqlite");
    file.read_exact(&mut header).expect("read the header");
    u32::from_be_bytes([header[36], header[37], header[38], header[39]])
}

/// The text of a panic.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    match (
        payload.downcast_ref::<&str>(),
        payload.downcast_ref::<String>(),
    ) {
        (Some(text), _) => text.to_string(),
        (_, Some(text)) => text.clone(),
        _ => "a panic with no text".to_string(),
    }
}

/// Run the statements of a case on a new pair of files. `fault` puts a fault
/// in the run, for the test of the failure report. A panic (in rsqlite, or
/// in the test) is a failure like the others: without this, the thread ends
/// and the report has no seed and no statements.
fn replay(case: &Case, stmts: &[Stmt], fault: Fault) -> Result<u32, String> {
    let run = std::panic::catch_unwind(|| Run::start(case)?.run(stmts, fault));
    run.unwrap_or_else(|payload| Err(format!("panic: {}", panic_text(&*payload))))
}

/// A shorter list that still fails: leave out a part of the list after the
/// other, from the end, and keep the list without the part while `fails` is
/// true. The part is half of the list first, then a quarter, and so on down
/// to one item. At most `tries` calls of `fails`.
fn shorten<T: Clone>(items: &[T], tries: usize, fails: &mut dyn FnMut(&[T]) -> bool) -> Vec<T> {
    let mut list = items.to_vec();
    let mut used = 0;
    let mut part = list.len().div_ceil(2).max(1);
    loop {
        let mut end = list.len();
        while end > 0 && used < tries {
            let start = end.saturating_sub(part);
            let mut shorter = list.clone();
            shorter.drain(start..end);
            used += 1;
            if fails(&shorter) {
                list = shorter;
            }
            end = start;
        }
        if part == 1 || used >= tries {
            return list;
        }
        part = (part / 2).max(1);
    }
}

/// The text of a failure: the seed, the page size, the schema, the
/// statements and the detail.
fn report(case: &Case, stmts: &[Stmt], detail: &str) -> String {
    let mut text = format!(
        "property test failed\nRSQLITE_PROPERTY_SEED={}\npage size: {}\n\n\
         -- To run it by hand: the reference program makes the file from the\n\
         -- schema (rsqlite cannot set the page size), and then each program\n\
         -- runs the statements on a copy of the file.\n\
         -- schema\n{}\n-- {} statements\n",
        case.seed,
        case.page_size,
        case.setup_sql(),
        stmts.len()
    );
    for stmt in stmts {
        text += &format!("{};\n", stmt.sql(case));
    }
    text + &format!("\n{detail}\n")
}

/// Run the case of one seed. On a failure, the error is the report, with the
/// shortened list of statements. On success, the result is the most free
/// pages that the file had.
fn run_seed(seed: u64, fault: Fault) -> Result<u32, String> {
    let case = make_case(seed);
    let stmts = make_statements(&mut Rng::from_seed(seed ^ 0x5eed), &case);
    let first = match replay(&case, &stmts, fault) {
        Ok(free) => return Ok(free),
        Err(first) => first,
    };
    let short = shorten(&stmts, SHORTEN_TRIES, &mut |list| {
        replay(&case, list, fault).is_err()
    });
    let detail = replay(&case, &short, fault).err().unwrap_or(first);
    Err(report(&case, &short, &detail))
}

/// The message in the output of the reference program for a failed statement:
/// the first line, with the words before the first colon ("Runtime error near
/// line 3:") and the code at the end ("(19)") left out.
fn reference_message(output: &str) -> String {
    let line = output.lines().next().unwrap_or("").trim();
    let text = line.split_once(": ").map_or(line, |(_, rest)| rest);
    match text.rsplit_once(" (") {
        Some((head, code)) if code.trim_end_matches(')').parse::<u32>().is_ok() => head.into(),
        _ => text.into(),
    }
}

/// The seeds to run, and the first line of the report.
fn seeds() -> (Vec<u64>, String) {
    let number = |name: &str| {
        std::env::var(name).ok().map(|text| {
            text.parse::<u64>()
                .unwrap_or_else(|_| panic!("{name} is a number"))
        })
    };
    if let Some(seed) = number("RSQLITE_PROPERTY_SEED") {
        return (vec![seed], format!("seed {seed}"));
    }
    if let Some(cases) = number("RSQLITE_PROPERTY_CASES") {
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
            & 0xffff_ffff_ffff;
        let list = (start..start + cases).collect();
        return (list, format!("{cases} cases from the start seed {start}"));
    }
    (
        (1..=FIXED_CASES).collect(),
        format!("{FIXED_CASES} fixed cases"),
    )
}

#[test]
fn random_statements_keep_the_trees_and_the_rows_right() {
    let started = std::time::Instant::now();
    let (seeds, what) = seeds();
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let free_most = std::sync::Mutex::new(Vec::new());
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut failures = Vec::new();
                    // After one failure no new case starts: a failure takes
                    // long (the shortener runs the case up to 200 times).
                    while failed.load(Ordering::Relaxed) == 0 {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(seed) = seeds.get(at) else {
                            break;
                        };
                        match run_seed(*seed, Fault::None) {
                            Ok(free) => {
                                let page = make_case(*seed).page_size;
                                free_most.lock().unwrap().push((page, free));
                            }
                            Err(text) => {
                                failed.fetch_add(1, Ordering::Relaxed);
                                failures.push(text);
                            }
                        }
                    }
                    failures
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    eprintln!("property: {what}, {:?}", started.elapsed());
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    if what.ends_with("fixed cases") {
        // The bulk phase must make a free list with two trunk pages: more
        // free pages than one trunk page holds (and the trunk page itself).
        let two_trunks = BULK_PAGE / 4 - 8 + 1;
        let most = free_most.lock().unwrap();
        let most = most.iter().filter(|(p, _)| *p == BULK_PAGE);
        assert!(
            most.map(|(_, free)| *free).max().unwrap_or(0) as usize > two_trunks,
            "no fixed case has two trunk pages"
        );
    }
}

// ---------------------------------------------------------------------
// The tests of the test

#[test]
fn a_fault_in_the_model_gives_a_report_with_a_short_list() {
    let text = run_seed(4, Fault::Model).expect_err("the fault is found");
    assert!(text.contains("RSQLITE_PROPERTY_SEED=4\n"), "{text}");
    assert!(text.contains("page size: 512\n"), "{text}");
    assert!(
        text.contains("the reference program reads the file of rsqlite"),
        "{text}"
    );
    let statements = text.matches(";\n").count();
    let case = make_case(4);
    let all = make_statements(&mut Rng::from_seed(4 ^ 0x5eed), &case).len();
    assert!(statements < all, "{statements} of {all} statements stay");
}

#[test]
fn the_shortener_keeps_what_the_failure_needs() {
    let items: Vec<u32> = (0..30).collect();
    let mut calls = 0;
    let list = shorten(&items, 200, &mut |list| {
        calls += 1;
        list.contains(&7) && list.contains(&20)
    });
    assert_eq!(list, [7, 20]);
    assert!(calls < 30, "{calls} tries for 30 items");
    // The tries are limited.
    let mut calls = 0;
    let list = shorten(&items, 5, &mut |list| {
        calls += 1;
        list.contains(&29)
    });
    assert_eq!(calls, 5);
    assert!(list.len() > 1 && list.contains(&29), "{list:?}");
}

#[test]
fn the_model_follows_the_unique_rules() {
    let case = Case {
        seed: 0,
        page_size: 512,
        tables: vec![TableDef {
            alias: false,
            cols: vec![Decl::Text, Decl::Integer],
            uniques: vec![vec![0]],
        }],
        indexes: Vec::new(),
    };
    let mut model = Model::new(&case);
    let row = |text: &str| vec![Val::Text(text.into()), Val::Int(1)];
    let insert = |conflict, rows: Vec<(Option<i64>, Vec<Val>)>| Stmt::Insert {
        table: 0,
        conflict,
        rows,
    };
    let ok = model.apply(&insert(
        Conflict::Abort,
        vec![(None, row("a")), (None, row("b"))],
    ));
    assert_eq!(ok, Verdict::Ok);
    // The second row has the same value: the whole statement is undone.
    let bad = insert(
        Conflict::Abort,
        vec![(Some(9), row("c")), (Some(10), row("a"))],
    );
    assert_eq!(model.apply(&bad), Verdict::Err(UNIQUE_FAILED));
    assert_eq!(model.rows[0].len(), 2);
    // Ignore leaves the row, and replace removes it.
    model.apply(&insert(Conflict::Ignore, vec![(Some(5), row("a"))]));
    assert_eq!(model.rows[0].keys().copied().collect::<Vec<_>>(), [1, 2]);
    model.apply(&insert(Conflict::Replace, vec![(Some(5), row("a"))]));
    assert_eq!(model.rows[0].keys().copied().collect::<Vec<_>>(), [2, 5]);
    // The largest rowid: nobody runs an insert without a rowid.
    model.apply(&insert(Conflict::Abort, vec![(Some(i64::MAX), row("m"))]));
    let next = insert(Conflict::Abort, vec![(None, row("n"))]);
    assert_eq!(model.apply(&next), Verdict::Skip);
    // Transactions: a rollback gives the old rows back.
    assert_eq!(model.apply(&Stmt::Begin), Verdict::Ok);
    assert_eq!(model.apply(&Stmt::Begin), Verdict::Err(BEGIN_IN_TX));
    assert_eq!(model.apply(&Stmt::Vacuum), Verdict::Err(VACUUM_IN_TX));
    model.apply(&Stmt::Delete {
        table: 0,
        filter: Filter::All,
    });
    assert!(model.rows[0].is_empty());
    assert_eq!(model.apply(&Stmt::Rollback), Verdict::Ok);
    assert_eq!(model.rows[0].len(), 3);
    assert_eq!(model.apply(&Stmt::Commit), Verdict::Err(COMMIT_NO_TX));
    assert_eq!(model.apply(&Stmt::Rollback), Verdict::Err(ROLLBACK_NO_TX));
    // The rows have the rowids 2, 5 and the largest: the reference program
    // would give them new rowids, so only rsqlite runs the `VACUUM`.
    assert_eq!(model.apply(&Stmt::Vacuum), Verdict::OursOnly);
    let mut dense = model.clone();
    dense.rows[0] = (1..=3).map(|r| (r, row("d"))).collect();
    assert_eq!(dense.apply(&Stmt::Vacuum), Verdict::Ok);
    // A unique index on a value that two rows have is refused.
    let index = IndexDef {
        name: "x".into(),
        table: 0,
        cols: vec![1],
        unique: true,
    };
    assert_eq!(
        model.apply(&Stmt::CreateIndex(index)),
        Verdict::Err(UNIQUE_FAILED)
    );
    assert_eq!(
        model.apply(&Stmt::DropIndex("x".into())),
        Verdict::Err(NO_SUCH_INDEX)
    );
}

#[test]
fn the_sizes_of_the_rows_reach_the_limits_of_each_page_size() {
    for page_size in PAGE_SIZES {
        let def = TableDef {
            alias: true,
            cols: vec![Decl::Text, Decl::Integer],
            uniques: Vec::new(),
        };
        let max_local = page_size - 35;
        let mut rng = Rng::from_seed(page_size as u64);
        let mut sizes = std::collections::BTreeSet::new();
        for _ in 0..3000 {
            let row = make_row(&mut rng, page_size, &def, true);
            sizes.insert(record_len(true, &row));
        }
        for size in [max_local - 1, max_local, max_local + 1] {
            assert!(
                sizes.contains(&size),
                "page {page_size}: no row of {size} bytes"
            );
        }
        // The size that fills the last of two overflow pages, and one over.
        let min_local = (page_size - 12) * 32 / 255 - 23;
        let full = min_local + 2 * (page_size - 4);
        for size in [full - 1, full, full + 1] {
            assert!(
                sizes.contains(&size),
                "page {page_size}: no row of {size} bytes"
            );
        }
    }
}

#[test]
fn rows_and_literals_are_written_as_sql() {
    assert_eq!(literal(&Val::Int(i64::MIN)), "-9223372036854775808");
    assert_eq!(literal(&Val::Real(2.5)), "2.5");
    assert_eq!(literal(&Val::Text("it's".into())), "'it''s'");
    assert_eq!(literal(&Val::Blob(vec![1, 255])), "X'01FF'");
    assert_eq!(literal(&Val::Null), "NULL");
    let case = make_case(3);
    assert!(case
        .setup_sql()
        .starts_with("PRAGMA page_size = 65536;\nCREATE TABLE t0 ("));
    // A small value has the serial type of its size.
    assert_eq!(serial(&Val::Int(300)), (2, 2));
    assert_eq!(serial(&Val::Int(1 << 20)), (3, 3));
    assert_eq!(serial(&Val::Int(1 << 30)), (4, 4));
    assert_eq!(serial(&Val::Int(1 << 40)), (5, 6));
    assert_eq!(serial(&Val::Int(1 << 60)), (6, 8));
    assert_eq!(varint_len(300), 2);
    assert_eq!(varint_len(20_000), 3);
    assert_eq!(varint_len(1 << 30), 4);
}

/// The generator makes only the `UNIQUE` error, and the case run checks its
/// message. These statements make the other errors that the model knows, and
/// `step` compares each message with the one of the reference program.
#[test]
fn the_messages_of_the_other_errors_are_those_of_the_reference_program() {
    let case = make_case(1);
    let mut run = Run::start(&case).unwrap();
    let stmts = [
        Stmt::Commit,
        Stmt::Rollback,
        Stmt::Begin,
        Stmt::Begin,
        Stmt::Vacuum,
        Stmt::DropIndex("missing".into()),
        Stmt::Rollback,
    ];
    for stmt in &stmts {
        run.step(stmt).unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn the_message_of_the_reference_program_is_read_from_its_output() {
    let message = |text: &str| reference_message(text);
    assert_eq!(
        message("Runtime error near line 3: UNIQUE constraint failed: t0.c0 (19)\n"),
        "UNIQUE constraint failed: t0.c0"
    );
    assert_eq!(
        message("Error: cannot commit - no transaction is active\n"),
        "cannot commit - no transaction is active"
    );
    assert_eq!(
        message("Parse error: no such index: n1"),
        "no such index: n1"
    );
    assert_eq!(message(""), "");
}

#[test]
fn a_panic_gives_a_report_with_the_seed_and_a_short_list() {
    let text = run_seed(4, Fault::Panic).expect_err("the panic is a failure");
    assert!(text.contains("RSQLITE_PROPERTY_SEED=4\n"), "{text}");
    assert!(text.contains("page size: 512\n"), "{text}");
    assert!(
        text.contains("panic: a fault on purpose: a panic after three statements"),
        "{text}"
    );
    // The list is shorter than the list of the case, and it has statements.
    let statements = text.matches(";\n").count();
    let case = make_case(4);
    let all = make_statements(&mut Rng::from_seed(4 ^ 0x5eed), &case).len();
    assert!(statements > 2 && statements < all, "{statements} of {all}");
}
