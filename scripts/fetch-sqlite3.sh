#!/bin/sh
# Get the reference `sqlite3` program for the differential tests.
#
# It downloads the official source file that scripts/sqlite3-reference.env
# names, checks its SHA3-256, and builds the command-line program with `cc`.
# The program is a test tool. It is not a part of the product.
#
# Usage: scripts/fetch-sqlite3.sh [<output folder>]
# Default output folder: ${CARGO_TARGET_DIR:-target}/tmp/sqlite3-ref
# The tests read the program at <output folder>/sqlite3, or at the path in
# the environment variable RSQLITE_SQLITE3.
#
# SQLITE3_REF_LOCAL_FILE: use this file and do not download. The checksum
# check still runs.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
. "$here/sqlite3-reference.env"

out=${1:-${CARGO_TARGET_DIR:-$here/../target}/tmp/sqlite3-ref}
mkdir -p "$out"
out=$(cd "$out" && pwd)

if [ -x "$out/sqlite3" ] && [ "$("$out/sqlite3" --version | cut -d' ' -f1)" = "$SQLITE3_REF_VERSION" ]; then
    echo "sqlite3 $SQLITE3_REF_VERSION is ready: $out/sqlite3"
    exit 0
fi

zip="$out/$SQLITE3_REF_FILE"
if [ -n "${SQLITE3_REF_LOCAL_FILE:-}" ]; then
    cp "$SQLITE3_REF_LOCAL_FILE" "$zip"
else
    curl --fail --silent --show-error --location --retry 3 --output "$zip" "$SQLITE3_REF_URL"
fi

sum=$(python3 -c 'import hashlib,sys; print(hashlib.sha3_256(open(sys.argv[1],"rb").read()).hexdigest())' "$zip")
if [ "$sum" != "$SQLITE3_REF_SHA3_256" ]; then
    echo "error: SHA3-256 of $SQLITE3_REF_FILE is $sum, expected $SQLITE3_REF_SHA3_256" >&2
    rm -f "$zip"
    exit 1
fi

src="$out/src"
mkdir -p "$src"
unzip -q -o -j "$zip" -d "$src"
cc -O1 -DSQLITE_THREADSAFE=0 -DSQLITE_OMIT_LOAD_EXTENSION \
    "$src/shell.c" "$src/sqlite3.c" -lm -o "$out/sqlite3"

version=$("$out/sqlite3" --version | cut -d' ' -f1)
if [ "$version" != "$SQLITE3_REF_VERSION" ]; then
    echo "error: the built program reports version $version, expected $SQLITE3_REF_VERSION" >&2
    rm -f "$out/sqlite3"
    exit 1
fi
echo "sqlite3 $SQLITE3_REF_VERSION is ready: $out/sqlite3"
