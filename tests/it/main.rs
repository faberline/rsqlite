//! The one integration test binary of this repository.
//! See https://github.com/faberline/aw/blob/main/docs/standards/rust-tests.md

mod aggregate;
mod aggregate_distinct;
mod alter;
mod alter_local;
mod arith;
mod autoincrement;
mod between;
mod cast;
mod change;
mod check_default;
mod cli;
mod compound;
mod corrupt;
mod delete_merge;
mod depth;
mod differential;
mod distinct;
mod drop;
mod function;
mod group_by;
mod harness;
mod index;
mod index_merge;
mod insert_conflict;
mod insert_select;
mod instead;
mod join;
mod join_outer;
#[cfg(unix)]
mod link;
mod locks;
mod mvp;
mod package;
mod params;
mod pattern;
mod pragma_journal;
mod predicate;
#[cfg(unix)]
mod programs;
mod property;
mod public_api;
mod raise;
mod random;
mod reference;
mod returning;
mod schema_name;
mod select;
mod subquery;
mod subquery_correlated;
mod table_conflict;
mod temp_schema;
mod temp_table;
mod trigger;
mod truth;
mod unary_plus;
mod unique_search;
mod update_conflict;
mod upsert;
mod upsert_trigger;
mod vacuum;
mod view;
mod wal_checkpoint;
mod wal_modes;
#[cfg(unix)]
mod wal_programs;
mod wal_read;
#[cfg(unix)]
mod wal_shared;
mod wal_write;
mod with;
mod with_recursive;
mod write;
mod write_pages;
