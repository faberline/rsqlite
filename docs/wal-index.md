# The `-shm` file: file calls, not a memory map

State: decided in [issue 322](https://github.com/faberline/rsqlite/issues/322).

## The question

A database in WAL mode has an index of the WAL in the file `<db>-shm`. The
reference program `sqlite3` maps this file in memory, and all programs that use
the database share that memory. A memory map needs `unsafe` code in Rust, and
this repo forbids `unsafe` code. Can `rsqlite` share the index without a map?

## The decision

`rsqlite` reads and writes the file with `pread` and `pwrite`
(`std::os::unix::fs::FileExt`). It never maps the file.

- The kernel keeps one copy of a file page in its cache. A shared map of
  another program shows the same copy. So a `pwrite` of `rsqlite` is visible in
  the map of `sqlite3`, and a write into the map is visible to a `pread`.
- The protocol of the index needs an order between some accesses.
  `std::sync::atomic::fence` gives it, and it is safe code.
- A read can come while another program writes. The protocol expects that: the
  header has two copies and a checksum, and a reader that sees a difference
  reads again.

So `unsafe_code = "forbid"` stays, and no dependency is necessary.

## The cost and the limits

- Each access is a system call. A search in the index reads a few blocks, so a
  page that comes from the WAL costs some more system calls than with a map.
- The operating system must have one cache for maps and file calls. macOS and
  Linux have it on a local file system. A network file system does not, and WAL
  mode does not work there in the reference program either.
- On platforms that are not unix, `rsqlite` does not share the index.

## The proof

The documents of the operating systems do not promise all of this, so it was
measured.

macOS, arm64:

- One process mapped a file and one used `pread` and `pwrite`, in both
  directions, 10 seconds each: 0 wrong blocks in 555,000 reads.
- `sqlite3` 3.54.1 made 30,000 commits, and a reader with `pread` read the
  `-shm` file at the same time: 200,405 headers with 0 wrong checksums, and
  4,208,505 page numbers equal to those in the WAL file.

Linux, in `ci`:

- The test `the_module_reads_the_index_while_sqlite3_commits` in
  `src/storage/tests_wal_shm.rs` does the second measurement in each run. It
  stops after 200 headers.

Both systems:

- `tests/it/wal_programs.rs` runs processes of `rsqlite` and of `sqlite3` on
  one database at the same moment: commits, reads, checkpoints, opens, closes
  and kills. A commit that is lost, a part of a transaction or a fault of
  `PRAGMA integrity_check` fails the test.

The results of the longer runs (macOS and Linux, with the CPU) come here.
