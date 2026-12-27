use std::{fs::read_dir, io, path::PathBuf, sync::atomic::{AtomicBool, Ordering}, time::UNIX_EPOCH};

use sysinfo::{DiskKind, Disks};

use super::TransferService::{browse_allowed, local_path, source_entry_allowed};

use crate::models::{
    category::Category,
    directory::Directory,
    drive::{Drive, DriveType},
    file::File,
};

pub struct ListStorageDetailService;

impl ListStorageDetailService {
    pub fn GetDrives(&self) -> Vec<Drive> {
        let disks = Disks::new_with_refreshed_list();
        let mut drives: Vec<Drive> = Vec::new();

        for disk in disks.list() {
            if disk.total_space() == 0 {
                continue;
            }
            let Some(mount) = local_path(disk.mount_point()) else { continue };
            if !mount.is_dir() || drives.iter().any(|d| d.mount == mount) {
                continue;
            }
            drives.push(Drive {
                drive_type: match disk.kind() {
                    DiskKind::SSD => DriveType::SSD,
                    DiskKind::HDD => DriveType::HDD,
                    _ => DriveType::Unknown,
                },
                letter: mount.to_str().and_then(|s| s.chars().next()).unwrap_or('?'),
                mount,
                size: disk.total_space(),
                available_space: disk.available_space(),
            });
        }
        drives.sort_by(|a, b| a.mount.cmp(&b.mount));
        drives
    }

    /// Immediate eligible sub-folders.
    pub fn GetDirectories(&self, path: PathBuf) -> Vec<Directory> {
        self.List(path).0
    }

    /// Immediate files.
    pub fn GetFile(&self, path: PathBuf) -> Vec<File> {
        self.List(path).1
    }

    /// Both lists with a single directory read, sorted A-Z.
    pub fn List(&self, path: PathBuf) -> (Vec<Directory>, Vec<File>) {
        self.list_cancellable(path, &AtomicBool::new(false)).unwrap_or_default()
    }

    /// Worker-side listing; no partial or stale results are published on cancellation.
    pub fn list_cancellable(&self, path: PathBuf, cancel: &AtomicBool) -> io::Result<(Vec<Directory>, Vec<File>)> {
        if !browse_allowed(&path) { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Folder is unavailable or protected")); }
        let entries = read_dir(&path)?;
        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) { return Err(io::Error::new(io::ErrorKind::Interrupted, "Listing cancelled")); }
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if !source_entry_allowed(&p, &meta) { continue; }
            let name = entry.file_name().to_string_lossy().to_string();
            if meta.is_dir() {
                dirs.push(Directory { name, path: p, depth: 0, total_files: 0, direct_files: 0, size: 0 });
            } else if meta.is_file() {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                files.push(File {
                    name,
                    size: meta.len(),
                    modified: meta.modified().ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                    category: Category::from_ext(&ext),
                    extension: ext,
                    path: p,
                    dup: false,
                });
            }
        }
        if cancel.load(Ordering::Relaxed) { return Err(io::Error::new(io::ErrorKind::Interrupted, "Listing cancelled")); }
        dirs.sort_by_cached_key(|d| d.name.to_lowercase());
        files.sort_by_cached_key(|f| f.name.to_lowercase());
        Ok((dirs, files))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, sync::{atomic::AtomicU32, mpsc, Arc}};
    use crate::services::ScanService::{ScanMsg, StartScan};

    #[test]
    fn protected_and_linked_sources_are_omitted_from_explore_and_scan() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-visible-sources-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let safe = root.join("safe.txt");
        let private = root.join(".ssh");
        fs::create_dir(&private).unwrap();
        fs::write(&safe, "supported").unwrap();
        fs::write(private.join("private.txt"), "blocked").unwrap();
        symlink(&safe, root.join("linked.txt")).unwrap();

        let (folders, files) = ListStorageDetailService.List(root.clone());
        assert!(folders.is_empty());
        assert_eq!(files.iter().map(|file| file.path.as_path()).collect::<Vec<_>>(), vec![safe.as_path()]);
        let (tx, rx) = mpsc::sync_channel(crate::services::ScanService::SCAN_QUEUE_CAPACITY);
        StartScan(root.clone(), 1, Arc::new(AtomicU32::new(1)), tx).unwrap();
        let mut scanned = Vec::new();
        for message in rx {
            if let ScanMsg::Files { batch, .. } = message { scanned.extend(batch.into_iter().map(|file| file.path)); }
        }
        fs::remove_dir_all(root).unwrap();
        assert_eq!(scanned, vec![safe]);
    }
}
