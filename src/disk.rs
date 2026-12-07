//! Disk space map: which folders hold the space on a drive.
//!
//! The scan keeps only folders in memory (name, size, children), not files,
//! so a drive with a million files costs a few megabytes. Files of the folder
//! being viewed are listed on demand. The largest files of the whole scan are
//! tracked separately.

use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

use crate::walk;

const TOP_FILES: usize = 300;

pub struct Node {
    pub name: Box<str>,
    pub parent: u32,
    pub bytes: u64,
    pub files: u64,
    pub children: Vec<u32>,
}

pub struct Tree {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    /// Largest files, biggest first.
    pub top_files: Vec<(u64, PathBuf)>,
    pub elapsed: Duration,
}

impl Tree {
    pub fn path(&self, mut id: u32) -> PathBuf {
        let mut parts = Vec::new();
        while id != 0 {
            let node = &self.nodes[id as usize];
            parts.push(&*node.name);
            id = node.parent;
        }
        let mut path = self.root.clone();
        for part in parts.iter().rev() {
            path.push(part);
        }
        path
    }

    pub fn total_files(&self) -> u64 {
        self.nodes.first().map(|n| n.files).unwrap_or(0)
    }

    /// Drop a folder from the tree after it was deleted or moved away.
    pub fn forget(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        let (bytes, files, parent) = {
            let node = &self.nodes[id as usize];
            (node.bytes, node.files, node.parent)
        };
        self.nodes[parent as usize].children.retain(|&c| c != id);
        let mut up = parent;
        loop {
            let node = &mut self.nodes[up as usize];
            node.bytes = node.bytes.saturating_sub(bytes);
            node.files = node.files.saturating_sub(files);
            if up == 0 {
                break;
            }
            up = node.parent;
        }
    }

    /// Subtract a file's size from a folder and its ancestors.
    pub fn forget_file(&mut self, mut id: u32, bytes: u64) {
        loop {
            let node = &mut self.nodes[id as usize];
            node.bytes = node.bytes.saturating_sub(bytes);
            node.files = node.files.saturating_sub(1);
            if id == 0 {
                break;
            }
            id = node.parent;
        }
    }
}

/// Files directly inside `dir`, largest first.
pub fn files_in(dir: &Path) -> Vec<(String, u64, u64)> {
    let mut files: Vec<(String, u64, u64)> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let kind = entry.file_type().ok()?;
                    if kind.is_dir() {
                        return None;
                    }
                    let meta = entry.metadata().ok()?;
                    Some((
                        entry.file_name().to_string_lossy().into_owned(),
                        meta.len(),
                        walk::modified(&meta),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files
}

pub fn scan(root: &Path, cancel: &AtomicBool, progress: &AtomicU64) -> Tree {
    let started = Instant::now();
    let nodes = Mutex::new(vec![Node {
        name: "".into(),
        parent: 0,
        bytes: 0,
        files: 0,
        children: Vec::new(),
    }]);
    let top = Mutex::new(BinaryHeap::<Reverse<(u64, PathBuf)>>::new());
    // Size a file must exceed to enter the full heap; skips the lock for small files.
    let floor = AtomicU64::new(0);

    walk::pool(vec![(0u32, root.to_path_buf())], cancel, |(id, dir), next| {
        progress.fetch_add(1, Ordering::Relaxed);
        let mut subdirs = Vec::new();
        let (mut bytes, mut files) = (0u64, 0u64);
        let _ = walk::list(&dir, |item| {
            if item.dir {
                subdirs.push(item.name);
                return;
            }
            let len = item.len;
            bytes += len;
            files += 1;
            if len > floor.load(Ordering::Relaxed) {
                let mut heap = top.lock().unwrap();
                if heap.len() < TOP_FILES {
                    heap.push(Reverse((len, dir.join(&item.name))));
                } else if heap.peek().is_some_and(|smallest| smallest.0 .0 < len) {
                    heap.pop();
                    heap.push(Reverse((len, dir.join(&item.name))));
                }
                if heap.len() == TOP_FILES {
                    floor.store(heap.peek().map(|s| s.0 .0).unwrap_or(0), Ordering::Relaxed);
                }
            }
        });
        let mut arena = nodes.lock().unwrap();
        let first = arena.len() as u32;
        arena[id as usize].bytes = bytes;
        arena[id as usize].files = files;
        arena[id as usize].children = (first..first + subdirs.len() as u32).collect();
        for name in &subdirs {
            arena.push(Node {
                name: name.to_string_lossy().into(),
                parent: id,
                bytes: 0,
                files: 0,
                children: Vec::new(),
            });
        }
        drop(arena);
        for (offset, name) in subdirs.into_iter().enumerate() {
            next.push((first + offset as u32, dir.join(name)));
        }
    });

    let mut nodes = nodes.into_inner().unwrap();
    // Children always have larger ids than their parent: sum bottom-up.
    for id in (1..nodes.len()).rev() {
        let (bytes, files, parent) = (nodes[id].bytes, nodes[id].files, nodes[id].parent as usize);
        nodes[parent].bytes += bytes;
        nodes[parent].files += files;
    }
    for node in &mut nodes {
        let mut children = std::mem::take(&mut node.children);
        children.shrink_to_fit();
        node.children = children;
    }
    let snapshot: Vec<(u32, u64)> = nodes.iter().enumerate().map(|(i, n)| (i as u32, n.bytes)).collect();
    for node in &mut nodes {
        node.children.sort_by_key(|&c| Reverse(snapshot[c as usize].1));
    }
    nodes.shrink_to_fit();

    let mut top: Vec<(u64, PathBuf)> = top
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|Reverse(item)| item)
        .collect();
    top.sort_by(|a, b| b.0.cmp(&a.0));
    top.truncate(TOP_FILES);

    Tree {
        root: root.to_path_buf(),
        nodes,
        top_files: top,
        elapsed: started.elapsed(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_folder_tree() {
        let root = crate::walk::tests::scratch("disk");
        fs::create_dir_all(root.join("big").join("deeper")).unwrap();
        fs::create_dir_all(root.join("small")).unwrap();
        fs::write(root.join("big").join("deeper").join("a.bin"), vec![0u8; 5000]).unwrap();
        fs::write(root.join("big").join("b.bin"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("small").join("c.bin"), vec![0u8; 10]).unwrap();
        fs::write(root.join("top.bin"), vec![0u8; 1]).unwrap();

        let tree = scan(&root, &AtomicBool::new(false), &AtomicU64::new(0));
        assert_eq!(tree.nodes[0].bytes, 6011);
        assert_eq!(tree.total_files(), 4);
        let first = tree.nodes[0].children[0];
        assert_eq!(&*tree.nodes[first as usize].name, "big");
        assert_eq!(tree.nodes[first as usize].bytes, 6000);
        assert_eq!(tree.path(first), root.join("big"));
        assert_eq!(tree.top_files[0].0, 5000);
        assert_eq!(files_in(&root).len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
