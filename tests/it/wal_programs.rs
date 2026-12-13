//! Processes of `rsqlite` and of the reference `sqlite3` use one database in
//! WAL mode at the same moment: they commit, read, run checkpoints, open,
//! close, and get killed. Each transaction changes rows that belong together,
//! so a reader can see when it gets a part of a transaction or loses a commit.
//!
//! The run takes some seconds. `RSQLITE_WAL_SECONDS` sets another time, and
//! the test prints the counts and the CPU. No result depends on the time of a
//! step: a kill can come at each moment, and the checks allow all of them.

use crate::reference::{self, TempDir, Val};
use rsqlite::{Database, Error};
use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The users: the first ones are processes of rsqlite, the others of sqlite3.
const MINE: usize = 3;
const USERS: usize = 6;
/// The rows that a transaction changes together.
const ACCOUNTS: i64 = 40;
const TOTAL: i64 = ACCOUNTS * 1000;
const STAMPS: i64 = 60;
/// The number of rows of each user that the log keeps.
const KEEP: i64 = 30;
/// A process that gives no answer for this time is a failure.
const LIMIT: Duration = Duration::from_secs(120);

/// The environment variable that makes [`rsqlite_user`] run.
const USER: &str = "RSQLITE_TEST_WAL_USER";
/// The line that ends the output of some SQL.
const DONE: &str = "-- done --";

/// In a child process: run the lines of the standard input, as the `sqlite3`
/// program does, until its end. In a normal test run it does nothing.
#[test]
fn rsqlite_user() {
    let Ok(path) = std::env::var(USER) else {
        return;
    };
    let mut db = Database::open(Path::new(&path)).unwrap();
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        if let Some(text) = line.strip_prefix(".print ") {
            // The test harness can have written a part of a line before.
            println!("\n{text}");
            continue;
        }
        let start = Instant::now();
        // The waits of the sqlite3 program are about as long, so each user
        // gets the write lock.
        let mut wait = Duration::from_millis(1);
        let result = loop {
            match db.query(&line) {
                Err(Error::Busy(_)) if start.elapsed() < LIMIT => {
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_millis(64));
                }
                result => break result,
            }
        };
        match result {
            Ok(result) => {
                for row in result.rows {
                    let values: Vec<String> = row.iter().map(rsqlite::display_value).collect();
                    println!("{}", values.join("|"));
                }
            }
            Err(error) => println!("Error: {line}: {error}"),
        }
    }
}

/// One process with the database open.
struct Program {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<PipeReader>,
}

impl Program {
    fn open(user: usize, sqlite3: &Path, path: &Path) -> Program {
        let mut command = if user < MINE {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "wal_programs::rsqlite_user"])
                .args(["--nocapture", "--test-threads=1"])
                .env(USER, path);
            command
        } else {
            let mut command = Command::new(sqlite3);
            command.arg(path);
            command
        };
        let (reader, writer) = std::io::pipe().unwrap();
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let mut program = Program {
            input: child.stdin.take(),
            child,
            output: BufReader::new(reader),
        };
        // The lines of the test harness come before the first answer.
        if user >= MINE {
            program.run(&format!(".timeout {}", LIMIT.as_millis()));
        } else {
            program.run("");
        }
        program
    }

    /// Give the process `sql`: one statement in each line.
    fn send(&mut self, sql: &str) {
        let input = self.input.as_mut().unwrap();
        // A process that the test killed does not read it.
        let _ = writeln!(input, "{sql}\n.print {DONE}").and_then(|()| input.flush());
    }

    /// The lines that the process wrote for the last [`Program::send`]. `None`
    /// when it ended before the last line.
    fn answer(&mut self) -> Option<Vec<String>> {
        let mut lines = Vec::new();
        for line in self.output.by_ref().lines() {
            let line = line.unwrap();
            if line == DONE {
                return Some(lines);
            }
            if !line.is_empty() {
                lines.push(line);
            }
        }
        None
    }

    fn run(&mut self, sql: &str) -> Vec<String> {
        self.send(sql);
        self.answer().expect("the process ended")
    }

    /// Kill the process after `wait`. The result is its answer, when that was
    /// complete before.
    fn kill(mut self, wait: Duration) -> Option<Vec<String>> {
        std::thread::sleep(wait);
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.answer()
    }

    /// The end of the input: the process closes the database and ends.
    fn close(mut self) {
        self.input = None;
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
    }

    /// Like [`Program::close`], with a kill after `wait`.
    fn close_and_kill(mut self, wait: Duration) {
        self.input = None;
        self.kill(wait);
    }
}

/// A small random number generator (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as i64
    }

    /// A short time for a kill: most of the steps need less than this.
    fn moment(&mut self) -> Duration {
        let limit = [200, 1000, 5000][self.below(3) as usize];
        Duration::from_micros(self.below(limit) as u64)
    }
}

/// What all users know.
struct Shared {
    path: PathBuf,
    sqlite3: PathBuf,
    /// The last transaction of each user that gave a result.
    known: [AtomicI64; USERS],
    commits: [AtomicU64; 2],
    reads: [AtomicU64; 2],
    checkpoints: [AtomicU64; 2],
    closes: [AtomicU64; 2],
    kills: [AtomicU64; 2],
}

fn numbers(line: &str) -> Vec<i64> {
    let parse = |text: &str| text.parse().unwrap_or_else(|_| panic!("{line}"));
    line.split('|').map(parse).collect()
}

impl Shared {
    fn count(&self, counts: &[AtomicU64; 2], user: usize) {
        counts[usize::from(user >= MINE)].fetch_add(1, SeqCst);
    }

    /// The SQL of the transaction `n` of `user`.
    fn transaction(rng: &mut Rng, user: usize, n: i64, end: &str) -> String {
        let (from, to) = (rng.below(ACCOUNTS), rng.below(ACCOUNTS));
        let amount = rng.below(50);
        let mut sql = format!(
            "BEGIN;\n\
             UPDATE account SET v = v - {amount} WHERE id = {from};\n\
             UPDATE account SET v = v + {amount} WHERE id = {to};\n\
             INSERT INTO log(who, n, pad) VALUES ({user}, {n}, '{}');\n\
             DELETE FROM log WHERE who = {user} AND n <= {n} - {KEEP};\n\
             UPDATE last SET n = {n} WHERE who = {user};\n",
            "p".repeat(rng.below(400) as usize),
        );
        if rng.below(4) == 0 {
            let len = 1 + rng.below(300);
            let stamp = format!("'{user}-{n}-{}'", "s".repeat(len as usize));
            sql.push_str(&format!("UPDATE stamp SET s = {stamp};\n"));
        }
        sql + end
    }

    /// Read all tables in one transaction and check that they are one state,
    /// with all commits that had a result before.
    fn read(&self, program: &mut Program, full: bool, name: &str) {
        let known: Vec<i64> = self.known.iter().map(|n| n.load(SeqCst)).collect();
        let check = if full {
            "PRAGMA integrity_check;\n"
        } else {
            ""
        };
        // rsqlite has no integrity_check: only sqlite3 gets `full`.
        let lines = program.run(&format!(
            "BEGIN;\n\
             SELECT sum(v), count(*) FROM account;\n\
             SELECT who, n FROM last ORDER BY who;\n\
             SELECT count(DISTINCT s), count(*) FROM stamp;\n\
             SELECT who, count(*), min(n), max(n) FROM log GROUP BY who ORDER BY who;\n\
             SELECT sum(v), count(*) FROM account;\n\
             {check}COMMIT;"
        ));
        let mut lines = lines.iter();
        let mut next = || lines.next().unwrap_or_else(|| panic!("{name}: no row"));
        let sums = format!("{TOTAL}|{ACCOUNTS}");
        assert_eq!(*next(), sums, "{name}");
        let last: Vec<i64> = (0..USERS).map(|_| numbers(next())[1]).collect();
        assert_eq!(*next(), format!("1|{STAMPS}"), "{name}");
        for (user, (&n, &known)) in last.iter().zip(&known).enumerate() {
            assert!(n >= known, "{name}: user {user} lost {known}, it has {n}");
            if n > 0 {
                let count = n.min(KEEP);
                let want = [user as i64, count, n - count + 1, n];
                assert_eq!(numbers(next()), want, "{name}");
            }
        }
        assert_eq!(*next(), sums, "{name}");
        if full {
            assert_eq!(*next(), "ok", "{name}");
        }
        assert_eq!(lines.next(), None, "{name}");
    }

    /// The work of one user until `end`.
    fn user(&self, user: usize, seed: u64, end: Instant) {
        let mut rng = Rng(seed);
        let mine = user < MINE;
        while Instant::now() < end {
            let mut program = Program::open(user, &self.sqlite3, &self.path);
            let seen = program.run(&format!("SELECT n FROM last WHERE who = {user};"));
            let mut n = numbers(&seen[0])[0];
            let known = self.known[user].load(SeqCst);
            // A kill can come between the commit and its result.
            assert!(
                n == known || n == known + 1,
                "user {user}: {n} after {known}"
            );
            self.known[user].store(n, SeqCst);
            let steps = rng.below(25);
            let mut killed = None;
            for step in 0..=steps {
                // Let the others work too.
                std::thread::sleep(rng.moment());
                // The last step ends the process: it closes, or a kill comes.
                let stops = step == steps && rng.below(3) > 0;
                let name = format!("user {user}, transaction {n}, seed {seed}");
                let sql = match rng.below(10) {
                    0..=4 => Shared::transaction(&mut rng, user, n + 1, "COMMIT;"),
                    5 => Shared::transaction(&mut rng, user, n + 1, "ROLLBACK;"),
                    6 | 7 if !stops => {
                        self.read(&mut program, !mine && step % 8 == 0, &name);
                        self.count(&self.reads, user);
                        continue;
                    }
                    _ => {
                        let modes = ["PASSIVE", "FULL", "RESTART", "TRUNCATE"];
                        let mode = modes[rng.below(4) as usize];
                        format!("PRAGMA wal_checkpoint({mode});")
                    }
                };
                program.send(&sql);
                if stops {
                    self.count(&self.kills, user);
                    killed = Some((program.kill(rng.moment()), sql));
                    break;
                }
                let answer = program.answer().unwrap_or_else(|| panic!("{name}: no end"));
                if sql.ends_with(");") {
                    let row = answer.first().map(|line| numbers(line));
                    let fits = matches!(row.as_deref(), Some([0 | 1, log, done]) if done <= log);
                    assert!(fits && answer.len() == 1, "{name}: {sql}: {answer:?}");
                    self.count(&self.checkpoints, user);
                } else {
                    assert_eq!(answer, [""; 0], "{name}");
                    if sql.ends_with("COMMIT;") {
                        n += 1;
                        self.known[user].store(n, SeqCst);
                        self.count(&self.commits, user);
                    }
                }
                if step == steps {
                    if rng.below(2) == 0 {
                        program.close();
                        self.count(&self.closes, user);
                    } else {
                        program.close_and_kill(rng.moment());
                        self.count(&self.kills, user);
                    }
                    break;
                }
            }
            if let Some((Some(answer), sql)) = killed {
                // The process had given its result: the commit must stay.
                if sql.ends_with("COMMIT;") {
                    assert_eq!(answer, [""; 0], "user {user}, {n}");
                    self.known[user].store(n + 1, SeqCst);
                }
            }
        }
    }
}

/// The name of the processor, for the report of a run.
fn cpu() -> String {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let name = info.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name").then(|| value.trim().to_string())
    });
    let sysctl = || {
        let out = Command::new("sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output();
        out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .ok()
    };
    let name = name.or_else(sysctl).unwrap_or_default();
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    format!("{os} {arch}, {name}, {cpus} CPUs")
}

#[test]
fn processes_of_both_programs_lose_no_commit_and_see_no_part_of_one() {
    let seconds = std::env::var("RSQLITE_WAL_SECONDS");
    let seconds = seconds.map_or(6, |text| text.parse().unwrap());
    let dir = TempDir::new("wal-programs");
    let path = dir.file("a.db");
    // Small pages give many frames, so the index has more than one block.
    reference::exec(
        &path,
        &format!(
            "PRAGMA page_size = 512;
             PRAGMA journal_mode = wal;
             CREATE TABLE account(id INTEGER PRIMARY KEY, v INT);
             CREATE TABLE last(who INTEGER PRIMARY KEY, n INT);
             CREATE TABLE log(who INT, n INT, pad TEXT, UNIQUE (who, n));
             CREATE TABLE stamp(id INTEGER PRIMARY KEY, s TEXT);
             WITH RECURSIVE k(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM k WHERE i < 99)
             INSERT INTO account SELECT i, 1000 FROM k WHERE i < {ACCOUNTS};
             WITH RECURSIVE k(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM k WHERE i < 99)
             INSERT INTO last SELECT i, 0 FROM k WHERE i < {USERS};
             WITH RECURSIVE k(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM k WHERE i < 99)
             INSERT INTO stamp SELECT i, 'x' FROM k WHERE i < {STAMPS};"
        ),
    )
    .unwrap();
    let shared = Arc::new(Shared {
        path: path.clone(),
        sqlite3: reference::program(),
        known: Default::default(),
        commits: Default::default(),
        reads: Default::default(),
        checkpoints: Default::default(),
        closes: Default::default(),
        kills: Default::default(),
    });
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    let users: Vec<_> = (0..USERS)
        .map(|user| {
            let shared = shared.clone();
            let seed = (user as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seconds;
            std::thread::spawn(move || shared.user(user, seed, end))
        })
        .collect();
    // A process that waits for ever is an error, not a test with no end.
    while !users.iter().all(|user| user.is_finished()) {
        assert!(Instant::now() < end + 2 * LIMIT, "a process does not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    for user in users {
        user.join().unwrap();
    }

    let counts = |counts: &[AtomicU64; 2]| counts.each_ref().map(|count| count.load(SeqCst));
    println!(
        "{}: {} s; [rsqlite, sqlite3]: commits {:?}, reads {:?}, checkpoints {:?}, closes {:?}, \
         kills {:?}",
        cpu(),
        start.elapsed().as_secs(),
        counts(&shared.commits),
        counts(&shared.reads),
        counts(&shared.checkpoints),
        counts(&shared.closes),
        counts(&shared.kills),
    );
    for count in [&shared.commits, &shared.reads, &shared.kills] {
        assert!(counts(count).iter().all(|count| *count > 0));
    }

    // The last process closes: it copies the WAL that the kills left.
    let mut program = Program::open(0, &shared.sqlite3, &path);
    shared.read(&mut program, false, "the end");
    program.close();
    let wal = dir.file("a.db-wal");
    assert!(!wal.exists());
    let mut program = Program::open(MINE, &shared.sqlite3, &path);
    shared.read(&mut program, true, "the end, sqlite3");
    program.close();
    let rows = reference::query(&path, "PRAGMA integrity_check;").unwrap();
    assert_eq!(rows, [[Val::Text("ok".into())]]);
}

/// sqlite3 is killed at different moments of a commit or of a checkpoint, and
/// no other process has the database open. Then rsqlite has all commits that
/// gave a result, and the last transaction whole or not at all.
#[test]
fn rsqlite_has_all_commits_after_a_kill_of_sqlite3() {
    const ROWS: i64 = 1500;
    let dir = TempDir::new("wal-kills");
    let path = dir.file("a.db");
    reference::exec(
        &path,
        &format!(
            "PRAGMA page_size = 512;
             PRAGMA journal_mode = wal;
             CREATE TABLE t(id INTEGER PRIMARY KEY, n INT, pad TEXT);
             WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {ROWS})
             INSERT INTO t SELECT i, 0, printf('%0200d', i) FROM k;"
        ),
    )
    .unwrap();
    let sqlite3 = reference::program();
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut known = 0;
    // The kills before the result, for the commit and for the checkpoint.
    let mut early = [0; 2];
    for round in 0..60 {
        let checkpoint = round % 2 == 1;
        let mut other = Program::open(MINE, &sqlite3, &path);
        let update = format!("UPDATE t SET n = {};", known + 1);
        if checkpoint {
            other.run(&format!("PRAGMA wal_autocheckpoint = 0;\n{update}"));
            known += 1;
            other.send("PRAGMA wal_checkpoint(TRUNCATE);");
        } else {
            other.send(&update);
        }
        let wait = Duration::from_micros(rng.below(12_000) as u64);
        let done = other.kill(wait).is_some();
        early[usize::from(checkpoint)] += u32::from(!done);

        let mut db = Database::open(&path).unwrap();
        let sql = "SELECT min(n), max(n), count(*), count(DISTINCT pad) FROM t";
        let rows = db.query(sql).unwrap().rows;
        let row: Vec<String> = rows[0].iter().map(rsqlite::display_value).collect();
        let seen = numbers(&row.join("|"));
        let n = seen[0];
        assert_eq!(seen, [n, n, ROWS, ROWS], "round {round}");
        let least = known + i64::from(done && !checkpoint);
        let most = known + i64::from(!checkpoint);
        assert!((least..=most).contains(&n), "round {round}: {n}, {known}");
        known = n;
        drop(db);
        let rows = reference::query(&path, "PRAGMA integrity_check; SELECT max(n) FROM t;");
        let want = [vec![Val::Text("ok".into())], vec![Val::Int(n)]];
        assert_eq!(rows.unwrap(), want, "round {round}");
    }
    println!("kills before the result [commit, checkpoint]: {early:?}");
    assert!(early.iter().all(|count| *count > 0), "{early:?}");
}
