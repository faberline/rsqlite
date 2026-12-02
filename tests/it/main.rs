//! The one integration test binary of this repository.
//! See https://github.com/faberline/aw/blob/main/docs/standards/rust-tests.md

mod aggregate;
mod aggregate_distinct;
mod arith;
mod btree;
mod cast;
mod change;
mod check_default;
mod cli;
mod compound;
mod delete_merge;
mod differential;
mod distinct;
mod drop;
mod function;
mod group_by;
mod harness;
mod index;
mod index_merge;
mod join;
mod journal;
mod mvp;
mod pager;
mod params;
mod pattern;
mod pragma_journal;
mod predicate;
mod reference;
mod schema;
mod schema_name;
mod select;
mod vacuum;
mod wal_checkpoint;
mod wal_read;
mod wal_write;
mod write;
