//! A small work-sharing directory walker and a parallel deleter.
//!
//! Every scan in RustSweep runs on [`pool`]: a shared queue of directories
//! drained by several threads. Directory listings are I/O bound, so running
//! several at once keeps an SSD busy. On Windows `read_dir` already returns
//! sizes and attributes, so a scan needs no extra system call per file.
//! Symbolic links and junctions are never followed.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Condvar, Mutex,
    },
};

pub fn threads() -> usize {
    if let Some(n) = std::env::var("RUSTSWEEP_THREADS").ok().and_then(|v| v.parse().ok()) {
        return n;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 12)
}

struct Queue<T> {
    items: Vec<T>,
    active: usize,
}

/// Process `seeds` and everything `work` pushes, on several threads.
/// Returns when the queue is drained or `cancel` is set.
pub fn pool<T, F>(seeds: Vec<T>, cancel: &AtomicBool, work: F)
where
    T: Send,
    F: Fn(T, &mut Vec<T>) + Sync,
{
    if seeds.is_empty() {
        return;
    }
    let queue = Mutex::new(Queue {
        items: seeds,
        active: 0,
    });
    let ready = Condvar::new();
    std::thread::scope(|scope| {
        for _ in 0..threads() {
            scope.spawn(|| {
                let mut found = Vec::new();
                loop {
                    let item = {
                        let mut state = queue.lock().unwrap();
                        loop {
                            if cancel.load(Ordering::Relaxed) {
                                state.items.clear();
                            }
                            if let Some(item) = state.items.pop() {
                                state.active += 1;
                                break Some(item);
                            }
                            if state.active == 0 {
                                break None;
                            }
                            state = ready.wait(state).unwrap();
                        }
                    };
                    let Some(item) = item else {
                        ready.notify_all();
                        return;
                    };
                    work(item, &mut found);
                    let mut state = queue.lock().unwrap();
                    state.active -= 1;
                    let pushed = !found.is_empty();
                    state.items.append(&mut found);
                    let finished = state.active == 0 && state.items.is_empty();
                    drop(state);
                    if pushed || finished {
                        ready.notify_all();
                    }
                }
            });
        }
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub bytes: u64,
    pub files: u64,
    /// Newest modification time seen, in Unix seconds.
    pub newest: u64,
}

pub fn modified(meta: &fs::Metadata) -> u64 {
    meta.modified().map(crate::util::unix).unwrap_or(0)
}

/// One directory entry, as cheap to produce as the platform allows.
pub struct Item {
    pub name: std::ffi::OsString,
    /// A real folder (links and junctions are never folders here).
    pub dir: bool,
    pub link: bool,
    pub len: u64,
    /// Unix seconds.
    pub modified: u64,
}

/// List a folder. On Windows this asks the file system for 64 KB of entries
/// per call, with sizes and times included, instead of one call per entry.
#[cfg(windows)]
pub fn list(dir: &Path, mut each: impl FnMut(Item)) -> io::Result<()> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CreateFileW, FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    };

    // Long paths need the \\?\ form.
    let text = dir.as_os_str();
    let mut path: Vec<u16> = Vec::with_capacity(text.len() + 8);
    let raw: Vec<u16> = text.encode_wide().collect();
    let backslash = b'\\' as u16;
    if raw.len() >= 240 && !raw.starts_with(&[backslash, backslash, b'?' as u16, backslash]) {
        if raw.starts_with(&[backslash, backslash]) {
            path.extend("\\\\?\\UNC".encode_utf16());
            path.extend_from_slice(&raw[1..]);
        } else {
            path.extend("\\\\?\\".encode_utf16());
            path.extend(raw.iter().map(|&c| if c == b'/' as u16 { backslash } else { c }));
        }
    } else {
        path.extend_from_slice(&raw);
    }
    path.push(0);

    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    struct Guard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    let _guard = Guard(handle);

    let mut buffer = vec![0u64; 64 * 1024 / 8];
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        let ok = unsafe {
            GetFileInformationByHandleEx(handle, class, buffer.as_mut_ptr().cast(), (buffer.len() * 8) as u32)
        };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            // ERROR_NO_MORE_FILES
            return if error == 18 { Ok(()) } else { Err(io::Error::from_raw_os_error(error as i32)) };
        }
        class = FileFullDirectoryInfo;
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), buffer.len() * 8) };
        let mut offset = 0usize;
        loop {
            let field = |at: usize, n: usize| &bytes[offset + at..offset + at + n];
            let u32_at = |at: usize| u32::from_le_bytes(field(at, 4).try_into().unwrap());
            let u64_at = |at: usize| u64::from_le_bytes(field(at, 8).try_into().unwrap());
            let next = u32_at(0) as usize;
            let attributes = u32_at(56);
            let name_len = u32_at(60) as usize;
            let tag = u32_at(64);
            let name: Vec<u16> = field(68, name_len)
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dot {
                // FILE_ATTRIBUTE_REPARSE_POINT with a name-surrogate tag:
                // a symbolic link or junction. Cloud placeholders are not links.
                let link = attributes & 0x400 != 0 && tag & 0x2000_0000 != 0;
                each(Item {
                    name: std::ffi::OsString::from_wide(&name),
                    dir: attributes & 0x10 != 0 && !link,
                    link,
                    len: u64_at(40),
                    modified: (u64_at(24) / 10_000_000).saturating_sub(11_644_473_600),
                });
            }
            if next == 0 {
                break;
            }
            offset += next;
        }
    }
}

#[cfg(not(windows))]
pub fn list(dir: &Path, mut each: impl FnMut(Item)) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name();
        if kind.is_dir() {
            each(Item { name, dir: true, link: false, len: 0, modified: 0 });
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        each(Item {
            name,
            dir: false,
            link: kind.is_symlink(),
            len: if kind.is_symlink() { 0 } else { meta.len() },
            modified: modified(&meta),
        });
    }
    Ok(())
}

/// Sizes of several files or folders, measured together on one pool.
pub fn sizes(roots: &[PathBuf], cancel: &AtomicBool) -> Vec<Totals> {
    let bytes: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let files: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let newest: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let mut seeds = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        match fs::symlink_metadata(root) {
            Ok(meta) if meta.is_dir() => {
                newest[i].fetch_max(modified(&meta), Ordering::Relaxed);
                seeds.push((i, root.clone()));
            }
            Ok(meta) => {
                bytes[i].store(meta.len(), Ordering::Relaxed);
                files[i].store(1, Ordering::Relaxed);
                newest[i].store(modified(&meta), Ordering::Relaxed);
            }
            Err(_) => {}
        }
    }
    pool(seeds, cancel, |(i, dir), next| {
        let (mut size, mut count, mut latest) = (0u64, 0u64, 0u64);
        let _ = list(&dir, |item| {
            if item.dir {
                next.push((i, dir.join(item.name)));
            } else {
                size += item.len;
                count += 1;
                latest = latest.max(item.modified);
            }
        });
        bytes[i].fetch_add(size, Ordering::Relaxed);
        files[i].fetch_add(count, Ordering::Relaxed);
        newest[i].fetch_max(latest, Ordering::Relaxed);
    });
    (0..roots.len())
        .map(|i| Totals {
            bytes: bytes[i].load(Ordering::Relaxed),
            files: files[i].load(Ordering::Relaxed),
            newest: newest[i].load(Ordering::Relaxed),
        })
        .collect()
}

pub fn size(root: &Path) -> Totals {
    sizes(&[root.to_path_buf()], &AtomicBool::new(false))[0]
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Removed {
    pub bytes: u64,
    pub files: u64,
    pub failed: u64,
}

impl Removed {
    pub fn add(&mut self, other: Removed) {
        self.bytes += other.bytes;
        self.files += other.files;
        self.failed += other.failed;
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            // Read-only files cannot be deleted on Windows until the flag is cleared.
            let meta = fs::symlink_metadata(path)?;
            let mut permissions = meta.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(path, permissions)?;
                fs::remove_file(path)
            } else {
                Err(error)
            }
        }
        other => other,
    }
}

fn remove_link(path: &Path, kind: fs::FileType) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if kind.is_symlink_dir() {
            return fs::remove_dir(path);
        }
    }
    let _ = kind;
    remove_file(path)
}

/// Delete a file or folder tree as fast as the disk allows, skipping anything
/// that is locked. Links are removed, never followed. Callers must run
/// [`crate::safety::check`] first.
pub fn remove(path: &Path) -> Removed {
    let mut removed = Removed::default();
    let Ok(meta) = fs::symlink_metadata(path) else {
        return removed;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        match remove_link(path, meta.file_type()) {
            Ok(()) => {
                removed.bytes = meta.len();
                removed.files = 1;
            }
            Err(_) => removed.failed = 1,
        }
        return removed;
    }
    let bytes = AtomicU64::new(0);
    let files = AtomicU64::new(0);
    let failed = AtomicU64::new(0);
    let dirs = Mutex::new(vec![(0usize, path.to_path_buf())]);
    pool(
        vec![(0usize, path.to_path_buf())],
        &AtomicBool::new(false),
        |(level, dir), next| {
            let Ok(entries) = fs::read_dir(&dir) else {
                failed.fetch_add(1, Ordering::Relaxed);
                return;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let child = entry.path();
                if kind.is_dir() {
                    dirs.lock().unwrap().push((level + 1, child.clone()));
                    next.push((level + 1, child));
                    continue;
                }
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let result = if kind.is_symlink() {
                    remove_link(&child, kind)
                } else {
                    remove_file(&child)
                };
                if result.is_ok() {
                    bytes.fetch_add(len, Ordering::Relaxed);
                    files.fetch_add(1, Ordering::Relaxed);
                } else {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            }
        },
    );
    let mut dirs = dirs.into_inner().unwrap();
    dirs.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (_, dir) in dirs {
        // A folder still holding a locked file stays; that is expected.
        let _ = fs::remove_dir(&dir);
    }
    removed.bytes = bytes.into_inner();
    removed.files = files.into_inner();
    removed.failed = failed.into_inner();
    removed
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustsweep-test-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn measures_and_removes_a_tree() {
        let root = scratch("walk");
        let tree = root.join("tree");
        for i in 0..20 {
            let dir = tree.join(format!("d{i}")).join("inner");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("a.bin"), vec![0u8; 1000]).unwrap();
            fs::write(dir.join("b.bin"), vec![0u8; 24]).unwrap();
        }
        let readonly = tree.join("readonly.txt");
        fs::write(&readonly, b"x").unwrap();
        let mut permissions = fs::metadata(&readonly).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&readonly, permissions).unwrap();

        let totals = size(&tree);
        assert_eq!(totals.files, 41);
        assert_eq!(totals.bytes, 20 * 1024 + 1);

        let removed = remove(&tree);
        assert_eq!(removed.files, 41);
        assert_eq!(removed.failed, 0);
        assert!(!tree.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pool_visits_everything_once() {
        let seen = AtomicU64::new(0);
        pool(vec![0u32], &AtomicBool::new(false), |depth, next| {
            seen.fetch_add(1, Ordering::Relaxed);
            if depth < 10 {
                next.push(depth + 1);
                next.push(depth + 1);
            }
        });
        assert_eq!(seen.into_inner(), 2047);
    }
}
