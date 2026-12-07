//! Instant removal with undo, and instant removal of regenerable caches.
//!
//! Moving a folder within one volume is a single rename, however large the
//! folder is. RustSweep uses that in two ways:
//!
//! * **Restore bin.** App leftovers and anything you pick by hand are renamed
//!   into a bin on the same volume. They can be restored for
//!   [`RETENTION_DAYS`] days and are then deleted in the background.
//! * **Purge.** Regenerable caches are renamed into a staging folder and
//!   deleted on a background thread, so the UI never waits for the disk.
//!   A purge interrupted by shutdown resumes on the next launch.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{i18n::tr, safety, util, walk};

pub const RETENTION_DAYS: u64 = 7;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub name: String,
    pub original: PathBuf,
    /// Folder holding the moved item: `<bin>/<id>/<name>`.
    pub holder: PathBuf,
    pub bytes: u64,
    pub removed_at: u64,
    #[serde(default)]
    pub reason: String,
}

impl Entry {
    pub fn stored(&self) -> PathBuf {
        self.holder.join(&self.name)
    }

    pub fn expires_in(&self) -> u64 {
        (self.removed_at + RETENTION_DAYS * util::DAY).saturating_sub(util::now())
    }
}

fn unique_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    nanos.wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// `<data>/<name>` when `path` shares the data folder's volume, otherwise a
/// hidden folder at the root of the volume holding `path`.
fn area(path: &Path, name: &str) -> PathBuf {
    let data = crate::sys::data_dir();
    if crate::sys::same_volume(path, &data) {
        data.join(name)
    } else {
        crate::sys::volume_root(path).join(".rustsweep").join(name)
    }
}

fn index_path() -> PathBuf {
    crate::sys::data_dir().join("restore-bin.json")
}

pub struct Bin {
    pub entries: Vec<Entry>,
}

impl Bin {
    pub fn load() -> Bin {
        let entries = fs::read(index_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<Entry>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.stored().exists())
            .collect();
        Bin { entries }
    }

    fn save(&self) -> Result<(), String> {
        let path = index_path();
        fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        let temporary = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(&self.entries).map_err(|e| e.to_string())?;
        fs::write(&temporary, json).map_err(|e| e.to_string())?;
        fs::rename(&temporary, &path).map_err(|e| e.to_string())
    }

    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    /// Move `path` into the restore bin. Nothing is deleted.
    pub fn put(&mut self, path: &Path, bytes: u64, reason: &str) -> Result<(), String> {
        safety::check(path)?;
        let name = path
            .file_name()
            .ok_or_else(|| tr!("Path has no name", "Đường dẫn không có tên").to_string())?
            .to_string_lossy()
            .into_owned();
        let id = unique_id();
        let holder = area(path, "Restore bin").join(id.to_string());
        fs::create_dir_all(&holder).map_err(|e| e.to_string())?;
        if let Err(error) = fs::rename(path, holder.join(&name)) {
            let _ = fs::remove_dir(&holder);
            return Err(describe(&error));
        }
        self.entries.push(Entry {
            id,
            name,
            original: path.to_path_buf(),
            holder,
            bytes,
            removed_at: util::now(),
            reason: reason.to_string(),
        });
        self.save()
    }

    pub fn restore(&mut self, id: u64) -> Result<(), String> {
        let index = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or("unknown item")?;
        let entry = &self.entries[index];
        if entry.original.exists() {
            return Err(format!(
                "{} {}",
                tr!("Something already exists at", "Đã có mục khác tại"),
                entry.original.display()
            ));
        }
        if let Some(parent) = entry.original.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::rename(entry.stored(), &entry.original).map_err(|e| describe(&e))?;
        let _ = fs::remove_dir(&entry.holder);
        self.entries.remove(index);
        self.save()
    }

    /// Detach entries from the bin and return their holders for deletion.
    pub fn take(&mut self, ids: &[u64]) -> Vec<PathBuf> {
        let mut holders = Vec::new();
        self.entries.retain(|entry| {
            if ids.contains(&entry.id) {
                holders.push(entry.holder.clone());
                false
            } else {
                true
            }
        });
        let _ = self.save();
        holders
    }

    pub fn expired(&self) -> Vec<u64> {
        self.entries
            .iter()
            .filter(|e| e.expires_in() == 0)
            .map(|e| e.id)
            .collect()
    }
}

/// Remove a regenerable cache item now. Folders are renamed into the purge
/// area first and deleted by the caller on a background thread; the returned
/// path is what remains to delete.
pub fn stage(path: &Path) -> Result<Option<PathBuf>, String> {
    safety::check(path)?;
    let meta = fs::symlink_metadata(path).map_err(|e| describe(&e))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Ok(Some(path.to_path_buf()));
    }
    let purge = area(path, "Purge");
    if fs::create_dir_all(&purge).is_ok() {
        let staged = purge.join(unique_id().to_string());
        if fs::rename(path, &staged).is_ok() {
            return Ok(Some(staged));
        }
    }
    // Renaming fails when a running app holds a file inside; delete what we can in place.
    Ok(Some(path.to_path_buf()))
}

/// Purge folders left behind by an interrupted cleanup.
pub fn leftover_purges() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut areas = vec![crate::sys::data_dir().join("Purge")];
    for root in crate::sys::volume_roots() {
        areas.push(root.join(".rustsweep").join("Purge"));
    }
    for dir in areas {
        if let Ok(entries) = fs::read_dir(&dir) {
            found.extend(entries.flatten().map(|e| e.path()));
        }
    }
    found
}

/// Delete staged or expired paths. Staging and bin folders live in RustSweep's
/// own areas, so they bypass the user-folder rules but never system folders.
pub fn delete_all(paths: &[PathBuf]) -> walk::Removed {
    let mut total = walk::Removed::default();
    for path in paths {
        if path.is_absolute() && path.components().count() > 2 {
            total.add(walk::remove(path));
        }
    }
    total
}

pub fn describe(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::PermissionDenied => tr!(
            "Access denied. The item is in use or needs administrator rights.",
            "Bị từ chối truy cập. Mục đang được dùng hoặc cần quyền quản trị."
        )
        .into(),
        ErrorKind::NotFound => tr!("The item no longer exists.", "Mục không còn tồn tại.").into(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keep tests away from the real restore bin.
    fn isolate() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let dir = std::env::temp_dir().join(format!("rustsweep-test-data-{}", std::process::id()));
            std::env::set_var("RUSTSWEEP_DATA_DIR", dir);
        });
    }

    #[test]
    fn moves_into_the_bin_and_back() {
        isolate();
        let root = crate::walk::tests::scratch("bin");
        let item = root.join("leftover");
        fs::create_dir_all(item.join("sub")).unwrap();
        fs::write(item.join("sub").join("file.txt"), b"hello").unwrap();

        let mut bin = Bin { entries: Vec::new() };
        bin.put(&item, 5, "test").unwrap();
        assert!(!item.exists());
        let id = bin.entries[0].id;
        assert!(bin.entries[0].stored().join("sub").join("file.txt").exists());

        bin.restore(id).unwrap();
        assert!(item.join("sub").join("file.txt").exists());
        assert!(bin.entries.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stages_and_purges_a_folder() {
        isolate();
        let root = crate::walk::tests::scratch("stage");
        let cache = root.join("cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("blob"), vec![1u8; 4096]).unwrap();
        let staged = stage(&cache).unwrap().unwrap();
        assert!(!cache.exists());
        let removed = delete_all(&[staged.clone()]);
        assert_eq!(removed.bytes, 4096);
        assert!(!staged.exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
