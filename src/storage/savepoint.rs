//! The undo of one statement in a transaction.
//!
//! A statement that gives an error must change nothing, and the earlier
//! statements of the transaction must stay. The pager keeps the first old
//! state of each page that the statement writes.

use super::pager::Pager;
use crate::error::Result;
use crate::format::Header;
use std::collections::BTreeMap;

/// The state of the transaction from before a statement.
pub(super) struct Undo {
    header: Header,
    page_count: u32,
    /// The content that each written page had in the transaction. `None`
    /// for a page that the transaction had not changed.
    pages: BTreeMap<u32, Option<Vec<u8>>>,
}

impl Undo {
    /// Keep the state of page `number` before its first write.
    pub(super) fn keep(&mut self, number: u32, dirty: &BTreeMap<u32, Vec<u8>>) {
        let old = || dirty.get(&number).cloned();
        self.pages.entry(number).or_insert_with(old);
    }
}

/// What the end of a failing statement keeps. The constraint checks of an
/// `INSERT` with a conflict action set it, and `change_in` takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OnError {
    /// Drop the changes of the statement. The default.
    #[default]
    Undo,
    /// Keep the changes of the statement made before the error (`OR FAIL`).
    Keep,
    /// Roll back the whole transaction (`OR ROLLBACK`).
    Rollback,
}

impl Pager {
    /// Set what the end of the running statement keeps when it fails.
    pub(crate) fn set_on_error(&mut self, on_error: OnError) {
        self.on_error = on_error;
    }

    /// Take what the failing statement keeps. The next statement starts with `Undo`.
    pub(crate) fn take_on_error(&mut self) -> OnError {
        std::mem::take(&mut self.on_error)
    }

    /// Start a statement. This starts a transaction when none is open.
    pub fn begin_statement(&mut self) -> Result<()> {
        self.begin()?;
        self.statement = Some(Undo {
            header: self.header.clone(),
            page_count: self.page_count,
            pages: BTreeMap::new(),
        });
        Ok(())
    }

    /// End the statement. With `keep` = `false`, drop the changes of the
    /// statement: the earlier changes of the transaction stay.
    pub fn end_statement(&mut self, keep: bool) {
        let Some(undo) = self.statement.take() else {
            return;
        };
        if keep {
            return;
        }
        self.header = undo.header;
        self.page_count = undo.page_count;
        for (number, page) in undo.pages {
            match page {
                Some(page) => self.dirty.insert(number, page),
                None => self.dirty.remove(&number),
            };
        }
    }
}
