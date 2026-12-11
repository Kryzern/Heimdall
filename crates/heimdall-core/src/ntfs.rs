//! NTFS fast path: enumerate the master file table through the USN interface
//! and keep the index live by tailing the USN change journal.
//!
//! Reading a volume handle requires administrator rights, which is why this
//! runs inside `heimdall-indexer` (a SYSTEM service) in normal use.

use crate::index::{Source, Volume, DIR, HIDDEN, SYSTEM};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

const ROOT_REC: u32 = 5;
const FIRST_USER_REC: u64 = 16;
const BUF: usize = 1 << 20;

const REASON_CREATE: u32 = 0x0000_0100;
const REASON_DELETE: u32 = 0x0000_0200;
const REASON_RENAME_NEW: u32 = 0x0000_2000;
const REASON_BASIC_INFO: u32 = 0x0000_8000;
const REASON_HARD_LINK_CHANGE: u32 = 0x0001_0000;

pub struct VolHandle(HANDLE);
unsafe impl Send for VolHandle {}
unsafe impl Sync for VolHandle {}

impl Drop for VolHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn open(letter: char) -> io::Result<VolHandle> {
    let path = wide(&format!("\\\\.\\{letter}:"));
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(VolHandle(h))
}

pub fn filesystem(root: &str) -> Option<(String, u32)> {
    let mut fs = [0u16; 32];
    let mut serial = 0u32;
    let ok = unsafe {
        GetVolumeInformationW(
            wide(root).as_ptr(),
            null_mut(),
            0,
            &mut serial,
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
    Some((String::from_utf16_lossy(&fs[..n]), serial))
}

/// Fixed (non-removable, non-network) drive letters.
pub fn fixed_drives() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i) as char)
        .filter(|c| unsafe { GetDriveTypeW(wide(&format!("{c}:\\")).as_ptr()) } == 3 /* DRIVE_FIXED */)
        .collect()
}

fn ioctl<I>(h: &VolHandle, code: u32, input: Option<&I>, out: &mut [u8]) -> io::Result<usize> {
    let mut got = 0u32;
    let (ip, il) = match input {
        Some(i) => (i as *const I as *const c_void, size_of::<I>() as u32),
        None => (null(), 0),
    };
    let ok = unsafe {
        DeviceIoControl(h.0, code, ip, il, out.as_mut_ptr() as *mut c_void, out.len() as u32, &mut got, null_mut())
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(got as usize)
}

#[derive(Clone, Copy, Debug)]
pub struct Journal {
    pub id: u64,
    pub next_usn: i64,
    pub lowest_valid: i64,
}

pub fn journal(h: &VolHandle) -> io::Result<Journal> {
    let mut out = [0u8; size_of::<USN_JOURNAL_DATA_V0>()];
    let r = ioctl::<()>(h, FSCTL_QUERY_USN_JOURNAL, None, &mut out);
    if let Err(e) = &r {
        if e.raw_os_error() == Some(ERROR_JOURNAL_NOT_ACTIVE as i32) {
            let create = CREATE_USN_JOURNAL_DATA { MaximumSize: 32 << 20, AllocationDelta: 4 << 20 };
            ioctl(h, FSCTL_CREATE_USN_JOURNAL, Some(&create), &mut [])?;
            ioctl::<()>(h, FSCTL_QUERY_USN_JOURNAL, None, &mut out)?;
        } else {
            r?;
        }
    }
    let d: USN_JOURNAL_DATA_V0 = unsafe { std::ptr::read_unaligned(out.as_ptr() as *const _) };
    Ok(Journal { id: d.UsnJournalID, next_usn: d.NextUsn, lowest_valid: d.LowestValidUsn })
}

fn mft_records(h: &VolHandle) -> io::Result<u64> {
    let mut out = [0u8; 256];
    ioctl::<()>(h, FSCTL_GET_NTFS_VOLUME_DATA, None, &mut out)?;
    let d: NTFS_VOLUME_DATA_BUFFER = unsafe { std::ptr::read_unaligned(out.as_ptr() as *const _) };
    Ok(d.MftValidDataLength as u64 / d.BytesPerFileRecordSegment.max(1) as u64)
}

/// One parsed USN_RECORD_V2.
pub struct Record<'a> {
    /// Full file reference (record number + sequence), for OpenFileById.
    pub frn: u64,
    pub rec: u32,
    pub parent: u32,
    pub reason: u32,
    pub attrs: u32,
    pub name: &'a [u16],
}

/// Iterate USN_RECORD_V2 structures in an ioctl output buffer.
fn records(buf: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut off = 8usize;
    std::iter::from_fn(move || loop {
        if off + 60 > buf.len() {
            return None;
        }
        let rd = |o: usize, n: usize| &buf[off + o..off + o + n];
        let len = u32::from_le_bytes(rd(0, 4).try_into().unwrap()) as usize;
        if len == 0 || off + len > buf.len() {
            return None;
        }
        let major = u16::from_le_bytes(rd(4, 2).try_into().unwrap());
        let here = off;
        off += len;
        if major != 2 {
            continue;
        }
        let b = &buf[here..here + len];
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let u32at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u16at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap()) as usize;
        let full = u64at(8);
        let frn = full & 0xFFFF_FFFF_FFFF;
        let parent = u64at(16) & 0xFFFF_FFFF_FFFF;
        let (nlen, noff) = (u16at(56), u16at(58));
        if noff + nlen > len {
            continue;
        }
        let name: &[u16] =
            unsafe { std::slice::from_raw_parts(b[noff..].as_ptr() as *const u16, nlen / 2) };
        return Some(Record {
            frn: full,
            rec: frn as u32,
            parent: parent as u32,
            reason: u32at(40),
            attrs: u32at(52),
            name,
        });
    })
}

fn flags_of(attrs: u32) -> u16 {
    let mut f = 0;
    if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        f |= DIR;
    }
    if attrs & FILE_ATTRIBUTE_HIDDEN != 0 {
        f |= HIDDEN;
    }
    if attrs & FILE_ATTRIBUTE_SYSTEM != 0 {
        f |= SYSTEM;
    }
    f
}

pub(crate) fn utf16_into(name: &[u16], out: &mut String) {
    out.clear();
    out.extend(char::decode_utf16(name.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')));
}

struct Part {
    recs: Vec<(u32, u32, u16, u32, u16)>, // rec, parent, flags, name offset, name len
    names: String,
}

/// Enumerate one slice of the MFT [lo, hi) on its own volume handle.
///
/// `HighUsn` is left wide open on purpose: capping it at the journal's
/// NextUsn drops every record whose last USN is newer (anything touched while
/// the scan runs, and whole busy folders after a journal was recreated), and
/// the journal replay that follows only brings back the ones whose change
/// reason it watches. Replaying changes onto a newer state is harmless.
fn enumerate_range(letter: char, lo: u64, hi: u64) -> io::Result<Part> {
    let h = open(letter)?;
    let mut part = Part { recs: Vec::with_capacity(((hi - lo) as usize).min(1 << 22)), names: String::new() };
    let mut buf = vec![0u8; BUF];
    let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: lo, LowUsn: 0, HighUsn: i64::MAX };
    let mut name = String::new();
    'outer: loop {
        let got = match ioctl(&h, FSCTL_ENUM_USN_DATA, Some(&med), &mut buf) {
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) => break,
            Err(e) => return Err(e),
        };
        if got <= 8 {
            break;
        }
        for r in records(&buf[..got]) {
            if r.rec as u64 >= hi {
                break 'outer;
            }
            if (r.rec as u64) < FIRST_USER_REC {
                continue;
            }
            utf16_into(r.name, &mut name);
            let off = part.names.len() as u32;
            part.names.push_str(&name);
            part.recs.push((r.rec, r.parent, flags_of(r.attrs), off, name.len() as u16));
        }
        med.StartFileReferenceNumber = u64::from_le_bytes(buf[..8].try_into().unwrap());
        if med.StartFileReferenceNumber >= hi {
            break;
        }
    }
    Ok(part)
}

/// Build a complete index of an NTFS volume, splitting the MFT across threads.
pub fn build(letter: char) -> io::Result<Volume> {
    let root = format!("{letter}:\\");
    let (_, serial) = filesystem(&root).unwrap_or_default();
    let h = open(letter)?;
    let j = journal(&h)?;
    let total = mft_records(&h)?.max(FIRST_USER_REC + 1);
    drop(h);

    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 16) as u64;
    let step = total.div_ceil(threads);
    let parts: Vec<io::Result<Part>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                let lo = t * step;
                let hi = if t + 1 == threads { u64::MAX } else { (t + 1) * step };
                s.spawn(move || enumerate_range(letter, lo, hi))
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut parts: Vec<Part> = parts.into_iter().collect::<io::Result<_>>()?;
    let n: usize = parts.iter().map(|p| p.recs.len()).sum();
    let bytes: usize = parts.iter().map(|p| p.names.len() + p.recs.len()).sum();
    let mut v = Volume::new(root, ROOT_REC, Source::Ntfs).with_capacity(n, bytes + 1);
    v.serial = serial;
    v.journal_id = j.id;
    v.next_usn = j.next_usn;
    v.rec_map = vec![crate::index::NONE; total as usize + 1024];
    for p in parts.iter_mut() {
        for &(rec, parent, flags, off, len) in &p.recs {
            v.push(rec, parent, &p.names[off as usize..off as usize + len as usize], flags);
        }
        p.recs = Vec::new();
    }
    Ok(v)
}

pub enum Change {
    Upsert { rec: u32, parent: u32, name: String, flags: u16 },
    Remove { rec: u32 },
    /// A hard link was added or removed. `links` is every name the file has
    /// now; the stored one is kept if it is still among them.
    Links { rec: u32, flags: u16, links: Vec<(u32, String)> },
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationFile(h: HANDLE, iosb: *mut [usize; 2], info: *mut c_void, len: u32, class: u32) -> i32;
}

const FILE_HARD_LINK_INFORMATION: u32 = 46;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;

/// Every (parent record, name) a file is linked under, or `None` if the file
/// is gone. `Some(empty)` means it exists but couldn't be asked.
fn hard_links(vol: &VolHandle, frn: u64) -> Option<Vec<(u32, String)>> {
    let id = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: frn as i64 },
    };
    let h = unsafe {
        OpenFileById(
            vol.0,
            &id,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        let e = unsafe { GetLastError() };
        // A stale reference (deleted, or the record was reused) doesn't open.
        return match e {
            ERROR_FILE_NOT_FOUND | ERROR_INVALID_PARAMETER | ERROR_PATH_NOT_FOUND => None,
            _ => Some(Vec::new()),
        };
    }
    let h = VolHandle(h);
    let mut buf = vec![0u64; 512];
    loop {
        let mut iosb = [0usize; 2];
        let st = unsafe {
            NtQueryInformationFile(h.0, &mut iosb, buf.as_mut_ptr() as *mut c_void, (buf.len() * 8) as u32, FILE_HARD_LINK_INFORMATION)
        };
        let b = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
        if st == STATUS_BUFFER_OVERFLOW {
            let need = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
            if need <= buf.len() * 8 || need > 1 << 20 {
                return Some(Vec::new());
            }
            buf = vec![0u64; need.div_ceil(8)];
            continue;
        }
        if st < 0 {
            return Some(Vec::new());
        }
        return Some(parse_links(b));
    }
}

/// FILE_LINKS_INFORMATION: BytesNeeded, EntriesReturned, then entries of
/// NextEntryOffset, ParentFileId (at +8), FileNameLength in chars (+16), FileName (+20).
fn parse_links(b: &[u8]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let count = u32::from_le_bytes(b[4..8].try_into().unwrap());
    let mut off = 8usize;
    for _ in 0..count {
        if off + 20 > b.len() {
            break;
        }
        let next = u32::from_le_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        let parent = u64::from_le_bytes(b[off + 8..off + 16].try_into().unwrap()) & 0xFFFF_FFFF_FFFF;
        let len = u32::from_le_bytes(b[off + 16..off + 20].try_into().unwrap()) as usize;
        if off + 20 + len * 2 > b.len() {
            break;
        }
        let name: Vec<u16> = b[off + 20..off + 20 + len * 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        out.push((parent as u32, String::from_utf16_lossy(&name)));
        if next == 0 {
            break;
        }
        off += next;
    }
    out
}

/// Block on the change journal and hand batches of changes to `apply`.
/// Returns only on error (e.g. the journal was reset and a rebuild is needed).
pub fn watch(letter: char, journal_id: u64, mut next: i64, mut apply: impl FnMut(Vec<Change>, i64)) -> io::Error {
    let h = match open(letter) {
        Ok(h) => h,
        Err(e) => return e,
    };
    let mut buf = vec![0u8; 256 << 10];
    let mut name = String::new();
    loop {
        let rd = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: next,
            ReasonMask: REASON_CREATE | REASON_DELETE | REASON_RENAME_NEW | REASON_BASIC_INFO | REASON_HARD_LINK_CHANGE,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 1,
            UsnJournalID: journal_id,
        };
        let got = match ioctl(&h, FSCTL_READ_USN_JOURNAL, Some(&rd), &mut buf) {
            Ok(n) => n,
            Err(e) => return e,
        };
        if got < 8 {
            continue;
        }
        let new_next = i64::from_le_bytes(buf[..8].try_into().unwrap());
        let mut changes = Vec::new();
        for r in records(&buf[..got]) {
            if (r.rec as u64) < FIRST_USER_REC {
                continue;
            }
            if r.reason & REASON_DELETE != 0 {
                changes.push(Change::Remove { rec: r.rec });
            } else if r.reason & REASON_HARD_LINK_CHANGE != 0 {
                // The record names the link that changed, not whether it was
                // added or removed, so ask the file what it is called now.
                match hard_links(&h, r.frn) {
                    None => changes.push(Change::Remove { rec: r.rec }),
                    Some(links) if !links.is_empty() => {
                        changes.push(Change::Links { rec: r.rec, flags: flags_of(r.attrs), links })
                    }
                    Some(_) => {
                        utf16_into(r.name, &mut name);
                        changes.push(Change::Upsert { rec: r.rec, parent: r.parent, name: name.clone(), flags: flags_of(r.attrs) });
                    }
                }
            } else {
                utf16_into(r.name, &mut name);
                changes.push(Change::Upsert { rec: r.rec, parent: r.parent, name: name.clone(), flags: flags_of(r.attrs) });
            }
        }
        next = new_next;
        apply(changes, next);
    }
}

pub fn apply(v: &mut Volume, changes: Vec<Change>, next_usn: i64) {
    for c in changes {
        match c {
            Change::Upsert { rec, parent, name, flags } => v.upsert(rec, parent, &name, flags),
            Change::Remove { rec } => v.remove(rec),
            Change::Links { rec, flags, links } => {
                let kept = v.entry_of(rec).is_some_and(|i| {
                    let e = v.entries[i as usize];
                    links.iter().any(|(p, n)| *p == e.parent && v.name(i) == n)
                });
                if !kept {
                    // Prefer a long name over an 8.3 alias.
                    let (p, n) = links.iter().find(|(_, n)| !n.contains('~')).unwrap_or(&links[0]);
                    v.upsert(rec, *p, n, flags);
                }
            }
        }
    }
    v.next_usn = next_usn;
}

/// Can a saved snapshot be caught up from the journal, or must it be rebuilt?
pub fn resumable(v: &Volume) -> bool {
    let letter = match v.root.chars().next() {
        Some(c) => c,
        None => return false,
    };
    let Ok(h) = open(letter) else { return false };
    let Ok(j) = journal(&h) else { return false };
    let serial_ok = filesystem(&v.root).map(|(_, s)| s == v.serial).unwrap_or(false);
    serial_ok && j.id == v.journal_id && v.next_usn >= j.lowest_valid && v.next_usn <= j.next_usn
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    fn links_buf(links: &[(u64, &str)]) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b[4..8].copy_from_slice(&(links.len() as u32).to_le_bytes());
        for (k, (parent, name)) in links.iter().enumerate() {
            let start = b.len();
            let w: Vec<u16> = name.encode_utf16().collect();
            let size = (20 + w.len() * 2).next_multiple_of(8);
            b.resize(start + size, 0);
            let next = if k + 1 == links.len() { 0 } else { size as u32 };
            b[start..start + 4].copy_from_slice(&next.to_le_bytes());
            b[start + 8..start + 16].copy_from_slice(&(parent | 7 << 48).to_le_bytes());
            b[start + 16..start + 20].copy_from_slice(&(w.len() as u32).to_le_bytes());
            for (j, c) in w.iter().enumerate() {
                b[start + 20 + j * 2..start + 22 + j * 2].copy_from_slice(&c.to_le_bytes());
            }
        }
        b
    }

    /// Real files: `cargo test -p heimdall-core -- --ignored hard_links_live`.
    #[test]
    #[ignore]
    fn hard_links_live() {
        use std::os::windows::io::AsRawHandle;
        let dir = std::env::temp_dir().join(format!("heimdall-links-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("one.txt"), "x").unwrap();
        std::fs::hard_link(a.join("one.txt"), b.join("two.txt")).unwrap();
        let file = std::fs::File::open(a.join("one.txt")).unwrap();
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
        let frn = (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64;
        drop(file);
        let hint = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&dir)
            .unwrap();
        let vol = std::mem::ManuallyDrop::new(VolHandle(hint.as_raw_handle() as HANDLE));
        let mut names: Vec<String> = hard_links(&vol, frn).unwrap().into_iter().map(|(_, n)| n).collect();
        names.sort();
        assert_eq!(names, ["one.txt", "two.txt"]);
        std::fs::remove_file(b.join("two.txt")).unwrap();
        assert_eq!(hard_links(&vol, frn).unwrap().len(), 1);
        std::fs::remove_file(a.join("one.txt")).unwrap();
        assert!(hard_links(&vol, frn).is_none(), "deleted file should not open");
        drop(hint);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_hard_links() {
        let got = parse_links(&links_buf(&[(40, "a.dll"), (77, "longer name.dll")]));
        assert_eq!(got, vec![(40, "a.dll".to_string()), (77, "longer name.dll".to_string())]);
    }

    #[test]
    fn removed_link_moves_the_entry() {
        let mut v = Volume::new("C:\\", ROOT_REC, Source::Ntfs);
        v.push(20, ROOT_REC, "Old", DIR);
        v.push(21, ROOT_REC, "Keep", DIR);
        v.push(30, 20, "x.dll", 0);
        // The link under "Old" went away, the one under "Keep" stays.
        apply(&mut v, vec![Change::Links { rec: 30, flags: 0, links: vec![(21, "x.dll".into())] }, Change::Remove { rec: 20 }], 1);
        let i = v.entry_of(30).unwrap();
        assert_eq!(v.path(i), "C:\\Keep\\x.dll");
        // A link added elsewhere leaves the stored one alone.
        apply(&mut v, vec![Change::Links { rec: 30, flags: 0, links: vec![(20, "y.dll".into()), (21, "x.dll".into())] }], 2);
        assert_eq!(v.path(v.entry_of(30).unwrap()), "C:\\Keep\\x.dll");
    }
}
