//! Reads the index files ahead, so that the first search for a word doesn't wait for the disk thousands of times.
//!
//! The files are opened as something to be read here and there, or every small read would bring along a lot that nobody
//! asked for. But then the system also gets a word's long list 4 KB at a time, each piece only when the one before it is
//! there. Tantivy asks for a list or a block of records as a whole before it reads it. So this tells the system which part
//! that is, and it gets all of it at once.
//!
//! It also asks for whole columns and dictionaries, but often to look at a few places in them. Those are only read ahead
//! for what goes through most of them: see `columns` and `dictionary`.
use std::cell::Cell;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::{fmt, io};
use tantivy::schema::Field;
use tantivy::{HasLen, Searcher, SegmentReader};
use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{CompositeFile, Directory, DirectoryLock, FileHandle, Lock, MmapDirectory, OwnedBytes, WatchCallback, WatchHandle, WritePtr};

/// Longer parts are read as they're needed. A search often skips most of them, and they would push out everything else
/// when there's little memory. A list of 5 million records is about this long.
const MOST: usize = 8 << 20;
/// The same for a column that all of is needed: the dates of 5 million records take 25 MB.
const MOST_OF_A_COLUMN: usize = 32 << 20;
/// Linux may get only this much for each time it's told, whatever was asked for.
const AT_ONCE: usize = 128 << 10;

static PAGE: LazyLock<usize> = LazyLock::new(|| usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096).max(4096));

/// Getting one small piece takes a disk about as long as this much in one go.
const FOR_ONE: usize = 64 << 10;

thread_local! { static RECORDS: Cell<usize> = const { Cell::new(0) }; }
/// Opens columns to read them for this many records. They're read ahead when that's faster than getting a piece for each.
pub fn columns<T>(records: u32, open: impl FnOnce() -> T) -> T {
    let before = RECORDS.replace(records as usize);
    let opened = open();
    RECORDS.set(before);
    opened
}
/// Before going through the words of a field to find similar ones, which takes many places all over its dictionary.
pub fn dictionary(searcher: &Searcher, reader: &SegmentReader, field: Field) {
    // Without it, the search only takes longer. A merge can have removed the file, which is still open.
    let Ok(file) = searcher.index().directory().open_read(Path::new(&format!("{}.term", reader.segment_id().uuid_string()))) else { return };
    let Some(words) = CompositeFile::open(&file).ok().and_then(|f| f.open_read(field)) else { return };
    if let Ok(bytes) = words.read_bytes() { announce(&bytes, MOST) }
}

/// Tells the system that all of these bytes of a file are about to be read. It doesn't wait for them.
fn announce(bytes: &[u8], most: usize) {
    if bytes.is_empty() || bytes.len() > most { return }
    let start = bytes.as_ptr() as usize;
    let (from, to) = (start / *PAGE * *PAGE, start + bytes.len());
    // One page is what it gets anyway.
    if to - from <= *PAGE { return }
    // Only advice: nothing changes when it isn't taken. A file starts at the start of a page, so `from` is in it too.
    for at in (from..to).step_by(AT_ONCE) { unsafe { libc::madvise(at as *mut libc::c_void, AT_ONCE.min(to - at), libc::MADV_WILLNEED); } }
}

struct Ahead { file: Arc<dyn FileHandle>, columns: bool }
impl fmt::Debug for Ahead { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { self.file.fmt(f) } }
impl HasLen for Ahead { fn len(&self) -> usize { self.file.len() } }
impl FileHandle for Ahead {
    fn read_bytes(&self, range: Range<usize>) -> io::Result<OwnedBytes> {
        let bytes = self.file.read_bytes(range)?;
        announce(&bytes, if self.columns { RECORDS.get().saturating_mul(FOR_ONE).min(MOST_OF_A_COLUMN) } else { MOST });
        Ok(bytes)
    }
}

/// The folder of an index, whose files are read ahead.
#[derive(Clone, Debug)]
pub struct Folder(pub MmapDirectory);
impl Directory for Folder {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let file = self.0.get_file_handle(path)?;
        let kind = path.extension().and_then(|e| e.to_str());
        Ok(if kind == Some("term") { file } else { Arc::new(Ahead { file, columns: kind == Some("fast") }) })
    }
    fn delete(&self, path: &Path) -> Result<(), DeleteError> { self.0.delete(path) }
    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> { self.0.exists(path) }
    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> { self.0.open_write(path) }
    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> { self.0.atomic_read(path) }
    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> { self.0.atomic_write(path, data) }
    fn sync_directory(&self) -> io::Result<()> { self.0.sync_directory() }
    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> { self.0.acquire_lock(lock) }
    fn watch(&self, callback: WatchCallback) -> tantivy::Result<WatchHandle> { self.0.watch(callback) }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    /// How many pages of these bytes are in memory.
    fn there(bytes: &[u8]) -> usize {
        let mut pages = vec![0u8; bytes.len().div_ceil(*PAGE)];
        assert_eq!(unsafe { libc::mincore(bytes.as_ptr() as *mut _, bytes.len(), pages.as_mut_ptr()) }, 0);
        pages.iter().filter(|p| **p & 1 == 1).count()
    }

    #[test]
    fn a_part_is_read_as_a_whole_before_it_is_used() {
        let dir = std::env::current_dir().unwrap().join(format!("target/ahead-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.idx", "a.term", "a.fast", "b.fast"] { std::fs::write(dir.join(name), vec![7u8; 4 << 20]).unwrap(); }
        let folder = Folder(MmapDirectory::open_with_madvice(&dir, memmap2::Advice::Random).unwrap());
        for (name, ahead) in [("a.idx", true), ("a.term", false), ("a.fast", false), ("b.fast", true)] {
            let file = std::fs::File::open(dir.join(name)).unwrap();
            file.sync_all().unwrap();
            assert_eq!(unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) }, 0);
            let part = 1 << 20..3 << 20;
            // 2 MB for 10 records isn't worth it, for 100 it is.
            let bytes = columns(if name == "b.fast" { 100 } else { 10 }, || folder.get_file_handle(Path::new(name)).unwrap().read_bytes(part.clone()).unwrap());
            let (all, start) = (part.len() / *PAGE, Instant::now());
            while ahead && there(&bytes) < all && start.elapsed() < Duration::from_secs(10) { std::thread::sleep(Duration::from_millis(5)); }
            assert_eq!(there(&bytes) == all, ahead, "{name}: {} of {all} pages", there(&bytes));
            assert!(bytes.iter().all(|b| *b == 7));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
