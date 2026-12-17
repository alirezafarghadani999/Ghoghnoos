use std::{fs::read_dir, path::PathBuf, time::UNIX_EPOCH};

use sysinfo::{DiskKind, Disks};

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
            let mount = disk.mount_point().to_path_buf();
            if drives.iter().any(|d| d.mount == mount) {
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

    /// Immediate sub-folders (explorer: nothing is hidden here).
    pub fn GetDirectories(&self, path: PathBuf) -> Vec<Directory> {
        self.List(path).0
    }

    /// Immediate files.
    pub fn GetFile(&self, path: PathBuf) -> Vec<File> {
        self.List(path).1
    }

    /// Both lists with a single directory read, sorted A-Z.
    pub fn List(&self, path: PathBuf) -> (Vec<Directory>, Vec<File>) {
        let Ok(entries) = read_dir(&path) else {
            return (Vec::new(), Vec::new());
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().to_string();
            let p = entry.path();
            if ft.is_dir() {
                dirs.push(Directory { name, path: p, depth: 0, total_files: 0, direct_files: 0, size: 0 });
            } else if ft.is_file() {
                let md = entry.metadata().ok();
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                files.push(File {
                    name,
                    size: md.as_ref().map(|m| m.len()).unwrap_or(0),
                    modified: md
                        .and_then(|m| m.modified().ok())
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
        dirs.sort_by_key(|d| d.name.to_lowercase());
        files.sort_by_key(|f| f.name.to_lowercase());
        (dirs, files)
    }
}
