//! The sync of the folder of a new file. A loss of power can lose the name
//! of a file that is new, also when its content is safe. So a journal, a WAL
//! file and a new database file get a sync of their folder, and the commit
//! writes the database only after the folder of its journal is synced.
//!
//! The tests record the calls of the file storages (`Trace`) and look at the
//! order. The crash tests of `tests_crash.rs` cannot see this: their storage
//! has no folder.

use super::file::{FileStorage, Storage, Trace};
use super::pager::Pager;
use crate::reference::{self, TempDir};
use std::io::ErrorKind;
use std::path::Path;

/// A database with pages of 512 bytes and a table `t` on a few pages.
fn make_database(db: &Path, wal: bool) {
    let mode = if wal {
        "PRAGMA journal_mode = wal;"
    } else {
        ""
    };
    let sql = format!(
        "PRAGMA page_size = 512;
         {mode}
         CREATE TABLE t(id INTEGER PRIMARY KEY, a);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30)
         INSERT INTO t SELECT i, printf('%050d', i) FROM n;"
    );
    reference::exec(db, &sql).unwrap();
}

/// A commit that writes page 2 again.
fn commit_page_2(pager: &mut Pager) -> crate::error::Result<()> {
    let page = pager.read_page(2)?;
    pager.write_page(2, page)?;
    pager.commit()
}

fn folder_of(dir: &TempDir) -> String {
    format!("sync folder {}", dir.path().display())
}

/// The calls of one storage, without its label.
fn calls_of(trace: &Trace, label: &str) -> Vec<String> {
    let calls = trace.calls.borrow();
    let own = |line: &&String| line.starts_with(&format!("{label} "));
    let strip = |line: &String| line[label.len() + 1..].to_string();
    calls.iter().filter(own).map(strip).collect()
}

fn position(trace: &Trace, line: &str) -> usize {
    let calls = trace.calls.borrow();
    calls.iter().position(|call| call == line).unwrap()
}

/// A pager on files with the calls recorded: the database, and the journal.
fn journal_pager(db: &Path, trace: &Trace) -> Pager {
    let beside = |suffix: &str| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        std::path::PathBuf::from(name)
    };
    let storage = FileStorage::open(db).unwrap().traced("db", trace);
    let journal = FileStorage::journal(&beside("-journal")).traced("journal", trace);
    Pager::with_journal(Box::new(storage), Box::new(journal)).unwrap()
}

#[test]
fn the_folder_is_synced_after_the_journal_and_before_the_database_changes() {
    let dir = TempDir::new("folder-order");
    let db = dir.file("a.db");
    make_database(&db, false);
    let before = std::fs::read(&db).unwrap();
    let trace = Trace::default();
    let mut pager = journal_pager(&db, &trace);
    commit_page_2(&mut pager).unwrap();

    let folder = folder_of(&dir);
    // The journal: it is made new, its records are synced, then its folder,
    // then the count of records is written and synced.
    let journal = calls_of(&trace, "journal");
    assert_eq!(
        journal,
        [
            "remove",
            "write",
            "sync",
            folder.as_str(),
            "write",
            "sync",
            "remove"
        ]
    );
    // The database exists: it has no sync of its folder.
    let db_calls = calls_of(&trace, "db");
    assert!(db_calls.iter().all(|call| !call.starts_with("sync folder")));
    assert_eq!(db_calls.iter().filter(|call| *call == "sync").count(), 1);
    // The order of the two files.
    let all = trace.calls.borrow().clone();
    let first_db_write = all.iter().position(|call| call == "db write").unwrap();
    let journal_folder = position(&trace, &format!("journal {folder}"));
    let journal_sync = position(&trace, "journal sync");
    let records_written = all.iter().position(|call| call == "journal write").unwrap();
    assert!(records_written < journal_sync);
    assert!(journal_sync < journal_folder);
    assert!(journal_folder < first_db_write);
    assert_ne!(std::fs::read(&db).unwrap(), before);
}

#[test]
fn a_new_database_file_gets_one_sync_of_its_folder() {
    let dir = TempDir::new("folder-new-db");
    let db = dir.file("new.db");
    let trace = Trace::default();
    let mut pager = journal_pager(&db, &trace);
    let first = pager.read_page(1).unwrap();
    pager.write_page(1, first).unwrap();
    pager.commit().unwrap();
    let folder = folder_of(&dir);
    let db_calls = calls_of(&trace, "db");
    let last_two = &db_calls[db_calls.len() - 2..];
    assert_eq!(last_two, ["sync", folder.as_str()]);
    assert_eq!(db_calls.iter().filter(|c| **c == folder).count(), 1);
    // The second commit: the name of the file is safe now.
    let page = pager.read_page(1).unwrap();
    let count = trace.calls.borrow().len();
    pager.write_page(1, page).unwrap();
    pager.commit().unwrap();
    let later = trace.calls.borrow()[count..].to_vec();
    let own: Vec<&String> = later.iter().filter(|c| c.starts_with("db ")).collect();
    assert!(own.iter().any(|call| *call == "db sync"));
    assert!(own.iter().all(|call| !call.starts_with("db sync folder")));
}

#[test]
fn each_commit_in_journal_mode_syncs_the_folder_of_its_new_journal() {
    let dir = TempDir::new("folder-each");
    let db = dir.file("a.db");
    make_database(&db, false);
    let trace = Trace::default();
    let mut pager = journal_pager(&db, &trace);
    for _ in 0..3 {
        commit_page_2(&mut pager).unwrap();
    }
    let folder = folder_of(&dir);
    let journal = calls_of(&trace, "journal");
    assert_eq!(journal.iter().filter(|call| **call == folder).count(), 3);
    // The journal is synced twice in a commit, and the folder only once.
    assert_eq!(journal.iter().filter(|call| *call == "sync").count(), 6);
}

#[test]
fn a_journal_that_another_program_left_with_no_bytes_gets_the_sync_too() {
    let dir = TempDir::new("folder-empty-journal");
    let db = dir.file("a.db");
    make_database(&db, false);
    std::fs::write(dir.file("a.db-journal"), b"").unwrap();
    let trace = Trace::default();
    let mut pager = journal_pager(&db, &trace);
    commit_page_2(&mut pager).unwrap();
    let folder = folder_of(&dir);
    assert!(calls_of(&trace, "journal").contains(&folder));
    assert!(!dir.file("a.db-journal").exists());
}

/// A pager in WAL mode with the calls recorded.
fn wal_pager(db: &Path, trace: &Trace) -> Pager {
    let beside = |suffix: &str| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        std::path::PathBuf::from(name)
    };
    let storage = FileStorage::open(db).unwrap().traced("db", trace);
    let journal = FileStorage::journal(&beside("-journal")).traced("journal", trace);
    let wal = FileStorage::side(&beside("-wal")).traced("wal", trace);
    Pager::with_wal(Box::new(storage), Box::new(journal), Box::new(wal)).unwrap()
}

#[test]
fn a_wal_file_gets_the_sync_of_its_folder_at_the_first_commit_only() {
    let dir = TempDir::new("folder-wal");
    let db = dir.file("a.db");
    make_database(&db, true);
    let trace = Trace::default();
    let mut pager = wal_pager(&db, &trace);
    commit_page_2(&mut pager).unwrap();
    let folder = folder_of(&dir);
    let wal = calls_of(&trace, "wal");
    assert_eq!(wal, ["write", "set_size", "sync", folder.as_str()]);
    commit_page_2(&mut pager).unwrap();
    let wal = calls_of(&trace, "wal");
    assert_eq!(wal.iter().filter(|call| **call == folder).count(), 1);
    assert_eq!(wal.iter().filter(|call| *call == "sync").count(), 2);
    // A WAL commit does not touch the database file or the journal.
    assert!(!calls_of(&trace, "db").contains(&"write".to_string()));
    assert!(calls_of(&trace, "journal").is_empty());
}

#[test]
fn a_wal_file_that_another_program_left_with_no_bytes_gets_the_sync_too() {
    let dir = TempDir::new("folder-wal-empty");
    let db = dir.file("a.db");
    make_database(&db, true);
    std::fs::write(dir.file("a.db-wal"), b"").unwrap();
    let trace = Trace::default();
    let mut pager = wal_pager(&db, &trace);
    commit_page_2(&mut pager).unwrap();
    assert!(calls_of(&trace, "wal").contains(&folder_of(&dir)));
}

#[test]
fn a_file_that_is_removed_and_made_again_gets_the_sync_again() {
    let dir = TempDir::new("folder-remove");
    let trace = Trace::default();
    let mut journal = FileStorage::journal(&dir.file("a.db-journal")).traced("journal", &trace);
    let folder = folder_of(&dir);
    journal.write_at(0, b"one").unwrap();
    journal.sync().unwrap();
    journal.write_at(3, b"two").unwrap();
    journal.sync().unwrap();
    journal.set_size(0).unwrap();
    journal.write_at(0, b"three").unwrap();
    journal.sync().unwrap();
    let want = [
        "write",
        "sync",
        folder.as_str(),
        "write",
        "sync",
        "remove",
        "write",
        "sync",
        folder.as_str(),
    ];
    assert_eq!(calls_of(&trace, "journal"), want);
}

#[test]
fn a_sync_of_a_file_that_does_not_exist_does_nothing() {
    let dir = TempDir::new("folder-none");
    let trace = Trace::default();
    let mut journal = FileStorage::journal(&dir.file("a.db-journal")).traced("journal", &trace);
    journal.sync().unwrap();
    assert_eq!(calls_of(&trace, "journal"), ["sync"]);
}

#[test]
fn an_error_of_the_sync_of_the_folder_stops_the_commit_before_the_database_changes() {
    let dir = TempDir::new("folder-error");
    let db = dir.file("a.db");
    make_database(&db, false);
    let before = std::fs::read(&db).unwrap();
    let trace = Trace::default();
    trace.folder.set(Some(ErrorKind::Other));
    let mut pager = journal_pager(&db, &trace);
    let error = commit_page_2(&mut pager).unwrap_err();
    assert!(
        error.to_string().contains("cannot sync the folder"),
        "{error}"
    );
    assert!(!calls_of(&trace, "db").contains(&"write".to_string()));
    assert_eq!(std::fs::read(&db).unwrap(), before);
    // The next open puts everything right.
    let mut again = journal_pager(&db, &Trace::default());
    assert_eq!(again.read_page(2).unwrap(), before[512..1024]);
}

#[test]
fn an_error_of_the_real_sync_of_the_folder_is_an_error_and_the_next_sync_tries_again() {
    // No result is forced here: the folder has another name for a moment, so
    // the system call fails.
    let dir = TempDir::new("folder-real-error");
    let (folder, away) = (dir.file("folder"), dir.file("away"));
    std::fs::create_dir(&folder).unwrap();
    let trace = Trace::default();
    let mut journal = FileStorage::journal(&folder.join("a.db-journal")).traced("journal", &trace);
    journal.write_at(0, b"page").unwrap();
    std::fs::rename(&folder, &away).unwrap();
    let error = journal.sync().unwrap_err().to_string();
    assert!(error.contains("cannot sync the folder of"), "{error}");
    std::fs::rename(&away, &folder).unwrap();
    // The name is still not safe, so this sync does the folder again, and
    // the one after it does not.
    journal.sync().unwrap();
    journal.sync().unwrap();
    let calls = calls_of(&trace, "journal");
    let folders = calls.iter().filter(|call| call.starts_with("sync folder"));
    assert_eq!(folders.count(), 2, "{calls:?}");
}

#[test]
fn a_folder_that_cannot_be_synced_for_these_reasons_is_not_an_error() {
    // No right to open the folder, and no sync of a folder in the file system.
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::InvalidInput,
        ErrorKind::Unsupported,
    ] {
        let dir = TempDir::new("folder-ignored");
        let db = dir.file("a.db");
        make_database(&db, false);
        let trace = Trace::default();
        trace.folder.set(Some(kind));
        let mut pager = journal_pager(&db, &trace);
        commit_page_2(&mut pager).unwrap();
        let folder = folder_of(&dir);
        assert!(calls_of(&trace, "journal").contains(&folder), "{kind:?}");
        assert!(calls_of(&trace, "db").contains(&"write".to_string()));
    }
    // The other kinds are errors.
    for kind in [
        ErrorKind::Other,
        ErrorKind::NotFound,
        ErrorKind::OutOfMemory,
    ] {
        let dir = TempDir::new("folder-kinds");
        let db = dir.file("a.db");
        make_database(&db, false);
        let trace = Trace::default();
        trace.folder.set(Some(kind));
        let mut pager = journal_pager(&db, &trace);
        assert!(commit_page_2(&mut pager).is_err(), "{kind:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_folder_without_the_right_to_read_does_not_stop_the_commit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("folder-no-read");
    let db = dir.file("a.db");
    make_database(&db, false);
    let set = |mode: u32| {
        let permissions = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.path(), permissions).unwrap();
    };
    // The process can write and use the names in the folder, and it cannot
    // open the folder itself.
    set(0o300);
    let mut pager = journal_pager(&db, &Trace::default());
    let result = commit_page_2(&mut pager);
    set(0o700);
    // A process of the user root (some CI runners) can open any folder: then
    // there is no error to ignore, and the commit works in the same way.
    result.unwrap();
    assert_eq!(
        reference::query(&db, "SELECT count(*) FROM t;").unwrap()[0],
        [reference::Val::Int(30)]
    );
}

/// The line of the sync of the real folder `dir`.
fn real_folder_of(dir: &TempDir) -> String {
    let real = dir.path().canonicalize().unwrap();
    format!("sync folder {}", real.display())
}

#[test]
fn a_link_to_the_database_syncs_the_folder_of_the_real_file() {
    let dir = TempDir::new("folder-link");
    let real = TempDir::new("folder-link-real");
    let target = real.file("real.db");
    make_database(&target, false);
    let link = dir.file("link.db");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let trace = Trace::default();
    let mut pager = Pager::open_traced(&link, &trace).unwrap();
    commit_page_2(&mut pager).unwrap();
    // The journal is made beside the real file, so its folder is the folder
    // of the real file, and the folder of the link is not synced.
    let journal = calls_of(&trace, "journal");
    assert!(journal.contains(&real_folder_of(&real)));
    assert!(!journal.contains(&folder_of(&dir)));
    assert!(!journal.contains(&real_folder_of(&dir)));
}

#[test]
fn a_file_storage_does_not_follow_a_link_itself() {
    // The pager gives real paths to its storages. A storage that gets a path
    // with a link in it syncs the folder of that path.
    let dir = TempDir::new("folder-storage-link");
    let real = TempDir::new("folder-storage-link-real");
    let way = dir.file("way");
    std::os::unix::fs::symlink(real.path(), &way).unwrap();
    let trace = Trace::default();
    let mut journal = FileStorage::journal(&way.join("x-journal")).traced("journal", &trace);
    journal.write_at(0, b"a").unwrap();
    journal.sync().unwrap();
    let line = format!("sync folder {}", way.display());
    assert_eq!(
        calls_of(&trace, "journal"),
        ["write", "sync", line.as_str()]
    );
}

#[test]
fn a_new_database_file_that_a_link_leads_to_gets_one_sync_of_its_folder() {
    // The link exists, and the file does not: the first commit makes the
    // file beside the target. The folder of the link is not synced: no new
    // name is made there.
    let dir = TempDir::new("folder-dangling");
    let real = TempDir::new("folder-dangling-real");
    let link = dir.file("link.db");
    std::os::unix::fs::symlink(real.file("real.db"), &link).unwrap();
    let trace = Trace::default();
    let mut pager = Pager::open_traced(&link, &trace).unwrap();
    let first = pager.read_page(1).unwrap();
    pager.write_page(1, first).unwrap();
    pager.commit().unwrap();
    assert!(real.file("real.db").exists());
    let db = calls_of(&trace, "db");
    assert_eq!(db[db.len() - 2..], ["sync", real_folder_of(&real).as_str()]);
    assert_eq!(
        db.iter().filter(|c| c.starts_with("sync folder")).count(),
        1
    );
    // The journal is beside the real file too: one folder.
    let journal = calls_of(&trace, "journal");
    assert_eq!(
        journal
            .iter()
            .filter(|c| c.starts_with("sync folder"))
            .count(),
        1
    );
    assert!(journal.contains(&real_folder_of(&real)));
}

#[test]
fn a_path_without_a_folder_part_uses_the_current_folder() {
    use super::real_path::folder_of;
    assert_eq!(folder_of(Path::new("a.db")), Path::new("."));
    assert_eq!(folder_of(Path::new("x/a.db")), Path::new("x"));
    assert_eq!(folder_of(Path::new("/a.db")), Path::new("/"));
    assert_eq!(folder_of(Path::new("")), Path::new("."));
}

#[test]
fn a_real_folder_sync_works_in_the_program() {
    // No fake result: the system call runs on a real folder.
    let dir = TempDir::new("folder-real");
    let db = dir.file("a.db");
    make_database(&db, false);
    let trace = Trace::default();
    let mut pager = journal_pager(&db, &trace);
    commit_page_2(&mut pager).unwrap();
    assert!(calls_of(&trace, "journal").contains(&folder_of(&dir)));
}

#[test]
fn a_side_file_that_is_removed_and_made_again_is_a_new_file() {
    let dir = TempDir::new("folder-removed");
    let path = dir.file("a.db-wal");
    let trace = Trace::default();
    let mut wal = FileStorage::side(&path).traced("wal", &trace);
    wal.write_at(0, b"old").unwrap();
    wal.sync().unwrap();
    wal.remove().unwrap();
    assert!(!path.exists());
    trace.calls.borrow_mut().clear();
    wal.write_at(0, b"new").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    wal.sync().unwrap();
    // The name of the new file is not safe before the sync of its folder.
    let folder = |call: &String| call.contains("sync folder");
    assert!(calls_of(&trace, "wal").iter().any(folder));
}
