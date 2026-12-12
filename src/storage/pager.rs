//! The pager: it gives the bytes of page N of a database, and it writes
//! changed pages in a transaction with a rollback journal.

use super::file::{FileStorage, MemStorage, Shm, Storage};
use super::journal::{roll_back, write_journal};
use super::real_path::real_path;
use super::savepoint::{OnError, Undo};
use super::wal::{append_commit, checkpoint, WalIndex};
use crate::error::{Error, Result};
use crate::format::{Header, TextEncoding, HEADER_SIZE, REFERENCE_VERSION_NUMBER};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The page size of a database that rsqlite makes.
const NEW_PAGE_SIZE: u32 = 4096;
/// The number of WAL frames at which a commit runs a checkpoint (the default of the reference).
const AUTO_CHECKPOINT_FRAMES: u32 = 1000;

/// Access to the pages of one database.
///
/// A change stays in memory until [`Pager::commit`]. The commit writes the
/// old content of each changed page to the journal, then the new pages to the
/// database, then it removes the journal. After a crash, the next open puts
/// the old content back from the journal. In WAL mode, the commit appends the
/// new pages to the write-ahead log instead, and the database file does not
/// change.
pub struct Pager {
    storage: Box<dyn Storage>,
    journal: Box<dyn Storage>,
    pub(super) header: Header,
    pub(super) page_count: u32,
    /// The number of pages of the database that is in the storage.
    disk_pages: u32,
    /// The write-ahead log, when the database has one.
    wal: Option<Box<dyn Storage>>,
    /// The newest committed frame of each page in `wal`.
    wal_index: WalIndex,
    /// The frame count of the last checkpoint, kept while the WAL is empty
    /// (the reference reports it again until a TRUNCATE checkpoint).
    checkpointed: u32,
    /// The `-shm` file of the database. In WAL mode each access holds its
    /// lock, and a WAL commit makes it empty, because rsqlite does not keep
    /// it correct.
    shm: Option<Shm>,
    /// The changed pages of the transaction.
    pub(super) dirty: BTreeMap<u32, Vec<u8>>,
    /// The undo of the statement that runs now.
    pub(super) statement: Option<Undo>,
    /// What the statement that runs now keeps when it fails.
    pub(super) on_error: OnError,
    /// The header and the page count from before the transaction.
    saved: Option<(Header, u32)>,
    /// A commit failed. The storage can hold a part of a transaction.
    failed: bool,
    /// Tells whether the master journal that a journal names exists.
    master_exists: fn(&str) -> bool,
    /// The number of calls of `read_page` that passed the page number check.
    pages_read: u64,
    /// True while a journal-mode switch commits. Such a commit goes through
    /// the rollback journal, even when the new header says WAL mode.
    journal_commit: bool,
    /// [`Pager::begin_read`] took the SHARED lock. It stays until
    /// [`Pager::end_read`], also after the end of a write transaction.
    reading: bool,
}

/// A master journal is taken as there: a storage has no file names.
fn always_exists(_: &str) -> bool {
    true
}

/// A master journal is there when its file exists.
fn file_exists(name: &str) -> bool {
    Path::new(name).exists()
}

impl Pager {
    /// Open the database file at `path`. A file that does not exist is an
    /// empty database, and the first commit makes the file.
    ///
    /// The journal, the WAL and the `-shm` file are beside the real file: when
    /// `path` is a link, they are not beside the link.
    ///
    /// When the file `<path>-journal` holds a transaction that was not
    /// completed, the open puts the old pages back.
    ///
    /// A database in WAL mode also reads its `-wal` file: a page that the WAL
    /// holds is read from there. A change to such a database appends frames
    /// to the `-wal` file, and the database file stays as it is.
    pub fn open(path: impl AsRef<Path>) -> Result<Pager> {
        Pager::open_path(path.as_ref())
    }

    fn open_path(path: &Path) -> Result<Pager> {
        let (storage, journal, wal, shm) = Pager::files_of(path)?;
        Pager::open_files(storage, journal, wal, shm)
    }

    /// The files of the database at `path`. All of them are beside the real
    /// file, as in the reference. The real path is absolute, so a change of
    /// the current folder cannot move them.
    fn files_of(path: &Path) -> Result<(FileStorage, FileStorage, FileStorage, Shm)> {
        let real = real_path(path)
            .map_err(|e| Error::Io(format!("cannot open {}: {e}", path.display())))?;
        let storage = FileStorage::open_shown(&real, Some(path))?;
        let beside = |suffix: &str| {
            let mut name = real.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        let journal = FileStorage::journal(&beside("-journal"));
        let wal = FileStorage::side(&beside("-wal"));
        Ok((storage, journal, wal, Shm::new(&beside("-shm"))))
    }

    fn open_files(
        storage: FileStorage,
        journal: FileStorage,
        wal: FileStorage,
        shm: Shm,
    ) -> Result<Pager> {
        let mut pager = Pager::build(
            Box::new(storage),
            Box::new(journal),
            file_exists,
            Some(Box::new(wal)),
        )?;
        pager.shm = Some(shm);
        Ok(pager)
    }

    /// Open the database at `path`, and record the files that it opens.
    #[cfg(test)]
    pub(crate) fn open_traced(path: &Path, trace: &super::file::Trace) -> Result<Pager> {
        let (storage, journal, wal, shm) = Pager::files_of(path)?;
        let storage = storage.traced("db", trace);
        let journal = journal.traced("journal", trace);
        let wal = wal.traced("wal", trace);
        Pager::open_files(storage, journal, wal, shm)
    }

    /// The path of the `-shm` file.
    #[cfg(test)]
    pub(crate) fn shm_path(&self) -> Option<&Path> {
        self.shm.as_ref().map(|shm| shm.path.as_path())
    }

    /// Open a database that is in `storage`, with a journal in memory.
    pub fn from_storage(storage: Box<dyn Storage>) -> Result<Pager> {
        Pager::with_journal(storage, Box::new(MemStorage::default()))
    }

    /// Open a database that is in `storage`, with its journal in `journal`.
    pub fn with_journal(storage: Box<dyn Storage>, journal: Box<dyn Storage>) -> Result<Pager> {
        Pager::build(storage, journal, always_exists, None)
    }

    /// Open a database that is in `storage`, with its journal in `journal`
    /// and its write-ahead log in `wal`.
    #[cfg(test)]
    pub fn with_wal(
        storage: Box<dyn Storage>,
        journal: Box<dyn Storage>,
        wal: Box<dyn Storage>,
    ) -> Result<Pager> {
        Pager::build(storage, journal, always_exists, Some(wal))
    }

    /// Open a pager. `master_exists` tells whether a master journal that a
    /// journal names is there. `wal` is the write-ahead log, when there is one.
    fn build(
        storage: Box<dyn Storage>,
        journal: Box<dyn Storage>,
        master_exists: fn(&str) -> bool,
        wal: Option<Box<dyn Storage>>,
    ) -> Result<Pager> {
        let mut pager = Pager {
            storage,
            journal,
            header: Header::new(NEW_PAGE_SIZE, 1),
            page_count: 1,
            disk_pages: 0,
            wal,
            wal_index: WalIndex::empty(),
            checkpointed: 0,
            shm: None,
            dirty: BTreeMap::new(),
            statement: None,
            on_error: OnError::Undo,
            saved: None,
            failed: false,
            master_exists,
            pages_read: 0,
            journal_commit: false,
            reading: false,
        };
        // Another user can hold a lock now: then the first statement reads
        // the state.
        match pager.begin_read() {
            Err(Error::Busy(_)) => {}
            other => other?,
        }
        pager.end_read();
        Ok(pager)
    }

    /// Take the SHARED lock and read the state of the database, when the
    /// pager does not have the lock yet. The lock stays until
    /// [`Pager::end_read`]: no other program changes the database file in
    /// that time.
    pub fn begin_read(&mut self) -> Result<()> {
        if self.reading || self.saved.is_some() {
            return Ok(());
        }
        self.take_read()?;
        self.reading = true;
        Ok(())
    }

    /// Release the SHARED lock of [`Pager::begin_read`]. A write transaction
    /// keeps its locks until its end.
    pub fn end_read(&mut self) {
        if self.reading && self.saved.is_none() {
            self.unlock_all();
        }
        self.reading = false;
    }

    /// Take the SHARED lock, put a hot journal back and read the state. On
    /// an error the lock is released.
    fn take_read(&mut self) -> Result<()> {
        self.storage.lock_shared()?;
        let result = self
            .recover()
            .and_then(|()| self.load())
            .and_then(|()| self.guard_wal());
        if result.is_err() {
            self.unlock_all();
        }
        result
    }

    /// The caller has the SHARED lock. A journal is hot when no other user
    /// holds the write lock: its writer stopped before the end. Then the
    /// EXCLUSIVE lock is taken and the old pages are put back.
    fn recover(&mut self) -> Result<()> {
        if self.journal.size()? == 0 || self.storage.reserved_by_other()? {
            return Ok(());
        }
        self.storage.lock_exclusive()?;
        let result = roll_back(
            self.storage.as_mut(),
            self.journal.as_mut(),
            &self.master_exists,
        );
        self.storage.unlock_to_shared();
        result
    }

    /// In WAL mode, take the lock of the `-shm` file when the access does
    /// not have it yet, and read the state again under the lock.
    fn guard_wal(&mut self) -> Result<()> {
        let wal_mode = self.wal_mode();
        match self.shm.as_mut() {
            Some(shm) if wal_mode && !shm.is_held() => shm.hold()?,
            _ => return Ok(()),
        }
        self.load()
    }

    /// Release all locks of the database file and of the `-shm` file.
    fn unlock_all(&mut self) {
        self.storage.unlock();
        if let Some(shm) = self.shm.as_mut() {
            shm.free();
        }
    }

    /// Release the locks of a write transaction: SHARED stays when
    /// [`Pager::begin_read`] took it.
    fn release(&mut self) {
        if self.reading {
            self.storage.unlock_to_shared();
        } else {
            self.unlock_all();
        }
    }

    /// Read the state of the database from the storage. The caller has a
    /// lock.
    fn load(&mut self) -> Result<()> {
        let size = self.storage.size()?;
        if size == 0 {
            self.header = Header::new(NEW_PAGE_SIZE, 1);
            self.wal_index = WalIndex::empty();
            (self.disk_pages, self.page_count) = (0, 1);
            return Ok(());
        }
        let mut first = vec![0u8; HEADER_SIZE.min(size as usize)];
        self.storage.read_at(0, &mut first)?;
        let mut header = Header::parse(&first)?;
        self.wal_index = match self.wal.as_mut() {
            Some(wal) => WalIndex::scan(wal.as_mut(), header.page_size)?,
            None => WalIndex::empty(),
        };
        // The newest page 1 in the WAL has the newest header.
        if let (Some(offset), Some(wal)) = (self.wal_index.page_offset(1), self.wal.as_mut()) {
            let mut bytes = [0u8; HEADER_SIZE];
            wal.read_at(offset, &mut bytes)
                .map_err(|e| Error::Corrupt(format!("cannot read page 1 of the WAL: {e}")))?;
            let newest = Header::parse(&bytes)?;
            if newest.page_size != header.page_size {
                return Err(Error::Corrupt("the WAL changes the page size".into()));
            }
            header = newest;
        }
        // The size in the header is valid only when the last writer knew the
        // field. An older writer changes the counter and not the size.
        let header_is_valid =
            header.database_size > 0 && header.version_valid_for == header.change_counter;
        let wal_pages = self.wal_index.db_size();
        let file_pages = || {
            let in_file = size / u64::from(header.page_size);
            u32::try_from(in_file).map_err(|_| Error::Corrupt("too many pages".into()))
        };
        self.page_count = if wal_pages > 0 {
            wal_pages
        } else if header_is_valid {
            header.database_size
        } else {
            file_pages()?
        };
        // A page past the end of the file can be in the WAL. Such a page is
        // read from the WAL, and the file has only its own pages.
        self.disk_pages = if wal_pages > 0 {
            file_pages()?
        } else {
            self.page_count
        };
        self.header = header;
        Ok(())
    }

    /// Read the state of the database and of its write-ahead log again,
    /// because another process can change the files. It does nothing in a
    /// transaction.
    pub fn refresh(&mut self) -> Result<()> {
        if self.saved.is_some() || self.reading {
            return Ok(());
        }
        self.take_read()?;
        self.unlock_all();
        Ok(())
    }

    /// The database header. In a transaction, it has the changes of the
    /// transaction.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The number of pages in the database.
    pub fn page_count(&self) -> u32 {
        self.page_count
    }

    /// The number of page reads so far. A test uses the difference of two values to measure a query.
    pub fn pages_read(&self) -> u64 {
        self.pages_read
    }

    /// The bytes of a page that hold content.
    pub fn usable_size(&self) -> usize {
        self.header.usable_size() as usize
    }

    fn page_offset(&self, number: u32) -> u64 {
        u64::from(number - 1) * u64::from(self.header.page_size)
    }

    fn check_page_number(&self, number: u32) -> Result<()> {
        if self.failed {
            let message = "an earlier commit failed: open the database again";
            return Err(Error::Io(message.to_string()));
        }
        if number == 0 || number > self.page_count {
            return Err(Error::Corrupt(format!(
                "page {number} is out of range, the database has {} pages",
                self.page_count
            )));
        }
        Ok(())
    }

    /// The bytes of page `number`. The first page has the number 1.
    pub fn read_page(&mut self, number: u32) -> Result<Vec<u8>> {
        self.check_page_number(number)?;
        self.pages_read += 1;
        if let Some(page) = self.dirty.get(&number) {
            return Ok(page.clone());
        }
        let mut page = vec![0u8; self.header.page_size as usize];
        if let (Some(offset), Some(wal)) = (self.wal_index.page_offset(number), self.wal.as_mut()) {
            wal.read_at(offset, &mut page).map_err(|e| {
                Error::Corrupt(format!("cannot read page {number} from the WAL: {e}"))
            })?;
        } else if number <= self.disk_pages {
            let offset = self.page_offset(number);
            self.storage
                .read_at(offset, &mut page)
                .map_err(|e| Error::Corrupt(format!("cannot read page {number}: {e}")))?;
        } else if number == 1 {
            // The first page of a database that has no file content: the
            // header and a schema table with no rows.
            page[..HEADER_SIZE].copy_from_slice(&self.header.to_bytes());
            page[HEADER_SIZE] = 0x0d;
            let end = self.header.usable_size() as u16;
            page[HEADER_SIZE + 5..HEADER_SIZE + 7].copy_from_slice(&end.to_be_bytes());
        }
        Ok(page)
    }

    /// True while a transaction is open.
    pub fn in_transaction(&self) -> bool {
        self.saved.is_some()
    }

    /// Start a transaction. It does nothing when a transaction is open.
    ///
    /// The transaction has the write lock of the storage until its end.
    /// The result is [`Error::Unsupported`] for a database with auto-vacuum,
    /// because rsqlite cannot keep its extra structures correct. It is the
    /// same for a database with UTF-16 text, because rsqlite writes text only
    /// as UTF-8. A journal-mode database with a non-empty WAL file is refused
    /// too: the pages of its WAL would not see a change of the file. A
    /// database in WAL mode is accepted, and its commit appends to the WAL.
    pub fn begin(&mut self) -> Result<()> {
        if self.saved.is_some() {
            return Ok(());
        }
        if !self.reading {
            self.take_read()?;
        }
        let result = self
            .storage
            .lock()
            .and_then(|()| self.load())
            .and_then(|()| self.guard_wal())
            .and_then(|()| self.check_not_cut())
            .and_then(|()| self.check_writable());
        match result {
            Ok(()) => self.saved = Some((self.header.clone(), self.page_count)),
            Err(_) => self.release(),
        }
        result
    }

    /// True when the database is in WAL mode and its WAL file is open.
    fn wal_mode(&self) -> bool {
        self.wal.is_some() && (self.header.write_version, self.header.read_version) == (2, 2)
    }

    /// A change needs a file that has all the pages of the header. A cut
    /// file gets no change: the commit would fill the gap with zero pages,
    /// and a header with a large count would make a very large file.
    fn check_not_cut(&mut self) -> Result<()> {
        let size = self.storage.size()?;
        if size == 0 || self.wal_index.db_size() > 0 {
            return Ok(());
        }
        let in_file = size.div_ceil(u64::from(self.header.page_size));
        if u64::from(self.page_count) > in_file {
            let message = format!(
                "the header has {} pages and the file has {in_file}",
                self.page_count
            );
            return Err(Error::Corrupt(message));
        }
        Ok(())
    }

    fn check_writable(&mut self) -> Result<()> {
        let unsupported = |feature: &str| Err(Error::Unsupported(feature.to_string()));
        match (self.header.write_version, self.header.read_version) {
            (1, 1) => {
                // The pages of a WAL with frames would not see a change of the file.
                if let Some(wal) = self.wal.as_mut() {
                    if wal.size()? > 0 {
                        return unsupported(
                            "a change to a database with a write-ahead log (WAL) file",
                        );
                    }
                }
            }
            (2, 2) if self.wal.is_some() => {}
            _ => return unsupported("a change to a database in WAL mode"),
        }
        if self.header.largest_root_page != 0 {
            return unsupported("a change to a database with auto-vacuum");
        }
        if self.header.text_encoding != TextEncoding::Utf8 {
            return unsupported("a change to a database with UTF-16 text");
        }
        Ok(())
    }

    /// Replace the content of page `number`. This starts a transaction when
    /// none is open.
    pub fn write_page(&mut self, number: u32, page: Vec<u8>) -> Result<()> {
        self.begin()?;
        self.check_page_number(number)?;
        if page.len() != self.header.page_size as usize {
            let message = format!("a page of {} bytes cannot be written", page.len());
            return Err(Error::Corrupt(message));
        }
        if let Some(undo) = &mut self.statement {
            undo.keep(number, &self.dirty);
        }
        self.dirty.insert(number, page);
        Ok(())
    }

    /// Add 1 to the schema cookie: the schema changed. A database that had
    /// no schema gets the schema format 4.
    pub fn change_schema_cookie(&mut self) -> Result<()> {
        self.begin()?;
        if self.header.schema_format == 0 {
            self.header.schema_format = 4;
        }
        self.header.schema_cookie = self.header.schema_cookie.wrapping_add(1);
        Ok(())
    }

    /// Forget all pages but page 1: the next `allocate_page` gives page 2
    /// again. The free list is empty. The caller must write page 1 again.
    /// VACUUM uses it.
    pub fn restart_pages(&mut self) -> Result<()> {
        self.begin()?;
        let numbers: Vec<u32> = self.dirty.keys().copied().filter(|n| *n > 1).collect();
        for number in numbers {
            if let Some(undo) = &mut self.statement {
                undo.keep(number, &self.dirty);
            }
            self.dirty.remove(&number);
        }
        self.page_count = 1;
        self.header.first_freelist_trunk = 0;
        self.header.freelist_pages = 0;
        Ok(())
    }

    /// Switch the database to WAL mode (`wal` true) or to the rollback
    /// journal (`wal` false). The switch is one commit through the rollback
    /// journal, so the header bytes 18 and 19 change in the database file.
    /// It does nothing when the database is in the mode already.
    ///
    /// Leaving WAL mode is refused while the WAL file has content, because
    /// rsqlite cannot checkpoint yet. Entering WAL mode is refused without a
    /// WAL file. The caller must not have a transaction open.
    pub fn set_journal_mode(&mut self, wal: bool) -> Result<()> {
        if self.in_transaction() {
            return Err(Error::Sql(
                "cannot change the journal mode within a transaction".into(),
            ));
        }
        self.begin()?;
        let wanted = if wal { (2, 2) } else { (1, 1) };
        if (self.header.write_version, self.header.read_version) == wanted {
            self.rollback();
            return Ok(());
        }
        if wal && self.wal.is_none() {
            self.rollback();
            let feature = "PRAGMA journal_mode = wal without a WAL file";
            return Err(Error::Unsupported(feature.into()));
        }
        if !wal {
            let size = self.wal.as_mut().map(|file| file.size()).transpose()?;
            let has_frames = size.unwrap_or(0) > 0;
            if has_frames {
                self.rollback();
                let feature = "leave WAL mode with frames in the WAL";
                return Err(Error::Unsupported(feature.into()));
            }
        }
        (self.header.write_version, self.header.read_version) = wanted;
        self.journal_commit = true;
        let result = self.commit();
        self.journal_commit = false;
        result
    }

    /// Drop the changes of the transaction.
    pub fn rollback(&mut self) {
        self.statement = None;
        if let Some((header, page_count)) = self.saved.take() {
            self.header = header;
            self.page_count = page_count;
            self.dirty.clear();
            self.release();
        }
    }

    /// Make the changes of the transaction permanent.
    ///
    /// After an error, the storage can hold a part of the transaction, and
    /// the journal holds the old pages. Each later operation gives an error.
    /// The next open of the database puts the old pages back.
    pub fn commit(&mut self) -> Result<()> {
        self.statement = None;
        let Some((header, page_count)) = self.saved.take() else {
            return Ok(());
        };
        if self.dirty.is_empty() && (&header, page_count) == (&self.header, self.page_count) {
            self.release();
            return Ok(());
        }
        // No other user reads while the files change. When a reader is
        // there, the transaction stays open, and a later commit can work.
        if let Err(error) = self.storage.lock_exclusive() {
            self.saved = Some((header, page_count));
            return Err(error);
        }
        self.header.change_counter = self.header.change_counter.wrapping_add(1);
        self.header.version_valid_for = self.header.change_counter;
        self.header.database_size = self.page_count;
        self.header.sqlite_version = REFERENCE_VERSION_NUMBER;
        let wal_mode = self.wal_mode() && !self.journal_commit;
        let result = if wal_mode {
            self.write_wal(page_count)
                .and_then(|()| self.auto_checkpoint())
        } else {
            self.write_out()
        };
        self.release();
        self.dirty.clear();
        self.failed = result.is_err();
        if !wal_mode {
            self.disk_pages = self.page_count;
        }
        result
    }

    /// Append the changed pages to the WAL as one commit, then empty the
    /// `-shm` file. `before` is the page count before the transaction. A new
    /// page that got no content is written as a page of zeros.
    fn write_wal(&mut self, before: u32) -> Result<()> {
        let mut first = self.read_page(1)?;
        first[..HEADER_SIZE].copy_from_slice(&self.header.to_bytes());
        self.dirty.insert(1, first);
        let page_size = self.header.page_size;
        for number in before + 1..=self.page_count {
            self.dirty
                .entry(number)
                .or_insert_with(|| vec![0; page_size as usize]);
        }
        let pages: Vec<(u32, Vec<u8>)> = self
            .dirty
            .iter()
            .map(|(number, page)| (*number, page.clone()))
            .collect();
        let clock = SystemTime::now().duration_since(UNIX_EPOCH);
        let nonce = clock.map_or(0, |d| d.subsec_nanos()) ^ self.header.change_counter;
        let wal = self.wal.as_mut().expect("a commit in WAL mode has a WAL");
        append_commit(
            wal.as_mut(),
            &self.wal_index,
            page_size,
            &pages,
            self.page_count,
            nonce,
        )?;
        self.wal_index = WalIndex::scan(wal.as_mut(), page_size)?;
        match self.shm.as_mut() {
            Some(shm) => shm.clear(),
            None => Ok(()),
        }
    }

    /// After a WAL commit: run a checkpoint when the WAL has the frames of
    /// the automatic checkpoint. The caller holds the storage lock.
    fn auto_checkpoint(&mut self) -> Result<()> {
        if self.wal_index.frame_count(self.header.page_size) >= AUTO_CHECKPOINT_FRAMES {
            self.checkpoint_wal()?;
        }
        Ok(())
    }

    /// Copy the newest committed page of the WAL to the database file and
    /// reset the WAL. The caller holds the storage lock. Returns the frame
    /// count of the WAL before the reset; an empty WAL gives the count of the
    /// last checkpoint, until the next commit.
    fn checkpoint_wal(&mut self) -> Result<u32> {
        let wal = self
            .wal
            .as_mut()
            .expect("a checkpoint in WAL mode has a WAL");
        let frames = checkpoint(
            wal.as_mut(),
            self.storage.as_mut(),
            &self.wal_index,
            self.header.page_size,
        )?;
        let frames = if frames == 0 {
            self.checkpointed
        } else {
            frames
        };
        self.checkpointed = frames;
        self.wal_index = WalIndex::empty();
        self.disk_pages = self.page_count;
        Ok(frames)
    }

    /// Run a checkpoint: copy the committed pages of the WAL to the database
    /// file and reset the WAL. Returns the frame count that was copied, or
    /// `None` when the database is not in WAL mode. The result is an error in
    /// a transaction.
    pub fn checkpoint(&mut self) -> Result<Option<u32>> {
        self.run_checkpoint(false)
    }

    /// Like [`Pager::checkpoint`], and the TRUNCATE mode also forgets the
    /// count of the last checkpoint.
    pub fn checkpoint_truncate(&mut self) -> Result<Option<u32>> {
        self.run_checkpoint(true)
    }

    fn run_checkpoint(&mut self, truncate: bool) -> Result<Option<u32>> {
        if self.saved.is_some() {
            return if self.wal_mode() {
                Err(Error::Unsupported("a checkpoint in a transaction".into()))
            } else {
                Ok(None)
            };
        }
        self.refresh()?;
        if !self.wal_mode() {
            return Ok(None);
        }
        let locked = self
            .storage
            .lock()
            .and_then(|()| self.storage.lock_exclusive());
        let result = locked.and_then(|()| {
            let copied = self.checkpoint_wal();
            self.failed = copied.is_err();
            copied
        });
        self.release();
        if truncate && result.is_ok() {
            self.checkpointed = 0;
        }
        result.map(Some)
    }

    /// The number of frames in the WAL, or `None` when the database is not in
    /// WAL mode. Call [`Pager::refresh`] first.
    pub fn wal_frames(&self) -> Option<u32> {
        self.wal_mode()
            .then(|| self.wal_index.frame_count(self.header.page_size))
    }

    /// Write the journal, then the changed pages, then remove the journal.
    fn write_out(&mut self) -> Result<()> {
        let mut first = self.read_page(1)?;
        first[..HEADER_SIZE].copy_from_slice(&self.header.to_bytes());
        self.dirty.insert(1, first);
        let page_size = self.header.page_size;
        let mut numbers: Vec<u32> = self
            .dirty
            .keys()
            .copied()
            .filter(|n| *n <= self.disk_pages)
            .collect();
        // The pages that a smaller database cuts off must be in the journal too.
        numbers.extend(self.page_count.saturating_add(1)..=self.disk_pages);
        let mut originals = Vec::new();
        for number in numbers {
            let mut page = vec![0u8; page_size as usize];
            self.storage.read_at(self.page_offset(number), &mut page)?;
            originals.push((number, page));
        }
        let clock = SystemTime::now().duration_since(UNIX_EPOCH);
        let nonce = clock.map_or(0, |d| d.subsec_nanos()) ^ self.header.change_counter;
        let journal = self.journal.as_mut();
        write_journal(journal, nonce, self.disk_pages, page_size, &originals)?;
        for (number, page) in &self.dirty {
            self.storage.write_at(self.page_offset(*number), page)?;
        }
        // A new page that got no content must be in the file too, and a cut
        // page must leave it.
        let size = u64::from(self.page_count) * u64::from(page_size);
        if self.storage.size()? != size {
            self.storage.set_size(size)?;
        }
        self.storage.sync()?;
        self.journal.set_size(0)
    }
}
