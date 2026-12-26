//! `GET /_backup`: everything in the data folder as it is at one moment, as a tar file. Saving and searching go on meanwhile.
//!
//! The files of an index never change once they're written: new ones take their place. So a second name for each of them (a hard
//! link) is enough to keep them, takes no space, and is done in no time. They're read from there, as quickly as whoever asked
//! takes them. To restore a backup, unpack it into an empty data folder.
use super::*;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Only one at a time: each keeps files that might be gone otherwise.
static RUNNING: AtomicBool = AtomicBool::new(false);
struct Turn;
impl Turn { fn take() -> Res<Turn> { if RUNNING.swap(true, Ordering::SeqCst) { Err(EsError::new(429, "backup_in_progress_exception", "another backup is being made")) } else { Ok(Turn) } } }
impl Drop for Turn { fn drop(&mut self) { RUNNING.store(false, Ordering::SeqCst) } }

/// What's in a backup, by its path in there. The files are kept for as long as this is.
pub struct Backup { folder: PathBuf, files: Vec<(String, PathBuf)>, pub size: u64, _turn: Turn }
impl Drop for Backup { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.folder); } }

/// The start of the names of folders where backups are kept while they're made.
pub const FOLDER: &str = ".backup-";
const BLOCK: usize = 512;
/// The longest path that fits in a tar header.
const LONGEST: usize = 100;

/// Give a file a second name, or copy it where the file system can't do that.
pub fn keep(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) { Err(e) if e.kind() != io::ErrorKind::NotFound => fs::copy(from, to).map(|_| ()), done => done }
}

impl Engine {
    pub(super) fn backup(&self) -> Res<Backup> {
        let turn = Turn::take()?;
        let folder = self.root.join(format!("{FOLDER}{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder)?;
        // From here on the folder goes away again, whatever happens.
        let mut out = Backup { folder, files: vec![], size: 2 * BLOCK as u64, _turn: turn };
        {
            // No index, alias, template or synonym set comes or goes meanwhile, so they fit together.
            let _one_at_a_time = self.creating.lock().unwrap();
            for e in fs::read_dir(&self.root)? {
                let (path, name) = { let e = e?; (e.path(), e.file_name().to_string_lossy().into_owned()) };
                if name.starts_with('_') && name.ends_with(".json") { keep(&path, &out.folder.join(name))? }
            }
            for ix in self.each() { ix.keep_in(&out.folder.join(&ix.name))? }
        }
        out.list(&out.folder.clone(), "")?;
        for (name, path) in &out.files { let m = fs::metadata(path)?; out.size += extra(name) + BLOCK as u64 + if m.is_dir() { 0 } else { m.len().next_multiple_of(BLOCK as u64) } }
        Ok(out)
    }
}
impl Backup {
    fn list(&mut self, folder: &Path, at: &str) -> io::Result<()> {
        let mut all = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
        all.sort_by_key(|e| e.file_name());
        for e in all {
            let name = format!("{at}{}", e.file_name().to_string_lossy());
            if e.file_type()?.is_dir() { let name = format!("{name}/"); self.files.push((name.clone(), e.path())); self.list(&e.path(), &name)? } else { self.files.push((name, e.path())) }
        }
        Ok(())
    }
    /// Write all of it, which is `size` bytes. Whoever has the last of them can ask for another one.
    pub fn write(self, out: &mut impl Write) -> io::Result<()> {
        let mut buffer = vec![0; 256 << 10];
        for (name, path) in &self.files {
            let mut f = File::open(path)?;
            let m = f.metadata()?;
            // A longer path goes before the file, as if it were what's in another one.
            if extra(name) > 0 {
                out.write_all(&header("././@LongLink", b'L', name.len() as u64 + 1, 0o644, (0, 0), 0))?;
                let mut long = name.clone().into_bytes();
                long.resize((name.len() + 1).next_multiple_of(BLOCK), 0);
                out.write_all(&long)?;
            }
            let len = if m.is_dir() { 0 } else { m.len() };
            out.write_all(&header(name, if m.is_dir() { b'5' } else { b'0' }, len, m.mode() & 0o777, (m.uid(), m.gid()), m.mtime().max(0) as u64))?;
            let mut left = len;
            while left > 0 {
                let n = buffer.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                f.read_exact(&mut buffer[..n])?;
                out.write_all(&buffer[..n])?;
                left -= n as u64;
            }
            out.write_all(&[0; BLOCK][..(len.next_multiple_of(BLOCK as u64) - len) as usize])?;
        }
        drop(self);
        out.write_all(&[0; 2 * BLOCK])
    }
}
/// How much room a path takes that's too long for a header.
fn extra(name: &str) -> u64 { if name.len() <= LONGEST { 0 } else { (BLOCK + (name.len() + 1).next_multiple_of(BLOCK)) as u64 } }
/// What's before each file in a tar, as GNU writes it.
fn header(name: &str, kind: u8, len: u64, mode: u32, (user, group): (u32, u32), time: u64) -> [u8; BLOCK] {
    let mut h = [0; BLOCK];
    let mut put = |at: usize, bytes: &[u8]| h[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &name.as_bytes()[..name.len().min(LONGEST)]);
    // Numbers are in base 8, or as they are after a byte that says so, when they're too large for that.
    let mut number = |at: usize, room: usize, n: u64| if n < 1 << (3 * (room - 1)) { put(at, format!("{n:0w$o}", w = room - 1).as_bytes()) } else { put(at, &[0x80]); put(at + room - 8 + usize::from(room == 8), &n.to_be_bytes()[usize::from(room == 8)..]) };
    number(100, 8, u64::from(mode));
    number(108, 8, u64::from(user));
    number(116, 8, u64::from(group));
    number(124, 12, len);
    number(136, 12, time);
    put(148, b"        ");
    put(156, &[kind]);
    put(257, b"ustar  \0");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_numbers_in_a_header() {
        let h = header("x", b'0', 9 << 30, 0o600, (4_000_000_000, 7), 5);
        assert_eq!((&h[100..108], &h[108..116], &h[116..124], &h[124..136]), (&b"0000600\0"[..], &[0x80, 0, 0, 0, 0xee, 0x6b, 0x28, 0][..], &b"0000007\0"[..], &[0x80, 0, 0, 0, 0, 0, 0, 2, 0x40, 0, 0, 0][..]));
        assert_eq!(&header("x", b'0', (8 << 30) - 1, 0o600, (0, 0), 5)[124..136], b"77777777777\0");
    }
}
