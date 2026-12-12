//! Transactions of the pager: the rollback journal, a crash at each step of
//! a commit, and the list of free pages. The reference program checks each
//! file that rsqlite writes.

use super::file::MemStorage;
use super::pager::Pager;
use super::tests_faulty::Crash;
use crate::error::{Error, Result};
use crate::reference::{self, TempDir, Val};
use std::path::Path;

fn text(value: &str) -> Val {
    Val::Text(value.into())
}

/// `PRAGMA integrity_check` and `PRAGMA freelist_count` in the reference
/// program, then the rows of `t`.
fn reference_state(db: &Path) -> Vec<Vec<Val>> {
    let sql = "PRAGMA integrity_check; PRAGMA freelist_count; SELECT * FROM t ORDER BY id;";
    reference::query(db, sql).unwrap()
}

/// A database with pages of 512 bytes and a table `t` on many pages.
fn make_database(db: &Path) {
    reference::exec(
        db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(id INTEGER PRIMARY KEY, a);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)
         INSERT INTO t SELECT i, printf('%050d', i) FROM n;",
    )
    .unwrap();
}

/// A transaction that keeps the database correct: it writes page 2 again,
/// and it adds three pages and puts them in the list of free pages.
fn change(pager: &mut Pager) -> Result<()> {
    let second = pager.read_page(2)?;
    pager.write_page(2, second)?;
    let pages = [
        pager.allocate_page()?,
        pager.allocate_page()?,
        pager.allocate_page()?,
    ];
    for page in pages {
        pager.free_page(page)?;
    }
    pager.commit()
}

#[test]
fn a_crash_at_each_step_of_a_commit_keeps_the_old_database() {
    let dir = TempDir::new("journal-crash");
    let db = dir.file("a.db");
    make_database(&db);
    let base = std::fs::read(&db).unwrap();
    let old_state = reference_state(&db);
    assert_eq!(old_state[..2], [vec![text("ok")], vec![Val::Int(0)]]);
    assert_eq!(old_state.len(), 302);

    let mut steps = 0;
    loop {
        let crash = Crash::new(&base, &[], steps);
        let (storage, journal) = crash.storages();
        let mut pager = Pager::with_journal(storage, journal).unwrap();
        if change(&mut pager).is_ok() {
            // The commit is complete: the new database is correct.
            let (new_db, journal_bytes) = crash.all();
            assert!(journal_bytes.is_empty());
            std::fs::write(&db, new_db).unwrap();
            let new_state = reference_state(&db);
            assert_eq!(new_state[1], [Val::Int(3)]);
            assert_eq!(
                (&new_state[..1], &new_state[2..]),
                (&old_state[..1], &old_state[2..])
            );
            break;
        }
        let err = pager.read_page(1).unwrap_err();
        assert!(matches!(err, Error::Io(_)), "{err}");
        // The crash can keep the writes after the last sync, or lose them.
        let images = [crash.all(), crash.durable()];
        for (index, (db_bytes, journal_bytes)) in images.into_iter().enumerate() {
            // rsqlite puts the old pages back.
            let storage = MemStorage::new(db_bytes.clone());
            let journal = MemStorage::new(journal_bytes.clone());
            let opened = Pager::with_journal(Box::new(storage.clone()), Box::new(journal.clone()));
            assert!(opened.is_ok());
            assert!(storage.bytes() == base, "step {steps}, image {index}");
            assert!(journal.bytes().is_empty());
            // The reference program does the same.
            let copy = dir.file("crash.db");
            let copy_journal = dir.file("crash.db-journal");
            std::fs::write(&copy, db_bytes).unwrap();
            std::fs::write(&copy_journal, journal_bytes).unwrap();
            assert_eq!(
                reference_state(&copy),
                old_state,
                "step {steps}, image {index}"
            );
        }
        steps += 1;
    }
    // The journal: empty, write, sync, count, sync. Then the pages, the
    // sync of the database and the removal of the journal.
    assert!(steps >= 10, "{steps}");
}

#[test]
fn a_journal_that_the_reference_program_left_is_put_back() {
    let dir = TempDir::new("journal-hot");
    let db = dir.file("a.db");
    make_database(&db);
    let base = std::fs::read(&db).unwrap();
    let copy = dir.file("copy.db");
    let copy_journal = dir.file("copy.db-journal");
    // With a small cache, the reference program writes pages to the file
    // before the end of the transaction. The copies are a crash at that time.
    let script = format!(
        "PRAGMA cache_size = 2;\nBEGIN;\nUPDATE t SET a = a || 'changed';\n.shell cp {} {}\n.shell cp {}-journal {}\nROLLBACK;\n",
        db.display(),
        copy.display(),
        db.display(),
        copy_journal.display()
    );
    reference::run_script(&db, &script).unwrap();
    assert_eq!(std::fs::read(&db).unwrap(), base);
    assert!(std::fs::read(&copy).unwrap() != base);
    assert!(std::fs::metadata(&copy_journal).unwrap().len() > 512);

    let mut pager = Pager::open(&copy).unwrap();
    assert!(!copy_journal.exists());
    assert_eq!(pager.read_page(2).unwrap(), base[512..1024]);
    drop(pager);
    assert!(std::fs::read(&copy).unwrap() == base);
}

#[test]
fn free_pages_from_the_reference_program_and_from_rsqlite() {
    let dir = TempDir::new("journal-freelist");
    let db = dir.file("a.db");
    make_database(&db);
    reference::exec(&db, "DELETE FROM t WHERE id > 20;").unwrap();
    let state = reference_state(&db);
    let free = (21i64..).find(|n| state[1] == [Val::Int(*n)]).unwrap();

    // rsqlite takes each free page and one new page, and gives them back.
    let mut pager = Pager::open(&db).unwrap();
    let before = pager.page_count();
    let count = free as u32 + 1;
    let pages: Vec<u32> = (0..count).map(|_| pager.allocate_page().unwrap()).collect();
    assert_eq!(pager.header().freelist_pages, 0);
    assert_eq!(pager.page_count(), before + 1);
    assert_eq!(pages.last(), Some(&(before + 1)));
    for page in pages {
        pager.free_page(page).unwrap();
    }
    pager.commit().unwrap();
    drop(pager);
    let mut want = state.clone();
    want[1] = vec![Val::Int(free + 1)];
    assert_eq!(reference_state(&db), want);

    // The reference program uses the free pages that rsqlite wrote.
    reference::exec(
        &db,
        "INSERT INTO t SELECT id + 1000, a FROM t; INSERT INTO t SELECT id + 5000, a FROM t;",
    )
    .unwrap();
    let state = reference_state(&db);
    assert_eq!(state[0], [text("ok")]);
    assert_eq!(state.len(), 2 + 80);
    let found = (0..free).any(|n| state[1] == [Val::Int(n)]);
    assert!(found, "{:?}", state[1]);
}

#[test]
fn a_file_that_does_not_exist_becomes_a_database_at_the_first_commit() {
    let dir = TempDir::new("journal-new");
    let db = dir.file("new.db");
    let mut pager = Pager::open(&db).unwrap();
    assert_eq!(pager.page_count(), 1);
    pager.commit().unwrap();
    assert!(!db.exists());
    pager.change_schema_cookie().unwrap();
    pager.commit().unwrap();
    drop(pager);
    assert_eq!(std::fs::metadata(&db).unwrap().len(), 4096);
    assert!(!dir.file("new.db-journal").exists());
    let sql = "PRAGMA integrity_check; PRAGMA schema_version; PRAGMA page_count;
               CREATE TABLE t(a); INSERT INTO t VALUES (5); SELECT a FROM t;";
    let rows = reference::query(&db, sql).unwrap();
    let want = [
        vec![text("ok")],
        vec![Val::Int(1)],
        vec![Val::Int(1)],
        vec![Val::Int(5)],
    ];
    assert_eq!(rows, want);
    assert_eq!(Pager::open(&db).unwrap().page_count(), 2);
}

#[test]
fn only_one_pager_changes_a_file_at_a_time() {
    let dir = TempDir::new("journal-lock");
    let db = dir.file("a.db");
    make_database(&db);
    let mut first = Pager::open(&db).unwrap();
    let mut second = Pager::open(&db).unwrap();
    let before = first.page_count();
    first.begin().unwrap();
    first.refresh().unwrap();
    let err = second.begin().unwrap_err();
    assert_eq!(err.to_string(), "database is locked");
    assert!(!second.in_transaction());

    // A journal is there and its owner has the write lock: it is not hot.
    // The open reads the file and leaves the journal alone.
    let journal = dir.file("a.db-journal");
    std::fs::write(&journal, b"not complete").unwrap();
    assert_eq!(Pager::open(&db).unwrap().page_count(), before);
    assert_eq!(std::fs::read(&journal).unwrap(), b"not complete");
    std::fs::remove_file(&journal).unwrap();

    let page = first.allocate_page().unwrap();
    first.free_page(page).unwrap();
    first.commit().unwrap();
    // The second pager sees the change after a refresh.
    assert_eq!(second.page_count(), before);
    second.refresh().unwrap();
    assert_eq!(second.page_count(), before + 1);
    second.begin().unwrap();
    second.rollback();
    first.begin().unwrap();
    first.commit().unwrap();
    assert_eq!(
        reference_state(&db)[..2],
        [vec![text("ok")], vec![Val::Int(1)]]
    );
}

const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// A hot journal with one record: page `number` holds `page` before the
/// transaction. It names `master` when it is given. The nonce is 0.
fn journal_bytes(number: u32, page: &[u8], initial_pages: u32, master: Option<&str>) -> Vec<u8> {
    let mut bytes = vec![0u8; 512];
    bytes[..8].copy_from_slice(&JOURNAL_MAGIC);
    for (at, field) in [(8, 1), (12, 0), (16, initial_pages), (20, 512), (24, 512)] {
        bytes[at..at + 4].copy_from_slice(&u32::to_be_bytes(field));
    }
    bytes.extend_from_slice(&number.to_be_bytes());
    bytes.extend_from_slice(page);
    // The checksum with the nonce 0: the bytes at 512 - 200 and 512 - 400.
    let sum = u32::from(page[312]) + u32::from(page[112]);
    bytes.extend_from_slice(&sum.to_be_bytes());
    if let Some(name) = master {
        bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(name.len() as u32).to_be_bytes());
        let sum: u32 = name.bytes().map(u32::from).sum();
        bytes.extend_from_slice(&sum.to_be_bytes());
        bytes.extend_from_slice(&JOURNAL_MAGIC);
    }
    bytes
}

/// A database that is made, then changed on page 2 as a crash would leave
/// it. The journal holds the old page 2.
fn crashed_database(dir: &TempDir) -> (std::path::PathBuf, Vec<u8>, Vec<u8>) {
    let db = dir.file("a.db");
    make_database(&db);
    let base = std::fs::read(&db).unwrap();
    let mut changed = base.clone();
    changed[512..1024].fill(0xaa);
    std::fs::write(&db, &changed).unwrap();
    (db, base, changed)
}

#[test]
fn a_journal_with_a_missing_master_is_removed_without_a_rollback() {
    let dir = TempDir::new("journal-master-missing");
    let (db, base, changed) = crashed_database(&dir);
    let master = dir.file("a.db-mj0123459AB");
    let journal = dir.file("a.db-journal");
    let name = master.to_str().unwrap();
    let bytes = journal_bytes(2, &base[512..1024], (base.len() / 512) as u32, Some(name));
    std::fs::write(&journal, bytes).unwrap();

    Pager::open(&db).unwrap();
    assert!(!journal.exists());
    assert!(std::fs::read(&db).unwrap() == changed);
}

#[test]
fn a_journal_with_an_existing_master_is_put_back() {
    let dir = TempDir::new("journal-master-there");
    let (db, base, _) = crashed_database(&dir);
    // The state before the crash comes from a copy of the old file.
    let before = dir.file("before.db");
    std::fs::write(&before, &base).unwrap();
    let old_state = reference_state(&before);
    let master = dir.file("a.db-mj0123459AB");
    std::fs::write(&master, b"x").unwrap();
    let journal = dir.file("a.db-journal");
    let name = master.to_str().unwrap();
    let bytes = journal_bytes(2, &base[512..1024], (base.len() / 512) as u32, Some(name));
    std::fs::write(&journal, bytes).unwrap();

    Pager::open(&db).unwrap();
    assert!(!journal.exists());
    assert!(std::fs::read(&db).unwrap() == base);
    assert_eq!(reference_state(&db), old_state);
}

#[test]
fn a_journal_without_a_master_is_put_back() {
    let dir = TempDir::new("journal-no-master");
    let (db, base, _) = crashed_database(&dir);
    let journal = dir.file("a.db-journal");
    let bytes = journal_bytes(2, &base[512..1024], (base.len() / 512) as u32, None);
    std::fs::write(&journal, bytes).unwrap();

    Pager::open(&db).unwrap();
    assert!(!journal.exists());
    assert!(std::fs::read(&db).unwrap() == base);
}

/// What a journal with the master name `name` does when the master journal
/// is missing: `true` when the journal is taken as the journal of a
/// transaction that was committed (the pages stay), `false` when it is a
/// normal journal (the old pages are put back). The two programs open a copy
/// each, and they must do the same.
fn master_name_is_taken(name: &str) -> bool {
    let dir = TempDir::new("journal-master-name");
    let (db, base, changed) = crashed_database(&dir);
    let journal = journal_bytes(2, &base[512..1024], (base.len() / 512) as u32, Some(name));
    let theirs = dir.file("theirs.db");
    std::fs::write(&theirs, &changed).unwrap();
    std::fs::write(dir.file("theirs.db-journal"), &journal).unwrap();
    std::fs::write(dir.file("a.db-journal"), &journal).unwrap();
    // The pages that stay can make the table unreadable: only the file counts.
    let _ = reference::query(&theirs, "SELECT count(*) FROM t;");
    Pager::open(&db).unwrap();
    let mine = std::fs::read(&db).unwrap();
    let their_file = std::fs::read(&theirs).unwrap();
    assert!(mine == their_file, "{name:?}: the two programs differ");
    assert!(!dir.file("a.db-journal").exists());
    assert!(mine == changed || mine == base);
    mine == changed
}

#[test]
fn the_reference_program_and_rsqlite_take_the_same_master_names() {
    let hex = "0123459AB";
    let long = |len: usize| format!("{}-mj{hex}", "a".repeat(len - 12));
    // (name, taken as a master journal that is missing)
    let names: Vec<(String, bool)> = vec![
        (format!("/m/a.db-mj{hex}"), true),
        ("/m/a.db-mjabcdef9ab".into(), true),
        ("/m/a.db-mjAbCdEf9aB".into(), true),
        (format!("a.db-mj{hex}"), true),
        (format!("-mj{hex}"), true),
        (format!("a\u{1}b-mj{hex}"), true),
        (format!("a b\n-mj{hex}"), true),
        (long(512), true),
        (long(513), false),
        (long(2000), false),
        ("/m/a.db-master".into(), false),
        ("/m/a.db-mj0123459A".into(), false),
        ("/m/a.db-mj0123459ABC".into(), false),
        ("/m/a.db-mj0123458AB".into(), false),
        ("/m/a.db-mj0123459AG".into(), false),
        ("/m/a.db-mj0123459GA".into(), false),
        ("/m/a.db-mk0123459AB".into(), false),
        ("/m/a.db-nj0123459AB".into(), false),
        ("/m/a.db-mj01234G9AB".into(), false),
        ("/m/a.db-MJ0123459AB".into(), false),
        ("/m/a.db_mj0123459AB".into(), false),
        (format!("/m/a.dbmj{hex}"), false),
        (format!("mj{hex}"), false),
        (format!("caf\u{e9}-mj{hex}"), false),
        (format!("a\0b-mj{hex}"), false),
        (format!("/m/a.db-mj{hex}-"), false),
    ];
    assert_eq!(names.len(), 26);
    for (name, taken) in &names {
        let shown = if name.len() > 40 {
            &name[name.len() - 20..]
        } else {
            name
        };
        let note = format!("{shown:?} ({} bytes)", name.len());
        assert_eq!(master_name_is_taken(name), *taken, "{note}");
    }
}
