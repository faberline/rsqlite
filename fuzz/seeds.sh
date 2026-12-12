#!/bin/sh
# Make the seed corpus of the target `open`: small database files that the
# reference program writes from our own SQL. Run it from any folder:
#   RSQLITE_SQLITE3=/path/to/sqlite3 sh fuzz/seeds.sh
# The program must have the reference version: another build can write other
# bytes. The files are in git (fuzz/.gitignore keeps corpus/open/*.db).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out="$here/corpus/open"
sqlite3="${RSQLITE_SQLITE3:?set it to the sqlite3 program of the reference version}"
version=3.54.1
case $("$sqlite3" -version) in
"$version "*) ;;
*)
    echo "seeds.sh: $sqlite3 does not have the version $version" >&2
    exit 1
    ;;
esac
mkdir -p "$out"

# make NAME 'SQL': a new file NAME.db from the SQL.
make() {
    rm -f "$out/$1.db" "$out/$1.db-journal"
    printf '%s\n' "$2" | "$sqlite3" -batch -bail "$out/$1.db"
    rm -f "$out/$1.db-journal"
}

# The start of a recursive query that counts from 1 to N (a table `n`).
rows() {
    printf 'WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < %s)' "$1"
}

make empty 'PRAGMA user_version = 1;'

make one_table "CREATE TABLE t (a INTEGER, b TEXT);
INSERT INTO t VALUES (1, 'one'), (2, 'two'), (3, 'three');"

make all_types "CREATE TABLE t (a, b, c, d, e);
INSERT INTO t VALUES (NULL, 0, 1, 7, 'text');
INSERT INTO t VALUES (-1, 127, -128, 32767, -32768);
INSERT INTO t VALUES (8388607, -8388608, 2147483647, -2147483648, 140737488355327);
INSERT INTO t VALUES (-140737488355328, 9223372036854775807, -9223372036854775808, 1.5, -0.25);
INSERT INTO t VALUES (x'00ff10', x'', '', 'ü€', 1e300);"

make overflow "CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT, data BLOB);
INSERT INTO t VALUES (1, hex(zeroblob(3000)), zeroblob(9000));
INSERT INTO t VALUES (2, 'short', x'01');
INSERT INTO t VALUES (3, hex(zeroblob(1500)), zeroblob(5000));"

make interior_table "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT);
$(rows 700) INSERT INTO t SELECT i, 'name ' || i FROM n;"

make index "CREATE TABLE t (a INTEGER, b TEXT);
CREATE INDEX t_b ON t (b);
$(rows 60) INSERT INTO t SELECT i, 'k' || (i % 17) FROM n;"

make unique_interior "PRAGMA page_size = 1024;
CREATE TABLE t (a INTEGER, b TEXT UNIQUE);
$(rows 400) INSERT INTO t SELECT i, 'unique key number ' || i FROM n;"

make free_list "PRAGMA page_size = 512;
CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT);
$(rows 120) INSERT INTO t SELECT i, hex(zeroblob(60)) FROM n;
DELETE FROM t WHERE id % 3 <> 0;
CREATE TABLE u (x);
DROP TABLE u;
DELETE FROM t WHERE id > 60;"

make autoincrement "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, v TEXT);
INSERT INTO t (v) VALUES ('a'), ('b'), ('c');
DELETE FROM t WHERE id = 3;
INSERT INTO t (v) VALUES ('d');"

make page_512 "PRAGMA page_size = 512;
CREATE TABLE t (a INTEGER, b TEXT);
CREATE INDEX t_b ON t (b);
$(rows 120) INSERT INTO t SELECT i, 'row ' || i FROM n;"

make page_4096 "PRAGMA page_size = 4096;
CREATE TABLE t (a INTEGER, b TEXT);
CREATE INDEX t_b ON t (b);
$(rows 400) INSERT INTO t SELECT i, 'row ' || i FROM n;"

make auto_vacuum "PRAGMA page_size = 512;
PRAGMA auto_vacuum = 1;
CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT);
$(rows 60) INSERT INTO t SELECT i, hex(zeroblob(150)) FROM n;
DELETE FROM t WHERE id % 2 = 0;"

make utf16 "PRAGMA encoding = 'UTF-16le';
CREATE TABLE t (a INTEGER, b TEXT);
INSERT INTO t VALUES (1, 'utf16'), (2, 'ü€');"

# Twelve bytes at the end of each page that the program does not use.
make reserved_bytes ".filectrl reserve_bytes 12
PRAGMA page_size = 1024;
CREATE TABLE t (a INTEGER, b TEXT);
CREATE INDEX t_b ON t (b);
$(rows 60) INSERT INTO t SELECT i, 'row ' || i FROM n;"

for f in "$out"/*.db; do
    size=$(wc -c < "$f")
    if [ "$size" -ge 40960 ]; then
        echo "seeds.sh: $f is $size bytes, over 40 KB" >&2
        exit 1
    fi
done
