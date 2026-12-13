//! The pager: it gives the bytes of page N of a database, and it writes
//! changed pages in a transaction with a rollback journal.

#[cfg(not(unix))]
use super::file::Shm;
use super::file::{remove_file, FileStorage, MemStorage, Storage};
use super::journal::{roll_back, write_journal};
use super::real_path::real_path;
use super::savepoint::{OnError, Undo};
use super::wal::{append_commit, checkpoint, WalIndex};
use super::wal_shared::{Checkpoint, CheckpointMode, SharedWal, ShmAccess};
#[cfg(unix)]
use super::wal_shm::ShmFile;
use crate::error::{Error, Result};
use crate::format::{Header, TextEncoding, HEADER_SIZE, REFERENCE_VERSION_NUMBER};
use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The page size of a database that rsqlite makes.
const NEW_PAGE_SIZE: u32 = 4096;
/// The number of WAL frames at which a commit runs a checkpoint (the default of the reference).
const AUTO_CHECKPOINT_FRAMES: u32 = 1000;

/// The `-shm` file of a database file: its path, and the function that opens
/// it. The database uses it when it is in WAL mode.
pub(super) struct ShmSource {
    pub(super) path: PathBuf,
    #[allow(clippy::type_complexity)]
    pub(super) open: Box<dyn Fn(&Path) -> Result<Box<dyn ShmAccess>>>,
}

/// The files of a database.
struct Files {
    storage: FileStorage,
    journal: FileStorage,
    wal: FileStorage,
    /// The path of the `-shm` file.
    shm: PathBuf,
}

/// Access to the pages of one database.
///
/// A change stays in memory until [`Pager::commit`]. The commit writes the
/// old content of each changed page to the journal, then the new pages to the
/// database, then it removes the journal. After a crash, the next open puts
/// the old content back from the journal. In WAL mode, the commit appends the
/// new pages to the write-ahead log instead, and the database file does not
/// change.
///
/// On unix, a database file in WAL mode has a [`SharedWal`]: other programs
/// read and write the database at the same time. From the first look at such
/// a database, the pager keeps SHARED on the database file also between two
/// reads, so no other program removes the WAL or leaves WAL mode. A database
/// in another storage has the index of the WAL in memory, and nobody else
/// uses it.
pub struct Pager {
    /// The connection to the WAL. It is the first field: the drop releases
    /// its locks before the lock of the database file.
    shared: Option<SharedWal>,
    /// Where the `-shm` file is. `None` when the pager uses no shared WAL.
    shm: Option<ShmSource>,
    /// The number of WAL frames at which a commit runs a checkpoint of the
    /// shared WAL.
    pub(super) checkpoint_at: u32,
    /// The value of `pages_read` at the start of the read.
    read_from: u64,
    storage: Box<dyn Storage>,
    journal: Box<dyn Storage>,
    pub(super) header: Header,
    pub(super) page_count: u32,
    /// The number of pages of the database that is in the storage.
    disk_pages: u32,
    /// The write-ahead log, when the database has one.
    wal: Option<Box<dyn Storage>>,
    /// The newest committed frame of each page in `wal`. It is empty when
    /// the WAL is a shared one.
    wal_index: WalIndex,
    /// The frame count of the last checkpoint, kept while the WAL is empty
    /// (the reference reports it again until a TRUNCATE checkpoint).
    checkpointed: u32,
    /// The `-shm` file of the database, on a platform with no shared WAL.
    #[cfg(not(unix))]
    cleared_shm: Option<Shm>,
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

/// The error of each operation after a commit that failed.
fn failed() -> Error {
    Error::Io("an earlier commit failed: open the database again".to_string())
}

/// Another connection has a lock, or the state of the transaction is old.
fn busy() -> Error {
    Error::Busy("database is locked".to_string())
}

/// A number that another process does not know.
fn random() -> u32 {
    RandomState::new().build_hasher().finish() as u32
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
        Pager::open_files(Pager::files_of(path)?)
    }

    /// The files of the database at `path`. All of them are beside the real
    /// file, as in the reference. The real path is absolute, so a change of
    /// the current folder cannot move them.
    fn files_of(path: &Path) -> Result<Files> {
        let real = real_path(path)
            .map_err(|e| Error::Io(format!("cannot open {}: {e}", path.display())))?;
        let storage = FileStorage::open_shown(&real, Some(path))?;
        let beside = |suffix: &str| {
            let mut name = real.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        Ok(Files {
            storage,
            journal: FileStorage::journal(&beside("-journal")),
            wal: FileStorage::side(&beside("-wal")),
            shm: beside("-shm"),
        })
    }

    #[cfg(unix)]
    fn open_files(files: Files) -> Result<Pager> {
        let source = ShmSource {
            path: files.shm,
            open: Box::new(|path| Ok(Box::new(ShmFile::open(path)?))),
        };
        Pager::open_shared(
            Box::new(files.storage),
            Box::new(files.journal),
            Box::new(files.wal),
            source,
        )
    }

    /// Open a database that other programs can use at the same time in WAL
    /// mode, with the index of the WAL in the file of `source`.
    #[cfg(unix)]
    pub(super) fn open_shared(
        storage: Box<dyn Storage>,
        journal: Box<dyn Storage>,
        wal: Box<dyn Storage>,
        source: ShmSource,
    ) -> Result<Pager> {
        let mut pager = Pager::new(storage, journal, file_exists, Some(wal));
        pager.shm = Some(source);
        pager.first_read()
    }

    #[cfg(not(unix))]
    fn open_files(files: Files) -> Result<Pager> {
        let mut pager = Pager::new(
            Box::new(files.storage),
            Box::new(files.journal),
            file_exists,
            Some(Box::new(files.wal)),
        );
        pager.cleared_shm = Some(Shm::new(&files.shm));
        pager.first_read()
    }

    /// Open the database at `path`, and record the files that it opens.
    #[cfg(test)]
    pub(crate) fn open_traced(path: &Path, trace: &super::file::Trace) -> Result<Pager> {
        let mut files = Pager::files_of(path)?;
        files.storage = files.storage.traced("db", trace);
        files.journal = files.journal.traced("journal", trace);
        files.wal = files.wal.traced("wal", trace);
        Pager::open_files(files)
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
        Pager::new(storage, journal, always_exists, None).first_read()
    }

    /// Open a database that is in `storage`, with its journal in `journal`
    /// and its write-ahead log in `wal`.
    #[cfg(test)]
    pub fn with_wal(
        storage: Box<dyn Storage>,
        journal: Box<dyn Storage>,
        wal: Box<dyn Storage>,
    ) -> Result<Pager> {
        Pager::new(storage, journal, always_exists, Some(wal)).first_read()
    }

    /// A pager that has read nothing yet. `master_exists` tells whether a master journal that a
    /// journal names is there. `wal` is the write-ahead log, when there is one.
    fn new(
        storage: Box<dyn Storage>,
        journal: Box<dyn Storage>,
        master_exists: fn(&str) -> bool,
        wal: Option<Box<dyn Storage>>,
    ) -> Pager {
        Pager {
            shared: None,
            shm: None,
            checkpoint_at: AUTO_CHECKPOINT_FRAMES,
            read_from: 0,
            storage,
            journal,
            header: Header::new(NEW_PAGE_SIZE, 1),
            page_count: 1,
            disk_pages: 0,
            wal,
            wal_index: WalIndex::empty(),
            checkpointed: 0,
            #[cfg(not(unix))]
            cleared_shm: None,
            dirty: BTreeMap::new(),
            statement: None,
            on_error: OnError::Undo,
            saved: None,
            failed: false,
            master_exists,
            pages_read: 0,
            journal_commit: false,
            reading: false,
        }
    }

    /// Read the state of a new pager. Another user can hold a lock now: then
    /// the first statement reads the state.
    fn first_read(mut self) -> Result<Pager> {
        match self.begin_read() {
            Err(Error::Busy(_)) => {}
            other => other?,
        }
        self.end_read();
        Ok(self)
    }

    /// Take the SHARED lock and read the state of the database, when the
    /// pager does not have the lock yet. The lock stays until
    /// [`Pager::end_read`]: no other program changes the database file in
    /// that time. In WAL mode the lock is a read mark of the WAL: other
    /// programs can commit, and the pager sees the same state until the end.
    pub fn begin_read(&mut self) -> Result<()> {
        if self.reading || self.saved.is_some() {
            return Ok(());
        }
        self.take_read()?;
        self.reading = true;
        Ok(())
    }

    /// The start of a statement while a read can be active. In WAL mode the
    /// statement sees the commits of other programs up to now. A statement in
    /// a transaction (`keep`) does so only when the transaction has read no
    /// page and changed nothing. With a rollback journal no other program
    /// commits during a read, but it can make a database that did not exist.
    pub fn renew_read(&mut self, keep: bool) -> Result<()> {
        if keep {
            self.end_unused_read();
        } else if self.others_can_commit() {
            self.end_read();
        }
        self.begin_read()
    }

    /// Release the read mark of a transaction that has read no page and
    /// changed nothing: such a transaction stops no checkpoint of another
    /// program. The SHARED lock of a rollback-journal database with content
    /// stays.
    pub fn end_unused_read(&mut self) {
        if self.others_can_commit() && !self.is_used() {
            self.end_read();
        }
    }

    /// True when the transaction has read a page or changed something.
    pub fn is_used(&self) -> bool {
        self.saved.is_some() || (self.reading && self.pages_read != self.read_from)
    }

    /// True when the read of this pager does not stop a commit of another
    /// program: in WAL mode, and when the database has no content yet.
    fn others_can_commit(&self) -> bool {
        self.shared.is_some() || self.disk_pages == 0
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
    /// an error the lock is released. With a shared WAL, SHARED is there
    /// already, the mode cannot change, and the lock is a read mark.
    fn take_read(&mut self) -> Result<()> {
        if self.shared.is_none() {
            if self.failed && self.shm.is_some() {
                return Err(failed());
            }
            let result = self
                .load_locked()
                .and_then(|()| self.guard_wal())
                .and_then(|()| self.connect_wal());
            if result.is_err() {
                self.unlock_all();
            }
            result?;
        }
        self.read_from = self.pages_read;
        if self.shared.is_none() {
            return Ok(());
        }
        let result = self.load_shared();
        if result.is_err() {
            self.unlock_all();
        }
        result
    }

    /// Take the SHARED lock, put a hot journal back and read the state. A
    /// file that does not exist has no lock. When another program makes it
    /// after the lock call, the lock is taken now, and the state is read again.
    fn load_locked(&mut self) -> Result<()> {
        // After a look at some content the file is open.
        let no_content = self.disk_pages == 0 && self.storage.size()? == 0;
        self.storage.lock_shared()?;
        self.recover()?;
        self.load()?;
        if no_content && self.storage.size()? > 0 {
            self.storage.lock_shared()?;
            self.recover()?;
            self.load()?;
        }
        Ok(())
    }

    /// Connect to the shared WAL, when the database is in WAL mode and has
    /// a `-shm` file. The caller has SHARED, which stays from now on.
    fn connect_wal(&mut self) -> Result<()> {
        if !self.wal_mode() {
            return Ok(());
        }
        let (Some(source), Some(wal)) = (&self.shm, self.wal.as_mut()) else {
            return Ok(());
        };
        let shm = (source.open)(&source.path)?;
        self.shared = Some(SharedWal::open(shm, self.header.page_size)?);
        self.wal_index = WalIndex::empty();
        // An open file from before can be one that another program removed.
        // From now on no program removes the file.
        wal.keep_open(false);
        wal.size()?;
        wal.keep_open(true);
        Ok(())
    }

    /// Take a read mark of the shared WAL and read the state of the database.
    fn load_shared(&mut self) -> Result<()> {
        let shared = self.shared.as_mut().expect("the WAL is a shared one");
        let wal = self.wal.as_mut().expect("a database in WAL mode has a WAL");
        shared.begin_read(wal.as_mut())?;
        let (offset, wal_pages) = (shared.page_offset(1), shared.db_pages());
        let mut bytes = [0u8; HEADER_SIZE];
        match offset {
            Some(offset) => wal.read_at(offset, &mut bytes)?,
            None => self.storage.read_at(0, &mut bytes)?,
        }
        let header = Header::parse(&bytes)?;
        if header.page_size != self.header.page_size {
            return Err(Error::Corrupt("the WAL changes the page size".into()));
        }
        let size = self.storage.size()?;
        self.set_state(header, wal_pages, size)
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

    /// In WAL mode, open the `-shm` file when the access has it not open
    /// yet, and read the state again.
    #[cfg(not(unix))]
    fn guard_wal(&mut self) -> Result<()> {
        let wal_mode = self.wal_mode();
        match self.cleared_shm.as_mut() {
            Some(shm) if wal_mode && !shm.is_held() => shm.hold()?,
            _ => return Ok(()),
        }
        self.load()
    }

    /// The shared WAL has its own locks.
    #[cfg(unix)]
    fn guard_wal(&mut self) -> Result<()> {
        Ok(())
    }

    /// Release all locks of the database file. With a shared WAL, release
    /// the write lock and the read mark only: the connection stays.
    fn unlock_all(&mut self) {
        if let Some(shared) = self.shared.as_mut() {
            shared.end_write();
            shared.end_read();
            return;
        }
        self.storage.unlock();
        #[cfg(not(unix))]
        if let Some(shm) = self.cleared_shm.as_mut() {
            shm.free();
        }
    }

    /// Release the locks of a write transaction: SHARED stays when
    /// [`Pager::begin_read`] took it.
    fn release(&mut self) {
        if self.reading {
            match self.shared.as_mut() {
                Some(shared) => shared.end_write(),
                None => self.storage.unlock_to_shared(),
            }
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
        if self.shm.is_some() && (header.write_version, header.read_version) == (2, 2) {
            // The index of the WAL is in the `-shm` file.
            self.header = header;
            return Ok(());
        }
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
        self.set_state(header, self.wal_index.db_size(), size)
    }

    /// Note the state of the database: `wal_pages` is the number of pages
    /// from the last commit in the WAL, 0 for no commit, and `size` is the
    /// size of the database file in bytes.
    fn set_state(&mut self, header: Header, wal_pages: u32, size: u64) -> Result<()> {
        // The size in the header is valid only when the last writer knew the
        // field. An older writer changes the counter and not the size.
        let header_is_valid =
            header.database_size > 0 && header.version_valid_for == header.change_counter;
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
            return Err(failed());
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
        let offset = match &self.shared {
            Some(shared) => shared.page_offset(number),
            None => self.wal_index.page_offset(number),
        };
        if let (Some(offset), Some(wal)) = (offset, self.wal.as_mut()) {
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
    ///
    /// With a shared WAL, another program can commit after the read of this
    /// pager started. When the pager has read no page since then, the read
    /// starts again. Else the result is [`Error::Busy`]: a change that comes
    /// from an old state would undo the commit.
    pub fn begin(&mut self) -> Result<()> {
        if self.saved.is_some() {
            return Ok(());
        }
        if !self.reading {
            self.take_read()?;
        }
        let locked = if self.shared.is_some() {
            self.lock_shared_wal()
        } else {
            self.lock_file()
        };
        let result = locked
            .and_then(|()| self.check_not_cut())
            .and_then(|()| self.check_writable());
        match result {
            Ok(()) => self.saved = Some((self.header.clone(), self.page_count)),
            Err(_) => self.release(),
        }
        self.reading &= self.shared.as_ref().is_none_or(SharedWal::is_reading);
        result
    }

    /// Take the write lock of the database file, with the newest state.
    ///
    /// A read of a file that does not exist has no lock, so another program
    /// can make the database in that time. Then the read starts again when
    /// it has read no page. Else the result is [`Error::Busy`], and the
    /// transaction still sees the empty database.
    fn lock_file(&mut self) -> Result<()> {
        let no_content = self.disk_pages == 0;
        self.storage.lock()?;
        if no_content && self.storage.size()? > 0 {
            if self.pages_read != self.read_from {
                self.storage.unlock();
                return Err(busy());
            }
            self.storage.unlock_to_shared();
            if let Err(error) = self.take_read() {
                self.reading = false;
                return Err(error);
            }
            if self.shared.is_some() {
                return self.lock_shared_wal();
            }
            self.storage.lock()?;
        }
        self.load()?;
        self.guard_wal()
    }

    /// No other program reads or writes the database file from now on. The
    /// file is made when it does not exist: else it has no lock. A database
    /// that another program made after the start of this transaction gives
    /// [`Error::Busy`]: the commit would write over it.
    fn lock_for_commit(&mut self) -> Result<()> {
        let no_content = self.disk_pages == 0;
        if !no_content {
            return self.storage.lock_exclusive();
        }
        self.storage.make()?;
        // A busy result keeps the lock of before. With no lock before, none
        // stays: it can stop another commit of a new database, which stops
        // this one.
        self.storage.lock_exclusive()?;
        match self.storage.size() {
            Ok(0) => Ok(()),
            other => {
                self.storage.unlock();
                Err(other.err().unwrap_or_else(busy))
            }
        }
    }

    /// Take the write lock of the shared WAL, with the newest state.
    fn lock_shared_wal(&mut self) -> Result<()> {
        self.storage.check_writable()?;
        let shared = self.shared.as_mut().expect("the WAL is a shared one");
        if !shared.begin_write()? {
            if self.pages_read != self.read_from {
                return Err(busy());
            }
            shared.end_read();
            self.load_shared()?;
        }
        let shared = self.shared.as_mut().expect("the WAL is a shared one");
        let wal = self.wal.as_mut().expect("a database in WAL mode has a WAL");
        shared.prepare_write(wal.as_mut(), random())
    }

    /// Read the state again after a step that ended the read. An error is
    /// not one of that step: the next statement starts a read and gives it.
    fn resume_read(&mut self) {
        if self.reading {
            self.reading = self.take_read().is_ok();
        }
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
        let wal_pages = match &self.shared {
            Some(shared) => shared.db_pages(),
            None => self.wal_index.db_size(),
        };
        if size == 0 || wal_pages > 0 {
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
    /// Leaving WAL mode copies the frames to the database file and removes
    /// the WAL files. It is [`Error::Busy`] while another connection has the
    /// database open.
    /// Entering WAL mode is refused without a WAL file. The caller must not
    /// have a transaction open.
    pub fn set_journal_mode(&mut self, wal: bool) -> Result<()> {
        if self.in_transaction() {
            return Err(Error::Sql(
                "cannot change the journal mode within a transaction".into(),
            ));
        }
        self.begin()?;
        let result = self.switch_journal_mode(wal);
        if result.is_err() {
            // A busy commit keeps its transaction: the switch must not go
            // into the next commit.
            self.rollback();
            if self.reading || self.shared.is_some() {
                self.storage.unlock_to_shared();
            }
            self.resume_read();
        }
        result
    }

    /// The body of [`Pager::set_journal_mode`], in its transaction. After an
    /// error the caller ends the transaction.
    fn switch_journal_mode(&mut self, wal: bool) -> Result<()> {
        let wanted = if wal { (2, 2) } else { (1, 1) };
        if (self.header.write_version, self.header.read_version) == wanted {
            self.rollback();
            return Ok(());
        }
        if wal && self.wal.is_none() {
            let feature = "PRAGMA journal_mode = wal without a WAL file";
            return Err(Error::Unsupported(feature.into()));
        }
        if !wal {
            // Each other connection to a shared WAL has SHARED.
            self.storage.lock()?;
            self.storage.lock_exclusive()?;
            self.storage.check_in_place()?;
            self.remove_wal()?;
            self.disk_pages = self.page_count;
        }
        (self.header.write_version, self.header.read_version) = wanted;
        self.journal_commit = true;
        let result = self.commit();
        self.journal_commit = false;
        if result.is_ok() {
            self.resume_read();
        }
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
        if self.shared.is_some() {
            return self.commit_shared(page_count);
        }
        // No other user reads while the files change. When a reader is
        // there, the transaction stays open, and a later commit can work.
        if let Err(error) = self.lock_for_commit() {
            self.saved = Some((header, page_count));
            return Err(error);
        }
        self.count_change();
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

    /// Set the header fields that each commit changes.
    fn count_change(&mut self) {
        self.header.change_counter = self.header.change_counter.wrapping_add(1);
        self.header.version_valid_for = self.header.change_counter;
        self.header.database_size = self.page_count;
        self.header.sqlite_version = REFERENCE_VERSION_NUMBER;
    }

    /// The pages that a commit in WAL mode writes. `before` is the page count
    /// before the transaction. A new page that got no content is a page of
    /// zeros.
    fn wal_pages(&mut self, before: u32) -> Result<Vec<(u32, Vec<u8>)>> {
        let mut first = self.read_page(1)?;
        first[..HEADER_SIZE].copy_from_slice(&self.header.to_bytes());
        self.dirty.insert(1, first);
        let page_size = self.header.page_size;
        for number in before + 1..=self.page_count {
            self.dirty
                .entry(number)
                .or_insert_with(|| vec![0; page_size as usize]);
        }
        Ok(std::mem::take(&mut self.dirty).into_iter().collect())
    }

    /// Append the changed pages to the WAL as one commit.
    fn write_wal(&mut self, before: u32) -> Result<()> {
        let pages = self.wal_pages(before)?;
        let page_size = self.header.page_size;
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
        #[cfg(not(unix))]
        if let Some(shm) = self.cleared_shm.as_mut() {
            shm.clear()?;
        }
        Ok(())
    }

    /// The commit with a shared WAL. `before` is the page count before the
    /// transaction. Readers do not stop it. After an error the pager leaves
    /// the WAL, so it does not stop the other programs.
    fn commit_shared(&mut self, before: u32) -> Result<()> {
        self.count_change();
        let pages = self.wal_pages(before);
        self.dirty.clear();
        let shared = self.shared.as_mut().expect("the WAL is a shared one");
        let wal = self.wal.as_mut().expect("a commit in WAL mode has a WAL");
        let result =
            pages.and_then(|pages| shared.commit(wal.as_mut(), &pages, self.page_count, random()));
        if result.is_err() {
            self.failed = true;
            self.shared = None;
            self.storage.unlock();
            self.reading = false;
            return result;
        }
        if shared.last_frame() < self.checkpoint_at {
            self.release();
            return Ok(());
        }
        // The read of this pager would limit the checkpoint. The commit is
        // done: a checkpoint that cannot run, or fails, leaves the frames in
        // the WAL, and a later one copies them.
        shared.end_write();
        shared.end_read();
        let mode = CheckpointMode::Passive;
        let _ = shared.checkpoint(mode, wal.as_mut(), self.storage.as_mut(), random());
        self.resume_read();
        Ok(())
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
    /// file. `None` when the database is not in WAL mode. It is an error in a
    /// transaction that has read or changed something.
    ///
    /// With a WAL that other programs do not use, each mode copies all frames
    /// and cuts the WAL.
    pub fn checkpoint(&mut self, mode: CheckpointMode) -> Result<Option<Checkpoint>> {
        if self.saved.is_some() || (self.shared.is_some() && self.is_used()) {
            return Err(Error::Sql("database table is locked".into()));
        }
        self.refresh()?;
        if !self.wal_mode() {
            return Ok(None);
        }
        if let (Some(shared), Some(wal)) = (self.shared.as_mut(), self.wal.as_mut()) {
            // The read of this pager would stop its own checkpoint.
            shared.end_read();
            let result = shared.checkpoint(mode, wal.as_mut(), self.storage.as_mut(), random());
            self.resume_read();
            return result.map(Some);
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
        let mut frames = result?;
        if mode == CheckpointMode::Truncate {
            (self.checkpointed, frames) = (0, 0);
        }
        Ok(Some(Checkpoint {
            busy: false,
            frames: Some((frames, frames)),
        }))
    }

    /// Copy all frames of the WAL to the database file and remove the WAL
    /// files. The caller has the EXCLUSIVE lock, so no other connection uses
    /// the WAL, and it has checked that the files at the path belong to this
    /// database. After an error before the removal, the connection to the WAL
    /// is as before, with no read.
    fn remove_wal(&mut self) -> Result<()> {
        if let Some(shared) = self.shared.as_mut() {
            let wal = self.wal.as_mut().expect("a shared WAL has a file");
            shared.end_write();
            shared.end_read();
            let mode = CheckpointMode::Full;
            let done = shared.checkpoint(mode, wal.as_mut(), self.storage.as_mut(), random())?;
            if done.busy {
                return Err(busy());
            }
            wal.keep_open(false);
            self.shared = None;
        } else {
            self.checkpoint_wal()?;
        }
        // A stop between the two steps leaves an index with no WAL. The next
        // connection is the first one, and it does not use that index.
        self.wal.as_mut().map_or(Ok(()), |wal| wal.remove())?;
        self.shm
            .as_ref()
            .map_or(Ok(()), |source| remove_file(&source.path))
    }

    /// The last connection to a shared WAL copies the frames and removes the
    /// WAL files. Another connection has SHARED: then nothing changes. An
    /// error leaves the files for the next connection.
    fn close_wal(&mut self) -> Result<()> {
        self.rollback();
        self.end_read();
        if self.shared.is_none() {
            return Ok(());
        }
        self.storage.lock()?;
        self.storage.lock_exclusive()?;
        self.storage.check_in_place()?;
        self.remove_wal()
    }

    /// The number of frames in the WAL, or `None` when the database is not in
    /// WAL mode. Call [`Pager::refresh`] first.
    #[cfg(test)]
    pub fn wal_frames(&self) -> Option<u32> {
        self.wal_mode().then(|| match &self.shared {
            Some(shared) => shared.last_frame(),
            None => self.wal_index.frame_count(self.header.page_size),
        })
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

impl Drop for Pager {
    fn drop(&mut self) {
        // The close has no result. The WAL keeps what was not copied.
        let _ = self.close_wal();
    }
}
