//! A database path that is a link. The journal, the WAL and the `-shm` file
//! go beside the real file, as in the reference program, so a program that
//! opens the real path finds them.
//!
//! The tests build one tree of folders and links, and compare the places of
//! the files with the reference program (3.54.1). A journal is gone after a
//! commit, so the reference runs with `journal_mode = persist`, which keeps
//! the file, and rsqlite runs with the calls of its storages recorded.

use super::file::Trace;
use super::pager::Pager;
use super::real_path::{real_path, resolve};
use crate::reference::{self, Sqlite3, TempDir};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The real path of the folder of a test: the temporary folder can be a link.
fn root_of(dir: &TempDir) -> PathBuf {
    dir.path().canonicalize().unwrap()
}

/// A tree of folders and links. `real/a.db` is the database; it is in WAL
/// mode when `wal` is true.
///
/// - `links/abs`, `links/rel`: a link with an absolute and a relative target.
/// - `links/twice`: a link to a link.
/// - `links/folder`: a link to the folder `real`.
/// - `links/dangling`, `links/dangling2`: links to `real/new.db`, a file
///   that does not exist (`dangling2` goes through `dangling`).
/// - `links/nofolder`: a link to a file in a folder that does not exist.
/// - `links/loop1`, `links/loop2`: a loop.
/// - `links/c0` to `links/c30`: a chain of 31 links, and `links/c60`: a
///   chain that is longer than the system allows.
/// - `links/hard`: a hard link.
fn build(root: &Path, wal: bool) {
    for name in ["real", "links", "other"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    let mode = if wal {
        "PRAGMA journal_mode = wal;"
    } else {
        ""
    };
    let sql = format!("{mode} CREATE TABLE t(a); INSERT INTO t VALUES (1);");
    reference::exec(&root.join("real/a.db"), &sql).unwrap();
    let links = root.join("links");
    symlink(root.join("real/a.db"), links.join("abs")).unwrap();
    symlink("../real/a.db", links.join("rel")).unwrap();
    symlink("rel", links.join("twice")).unwrap();
    symlink(root.join("real"), links.join("folder")).unwrap();
    symlink("../real/new.db", links.join("dangling")).unwrap();
    symlink("dangling", links.join("dangling2")).unwrap();
    symlink("../none/new.db", links.join("nofolder")).unwrap();
    symlink("loop2", links.join("loop1")).unwrap();
    symlink("loop1", links.join("loop2")).unwrap();
    symlink("../real/a.db", links.join("c0")).unwrap();
    for n in 1..=60 {
        symlink(format!("c{}", n - 1), links.join(format!("c{n}"))).unwrap();
    }
    std::fs::hard_link(root.join("real/a.db"), links.join("hard")).unwrap();
}

/// All names below `root`, as `/`-separated paths from `root`. A link is a
/// name; it is not followed.
fn names(root: &Path) -> Vec<String> {
    fn walk(folder: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap();
            out.push(name.to_string_lossy().into_owned());
            if entry.file_type().unwrap().is_dir() {
                walk(&path, root, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// The names below `root` that end with `suffix`, and are not links.
fn files_ending(root: &Path, suffix: &str) -> Vec<String> {
    let is_file = |name: &String| {
        let meta = std::fs::symlink_metadata(root.join(name)).unwrap();
        meta.is_file() && name.ends_with(suffix)
    };
    names(root).into_iter().filter(is_file).collect()
}

/// A commit that writes page 1 again.
fn commit_page_1(pager: &mut Pager) -> crate::error::Result<()> {
    let page = pager.read_page(1)?;
    pager.write_page(1, page)?;
    pager.commit()
}

/// The places of the journal files in the reference, and in rsqlite.
fn journal_places(case: &str) -> (Vec<String>, Vec<String>) {
    let dir = TempDir::new("link-reference");
    let root = root_of(&dir);
    build(&root, false);
    let sql = "PRAGMA journal_mode = persist;
               CREATE TABLE IF NOT EXISTS t(a);
               INSERT INTO t VALUES (2);";
    reference::exec(&root.join(case), sql).unwrap();
    let reference = files_ending(&root, "-journal");

    let dir = TempDir::new("link-rsqlite");
    let root = root_of(&dir);
    build(&root, false);
    let trace = Trace::default();
    let mut pager = Pager::open_traced(&root.join(case), &trace).unwrap();
    commit_page_1(&mut pager).unwrap();
    let opened = trace.opened.borrow();
    let mut ours: Vec<String> = opened
        .iter()
        .filter(|(label, _)| label == "journal")
        .map(|(_, path)| path.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    ours.dedup();
    // The journal of rsqlite is gone after the commit, and no journal is
    // left beside a link.
    assert!(files_ending(&root, "-journal").is_empty(), "{case}");
    (reference, ours)
}

#[test]
fn the_real_path_of_each_kind_of_path() {
    let dir = TempDir::new("link-real-path");
    let root = root_of(&dir);
    build(&root, false);
    let real = |case: &str| {
        let path = real_path(&root.join(case)).unwrap();
        path.strip_prefix(&root).unwrap().display().to_string()
    };
    for case in [
        "real/a.db",
        "real/./a.db",
        "real/../links/rel",
        "links/abs",
        "links/rel",
        "links/twice",
        "links/folder/a.db",
        "links/folder/../real/a.db",
        "links/c0",
        "links/c30",
    ] {
        assert_eq!(real(case), "real/a.db", "{case}");
    }
    // A link to a file that does not exist: the file is made beside the
    // target.
    assert_eq!(real("links/dangling"), "real/new.db");
    assert_eq!(real("links/dangling2"), "real/new.db");
    // A hard link is a file: it keeps its own name.
    assert_eq!(real("links/hard"), "links/hard");
    // A new file in a folder that exists.
    assert_eq!(real("real/new.db"), "real/new.db");
    assert_eq!(real("links/folder/new.db"), "real/new.db");
    // No link, and a folder that does not exist: the path stays, and every
    // file that is made from it fails.
    let missing = root.join("none/../real/a.db");
    assert_eq!(real_path(&missing).unwrap(), missing);
    assert_eq!(real_path(Path::new("")).unwrap(), Path::new(""));
}

#[test]
fn a_link_that_leads_nowhere_is_an_error() {
    let dir = TempDir::new("link-real-path-error");
    let root = root_of(&dir);
    build(&root, false);
    // A folder that does not exist, a loop, and a chain that is too long.
    for case in ["links/nofolder", "links/loop1", "links/c60"] {
        assert!(real_path(&root.join(case)).is_err(), "{case}");
    }
}

#[test]
fn a_chain_of_links_to_a_file_that_does_not_exist_has_a_limit() {
    let dir = TempDir::new("link-limit");
    let root = root_of(&dir);
    build(&root, false);
    // `dangling2` is a link to `dangling`, a link to `real/new.db`.
    let path = root.join("links/dangling2");
    assert_eq!(resolve(&path, 2).unwrap(), root.join("real/new.db"));
    let error = resolve(&path, 1).unwrap_err().to_string();
    assert!(
        error.contains("too many levels of symbolic links"),
        "{error}"
    );
}

#[test]
fn a_relative_path_gets_an_absolute_real_path() {
    // A path with no folder part is looked up in the current folder, and
    // the answer is absolute, so a later change of the folder has no effect.
    let real = real_path(Path::new("Cargo.toml")).unwrap();
    assert!(real.is_absolute());
    assert_eq!(real, std::env::current_dir().unwrap().join("Cargo.toml"));
    let real = real_path(Path::new("src/../Cargo.toml")).unwrap();
    assert_eq!(real, std::env::current_dir().unwrap().join("Cargo.toml"));
}

#[test]
fn the_journal_is_beside_the_real_file_as_in_the_reference() {
    for case in [
        "real/a.db",
        "real/./a.db",
        "real/../links/rel",
        "links/abs",
        "links/rel",
        "links/twice",
        "links/folder/a.db",
        "links/folder/../real/a.db",
        "links/c10",
        "links/c30",
        "links/dangling",
        "links/dangling2",
        "links/hard",
    ] {
        let (reference, ours) = journal_places(case);
        assert_eq!(reference, ours, "{case}");
        assert_eq!(reference.len(), 1, "{case}");
    }
}

#[test]
fn the_places_of_the_journal_that_are_written_down() {
    // The same table as above, with the answer in the test, so a fault of
    // the reference program or of both sides cannot hide.
    for (case, want) in [
        ("links/abs", "real/a.db-journal"),
        ("links/folder/a.db", "real/a.db-journal"),
        ("links/dangling2", "real/new.db-journal"),
        ("links/hard", "links/hard-journal"),
    ] {
        let (reference, ours) = journal_places(case);
        assert_eq!((reference, ours), (vec![want.into()], vec![want.into()]));
    }
}

/// The WAL files that a program leaves beside the real file while it holds
/// the database open.
fn wal_places(case: &str, program: &str) -> Vec<String> {
    let dir = TempDir::new("link-wal");
    let root = root_of(&dir);
    build(&root, true);
    let path = root.join(case);
    let mut places = if program == "reference" {
        let mut other = Sqlite3::open(&path);
        assert_eq!(other.run("INSERT INTO t VALUES (2);"), "");
        let mut places = files_ending(&root, "-wal");
        places.extend(files_ending(&root, "-shm"));
        places
    } else {
        let mut pager = Pager::open(&path).unwrap();
        commit_page_1(&mut pager).unwrap();
        let mut places = files_ending(&root, "-wal");
        places.extend(files_ending(&root, "-shm"));
        drop(pager);
        places
    };
    places.sort();
    places
}

#[test]
fn the_wal_and_the_shm_file_are_beside_the_real_file_as_in_the_reference() {
    for case in ["links/abs", "links/rel", "links/twice", "links/folder/a.db"] {
        let reference = wal_places(case, "reference");
        let ours = wal_places(case, "rsqlite");
        assert_eq!(reference, ["real/a.db-shm", "real/a.db-wal"], "{case}");
        assert_eq!(ours, reference, "{case}");
    }
}

#[test]
fn the_shm_file_of_the_pager_is_beside_the_real_file() {
    let dir = TempDir::new("link-shm");
    let root = root_of(&dir);
    build(&root, true);
    let pager = Pager::open(root.join("links/twice")).unwrap();
    assert_eq!(pager.shm_path().unwrap(), root.join("real/a.db-shm"));
}

#[test]
fn a_failed_open_leaves_no_file() {
    let dir = TempDir::new("link-no-file");
    let root = root_of(&dir);
    build(&root, false);
    let before = names(&root);
    // The open fails for a loop, a chain that is too long and a link that
    // leads to a folder that does not exist.
    for case in ["links/loop1", "links/c60", "links/nofolder"] {
        let given = root.join(case);
        let error = Pager::open(&given).err().unwrap().to_string();
        // The message names the path that the caller gave.
        assert!(error.contains(&given.display().to_string()), "{error}");
        assert_eq!(names(&root), before, "{case}");
    }
    // The open works, and the first write fails: a folder that does not
    // exist, with no link. No file is made, also not a journal.
    let given = root.join("real/none/x.db");
    let mut pager = Pager::open(&given).unwrap();
    assert!(commit_page_1(&mut pager).is_err());
    let given = root.join("none/../real/a.db");
    let mut pager = Pager::open(&given).unwrap();
    assert!(commit_page_1(&mut pager).is_err());
    assert_eq!(names(&root), before);
}

#[test]
fn an_error_about_the_database_file_names_the_path_that_was_given() {
    let dir = TempDir::new("link-message-db");
    let root = root_of(&dir);
    std::fs::create_dir(root.join("real")).unwrap();
    // A folder cannot be opened as a database file.
    symlink("real", root.join("link")).unwrap();
    let error = Pager::open(root.join("link")).err().unwrap().to_string();
    let want = format!("cannot open {}:", root.join("link").display());
    assert!(error.contains(&want), "{error}");
}

#[test]
fn an_error_about_a_side_file_names_its_real_path() {
    let dir = TempDir::new("link-message-side");
    let root = root_of(&dir);
    build(&root, false);
    let link = root.join("links/dangling");
    // The folder of the target is not writable: the file is not made.
    let real = root.join("real");
    std::fs::remove_file(&link).unwrap();
    symlink("../real/sub/new.db", &link).unwrap();
    std::fs::create_dir(real.join("sub")).unwrap();
    let mut pager = Pager::open(&link).unwrap();
    std::fs::remove_dir(real.join("sub")).unwrap();
    // A new database: its file is made before the journal.
    let error = commit_page_1(&mut pager).unwrap_err().to_string();
    let want = format!("cannot open {}:", link.display());
    assert!(error.contains(&want), "{error}");
    pager.rollback();
    // The database exists, and then the folder is not there for the journal.
    std::fs::create_dir(real.join("sub")).unwrap();
    commit_page_1(&mut pager).unwrap();
    std::fs::remove_dir_all(real.join("sub")).unwrap();
    let error = commit_page_1(&mut pager).unwrap_err().to_string();
    // A side file is named by its real path.
    let side = real.join("sub/new.db-journal");
    assert!(error.contains(&side.display().to_string()), "{error}");
    assert!(!root.join("links/new.db-journal").exists());
}

#[test]
fn a_hot_journal_beside_the_real_file_is_put_back_through_a_link() {
    let dir = TempDir::new("link-hot");
    let root = root_of(&dir);
    build(&root, false);
    // A database on many pages, and the copy of a crash: the database file
    // and the journal of a transaction that did not end.
    let db = root.join("real/many.db");
    reference::exec(
        &db,
        "PRAGMA page_size = 512;
         CREATE TABLE t(id INTEGER PRIMARY KEY, a);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)
         INSERT INTO t SELECT i, printf('%050d', i) FROM n;",
    )
    .unwrap();
    let base = std::fs::read(&db).unwrap();
    let copy = root.join("real/copy.db");
    let script = format!(
        "PRAGMA cache_size = 2;\nBEGIN;\nUPDATE t SET a = a || 'changed';\n.shell cp {} {}\n.shell cp {}-journal {}-journal\nROLLBACK;\n",
        db.display(),
        copy.display(),
        db.display(),
        copy.display()
    );
    reference::run_script(&db, &script).unwrap();
    assert_ne!(std::fs::read(&copy).unwrap(), base);
    let journal = root.join("real/copy.db-journal");
    assert!(std::fs::metadata(&journal).unwrap().len() > 512);
    let link = root.join("links/copy");
    symlink("../real/copy.db", &link).unwrap();

    // No reader of the link sees the half-written state.
    let mut pager = Pager::open(&link).unwrap();
    assert!(!journal.exists());
    assert_eq!(pager.read_page(2).unwrap(), base[512..1024]);
    drop(pager);
    assert_eq!(std::fs::read(&copy).unwrap(), base);
}

#[test]
fn a_name_that_is_not_utf8_works() {
    // Some file systems (for example APFS) cannot make such a file, but all
    // can look for it, so the test makes no file: the paths are enough.
    use std::os::unix::ffi::OsStrExt;
    let dir = TempDir::new("link-not-utf8");
    let root = root_of(&dir);
    let name = std::ffi::OsStr::from_bytes(b"\xff\xfe.db");
    let given = root.join(name);
    assert_eq!(real_path(&given).unwrap(), given);
    let pager = Pager::open(&given).unwrap();
    let mut want = given.as_os_str().to_owned();
    want.push("-shm");
    assert_eq!(pager.shm_path().unwrap().as_os_str(), want);
}

/// The environment variable that tells [`cwd_child`] the folder of the tree.
const CWD_CHILD: &str = "RSQLITE_TEST_LINK_CWD_CHILD";

/// In the child process: open the database with a relative path, change the
/// current folder, then commit. In a normal test run it does nothing.
#[test]
fn cwd_child() {
    let Some(root) = std::env::var_os(CWD_CHILD) else {
        return;
    };
    let root = PathBuf::from(root);
    std::env::set_current_dir(&root).unwrap();
    let trace = Trace::default();
    for case in ["links/rel", "real/a.db", "links/folder/../real/a.db"] {
        let mut pager = Pager::open_traced(Path::new(case), &trace).unwrap();
        std::env::set_current_dir(root.join("other")).unwrap();
        commit_page_1(&mut pager).unwrap();
        std::env::set_current_dir(&root).unwrap();
        let opened = trace.opened.borrow();
        let journals: Vec<&PathBuf> = opened
            .iter()
            .filter(|(label, _)| label == "journal")
            .map(|(_, path)| path)
            .collect();
        assert!(!journals.is_empty(), "{case}");
        assert!(
            journals
                .iter()
                .all(|path| **path == root.join("real/a.db-journal")),
            "{case}: {journals:?}"
        );
    }
    assert!(std::fs::read_dir(root.join("other"))
        .unwrap()
        .next()
        .is_none());
    println!("link-cwd-child-ok");
}

#[test]
fn a_change_of_the_current_folder_does_not_move_the_files() {
    // One process has one current folder, so a child process changes it.
    let dir = TempDir::new("link-cwd");
    let root = root_of(&dir);
    build(&root, false);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "storage::tests_link::cwd_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CWD_CHILD, &root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{out}{err}");
    assert!(out.contains("link-cwd-child-ok"), "{out}{err}");
}
