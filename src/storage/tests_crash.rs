//! A property test for the rollback journal: random transactions, a stop at
//! each step of the commit, and journals that are damaged.
//!
//! A case is made from one seed: a page size (512, 1024 or 4096), one or two
//! tables with 0 to 2 indexes and some rows (the reference program makes the
//! file, because rsqlite cannot set the page size), and one transaction of 1
//! to 8 statements. Some cases have `CREATE`, `DROP` or `VACUUM`. In some
//! cases the transaction changes many pages, so the journal has many
//! records, the file grows or shrinks, and the free list has two trunk pages.
//! The statements run through the SQL layer on a pager with two storages of
//! the test (`tests_faulty.rs`).
//!
//! One run counts the writes, the changes of the size and the syncs of the
//! commit. Then the commit runs again for each step (at most 60 steps, with
//! the steps around each sync and around the removal of the journal always
//! in), and the storage fails at that step. Each stop gives four images of
//! the two files: all writes, the writes up to the last sync, the writes up
//! to the last sync with some of the later ones (the last one can be cut in
//! the middle of a page), and all writes of the database with only the
//! synced part of the journal (a journal that was not made safe is gone).
//! rsqlite opens each image. The rows must be the
//! rows from before the transaction. They must be the rows from after it
//! when the database was synced and the journal is gone. The file must be
//! the old file or the new file, byte for byte. For some images (always the
//! steps around a sync and around the removal of the journal) the reference
//! program opens a copy of the image (with its journal) and must read the
//! same rows, and `PRAGMA integrity_check` must give `ok`.
//!
//! The open that puts a hot journal back stops at each step in the same way
//! (a second crash): the next open must still give the old file.
//!
//! The case also checks `ROLLBACK`, and a statement that fails in the middle
//! of many rows (a `UNIQUE` conflict): nothing is written, and the next
//! transaction works. For some seeds the reference program runs the
//! transaction with a cache of 2 pages and copies the file and the journal
//! before the end: rsqlite puts that copy back. Then the journals of both
//! programs are damaged in many ways (the header, the number of records, a
//! checksum, a cut or a longer file). rsqlite and the reference program open
//! a copy each and must read the same rows. When the reference program gives
//! an error, rsqlite can give an error or rows.
//!
//! What the checks cannot find: a fault that only shows when a storage keeps
//! the writes in another order than the order of the pending writes of the
//! images (the images keep the order), a fault in a sync of the folder
//! (the storage has no folder: `tests_folder.rs` checks the order of the
//! calls of real files), and a fault that needs two processes (the tests of
//! `tests/it/programs.rs` kill programs).
//!
//! A failure prints the seed, the step, the image and the statements, after
//! a try to make the list shorter. The shortener runs without the reference
//! program, because it takes long: a failure that only the reference program
//! finds keeps the whole list. A panic in rsqlite is a failure too. Variables:
//! - `RSQLITE_PROPERTY_CASES=<n>`: run n cases from a new start seed (the
//!   start seed is printed). Without it, a fixed list of seeds runs.
//! - `RSQLITE_PROPERTY_SEED=<seed>`: run the one case of this seed again.

use super::file::MemStorage;
use super::pager::Pager;
use super::tests_faulty::{Crash, Image, Kind, Limited, Rng};
use crate::db::{display_value, Database};
use crate::error::Error;
use crate::reference::{self, to_val, TempDir, Val};
use crate::value::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

type Check<T> = std::result::Result<T, String>;

thread_local! {
    /// What the case on this thread does now. A panic cannot say it, so the
    /// report of a panic names the last place.
    static PLACE: RefCell<String> = const { RefCell::new(String::new()) };
}

fn at(place: String) {
    PLACE.with(|cell| *cell.borrow_mut() = place);
}

/// The seeds of `cargo test`. Together they reach what `Stats::reached`
/// asks for.
const FIXED_SEEDS: [u64; 20] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 18, 37, 39, 44, 110, 124, 136, 147, 187,
];

/// The first bytes of a journal header.
const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// The number of bytes of a journal header that have a meaning.
const HEADER_FIELDS: usize = 28;

/// The most steps of one case that get a stop.
const MAX_STEPS: usize = 60;

/// The number of tries of the shortener.
const SHORTEN_TRIES: usize = 40;

/// The start of the message of a list that is not a usable case: a
/// statement fails, or the transaction changes nothing. The shortener does
/// not take such a list.
const UNUSABLE: &str = "unusable case";

// ---------------------------------------------------------------------
// The case

/// A table `t<n>` with the columns `id INTEGER PRIMARY KEY`, `a TEXT` and
/// `b INTEGER`.
struct Table {
    name: String,
    /// The length of the text in `a`.
    width: usize,
    rows: usize,
    /// The rows with `id % hole = 0` are deleted when the table is made.
    hole: usize,
    indexes: Vec<&'static str>,
}

struct Case {
    seed: u64,
    page_size: usize,
    tables: Vec<Table>,
    /// The statements of the transaction, or `VACUUM`.
    stmts: Vec<String>,
    /// The reference program also makes a hot journal.
    hot: bool,
    /// The file has no bytes: the transaction makes the database.
    empty: bool,
}

/// A table and its indexes while the generator makes the statements.
struct Live {
    name: String,
    width: usize,
    max_id: usize,
    indexes: Vec<String>,
}

fn make_case(seed: u64) -> Case {
    let mut rng = Rng::from_seed(seed);
    let page_size = [512, 1024, 4096][rng.below(3)];
    // With 512 bytes and a text of 380, a page holds one row: the table
    // has more pages than the free list of one trunk page can hold.
    let bulk = page_size == 512 && rng.chance(40);
    let mut tables = Vec::new();
    for number in 0..1 + rng.below(2) {
        let big = bulk && number == 0;
        let width = if big {
            380
        } else {
            [10, 40, 120, 300, 900][rng.below(5)]
        };
        let rows = if big {
            200 + rng.below(60)
        } else {
            10 + rng.below(110)
        };
        let mut indexes = Vec::new();
        for pick in 0..rng.below(3) {
            let columns = ["b", "b, a", "a"][(pick + number + seed as usize) % 3];
            if width <= 120 || !columns.contains('a') {
                indexes.push(columns);
            }
        }
        let hole = [3, 4, 5, 7][rng.below(4)];
        let name = format!("t{number}");
        tables.push(Table {
            name,
            width,
            rows,
            hole,
            indexes,
        });
    }
    let stmts = make_statements(&mut rng, &tables, bulk, Vec::new());
    let case = Case {
        seed,
        page_size,
        tables,
        stmts,
        hot: rng.chance(60),
        empty: false,
    };
    // Some cases start with a file of no bytes: the transaction makes the
    // database.
    let mut own = Rng::from_seed(seed ^ 0xe3b7);
    match own.chance(12) {
        true => empty_case(case, &mut own),
        false => case,
    }
}

/// The case `case` with a file of no bytes: the transaction creates `t0`
/// and fills it, and it goes on with other statements.
fn empty_case(case: Case, rng: &mut Rng) -> Case {
    let (width, rows) = ([10, 40, 120, 300][rng.below(4)], 20 + rng.below(80));
    let table = Table {
        name: "t0".to_string(),
        width,
        rows,
        hole: 3,
        indexes: Vec::new(),
    };
    let prefix = create_and_fill("t0", rows, width);
    let stmts = make_statements(rng, &[table], false, prefix);
    let table = Table {
        name: "t0".to_string(),
        width,
        rows,
        hole: 3,
        indexes: Vec::new(),
    };
    Case {
        page_size: 4096,
        tables: vec![table],
        stmts,
        empty: true,
        ..case
    }
}

/// `CREATE TABLE` and an `INSERT` of rows with the ids 1 to `rows`.
fn create_and_fill(name: &str, rows: usize, width: usize) -> Vec<String> {
    let values: Vec<String> = (1..=rows)
        .map(|id| format!("({id}, '{id:0>width$}', {})", id % 7))
        .collect();
    vec![
        format!("CREATE TABLE {name} (id INTEGER PRIMARY KEY, a TEXT, b INTEGER)"),
        format!("INSERT INTO {name} (id, a, b) VALUES {}", values.join(", ")),
    ]
}

/// `VACUUM` alone, or `prefix` and 1 to 8 statements. Without a prefix, the
/// first statement is an `INSERT`, so the transaction changes the file.
fn make_statements(
    rng: &mut Rng,
    tables: &[Table],
    bulk: bool,
    prefix: Vec<String>,
) -> Vec<String> {
    if prefix.is_empty() && rng.chance(12) {
        return vec!["VACUUM".to_string()];
    }
    let mut live: Vec<Live> = tables
        .iter()
        .enumerate()
        .map(|(number, table)| Live {
            name: table.name.clone(),
            width: table.width,
            max_id: table.rows,
            indexes: (0..table.indexes.len())
                .map(|index| format!("i{number}_{index}"))
                .collect(),
        })
        .collect();
    let first_kind = if prefix.is_empty() {
        0
    } else {
        1 + rng.below(11)
    };
    let mut stmts = prefix;
    for n in 0..1 + rng.below(8) {
        let at = rng.below(live.len());
        let name = live[at].name.clone();
        let width = live[at].width;
        let (modulus, rest) = (2 + rng.below(4), rng.below(2));
        let kind = if n == 0 { first_kind } else { rng.below(12) };
        match kind {
            0 | 1 => {
                let count = 1 + rng.below(if bulk { 60 } else { 20 });
                let first = live[at].max_id + 1;
                live[at].max_id += count;
                let rows: Vec<String> = (first..first + count)
                    .map(|id| format!("({id}, '{id:0>width$}', {})", id % 7))
                    .collect();
                stmts.push(format!(
                    "INSERT INTO {name} (id, a, b) VALUES {}",
                    rows.join(", ")
                ));
            }
            2 => stmts.push(format!(
                "INSERT INTO {name} SELECT id + {}, a, b FROM {name} \
                 WHERE id < 1000000 AND id % {modulus} = {rest}",
                1_000_000 * (n + 1)
            )),
            3 => stmts.push(format!(
                "UPDATE {name} SET a = a || '{}' WHERE id % {modulus} = {rest}",
                "y".repeat(width / 2 + 5)
            )),
            4 => stmts.push(format!(
                "UPDATE {name} SET a = substr(a, 1, 3) WHERE id % {modulus} = {rest}"
            )),
            5 => stmts.push(format!("DELETE FROM {name} WHERE id % {modulus} = {rest}")),
            6 => {
                let low = 1 + rng.below(live[at].max_id);
                let high = low + rng.below(live[at].max_id / 2 + 1);
                stmts.push(format!(
                    "DELETE FROM {name} WHERE id BETWEEN {low} AND {high}"
                ));
            }
            7 => stmts.push(format!("DELETE FROM {name}")),
            8 => {
                let new = format!("t{}", 9 + n);
                let rows = 5 + rng.below(25);
                stmts.extend(create_and_fill(&new, rows, 20));
                live.push(Live {
                    name: new,
                    width: 20,
                    max_id: rows,
                    indexes: Vec::new(),
                });
            }
            9 => {
                let index = format!("x{n}");
                stmts.push(format!("CREATE INDEX {index} ON {name} (b)"));
                live[at].indexes.push(index);
            }
            10 if !live[at].indexes.is_empty() => {
                let index = live[at].indexes.pop().expect("the list has an index");
                stmts.push(format!("DROP INDEX {index}"));
            }
            11 if live.len() > 1 => {
                stmts.push(format!("DROP TABLE {}", live[1].name));
                live.remove(1);
            }
            _ => stmts.push(format!("UPDATE {name} SET b = b + 1")),
        }
    }
    stmts
}

impl Case {
    /// The SQL that makes the file. The reference program runs it.
    fn setup_sql(&self) -> String {
        if self.empty {
            return "-- no bytes: the transaction makes the database\n".to_string();
        }
        let mut sql = format!("PRAGMA page_size = {};\n", self.page_size);
        for (number, table) in self.tables.iter().enumerate() {
            let name = &table.name;
            sql += &format!("CREATE TABLE {name} (id INTEGER PRIMARY KEY, a TEXT, b INTEGER);\n");
            for (index, columns) in table.indexes.iter().enumerate() {
                sql += &format!("CREATE INDEX i{number}_{index} ON {name} ({columns});\n");
            }
            sql += &format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {})\n\
                 INSERT INTO {name} SELECT i, printf('%0*d', {}, i), i % 7 FROM n;\n\
                 DELETE FROM {name} WHERE id % {} = 0;\n",
                table.rows, table.width, table.hole
            );
        }
        sql
    }
}

// ---------------------------------------------------------------------
// The state of a database

/// The rows of the schema and of each table, as values of the reference
/// harness.
struct State {
    names: Vec<String>,
    rows: Vec<Vec<Val>>,
}

fn read_state(db: &mut Database) -> crate::error::Result<State> {
    let schema = db.query("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name")?;
    let mut state = State {
        names: Vec::new(),
        rows: Vec::new(),
    };
    for row in &schema.rows {
        match row.as_slice() {
            [Value::Text(kind), Value::Text(name), _] if kind == "table" => {
                state.names.push(name.clone());
            }
            _ => {}
        }
        state.rows.push(row.iter().map(to_val).collect());
    }
    for name in state.names.clone() {
        let table = db.query(&format!("SELECT * FROM {name} ORDER BY id"))?;
        for row in &table.rows {
            state.rows.push(row.iter().map(to_val).collect());
        }
    }
    Ok(state)
}

/// The query of the reference program that gives the same rows as
/// `read_state`, with `PRAGMA integrity_check` first when `integrity`.
fn read_script(names: &[String], integrity: bool) -> String {
    let mut sql = String::new();
    if integrity {
        sql += "PRAGMA integrity_check;\n";
    }
    sql += "SELECT type, name, sql FROM sqlite_schema ORDER BY type, name;\n";
    for name in names {
        sql += &format!("SELECT * FROM {name} ORDER BY id;\n");
    }
    sql
}

/// Open two files in memory as rsqlite does: a hot journal is put back.
fn open_image(image: &Image) -> (crate::error::Result<Database>, MemStorage, MemStorage) {
    let db = MemStorage::new(image.0.clone());
    let journal = MemStorage::new(image.1.clone());
    let pager = Pager::with_journal(Box::new(Limited(db.clone())), Box::new(journal.clone()));
    (pager.map(Database::with_pager), db, journal)
}

/// The rows that the reference program reads from a copy of the image.
fn reference_rows(
    dir: &TempDir,
    image: &Image,
    names: &[String],
    integrity: bool,
) -> Result<Vec<Vec<Val>>, String> {
    let (db, journal) = (dir.file("image.db"), dir.file("image.db-journal"));
    let _ = std::fs::remove_file(&journal);
    std::fs::write(&db, &image.0).expect("write the image");
    if !image.1.is_empty() {
        std::fs::write(&journal, &image.1).expect("write the journal");
    }
    reference::query(&db, &read_script(names, integrity))
}

/// The text of an error.
fn to_text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

/// The value, or the text `what` and the error.
fn why<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> Check<T> {
    result.map_err(|error| format!("{what}: {error}"))
}

/// `Ok` when `ok`, and the message when not.
fn ensure(ok: bool, message: &str) -> Check<()> {
    match ok {
        true => Ok(()),
        false => Err(message.to_string()),
    }
}

/// The numbers of the pages in which the two files differ (the first page
/// is 1). A page that only one file has differs.
fn changed_pages(a: &[u8], b: &[u8], page_size: usize) -> Vec<u32> {
    let (pages_a, pages_b) = (a.len().div_ceil(page_size), b.len().div_ceil(page_size));
    (0..pages_a.max(pages_b))
        .filter(|n| {
            let part = |bytes: &[u8]| bytes.chunks(page_size).nth(*n).map(<[u8]>::to_vec);
            part(a) != part(b)
        })
        .map(|n| n as u32 + 1)
        .collect()
}

/// The pages of the free list: the trunk pages and the pages they name.
fn free_pages(db: &[u8], page_size: usize) -> BTreeSet<u32> {
    let mut free = BTreeSet::new();
    let mut trunk = if db.is_empty() { 0 } else { be32(db, 32) };
    while trunk != 0 && free.insert(trunk) {
        let page = &db[(trunk as usize - 1) * page_size..][..page_size];
        for leaf in 0..be32(page, 4) as usize {
            free.insert(be32(page, 8 + 4 * leaf));
        }
        trunk = be32(page, 0);
    }
    free
}

// ---------------------------------------------------------------------
// The transaction on the storages of the test

struct Ran {
    crash: Crash,
    db: Database,
    result: crate::error::Result<()>,
}

/// The SQL of a transaction: `VACUUM` alone, or the statements between
/// `BEGIN` and `COMMIT`.
fn script_of(stmts: &[String]) -> Vec<String> {
    if stmts[0] == "VACUUM" {
        return stmts.to_vec();
    }
    let mut script = vec!["BEGIN".to_string()];
    script.extend(stmts.iter().cloned());
    script.push("COMMIT".to_string());
    script
}

/// Run the transaction on `base`. The storage fails when it has done
/// `budget` steps.
fn run_txn(base: &[u8], stmts: &[String], budget: u32) -> Ran {
    let crash = Crash::new(base, &[], budget);
    let (storage, journal) = crash.storages();
    let pager = Pager::with_journal(storage, journal).expect("open the base");
    let mut db = Database::with_pager(pager);
    let result = script_of(stmts)
        .iter()
        .try_for_each(|sql| db.query(sql).map(|_| ()));
    Ran { crash, db, result }
}

/// What a case knows before the stops.
struct Known {
    base: Vec<u8>,
    old: State,
    new_db: Vec<u8>,
    new: State,
    /// The number of steps of the commit.
    steps: usize,
    /// The step that is the sync of the database.
    db_sync: usize,
    page_size: usize,
    /// The free pages of the old file.
    free: BTreeSet<u32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The expected rows lose a row.
    Check,
    /// The run panics, as a panic in rsqlite would.
    Panic,
}

/// Check the two files after a stop. The rows and the file must be the new
/// ones when the database was synced and the journal is gone, and the old
/// ones in all other cases. The old file is the same byte for byte, except
/// that a `loose` check lets a page of the old free list differ: the
/// journal of the reference program has no record for a free page that the
/// transaction used again, because its old bytes are not needed.
fn check_image(
    known: &Known,
    fault: Fault,
    synced: bool,
    loose: bool,
    image: &Image,
    oracle: Option<&TempDir>,
) -> Check<()> {
    let is_new = synced && image.1.is_empty();
    let (which, bytes, want) = if is_new {
        ("new", &known.new_db, &known.new)
    } else {
        ("old", &known.base, &known.old)
    };
    let mut rows = want.rows.clone();
    if fault == Fault::Check {
        rows.pop();
    }
    let (opened, db, journal) = open_image(image);
    let mut database = why(opened, "rsqlite cannot open the image")?;
    let state = why(read_state(&mut database), "rsqlite cannot read the image")?;
    let message = format!("rsqlite does not read the {which} rows");
    ensure(state.rows == rows, &message)?;
    let message = "the journal stays after the open";
    ensure(journal.bytes().is_empty(), message)?;
    let pages = changed_pages(&db.bytes(), bytes, known.page_size);
    let allowed = loose && !is_new;
    let free_only = pages.iter().all(|page| known.free.contains(page));
    let message = format!("the file is not the {which} file: pages {pages:?} differ");
    ensure(pages.is_empty() || (allowed && free_only), &message)?;
    if let Some(dir) = oracle {
        let mut want_rows = vec![vec![Val::Text("ok".into())]];
        want_rows.extend(rows);
        let theirs = reference_rows(dir, image, &want.names, true);
        let got = why(theirs, "the reference program fails on the image")?;
        let message = format!("the reference program does not read the {which} rows");
        ensure(got == want_rows, &message)?;
    }
    Ok(())
}

/// The stops of one case: all steps, or a part of them. The steps around
/// each sync and around the removal of the journal (the last step) are
/// always in. The second list is these steps.
fn pick_steps(trace: &[(usize, Kind)], rng: &mut Rng) -> (Vec<usize>, BTreeSet<usize>) {
    let n = trace.len();
    let mut must = BTreeSet::from([0, n - 1, n]);
    for (at, (_, kind)) in trace.iter().enumerate() {
        if *kind == Kind::Sync {
            must.extend([at, at + 1]);
        }
    }
    let mut steps = must.clone();
    while steps.len() < (n + 1).min(MAX_STEPS) {
        steps.insert(rng.below(n + 1));
    }
    (steps.into_iter().collect(), must)
}

// ---------------------------------------------------------------------
// What the fixed seeds reach

#[derive(Debug, Default)]
struct Stats {
    cases: usize,
    stops_before_sync: usize,
    stops_after_sync: usize,
    images: usize,
    reference_images: usize,
    /// The most records in one journal.
    records: u32,
    /// The most pages that a transaction added, or freed.
    added: u32,
    freed: u32,
    two_trunks: usize,
    shrunk: usize,
    vacuums: usize,
    creates: usize,
    drops: usize,
    interior: usize,
    hot_journals: usize,
    damaged: usize,
    /// The images of a crash while a hot journal is put back.
    recoveries: usize,
    rollbacks: usize,
    empty_bases: usize,
}

impl Stats {
    fn add(&mut self, o: &Stats) {
        self.cases += o.cases;
        self.stops_before_sync += o.stops_before_sync;
        self.stops_after_sync += o.stops_after_sync;
        self.images += o.images;
        self.reference_images += o.reference_images;
        self.records = self.records.max(o.records);
        self.added = self.added.max(o.added);
        self.freed = self.freed.max(o.freed);
        self.two_trunks += o.two_trunks;
        self.shrunk += o.shrunk;
        self.vacuums += o.vacuums;
        self.creates += o.creates;
        self.drops += o.drops;
        self.interior += o.interior;
        self.hot_journals += o.hot_journals;
        self.damaged += o.damaged;
        self.recoveries += o.recoveries;
        self.rollbacks += o.rollbacks;
        self.empty_bases += o.empty_bases;
    }

    /// What the fixed seeds must reach. Without it, the test could pass
    /// with cases that are too small to reach the code of the journal.
    fn reached(&self) -> Check<()> {
        let want = [
            ("records in a journal", self.records >= 100),
            ("pages added", self.added >= 20),
            ("pages freed", self.freed >= 20),
            ("free lists with two trunk pages", self.two_trunks >= 1),
            ("files that got shorter", self.shrunk >= 1),
            ("VACUUM", self.vacuums >= 1),
            ("CREATE TABLE", self.creates >= 1),
            ("DROP TABLE", self.drops >= 1),
            ("tables with an interior root page", self.interior >= 5),
            (
                "stops before the sync of the database",
                self.stops_before_sync >= 100,
            ),
            (
                "stops after the sync of the database",
                self.stops_after_sync >= 20,
            ),
            (
                "images that the reference program read",
                self.reference_images >= 100,
            ),
            (
                "hot journals of the reference program",
                self.hot_journals >= 3,
            ),
            ("damaged journals", self.damaged >= 100),
            ("images of a second crash", self.recoveries >= 500),
            ("rollbacks", self.rollbacks >= 5),
            ("files with no bytes at the start", self.empty_bases >= 1),
        ];
        let missing: Vec<&str> = want
            .iter()
            .filter(|(_, reached)| !reached)
            .map(|(what, _)| *what)
            .collect();
        let message = format!("the fixed seeds do not reach: {missing:?}\n{self:?}");
        ensure(missing.is_empty(), &message)
    }
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The numbers of the root pages of the tables and indexes, from the new
/// file: is one of them an interior page?
fn interior_roots(
    db: &mut Database,
    bytes: &[u8],
    page_size: usize,
) -> crate::error::Result<usize> {
    let roots = db.query("SELECT rootpage FROM sqlite_schema")?;
    let types = roots.rows.iter().map(|row| {
        let root: usize = display_value(&row[0]).parse().expect("a root page");
        bytes[(root - 1) * page_size]
    });
    Ok(types.filter(|kind| *kind == 0x05 || *kind == 0x02).count())
}

// ---------------------------------------------------------------------
// ROLLBACK and a failed statement

/// An `INSERT` of many rows with a `UNIQUE` conflict in the middle.
fn failing_insert(db: &mut Database, table: &str) -> Check<String> {
    let result = db.query(&format!("SELECT coalesce(max(id), 0) FROM {table}"));
    let rows = why(result, "rsqlite cannot read the last id")?;
    let max: i64 = display_value(&rows.rows[0][0]).parse().expect("an id");
    let rows: Vec<String> = [1, 2, 3, 1, 4, 5, 6]
        .iter()
        .map(|n| format!("({}, 'x', 1)", max + n))
        .collect();
    Ok(format!(
        "INSERT INTO {table} (id, a, b) VALUES {}",
        rows.join(", ")
    ))
}

fn expect_state(db: &mut Database, want: &State, what: &str) -> Check<()> {
    let state = why(read_state(db), &format!("{what}: rsqlite cannot read"))?;
    let message = format!("{what}: the rows are not the expected rows");
    ensure(state.rows == want.rows, &message)
}

/// A statement that fails changes nothing and writes nothing, `ROLLBACK`
/// drops the whole transaction, and the next transaction works.
fn check_rollback(known: &Known, stmts: &[String]) -> Check<()> {
    let crash = Crash::new(&known.base, &[], u32::MAX);
    let (storage, journal) = crash.storages();
    let pager = Pager::with_journal(storage, journal).map_err(to_text)?;
    let mut db = Database::with_pager(pager);
    let table = known.old.names.first().cloned().unwrap_or("t0".to_string());
    let untouched = |crash: &Crash, what: &str| -> Check<()> {
        let same = crash.trace().is_empty() && crash.all().0 == known.base;
        ensure(same, &format!("{what}: the storage changed"))
    };
    let conflict = |db: &mut Database, table: &str| -> Check<()> {
        let sql = failing_insert(db, table)?;
        let message = db.query(&sql).err().map_or(String::new(), to_text);
        let said = format!("a UNIQUE conflict gave: {message}");
        ensure(message.contains("UNIQUE constraint failed"), &said)
    };
    if !known.old.names.is_empty() {
        conflict(&mut db, &table)?;
        expect_state(&mut db, &known.old, "after a failed statement")?;
        untouched(&crash, "a failed statement")?;
    }
    if stmts[0] != "VACUUM" {
        for sql in script_of(stmts).iter().take(stmts.len() + 1) {
            why(db.query(sql), &format!("{UNUSABLE}: rollback run"))?;
        }
        // Inside the transaction: a failed statement keeps the earlier ones.
        let inside = read_state(&mut db).map_err(to_text)?;
        conflict(&mut db, &table)?;
        let what = "after a failed statement in a transaction";
        expect_state(&mut db, &inside, what)?;
        db.query("ROLLBACK").map_err(to_text)?;
        expect_state(&mut db, &known.old, "after ROLLBACK")?;
        untouched(&crash, "ROLLBACK")?;
    }
    for sql in script_of(stmts) {
        why(db.query(&sql), "the next transaction fails")?;
    }
    expect_state(&mut db, &known.new, "the next transaction")?;
    let (bytes, journal) = crash.all();
    let written = bytes == known.new_db && journal.is_empty() && crash.trace().len() == known.steps;
    ensure(written, "the next transaction did not write the new file")
}

// ---------------------------------------------------------------------
// Damaged journals

/// Copies of a journal with one damage each. The names say what the damage
/// is.
fn damages(journal: &[u8], rng: &mut Rng) -> Vec<(String, Vec<u8>)> {
    let sector = be32(journal, 20) as usize;
    let page_size = be32(journal, 24) as usize;
    let record = page_size + 8;
    let count = be32(journal, 8);
    // The records of the first segment: a journal of the reference program
    // can have more segments, and a damage to the header of a later one is
    // another kind of damage (SQLite does not read its sizes).
    let records = (count as usize).min(journal.len().saturating_sub(sector) / record);
    let mut list = Vec::new();
    let mut edit = |what: String, change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = journal.to_vec();
        change(&mut bytes);
        list.push((what, bytes));
    };
    let put = |bytes: &mut Vec<u8>, at: usize, value: u32| {
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
    };
    edit("magic".into(), &|b| b[0] ^= 0xff);
    edit("nonce".into(), &|b| b[15] ^= 1);
    edit("initial pages 1".into(), &|b| put(b, 16, 1));
    edit("sector size".into(), &|b| put(b, 20, sector as u32 * 2));
    edit("page size".into(), &|b| {
        put(b, 24, if page_size == 512 { 1024 } else { 512 })
    });
    for number in [0, count.saturating_sub(1), count + 1, u32::MAX] {
        edit(format!("record count {number}"), &|b| put(b, 8, number));
    }
    // A journal of a database that had no page has no record.
    let hit = match records {
        0 => Vec::new(),
        _ => vec![0, rng.below(records), records - 1],
    };
    for index in hit {
        let at = sector + index * record + 4 + page_size;
        edit(format!("checksum of record {index}"), &|b| b[at + 3] ^= 1);
    }
    let cut = 1 + rng.below(record - 1);
    edit(format!("last record cut by {cut}"), &|b| {
        b.truncate(journal.len().saturating_sub(cut))
    });
    let sectors = journal.len() / sector;
    let at_sector: BTreeSet<usize> = BTreeSet::from([
        0,
        1,
        sectors,
        rng.below(sectors + 1),
        rng.below(sectors + 1),
    ]);
    for number in at_sector {
        edit(format!("cut at sector {number}"), &|b| {
            b.truncate(number * sector)
        });
    }
    // A cut inside a header: after 1 byte, inside the fields, and after the
    // fields but before the end of the sector. The first header, and the
    // header of a later segment when the journal has one. A header that is
    // cut changes nothing, also when its fields say "no pages".
    let second = (sector + records * record).next_multiple_of(sector);
    let later = journal.get(second..second + 8) == Some(&JOURNAL_MAGIC[..]);
    let starts = [Some(0), later.then_some(second)];
    for (number, start) in starts.into_iter().flatten().enumerate() {
        let places = [
            ("1 byte", 1),
            ("in the fields", 2 + rng.below(HEADER_FIELDS - 2)),
            (
                "after the fields",
                HEADER_FIELDS + rng.below(sector - HEADER_FIELDS),
            ),
        ];
        for (name, place) in places {
            let at = start + place;
            let header = ["first", "later"][number];
            edit(format!("cut in the {header} header, {name} ({at})"), &|b| {
                b.truncate(at)
            });
        }
    }
    edit("1 byte added".into(), &|b| b.push(0));
    edit("7 bytes added".into(), &|b| b.extend([0xa5; 7]));
    edit("a sector added".into(), &|b| b.resize(b.len() + sector, 0));
    edit("a record added".into(), &|b| {
        let first = journal.get(sector..sector + record);
        b.extend(first.map_or(vec![0xee; record], <[u8]>::to_vec));
    });
    list
}

/// The reference program opens the damaged image. The files must be the same,
/// or the rows must be the same. A reference program that gives an error lets
/// rsqlite give an error or rows. A journal that is damaged can leave pages
/// of two states, and the two programs can read such a file in two ways
/// (rsqlite refuses a text that is not UTF-8, the reference program gives its
/// bytes), so the same file is enough.
fn compare_with_reference(
    known: &Known,
    dir: &TempDir,
    damaged: &Image,
    mine: &crate::error::Result<State>,
    mine_bytes: Vec<u8>,
    what: &str,
) -> Check<()> {
    let names = mine.as_ref().map_or(&known.old.names, |state| &state.names);
    let theirs = reference_rows(dir, damaged, names, false);
    let their_file = std::fs::read(dir.file("image.db")).expect("read the file");
    let pages = changed_pages(&mine_bytes, &their_file, known.page_size);
    let equal = matches!((mine, &theirs), (Ok(m), Ok(t)) if m.rows == *t);
    let message = format!(
        "damage {what}: the two programs read other rows, and the files \
         differ in the pages {pages:?} (rsqlite {} bytes, reference {}); \
         rsqlite: {:?}",
        mine_bytes.len(),
        their_file.len(),
        mine.as_ref().err().map(|e| e.to_string())
    );
    ensure(pages.is_empty() || theirs.is_err() || equal, &message)
}

/// rsqlite and the reference program open a copy each of the database with
/// each damaged journal. The two files must be the same, or the rows must be
/// the same. A reference program that gives an error lets rsqlite give an
/// error or rows. Returns the number of damages.
fn check_damaged(
    known: &Known,
    image: &Image,
    oracle: Option<&TempDir>,
    rng: &mut Rng,
) -> Check<usize> {
    let all = damages(&image.1, rng);
    for (what, journal) in &all {
        at(format!("damaged journal: {what}"));
        let damaged = (image.0.clone(), journal.clone());
        let (opened, mine_file, _) = open_image(&damaged);
        let mine = opened.and_then(|mut db| read_state(&mut db));
        let compared = oracle.map_or(Ok(()), |dir| {
            compare_with_reference(known, dir, &damaged, &mine, mine_file.bytes(), what)
        });
        compared?;
    }
    Ok(all.len())
}

/// The reference program runs the transaction with a cache of 2 pages and
/// copies the file and the journal before the end. rsqlite puts the copy
/// back. Returns the copy, when the journal has a record.
fn hot_journal(case: &Case, known: &Known, dir: &TempDir, fault: Fault) -> Check<Option<Image>> {
    let (db, copy) = (dir.file("hot.db"), dir.file("copy.db"));
    std::fs::write(&db, &known.base).expect("write the base");
    let mut script = String::from("PRAGMA cache_size = 2;\nBEGIN;\n");
    for stmt in &case.stmts {
        script += &format!("{stmt};\n");
    }
    script += &format!(".shell cp {} {}\n", db.display(), copy.display());
    script += &format!(
        ".shell cp {}-journal {}-journal 2>/dev/null || true\n",
        db.display(),
        copy.display()
    );
    script += "ROLLBACK;\n";
    let run = reference::run_script(&db, &script);
    why(run, "the reference program fails")?;
    let journal = std::fs::read(format!("{}-journal", copy.display())).unwrap_or_default();
    let image = (std::fs::read(&copy).expect("read the copy"), journal);
    let result = check_image(known, fault, false, true, &image, Some(dir));
    why(result, "hot journal of the reference program")?;
    // The journal has a record when the header (a sector) and the record fit.
    let sector = image
        .1
        .get(20..24)
        .map_or(usize::MAX / 2, |field| be32(field, 0) as usize);
    Ok((image.1.len() >= sector + case.page_size + 8).then_some(image))
}

/// A second crash: the pages of the hot journal `image` are put back, and
/// this stops at each step too. Each image of the two files must still give
/// the old file, so the journal must stay until the old pages are safe.
/// Returns the number of images.
fn check_recovery(
    known: &Known,
    image: &Image,
    oracle: Option<&TempDir>,
    rng: &mut Rng,
) -> Check<usize> {
    let recover = |budget: u32| {
        let crash = Crash::new(&image.0, &image.1, budget);
        let (storage, journal) = crash.storages();
        let done = Pager::with_journal(storage, journal).is_ok();
        (crash, done)
    };
    let trace = recover(u32::MAX).0.trace();
    let n = trace.len();
    let (steps, must) = pick_steps(&trace, rng);
    let mut count = 0;
    for k in steps {
        let (crash, done) = recover(k as u32);
        let message = format!("recovery step {k} of {n}: the open ends with {done}");
        ensure(done == (k >= n), &message)?;
        let images = [
            ("all writes", crash.all()),
            ("writes up to the last sync", crash.durable()),
            ("some of the later writes", crash.torn(rng)),
        ];
        for (name, image) in images {
            let place = format!("recovery step {k} of {n}, image: {name}");
            at(place.clone());
            let dir = oracle.filter(|_| must.contains(&k));
            let result = check_image(known, Fault::None, false, false, &image, dir);
            why(result, &place)?;
            count += 1;
        }
    }
    Ok(count)
}

// ---------------------------------------------------------------------
// One case

/// Make the file of a case with the reference program.
fn prepare(case: &Case, dir: &TempDir) -> Check<(Vec<u8>, State)> {
    let db = dir.file("base.db");
    let mut base = Vec::new();
    if !case.empty {
        reference::exec(&db, &case.setup_sql())?;
        base = std::fs::read(&db).expect("read the base");
        assert_eq!((be32(&base, 16) >> 16) as usize, case.page_size);
    }
    let (opened, _, _) = open_image(&(base.clone(), Vec::new()));
    let old = read_state(&mut opened.map_err(to_text)?).map_err(to_text)?;
    Ok((base, old))
}

/// Run all checks of a case on `stmts`. With `oracle`, the reference
/// program checks the images, and it runs the transaction too.
fn run_case(
    case: &Case,
    prepared: &(Vec<u8>, State),
    stmts: &[String],
    fault: Fault,
    oracle: Option<&TempDir>,
) -> Check<Stats> {
    let (base, old) = prepared;
    let mut stats = Stats {
        cases: 1,
        ..Stats::default()
    };
    at("the run of the transaction".to_string());
    let ran = run_txn(base, stmts, u32::MAX);
    why(ran.result, &format!("{UNUSABLE}: a statement failed"))?;
    let trace = ran.crash.trace();
    let message = "unusable case: the transaction changes nothing";
    ensure(!trace.is_empty(), message)?;
    let (new_db, journal) = ran.crash.all();
    ensure(journal.is_empty(), "the journal stays after the commit")?;
    let (opened, _, _) = open_image(&(new_db.clone(), Vec::new()));
    let mut database = why(opened, "rsqlite cannot open the new file")?;
    let read = read_state(&mut database);
    let new = why(read, "rsqlite cannot read the new file")?;
    let known = Known {
        base: base.clone(),
        old: State {
            names: old.names.clone(),
            rows: old.rows.clone(),
        },
        new_db,
        new,
        steps: trace.len(),
        db_sync: trace
            .iter()
            .position(|step| *step == (0, Kind::Sync))
            .expect("the commit syncs the database"),
        page_size: case.page_size,
        free: free_pages(base, case.page_size),
    };

    // What the transaction did.
    let before = (base.len() / case.page_size) as u32;
    let after = be32(&known.new_db, 28);
    let free = be32(&known.new_db, 36);
    let trunk = (case.page_size / 4 - 1) as u32;
    stats.added = after.saturating_sub(before);
    stats.freed = free;
    stats.two_trunks = usize::from(free > trunk);
    stats.shrunk = usize::from(after < before);
    stats.vacuums = usize::from(stmts[0] == "VACUUM");
    stats.creates = stmts
        .iter()
        .filter(|s| s.starts_with("CREATE TABLE"))
        .count()
        .min(1);
    stats.drops = stmts
        .iter()
        .filter(|s| s.starts_with("DROP TABLE"))
        .count()
        .min(1);
    let roots = interior_roots(&mut database, &known.new_db, case.page_size).map_err(to_text)?;
    stats.interior = usize::from(roots > 0);
    stats.empty_bases = usize::from(case.empty);

    // The reference program reads the new file, and it runs the transaction.
    if let Some(dir) = oracle {
        let image = (known.new_db.clone(), Vec::new());
        let mut want = vec![vec![Val::Text("ok".into())]];
        want.extend(known.new.rows.iter().cloned());
        let got = reference_rows(dir, &image, &known.new.names, true)?;
        let message = "the reference program does not read the new file";
        ensure(got == want, message)?;
        let copy = dir.file("run.db");
        std::fs::write(&copy, base).expect("write the copy");
        let mut sql: String = script_of(stmts).iter().map(|s| format!("{s};\n")).collect();
        sql += &read_script(&known.new.names, false);
        let rows = reference::query(&copy, &sql)?;
        let message = "the reference program runs the transaction to other rows";
        ensure(rows == known.new.rows, message)?;
    }

    at("ROLLBACK and a failed statement".to_string());
    check_rollback(&known, stmts)?;
    stats.rollbacks = 1;

    // A stop at each step.
    let n = known.steps;
    let mut rng = Rng::from_seed(case.seed ^ 0x57e9);
    let (steps, must) = pick_steps(&trace, &mut rng);
    for k in steps {
        at(format!("step {k} of {n}"));
        if fault == Fault::Panic && k == 3 {
            panic!("a fault on purpose: a panic at step 3");
        }
        let mut ran = run_txn(base, stmts, k as u32);
        let stopped = ran.result.is_err();
        let io = matches!(&ran.result, Ok(()) | Err(Error::Io(_)));
        ensure(io, &format!("{UNUSABLE}: a statement failed at step {k}"))?;
        let used = ran.crash.trace().len();
        let message = format!("step {k}: the commit has {used} steps, not {n}");
        ensure(stopped == (k < n) && used == k.min(n), &message)?;
        let synced = k > known.db_sync;
        let mut images_rng = Rng::from_seed(case.seed ^ (k as u64) << 40);
        let images = [
            ("all writes", ran.crash.all()),
            ("writes up to the last sync", ran.crash.durable()),
            ("some of the later writes", ran.crash.torn(&mut images_rng)),
            (
                "all writes of the database, the journal not safe",
                ran.crash.unnamed(),
            ),
        ];
        // The next use of the pager puts the old pages back (or fails to):
        // the images are taken before.
        let refused = ran.db.query("SELECT name FROM sqlite_schema").is_err();
        let message = format!("step {k}: the pager after a failed commit");
        ensure(refused == stopped, &message)?;
        for (name, image) in images {
            at(format!("step {k} of {n}, image: {name}"));
            let checked = must.contains(&k) || images_rng.chance(7);
            let result = check_image(
                &known,
                fault,
                synced,
                false,
                &image,
                oracle.filter(|_| checked),
            );
            why(result, &format!("step {k} of {n}, image: {name}"))?;
            stats.images += 1;
            stats.reference_images += usize::from(checked && oracle.is_some());
        }
        stats.stops_before_sync += usize::from(!synced);
        stats.stops_after_sync += usize::from(synced);
    }

    // Damaged journals: the journal of rsqlite when the database is written
    // and not synced, and the journal of the reference program.
    let at_sync = run_txn(base, stmts, known.db_sync as u32);
    let image = at_sync.crash.all();
    stats.records = be32(&image.1, 8);
    stats.recoveries = check_recovery(&known, &image, oracle, &mut rng)?;
    let result = check_damaged(&known, &image, oracle, &mut rng);
    stats.damaged += why(result, "damaged journal of rsqlite")?;
    if let Some(dir) = oracle.filter(|_| case.hot && stmts[0] != "VACUUM") {
        if let Some(image) = hot_journal(case, &known, dir, fault)? {
            stats.hot_journals += 1;
            let result = check_damaged(&known, &image, oracle, &mut rng);
            stats.damaged += why(result, "damaged journal of the reference program")?;
        }
    }
    Ok(stats)
}

// ---------------------------------------------------------------------
// Reports, the shortener and the runner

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

/// Run the case. A panic (in rsqlite, or in the test) is a failure like the
/// others: without this, the thread ends and the report has no seed and no
/// statements.
fn replay(
    case: &Case,
    prepared: &(Vec<u8>, State),
    stmts: &[String],
    fault: Fault,
    oracle: Option<&TempDir>,
) -> Check<Stats> {
    at("the start".to_string());
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_case(case, prepared, stmts, fault, oracle)
    }));
    run.unwrap_or_else(|payload| {
        let place = PLACE.with(|cell| cell.borrow().clone());
        Err(format!("panic: {}\nat: {place}", panic_text(&*payload)))
    })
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

fn report(case: &Case, stmts: &[String], detail: &str) -> String {
    let mut text = format!(
        "crash test failed\nRSQLITE_PROPERTY_SEED={}\npage size: {}\n\n\
         -- schema (the reference program makes the file)\n{}\n-- {} statements\n",
        case.seed,
        case.page_size,
        case.setup_sql(),
        stmts.len()
    );
    for stmt in stmts {
        text += &format!("{stmt};\n");
    }
    text + &format!("\n{detail}\n")
}

/// Run the case of one seed. On a failure, the error is the report, with
/// the shortened list of statements.
fn run_seed(seed: u64, fault: Fault) -> Check<Stats> {
    let case = make_case(seed);
    let dir = TempDir::new("crash");
    let base = prepare(&case, &dir);
    let prepared = why(base, &format!("seed {seed}: the base fails"))?;
    let first = match replay(&case, &prepared, &case.stmts, fault, Some(&dir)) {
        Ok(stats) => return Ok(stats),
        Err(first) => first,
    };
    let short = shorten(&case.stmts, SHORTEN_TRIES, &mut |list| {
        if list.is_empty() {
            return false;
        }
        let failed = replay(&case, &prepared, list, fault, None).err();
        failed.is_some_and(|text| !text.starts_with(UNUSABLE))
    });
    let detail = replay(&case, &prepared, &short, fault, Some(&dir))
        .err()
        .unwrap_or(first);
    Err(report(&case, &short, &detail))
}

/// The seeds to run, and the first line of the report.
fn seeds_from(seed: Option<&str>, cases: Option<&str>, clock: u64) -> (Vec<u64>, String) {
    let number = |name: &str, text: &str| {
        text.parse::<u64>()
            .unwrap_or_else(|_| panic!("{name} is a number"))
    };
    if let Some(text) = seed {
        let seed = number("RSQLITE_PROPERTY_SEED", text);
        return (vec![seed], format!("seed {seed}"));
    }
    if let Some(text) = cases {
        let cases = number("RSQLITE_PROPERTY_CASES", text);
        let start = clock & 0xffff_ffff_ffff;
        return (
            (start..start + cases).collect(),
            format!("{cases} cases from the start seed {start}"),
        );
    }
    (
        FIXED_SEEDS.to_vec(),
        format!("{} fixed seeds", FIXED_SEEDS.len()),
    )
}

fn seeds() -> (Vec<u64>, String) {
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let variable = |name: &str| std::env::var(name).ok();
    seeds_from(
        variable("RSQLITE_PROPERTY_SEED").as_deref(),
        variable("RSQLITE_PROPERTY_CASES").as_deref(),
        clock,
    )
}

/// Run the seeds on threads. After one failure no new case starts: a
/// failure takes long.
fn run_all(seeds: &[u64], fault: Fault) -> Check<Stats> {
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let results: Vec<Check<Stats>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut results = Vec::new();
                    while failed.load(Ordering::Relaxed) == 0 {
                        let Some(seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        let result = run_seed(*seed, fault);
                        failed.fetch_add(usize::from(result.is_err()), Ordering::Relaxed);
                        results.push(result);
                    }
                    results
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    let mut total = Stats::default();
    let mut failures = Vec::new();
    for result in results {
        match result {
            Ok(stats) => total.add(&stats),
            Err(text) => failures.push(text),
        }
    }
    ensure(failures.is_empty(), &failures.join("\n\n")).map(|()| total)
}

/// Run the seeds. A failure panics with the report. For the fixed seeds, the
/// cases must also reach the hard code.
fn crash_test(seeds: &[u64], what: &str, fault: Fault) {
    let started = std::time::Instant::now();
    let stats = match run_all(seeds, fault) {
        Ok(stats) => stats,
        Err(text) => panic!("{text}"),
    };
    eprintln!("crash: {what}, {:?}, {stats:?}", started.elapsed());
    let missing = stats.reached().err().unwrap_or_default();
    assert!(
        !what.ends_with("fixed seeds") || missing.is_empty(),
        "{missing}"
    );
}

#[test]
fn a_crash_at_each_step_leaves_the_old_or_the_new_database() {
    let (seeds, what) = seeds();
    crash_test(&seeds, &what, Fault::None);
}

#[test]
#[should_panic(expected = "rsqlite does not read the old rows")]
fn a_fault_makes_the_crash_test_panic_with_the_report() {
    crash_test(&[4], "1 seed", Fault::Check);
}

#[test]
#[should_panic(expected = "RSQLITE_PROPERTY_CASES is a number")]
fn a_variable_that_is_not_a_number_is_refused() {
    seeds_from(None, Some("many"), 0);
}

// ---------------------------------------------------------------------
// The tests of the test

#[test]
fn an_error_gets_the_text_of_the_place() {
    let failed: Result<(), &str> = Err("bad");
    assert_eq!(why(failed, "the place"), Err("the place: bad".to_string()));
    assert_eq!(why(Ok::<u8, &str>(3), "the place"), Ok(3));
    assert_eq!(to_text(12), "12");
    assert_eq!(ensure(false, "no"), Err("no".to_string()));
}

#[test]
fn the_variables_pick_the_seeds() {
    assert_eq!(
        seeds_from(Some("77"), Some("5"), 0),
        (vec![77], "seed 77".to_string())
    );
    let (list, what) = seeds_from(None, Some("3"), 0x1_0000_0000_0010);
    assert_eq!(list, [16, 17, 18]);
    assert_eq!(what, "3 cases from the start seed 16");
    let (list, what) = seeds_from(None, None, 0);
    assert_eq!(list, FIXED_SEEDS);
    assert!(what.ends_with("fixed seeds"));
}

#[test]
fn a_fault_in_the_expected_rows_gives_a_report_with_a_short_list() {
    let text = run_seed(4, Fault::Check).expect_err("the fault is found");
    // A case with a file of no bytes.
    let empty = run_seed(18, Fault::Check).expect_err("the fault is found");
    assert!(empty.contains("-- no bytes: the transaction"), "{empty}");
    assert!(text.contains("RSQLITE_PROPERTY_SEED=4\n"), "{text}");
    assert!(text.contains("page size: "), "{text}");
    assert!(text.contains("step 0 of "), "{text}");
    assert!(text.contains("image: all writes"), "{text}");
    assert!(
        text.contains("rsqlite does not read the old rows"),
        "{text}"
    );
    // One statement stays, and the case has more.
    assert!(make_case(4).stmts.len() > 1);
    assert!(text.contains("-- 1 statements\n"), "{text}");
}

#[test]
fn a_panic_gives_a_report_with_the_seed_and_a_short_list() {
    let text = run_seed(4, Fault::Panic).expect_err("the panic is a failure");
    assert!(text.contains("RSQLITE_PROPERTY_SEED=4\n"), "{text}");
    assert!(
        text.contains("panic: a fault on purpose: a panic at step 3\nat: step 3 of "),
        "{text}"
    );
    assert!(text.contains("-- 1 statements\n"), "{text}");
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
    let list = shorten(&items, 3, &mut |list| {
        calls += 1;
        !list.is_empty()
    });
    assert_eq!((calls, list.len()), (3, 8));
    // A panic with no text, and the two kinds of text.
    assert_eq!(panic_text(&"text"), "text");
    assert_eq!(panic_text(&"text".to_string()), "text");
    assert_eq!(panic_text(&7), "a panic with no text");
}

#[test]
fn the_damages_of_a_journal_are_many_and_different() {
    use super::journal::write_journal;
    let page = |fill: u8| (fill as u32, vec![fill; 512]);
    let mut storage = MemStorage::default();
    let originals: Vec<(u32, Vec<u8>)> = (1..=4).map(page).collect();
    write_journal(&mut storage, 9, 4, 512, &originals).unwrap();
    let journal = storage.bytes();
    let list = damages(&journal, &mut Rng::from_seed(1));
    assert!(list.len() >= 20, "{}", list.len());
    let kinds: BTreeSet<&str> = list
        .iter()
        .map(|(what, _)| what.split(' ').next().unwrap())
        .collect();
    for kind in ["magic", "record", "checksum", "last", "cut", "1", "7", "a"] {
        assert!(kinds.contains(kind), "{kind} in {kinds:?}");
    }
    for (what, bytes) in &list {
        assert_ne!(bytes, &journal, "{what}");
    }
}

#[test]
fn the_damages_cut_inside_the_first_header_and_a_later_header() {
    use super::journal::write_journal;
    let page = |fill: u8| (fill as u32, vec![fill; 512]);
    // A journal of a database that had no page: the header and nothing else.
    let mut storage = MemStorage::default();
    write_journal(&mut storage, 9, 0, 512, &[]).unwrap();
    let journal = storage.bytes();
    let list = damages(&journal, &mut Rng::from_seed(1));
    let cuts: Vec<usize> = list
        .iter()
        .filter(|(what, _)| what.starts_with("cut in the first header"))
        .map(|(_, bytes)| bytes.len())
        .collect();
    // 1 byte, inside the 28 bytes of the fields, and after them.
    assert_eq!(cuts.len(), 3);
    assert_eq!(cuts[0], 1);
    assert!((2..HEADER_FIELDS).contains(&cuts[1]), "{cuts:?}");
    assert!((HEADER_FIELDS..512).contains(&cuts[2]), "{cuts:?}");
    assert!(list.iter().all(|(what, _)| !what.contains("later header")));

    // A journal with two segments: the second header is cut too.
    let mut first = MemStorage::default();
    write_journal(&mut first, 9, 2, 512, &[page(1)]).unwrap();
    let mut bytes = first.bytes();
    bytes.resize(2 * 512 + 512, 0);
    let mut second = MemStorage::default();
    write_journal(&mut second, 10, 2, 512, &[page(2)]).unwrap();
    bytes.extend(second.bytes());
    let list = damages(&bytes, &mut Rng::from_seed(2));
    let later: Vec<usize> = list
        .iter()
        .filter(|(what, _)| what.starts_with("cut in the later header"))
        .map(|(_, cut)| cut.len())
        .collect();
    assert_eq!(later.len(), 3);
    assert_eq!(later[0], 1536 + 1);
    assert!(
        (1536 + 2..1536 + HEADER_FIELDS).contains(&later[1]),
        "{later:?}"
    );
    assert!(
        (1536 + HEADER_FIELDS..1536 + 512).contains(&later[2]),
        "{later:?}"
    );
}

#[test]
fn the_stops_include_the_steps_around_each_sync() {
    // The steps of a commit that has few steps: all steps stop, and the
    // steps around the syncs are in.
    let trace = [
        (1, Kind::Resize),
        (1, Kind::Write),
        (1, Kind::Sync),
        (1, Kind::Write),
        (1, Kind::Sync),
        (0, Kind::Write),
        (0, Kind::Sync),
        (1, Kind::Resize),
    ];
    let (steps, must) = pick_steps(&trace, &mut Rng::from_seed(3));
    assert_eq!(steps, (0..=8).collect::<Vec<usize>>());
    assert_eq!(must, BTreeSet::from([0, 2, 3, 4, 5, 6, 7, 8]));

    // A commit of 200 steps: at most 60 stops, the steps around the two
    // syncs and the first and the last step are always in.
    let mut long = vec![(1, Kind::Write); 200];
    (long[50], long[150]) = ((1, Kind::Sync), (0, Kind::Sync));
    let (steps, must) = pick_steps(&long, &mut Rng::from_seed(3));
    assert_eq!(steps.len(), MAX_STEPS);
    assert!(must.iter().all(|at| steps.contains(at)));
    for at in [0, 50, 51, 150, 151, 199, 200] {
        assert!(must.contains(&at), "{at}");
    }
}

#[test]
fn a_failure_in_one_of_many_seeds_gives_one_report() {
    let text = run_all(&[4, 5], Fault::Check).expect_err("the fault is found");
    assert!(text.contains("crash test failed"), "{text}");
    assert!(text.contains("image: all writes"), "{text}");
    let none = Stats::default()
        .reached()
        .expect_err("a run with no case reaches nothing");
    assert!(
        none.contains("VACUUM") && none.contains("damaged journals"),
        "{none}"
    );
}
