//! The one integration test binary of this repository.
//! See https://github.com/faberline/aw/blob/main/docs/standards/rust-tests.md

mod aggregate;
mod aggregate_distinct;
mod alter;
mod alter_local;
mod arith;
mod autoincrement;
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
mod insert_select;
mod join;
mod join_outer;
mod locks;
mod mvp;
mod package;
mod params;
mod pattern;
mod pragma_journal;
mod predicate;
#[cfg(unix)]
mod programs;
mod public_api;
mod reference;
mod schema_name;
mod select;
mod subquery;
mod temp_schema;
mod temp_table;
mod vacuum;
mod view;
mod wal_checkpoint;
mod wal_read;
mod wal_write;
mod write;
