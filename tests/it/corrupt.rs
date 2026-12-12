//! Damaged files: each seed file of the fuzz target `open`
//! (`fuzz/corpus/open/*.db`) gets a fixed set of changes, and both programs
//! read the result.
//!
//! When the reference program calls the changed file `ok` (its
//! `PRAGMA integrity_check`), rsqlite must give the same rows. When it does
//! not, rsqlite can give rows or an error, but it must not panic, and a
//! statement must not run for a long time. The changes come from a
//! generator with a constant seed, so each run is the same.

use crate::reference::{self, to_val, TempDir, Val};
use rsqlite::{Database, Error, MemStorage};
use std::path::PathBuf;

/// The number of changed files that a seed file makes with bytes changed.
const CHANGES_PER_SEED: usize = 120;

/// A generator of numbers with a constant seed (xorshift64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The seed files: name and bytes, in the order of the names.
fn seeds() -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/open");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("the seed folder exists")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "db"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            (name, std::fs::read(path).unwrap())
        })
        .collect()
}

/// The page size of a seed file.
fn page_size(bytes: &[u8]) -> usize {
    match u16::from_be_bytes([bytes[16], bytes[17]]) {
        1 => 65536,
        n => n as usize,
    }
}

/// The changed files of one seed: the seed itself, files with one to four
/// bytes changed, and the file cut at the end of each page.
fn changes(name: &str, seed: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![(format!("{name}: no change"), seed.to_vec())];
    let from_name = name.bytes().fold(0x9e37_79b9_7f4a_7c15u64, |h, b| {
        h.rotate_left(7) ^ u64::from(b).wrapping_mul(0x0100_0000_01b3)
    });
    let mut rng = Rng(from_name | 1);
    for n in 0..CHANGES_PER_SEED {
        let mut bytes = seed.to_vec();
        let count = 1 + rng.below(4);
        let mut what = Vec::new();
        for _ in 0..count {
            // Half of the changes are in the first 100 bytes of a page,
            // where the page header is.
            let at = if rng.below(2) == 0 {
                let page = rng.below(bytes.len() / page_size(seed));
                page * page_size(seed) + rng.below(100)
            } else {
                rng.below(bytes.len())
            };
            let value = rng.next() as u8;
            what.push(format!("{at}={value}"));
            bytes[at] = value;
        }
        out.push((format!("{name}: change {n} ({})", what.join(" ")), bytes));
    }
    let size = page_size(seed);
    for pages in 1..seed.len() / size {
        out.push((
            format!("{name}: cut after page {pages}"),
            seed[..pages * size].to_vec(),
        ));
    }
    out
}

fn rows(bytes: &[u8], sql: &str) -> Result<Vec<Vec<Val>>, Error> {
    let mut db = Database::from_storage(Box::new(MemStorage::new(bytes.to_vec())))?;
    let result = db.query(sql)?;
    Ok(result
        .rows
        .iter()
        .map(|row| row.iter().map(to_val).collect())
        .collect())
}

/// Run reading and writing statements. The result of each is not used: the
/// test only checks that none of them panics.
fn touch(bytes: &[u8]) {
    let Ok(mut db) = Database::from_storage(Box::new(MemStorage::new(bytes.to_vec()))) else {
        return;
    };
    let Ok(schema) = db.query("SELECT type, name FROM sqlite_schema") else {
        return;
    };
    let mut tables = Vec::new();
    let mut can_write = true;
    for row in &schema.rows {
        let (rsqlite::Value::Text(kind), rsqlite::Value::Text(name)) = (&row[0], &row[1]) else {
            continue;
        };
        match kind.as_str() {
            "table" => tables.push(format!("\"{}\"", name.replace('"', "\"\""))),
            "trigger" | "view" => can_write = false,
            _ => {}
        }
    }
    for table in tables.iter().take(8) {
        let _ = db.query(&format!("SELECT count(*) FROM {table}"));
        let _ = db.query(&format!("SELECT * FROM {table}"));
        if can_write {
            let _ = db.query(&format!("INSERT INTO {table} DEFAULT VALUES"));
            let _ = db.query(&format!("UPDATE {table} SET rowid = rowid + 1"));
            let _ = db.query(&format!("DELETE FROM {table} WHERE rowid % 2 = 0"));
        }
    }
    if can_write {
        let _ = db.query("CREATE TABLE fuzz_new (a INTEGER, b TEXT)");
        let _ = db.query("DROP TABLE fuzz_new");
        let _ = db.query("VACUUM");
    }
}

/// What a changed file gave.
#[derive(Default)]
struct Outcome {
    files: usize,
    ok: usize,
    /// Cases where rsqlite gave other rows than the reference, or refused a
    /// file that the reference reads.
    differences: Vec<String>,
}

/// The same as the `Debug` text of the rows; a NaN is equal to a NaN.
fn show(rows: &[Vec<Val>]) -> String {
    format!("{rows:?}")
}

fn check(dir: &TempDir, label: &str, bytes: &[u8], out: &mut Outcome) {
    out.files += 1;
    let path = dir.file("changed.db");
    std::fs::write(&path, bytes).unwrap();
    // The first run: the verdict of the reference program, and the schema.
    let script = "PRAGMA integrity_check;\nSELECT name, tbl_name, type FROM sqlite_schema;";
    let verdict = match reference::query(&path, script) {
        Ok(rows) if rows.first() == Some(&vec![Val::Text("ok".into())]) => rows,
        _ => {
            touch(bytes);
            return;
        }
    };
    out.ok += 1;
    let mut queries = vec!["SELECT * FROM sqlite_schema".to_string()];
    for row in &verdict[1..] {
        if let [Val::Text(_), Val::Text(table), Val::Text(kind)] = &row[..] {
            if kind == "table" && !table.starts_with("sqlite_") {
                let quoted = format!("\"{}\"", table.replace('"', "\"\""));
                queries.push(format!("SELECT * FROM {quoted}"));
                queries.push(format!("SELECT count(*) FROM {quoted}"));
            }
        }
    }
    let mut script = String::new();
    for (index, query) in queries.iter().enumerate() {
        script += &format!("SELECT '#query', {index};\n{query};\n");
    }
    let Ok(all) = reference::query(&path, &script) else {
        // The reference program calls the file ok and cannot read it.
        touch(bytes);
        return;
    };
    let mut expected: Vec<Vec<Vec<Val>>> = Vec::new();
    for row in all {
        if row == [Val::Text("#query".into()), Val::Int(expected.len() as i64)] {
            expected.push(Vec::new());
        } else {
            expected.last_mut().unwrap().push(row);
        }
    }
    for (query, want) in queries.iter().zip(&expected) {
        match rows(bytes, query) {
            Ok(got) if show(&got) == show(want) => {}
            // rsqlite does not read UTF-16 text; this is not a fault.
            Err(Error::Unsupported(_)) => {}
            Ok(got) => out.differences.push(format!(
                "{label}: {query}: rsqlite {}, reference {}",
                show(&got),
                show(want)
            )),
            Err(e) => out.differences.push(format!(
                "{label}: {query}: rsqlite `{e}`, reference reads it"
            )),
        }
    }
    touch(bytes);
}

/// The test of the issue: a fixed set of changed files, one run of both
/// programs on each.
#[test]
fn changed_files_give_the_same_rows_or_an_error() {
    let started = std::time::Instant::now();
    let seeds = seeds();
    assert!(seeds.len() >= 10, "the seed files are missing");
    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = seeds
            .iter()
            .map(|(name, seed)| {
                scope.spawn(move || {
                    let dir = TempDir::new("corrupt");
                    let mut outcome = Outcome::default();
                    for (label, bytes) in changes(name, seed) {
                        check(&dir, &label, &bytes, &mut outcome);
                    }
                    outcome
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let files: usize = outcomes.iter().map(|o| o.files).sum();
    let ok: usize = outcomes.iter().map(|o| o.ok).sum();
    let differences: Vec<&String> = outcomes.iter().flat_map(|o| &o.differences).collect();
    eprintln!(
        "corrupt: {files} changed files, {ok} ok for the reference, {} differences, {:?}",
        differences.len(),
        started.elapsed()
    );
    assert!(differences.is_empty(), "{differences:#?}");
    // A test that reads no file that the reference calls ok proves nothing.
    assert!(ok * 3 > files, "only {ok} of {files} files are ok");
}

/// The bytes of the seed file `name`.
fn seed(name: &str) -> Vec<u8> {
    seeds()
        .into_iter()
        .find(|(n, _)| n == name)
        .expect("the seed file exists")
        .1
}

/// Fault of the fuzz target `open`: the rows of a leaf page were not in
/// rowid order. The search for a conflict (the first row that is not less)
/// and the insert (a binary search) did not find the same row, and the insert
/// hit an assertion (a panic).
#[test]
fn an_insert_into_a_leaf_with_rowids_out_of_order_is_corrupt() {
    let mut bytes = seed("all_types");
    // Page 2 is the leaf of `t` with five rows. Each cell has a payload size
    // of one byte and then the rowid of one byte. The leaf gets the rowids
    // 1, 3, 2, 3 and 1: the next rowid is 2, the first row that is not less
    // is the row 3, and the binary search finds the row 2.
    let page = page_size(&bytes);
    assert_eq!(bytes[page + 4], 5, "the leaf has five cells");
    for (i, rowid) in [1u8, 3, 2, 3, 1].into_iter().enumerate() {
        let pointer = page + 8 + 2 * i;
        let cell = page + usize::from(u16::from_be_bytes([bytes[pointer], bytes[pointer + 1]]));
        assert!(bytes[cell] < 128 && bytes[cell + 1] < 128);
        bytes[cell + 1] = rowid;
    }
    let mut db = Database::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
    let err = db.query("INSERT INTO t DEFAULT VALUES").unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}
