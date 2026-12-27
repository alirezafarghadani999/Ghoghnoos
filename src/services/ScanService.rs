use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::SyncSender,
        Arc,
    },
    time::{Instant, UNIX_EPOCH},
};

use crate::models::{category::Category, directory::Directory, file::File};
use super::TransferService::{browse_allowed, personal_shortcuts, source_entry_allowed};

const MAX_FILES: usize = 250_000;
const MAX_DIRS: usize = 120_000;
const MAX_DEPTH: u16 = 48;
pub const SCAN_QUEUE_CAPACITY: usize = 8;
const FILE_BATCH: usize = 1000;
const DIR_BATCH: usize = 500;

/// Skipped only directly under the drive root (system / OS folders).
const ROOT_SKIP: &[&str] = &[
    "windows", "program files", "program files (x86)", "programdata", "$recycle.bin",
    "system volume information", "recovery", "perflogs", "$windows.~bt", "$windows.~ws",
    "msocache", "boot", "config.msi", "documents and settings",
    // unix-ish roots (so scanning "/" in dev builds does not wander into the OS)
    "proc", "sys", "dev", "run", "snap", "usr", "bin", "sbin", "lib", "lib64", "etc", "var",
];

/// Skipped at any depth (dev caches that would drown the real files).
const ANY_SKIP: &[&str] = &["node_modules", ".git", "appdata", ".svn", "__pycache__", "$recycle.bin"];

pub enum ScanMsg {
    Files { scan: u32, batch: Vec<File> },
    Dirs { scan: u32, batch: Vec<Directory> },
    Done { scan: u32, dups: Vec<u32>, empty_dirs: u64, skipped: u64, truncated: bool, elapsed_ms: u128 },
}

pub fn StartScan(root: PathBuf, scan: u32, current: Arc<AtomicU32>, tx: SyncSender<ScanMsg>) -> std::io::Result<()> {
    StartScopedScan(root, true, scan, current, tx)
}

pub fn StartScopedScan(root: PathBuf, recursive: bool, scan: u32, current: Arc<AtomicU32>, tx: SyncSender<ScanMsg>) -> std::io::Result<()> {
    StartMultiScopeScan(vec![root], recursive, scan, current, tx)
}

/// One cancellable walker for all selected roots; the limits apply to the whole inventory.
pub fn StartMultiScopeScan(roots: Vec<PathBuf>, recursive: bool, scan: u32, current: Arc<AtomicU32>, tx: SyncSender<ScanMsg>) -> std::io::Result<()> {
    StartMultiScopeScanExcluding(roots, recursive, scan, current, tx, None)
}

pub fn StartMultiScopeScanExcluding(mut roots: Vec<PathBuf>, recursive: bool, scan: u32, current: Arc<AtomicU32>, tx: SyncSender<ScanMsg>, excluded: Option<PathBuf>) -> std::io::Result<()> {
    roots.sort();
    roots.dedup();
    std::thread::Builder::new().name("ghoghnoos-scan".into()).spawn(move || {
        let started = Instant::now();
        let mut w = Walker {
            scan,
            recursive,
            current,
            tx,
            files: Vec::with_capacity(FILE_BATCH),
            dirs: Vec::with_capacity(DIR_BATCH),
            hashes: Vec::new(),
            file_count: 0,
            dir_count: 0,
            empty_dirs: 0,
            skipped: 0,
            truncated: false,
            receiver_gone: false,
            roots: roots.clone(),
            excluded,
        };
        for root in roots {
            if w.cancelled() { return; }
            if w.file_count >= MAX_FILES || w.dir_count >= MAX_DIRS { w.truncated = true; break; }
            if !browse_allowed(&root) { w.skipped += 1; continue; }
            if let Some(shortcuts) = (root.parent().is_none() && recursive).then(|| personal_shortcuts(&root)).flatten() {
                for (_, folder) in &shortcuts {
                    if w.cancelled() { return; }
                    if !shortcuts.iter().any(|(_, parent)| parent != folder && folder.starts_with(parent))
                        && !w.roots.iter().any(|mount| mount != &root && folder.starts_with(mount))
                        && browse_allowed(folder) { w.walk(folder, 1); }
                }
            }
            // Users is protected at the root, so this pass adds only eligible ordinary root entries.
            w.walk(&root, 0);
        }
        if w.cancelled() {
            return;
        }
        w.flush();
        if w.cancelled() { return; }

        // duplicate hint: same (lower-case name, size)
        let mut counts: HashMap<u64, u32> = HashMap::new();
        for chunk in w.hashes.chunks(4096) {
            if w.cancelled() { return; }
            for &h in chunk { if h != 0 { *counts.entry(h).or_insert(0) += 1; } }
        }
        let mut dups = Vec::new();
        for (i, h) in w.hashes.iter().enumerate() {
            if i % 4096 == 0 && w.cancelled() { return; }
            if *h != 0 && counts.get(h).copied().unwrap_or(0) > 1 { dups.push(i as u32); }
        }

        let _ = w.tx.send(ScanMsg::Done {
            scan,
            dups,
            empty_dirs: w.empty_dirs,
            skipped: w.skipped,
            truncated: w.truncated,
            elapsed_ms: started.elapsed().as_millis(),
        });
    }).map(|_| ())
}

struct Walker {
    scan: u32,
    recursive: bool,
    current: Arc<AtomicU32>,
    tx: SyncSender<ScanMsg>,
    files: Vec<File>,
    dirs: Vec<Directory>,
    hashes: Vec<u64>,
    file_count: usize,
    dir_count: usize,
    empty_dirs: u64,
    skipped: u64,
    truncated: bool,
    receiver_gone: bool,
    roots: Vec<PathBuf>,
    excluded: Option<PathBuf>,
}

impl Walker {
    fn cancelled(&self) -> bool {
        self.receiver_gone || self.current.load(Ordering::Relaxed) != self.scan
    }

    fn flush(&mut self) {
        if !self.files.is_empty() {
            let batch = std::mem::replace(&mut self.files, Vec::with_capacity(FILE_BATCH));
            if self.tx.send(ScanMsg::Files { scan: self.scan, batch }).is_err() { self.receiver_gone = true; return; }
        }
        if !self.dirs.is_empty() {
            let batch = std::mem::replace(&mut self.dirs, Vec::with_capacity(DIR_BATCH));
            if self.tx.send(ScanMsg::Dirs { scan: self.scan, batch }).is_err() { self.receiver_gone = true; }
        }
    }

    /// Returns (files below, bytes below). Report empty readable folders too, so they can be arranged or restored in the tree.
    fn walk(&mut self, dir: &Path, depth: u16) -> (u32, u64, bool) {
        if self.cancelled() { return (0, 0, false); }
        if depth > MAX_DEPTH {
            self.truncated = true;
            return (0, 0, false);
        }
        let Ok(entries) = fs::read_dir(dir) else {
            self.skipped += 1;
            return (0, 0, false);
        };

        let mut total_files = 0u32;
        let mut total_size = 0u64;
        let mut direct = 0u32;

        let mut fully_read = true;
        for entry in entries {
            if self.cancelled() { return (0, 0, false); }
            let Ok(entry) = entry else { self.skipped += 1; fully_read = false; continue };
            if self.file_count >= MAX_FILES || self.dir_count >= MAX_DIRS {
                self.truncated = true;
                fully_read = false;
                break;
            }
            let path = entry.path();
            // A nested mount is scanned independently, not twice.
            if self.roots.iter().any(|root| root == &path) || self.excluded.as_ref().is_some_and(|root| super::TransferService::within_output(&path, root)) { continue; }
            let Ok(md) = fs::symlink_metadata(&path) else { self.skipped += 1; fully_read = false; continue };
            if !source_entry_allowed(&path, &md) { continue; }
            let name = entry.file_name().to_string_lossy().to_string();

            if md.is_dir() {
                if !self.recursive { continue; }
                let lower = name.to_lowercase();
                if ANY_SKIP.contains(&lower.as_str()) || (dir.parent().is_none() && ROOT_SKIP.contains(&lower.as_str())) { continue; }
                let (f, s, complete) = self.walk(&path, depth + 1);
                fully_read &= complete;
                total_files += f;
                total_size += s;
                if f == 0 && complete { self.empty_dirs += 1; }
            } else if md.is_file() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                let size = md.len();
                // Zero-byte files are not interesting duplicate hints.
                self.hashes.push(if size == 0 { 0 } else {
                    let mut h = DefaultHasher::new();
                    name.to_lowercase().hash(&mut h);
                    size.hash(&mut h);
                    h.finish().max(1)
                });

                self.files.push(File {
                    category: Category::from_ext(&ext),
                    extension: ext,
                    modified: md
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                    name,
                    size,
                    path,
                    dup: false,
                });
                self.file_count += 1;
                direct += 1;
                total_files += 1;
                total_size += size;
                if self.files.len() >= FILE_BATCH {
                    self.flush();
                }
            }
        }

        if depth > 0 && (total_files > 0 || fully_read) {
            self.dirs.push(Directory {
                name: dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                path: dir.to_path_buf(),
                depth,
                total_files,
                direct_files: direct,
                size: total_size,
            });
            self.dir_count += 1;
            if self.dirs.len() >= DIR_BATCH {
                self.flush();
            }
        }
        (total_files, total_size, fully_read)
    }
}

#[cfg(all(test, not(windows)))]
mod scope_tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn bounded_scan_preserves_order_and_ignores_empty_duplicate_hints() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-bounded-{}", std::process::id()));
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        for dir in ["a", "b"] {
            fs::write(root.join(dir).join("same.txt"), b"same").unwrap();
            fs::write(root.join(dir).join("empty.txt"), b"").unwrap();
        }
        for i in 0..(FILE_BATCH + 1) { fs::write(root.join(format!("file-{i}.txt")), b"x").unwrap(); }
        let (tx, rx) = mpsc::sync_channel(1);
        StartScopedScan(root.clone(), true, 1, Arc::new(AtomicU32::new(1)), tx).unwrap();
        let mut files = Vec::new();
        let mut dups = Vec::new();
        for msg in rx {
            match msg {
                ScanMsg::Files { batch, .. } => files.extend(batch),
                ScanMsg::Done { dups: indices, truncated, .. } => { assert!(!truncated); dups = indices; }
                _ => {}
            }
        }
        assert_eq!(files.len(), FILE_BATCH + 5);
        assert_eq!(dups.len(), 2);
        assert!(dups.iter().all(|&id| files[id as usize].name == "same.txt"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn multi_scope_combines_roots_without_repeating_nested_mounts() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-multi-{}", std::process::id()));
        let nested = root.join("mount");
        let second = root.join("second");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        fs::write(nested.join("b.txt"), b"b").unwrap();
        fs::write(second.join("c.txt"), b"c").unwrap();
        let (tx, rx) = mpsc::sync_channel(SCAN_QUEUE_CAPACITY);
        StartMultiScopeScan(vec![root.clone(), nested.clone(), second.clone(), nested], true, 1, Arc::new(AtomicU32::new(1)), tx).unwrap();
        let mut paths = Vec::new();
        let mut done = 0;
        for msg in rx {
            match msg {
                ScanMsg::Files { batch, .. } => paths.extend(batch.into_iter().map(|f| f.path)),
                ScanMsg::Done { truncated, .. } => { assert!(!truncated); done += 1; }
                _ => {}
            }
        }
        paths.sort();
        assert_eq!(paths, vec![root.join("a.txt"), root.join("mount/b.txt"), root.join("second/c.txt")]);
        assert_eq!(done, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancelled_scan_does_not_publish_completion() {
        let (tx, rx) = mpsc::sync_channel(1);
        StartScopedScan(std::env::temp_dir(), true, 1, Arc::new(AtomicU32::new(2)), tx).unwrap();
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_err());
    }

    #[test]
    fn folder_output_is_not_scanned_again() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-output-scope-{}", std::process::id()));
        let output = root.join("Ghoghnoos");
        fs::create_dir_all(&output).unwrap();
        fs::write(root.join("source.txt"), b"source").unwrap();
        fs::write(output.join("arranged.txt"), b"arranged").unwrap();
        let (tx, rx) = mpsc::sync_channel(SCAN_QUEUE_CAPACITY);
        StartMultiScopeScanExcluding(vec![root.clone()], true, 1, Arc::new(AtomicU32::new(1)), tx, Some(output)).unwrap();
        let paths: Vec<_> = rx.into_iter().flat_map(|msg| match msg { ScanMsg::Files { batch, .. } => batch.into_iter().map(|f| f.path).collect::<Vec<_>>(), _ => Vec::new() }).collect();
        assert_eq!(paths, vec![root.join("source.txt")]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn direct_scope_excludes_nested_files() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-scope-{}", std::process::id()));
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("direct.txt"), b"direct").unwrap();
        fs::write(root.join("nested/child.txt"), b"child").unwrap();
        for (recursive, expected) in [(false, 1), (true, 2)] {
            let (tx, rx) = mpsc::sync_channel(SCAN_QUEUE_CAPACITY);
            StartScopedScan(root.clone(), recursive, 1, Arc::new(AtomicU32::new(1)), tx).unwrap();
            let count: usize = rx.into_iter().map(|m| match m { ScanMsg::Files { batch, .. } => batch.len(), _ => 0 }).sum();
            assert_eq!(count, expected);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
