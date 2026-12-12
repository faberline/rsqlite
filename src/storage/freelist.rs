//! The pages of a database that hold no content: how the pager gives a page
//! to a caller and takes a page back.
//!
//! The free pages are in a list of trunk pages. A trunk page has the number
//! of the next trunk page, a count, and the numbers of free leaf pages.

use super::pager::Pager;
use crate::error::{Error, Result};

/// The byte that SQLite uses for its file locks. The page with this byte
/// never holds content.
const PENDING_BYTE: u32 = 0x4000_0000;

/// The number of the page after page `count` that can hold content.
fn next_page(count: u32, page_size: u32) -> Result<u32> {
    let full = || Error::Sql("database or disk is full".to_string());
    let lock_page = PENDING_BYTE / page_size + 1;
    let next = count.checked_add(1).ok_or_else(full)?;
    Ok(if next == lock_page { next + 1 } else { next })
}

fn field(page: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([page[at], page[at + 1], page[at + 2], page[at + 3]])
}

fn set_field(page: &mut [u8], at: usize, value: u32) {
    page[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

impl Pager {
    /// The number of a page that the caller can use. The page comes from the
    /// list of free pages, or it is a new page at the end of the database.
    /// The content of the page is not defined: the caller must write it.
    pub fn allocate_page(&mut self) -> Result<u32> {
        self.begin()?;
        let trunk = self.header.first_freelist_trunk;
        if trunk == 0 {
            self.page_count = next_page(self.page_count, self.header.page_size)?;
            return Ok(self.page_count);
        }
        let mut page = self.read_page(trunk)?;
        let count = field(&page, 4);
        self.header.freelist_pages = self.header.freelist_pages.saturating_sub(1);
        if count == 0 {
            // The trunk page has no leaf pages: use the trunk page.
            self.header.first_freelist_trunk = field(&page, 0);
            return Ok(trunk);
        }
        if count as usize > self.usable_size() / 4 - 2 {
            let message = format!("the free page list on page {trunk} is too long");
            return Err(Error::Corrupt(message));
        }
        let leaf = field(&page, 4 + 4 * count as usize);
        if leaf < 2 || leaf > self.page_count {
            let message = format!("the free page list on page {trunk} has the page {leaf}");
            return Err(Error::Corrupt(message));
        }
        set_field(&mut page, 4, count - 1);
        self.write_page(trunk, page)?;
        Ok(leaf)
    }

    /// Put page `number` in the list of free pages.
    pub fn free_page(&mut self, number: u32) -> Result<()> {
        self.begin()?;
        if number < 2 || number > self.page_count {
            let message = format!("page {number} cannot be a free page");
            return Err(Error::Corrupt(message));
        }
        // The count in the header is more than the pages of the file when
        // the header is damaged. Page 1 is never free.
        if u64::from(self.header.freelist_pages) + 2 > u64::from(self.page_count) {
            let message = format!(
                "the header counts {} free pages in a file of {} pages",
                self.header.freelist_pages, self.page_count
            );
            return Err(Error::Corrupt(message));
        }
        let trunk = self.header.first_freelist_trunk;
        self.header.freelist_pages += 1;
        if trunk != 0 {
            let mut page = self.read_page(trunk)?;
            let count = field(&page, 4);
            // SQLite keeps 6 entries free, for old versions of SQLite.
            if (count as usize) < self.usable_size() / 4 - 8 {
                set_field(&mut page, 8 + 4 * count as usize, number);
                set_field(&mut page, 4, count + 1);
                return self.write_page(trunk, page);
            }
        }
        // The page becomes the first trunk page.
        let mut page = vec![0u8; self.header.page_size as usize];
        set_field(&mut page, 0, trunk);
        self.header.first_freelist_trunk = number;
        self.write_page(number, page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_page_skips_the_lock_page() {
        assert_eq!(next_page(1, 4096), Ok(2));
        // With pages of 65536 bytes, page 16385 holds the lock byte.
        assert_eq!(next_page(16383, 65536), Ok(16384));
        assert_eq!(next_page(16384, 65536), Ok(16386));
        assert_eq!(next_page(262144, 4096), Ok(262146));
        assert!(matches!(next_page(u32::MAX, 512), Err(Error::Sql(_))));
    }
}
