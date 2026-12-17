use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::Sender,
        Arc,
    },
    time::{Instant, UNIX_EPOCH},
};

use crate::models::{category::Category, directory::Directory, file::File};

const MAX_FILES: usize = 250_000;
const MAX_DIRS: usize = 120_000;
const MAX_DEPTH: u16 = 48;
const FILE_BATCH: usize = 2000;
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
    Done { scan: u32, dups: Vec<u32>, empty_dirs: u64, truncated: bool, elapsed_ms: u128 },
}

pub fn StartScan(root: PathBuf, scan: u32, current: Arc<AtomicU32>, tx: Sender<ScanMsg>) {
    let _ = std::thread::Builder::new().name("ghoghnoos-scan".into()).spawn(move || {
        let started = Instant::now();
        let mut w = Walker {
            scan,
            current,
            tx,
            files: Vec::new(),
            dirs: Vec::new(),
            hashes: Vec::new(),
            file_count: 0,
            dir_count: 0,
            empty_dirs: 0,
            truncated: false,
        };
        w.walk(&root, 0);
        if w.cancelled() {
            return;
        }
        w.flush();

        // duplicate hint: same (lower-case name, size)
        let mut counts: HashMap<u64, u32> = HashMap::new();
        for h in &w.hashes {
            *counts.entry(*h).or_insert(0) += 1;
        }
        let dups: Vec<u32> = w
            .hashes
            .iter()
            .enumerate()
            .filter(|(_, h)| counts.get(h).copied().unwrap_or(0) > 1)
            .map(|(i, _)| i as u32)
            .collect();

        let _ = w.tx.send(ScanMsg::Done {
            scan,
            dups,
            empty_dirs: w.empty_dirs,
            truncated: w.truncated,
            elapsed_ms: started.elapsed().as_millis(),
        });
    });
}

struct Walker {
    scan: u32,
    current: Arc<AtomicU32>,
    tx: Sender<ScanMsg>,
    files: Vec<File>,
    dirs: Vec<Directory>,
    hashes: Vec<u64>,
    file_count: usize,
    dir_count: usize,
    empty_dirs: u64,
    truncated: bool,
}

#[cfg(windows)]
fn hidden_or_system(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x6 != 0
}
#[cfg(not(windows))]
fn hidden_or_system(_md: &fs::Metadata) -> bool {
    false
}

impl Walker {
    fn cancelled(&self) -> bool {
        self.current.load(Ordering::Relaxed) != self.scan
    }

    fn flush(&mut self) {
        if !self.files.is_empty() {
            let batch = std::mem::take(&mut self.files);
            let _ = self.tx.send(ScanMsg::Files { scan: self.scan, batch });
        }
        if !self.dirs.is_empty() {
            let batch = std::mem::take(&mut self.dirs);
            let _ = self.tx.send(ScanMsg::Dirs { scan: self.scan, batch });
        }
    }

    /// Returns (files below, bytes below). Only folders that contain at least one file are reported.
    fn walk(&mut self, dir: &Path, depth: u16) -> (u32, u64) {
        if self.cancelled() || depth > MAX_DEPTH {
            return (0, 0);
        }
        let Ok(entries) = fs::read_dir(dir) else { return (0, 0) };

        let mut total_files = 0u32;
        let mut total_size = 0u64;
        let mut direct = 0u32;

        for entry in entries.flatten() {
            if self.cancelled() {
                return (0, 0);
            }
            if self.file_count >= MAX_FILES || self.dir_count >= MAX_DIRS {
                self.truncated = true;
                break;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();

            if ft.is_dir() {
                let lower = name.to_lowercase();
                if ANY_SKIP.contains(&lower.as_str()) || (depth == 0 && ROOT_SKIP.contains(&lower.as_str())) {
                    continue;
                }
                if let Ok(md) = entry.metadata() {
                    if hidden_or_system(&md) {
                        continue;
                    }
                }
                let path = entry.path();
                let (f, s) = self.walk(&path, depth + 1);
                total_files += f;
                total_size += s;
                if f == 0 {
                    self.empty_dirs += 1;
                }
            } else if ft.is_file() {
                let Ok(md) = entry.metadata() else { continue };
                if hidden_or_system(&md) {
                    continue;
                }
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                let size = md.len();
                let mut h = DefaultHasher::new();
                name.to_lowercase().hash(&mut h);
                size.hash(&mut h);
                // zero-byte files are not interesting duplicates
                self.hashes.push(if size == 0 { h.finish() ^ self.file_count as u64 } else { h.finish() });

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

        if depth > 0 && total_files > 0 {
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
        (total_files, total_size)
    }
}
