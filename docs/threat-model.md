# Threat model

State: draft. The crate has the `Database` API (`src/db.rs`) with the file reader and writer.

## What an attacker controls

- **The database file.** A caller can open a file from an unknown source. Every
  byte of the file is untrusted input: the header, the page contents, the
  pointers between pages and the record sizes.
- **The SQL text.** A caller can pass SQL text from an unknown source.

## Rules

- A malformed file or a malformed statement gives an error. It does not cause a
  panic, a read outside a buffer, a loop without an end or memory use without a
  limit.
- The SQL parser has a limit for the depth of a statement (see "The limits of
  depth" in the README), so a deep statement gives an error and not a stack
  overflow. The executor counts the levels of queries (views, common tables
  that a query reads, and subqueries), the sum of the heights of the
  expressions on the way down, and the levels of triggers, and it checks each
  count before it goes one level deeper. A chain of views, common table
  expressions or triggers of any length gives an error and not a stack
  overflow, and a statement over a limit changes no data. A statement at the limits needs a stack of 2 MiB in a release
  build and 8 MiB in a debug build: a debug build on a thread with a smaller
  stack can stop with a stack overflow below the limits.
- A fuzz target gives random text to the SQL parser (`fuzz/fuzz_targets/parse.rs`).
  A second target gives random bytes as a database file to the reader and the
  writer (`fuzz/fuzz_targets/open.rs`). CI runs each target for 60 seconds on
  each change. A damaged file gives `Error::Corrupt` and not a panic, and the
  test `tests/it/corrupt.rs` checks that a changed file that the reference
  program calls `ok` gives the same rows.
  The target does not read a view and does not change a file that has a view
  or a trigger: the SQL of a view in a changed file can run without end. A
  view that reads the view before it many times takes a time that is a power
  of the length of the chain. The stack is safe now: the executor limits the
  levels, so such a file gives an error or a long run, and not an overflow.
- A crash or a loss of power in the middle of a commit leaves the database as
  it was before the transaction or as it is after it, and the next open puts
  the old pages back from the journal. A hot journal is also untrusted input:
  a damaged journal (the header, the number of records, a checksum, a cut
  inside a header, or bytes added) gives an error or the same rows as the
  reference program, and not a panic. The test `src/storage/tests_crash.rs`
  stops the commit of random transactions at each step and damages the
  journals.
- The order of a commit is: write the journal, sync it, sync the folder of the
  journal, then write the database. Without the sync of the folder, a loss of
  power can lose the name of the new journal file while the database is
  already changed in part, and nothing can put the old pages back. A new
  database file and a new WAL file get a sync of their folder too (the first
  sync of the file; in WAL mode only the first commit of a connection). The
  test `src/storage/tests_folder.rs` records the calls of the file storages
  and checks this order, also for a journal or a WAL file of 0 bytes that
  another program left. On unix, a folder that the process cannot open (no
  right to read it) and a file system with no sync of a folder give no error,
  and the commit goes on, as in the reference program: there the name of a
  new file is not safe from a loss of power. Another error of the sync of a
  folder (an input or output error) is an error of the commit, before the
  database changes. Outside unix there is no sync of a folder. The tests
  cannot cut the power: they check the order of the calls, not what a disk
  keeps.
- The files of a database are beside its real file. `Pager::open` follows the
  links of the path one time, before it opens a file, and makes the journal,
  the WAL and the `-shm` path from the real path; it is absolute. A program
  that opens the real path and a program that opens a link then use the same
  journal, WAL and locks, and a hot journal is put back by each of them
  (the tests `src/storage/tests_link.rs` and `tests/it/link.rs` check the
  places against the reference program, the hot journal, the locks between the
  link and the real path, and a change of the current folder). Risks that
  stay: (1) a journal or a WAL file that an older version left beside a link is
  not looked at, so a hot journal there is not put back (the README and the
  changelog say what to do before the update); (2) a link that someone changes
  after the open does not move the files (the real path is found one time),
  and a database file that is moved or replaced while it is open is not
  handled with a rollback journal. In WAL mode, a connection keeps the files
  that it opened, and it removes no file at the path when the database file
  there is another one (the tests with `replaced` in `tests/it/wal_shared.rs`).
  Between this look and the removal, another program can still replace the
  file; (3) whoever controls a link in the path controls where the side
  files go, as in the reference program; (4) two hard links of one database
  have two journals, as in the reference program; (5) the real path is found
  with `std::fs::canonicalize` and `read_link`, and between this look and the
  open of a file another program can change a link: the files then use the
  path that was found.
- The `-shm` file holds the index of the WAL, and other programs change it
  while `rsqlite` reads it. Each value in it is untrusted: a header with a
  wrong checksum is not used, and the index is built again from the `-wal`
  file. A wrong page number or page size gives `Error::Corrupt`, and not a
  panic. But a program that can write the `-shm` file can give a wrong index
  with a correct checksum, and the rows are then wrong: it needs the same
  rights as a change of the database file. After a loss of power the content
  of the file has no value: the first connection builds the index again. The test
  `src/storage/tests_wal_shared.rs` stops a connection at each write of a
  commit, a new start of the WAL, a checkpoint, a build, the last close and the
  end of WAL mode, with a reader
  open, and runs another connection between each two steps. It also takes the
  power away at each step, with any content of the `-shm` file.
- A journal names a master journal only when its end has the form that the
  reference program makes for the name: at most 512 bytes, only ASCII
  characters and no byte 0, ending in `-mj`, 6 hexadecimal digits, `9` and 2
  hexadecimal digits. A journal with an end in another form is a normal
  journal, and its old pages are put back (the test
  `the_reference_program_and_rsqlite_take_the_same_master_names` runs both
  programs on 26 names). The removal of
  the journal is not synced: when the power fails just after a commit returned
  and before the removal reaches the disk, the commit can be lost, and the
  next open gives the database from before it (SQLite does the same with its
  default settings). The test accepts that.
- The crate forbids `unsafe` code.
- The product links no C code.

## Third-party components in the request path

None. rsqlite is a library. It has no ingress, no proxy and no sidecar.

## Supply chain

- The product has no dependency now.
- CI runs `cargo deny check` on each change. A daily workflow checks new
  advisories on the default branch.
- CI actions are pinned to a commit SHA.
