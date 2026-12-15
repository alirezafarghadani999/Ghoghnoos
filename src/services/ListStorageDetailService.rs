use std::{fs::{ read_dir}, path::PathBuf};

use crate::models::{self, directory::Directory, drive::{self, Drive}, file::File};
use sysinfo::Disks;

pub struct ListStorageDetailService;

impl ListStorageDetailService{

    pub fn GetDrives(&self) -> Vec<Drive> {
        
        let Ok(disks) = Disks::new_with_refreshed_list() else {
            return Vec::new();
        };

        let mut drives: Vec<Drive> = Vec::new();

        for disk in &disks {

            drives.push(drive::Drive { 
                drive_type: match disk.kind() {
                    sysinfo::DiskKind::SSD => drive::DriveType::SSD,
                    sysinfo::DiskKind::HDD => drive::DriveType::HDD,
                    _ => drive::DriveType::Unknown,
                },
                letter: disk.mount_point().to_str().and_then(|ch| ch.chars().next()).unwrap_or('?'),
                size: (disk.total_space() / (1024 * 1024)) as u32,
                available_space: (disk.available_space() / (1024*1024)) as u32 
            });
        }
        drives
    }

    pub fn GetDirectories(&self, path: PathBuf) -> Vec<Directory>{
        let Ok(dirs) = read_dir(path) else {
            return Vec::new();
        };

        let mut directories: Vec<Directory> = Vec::new();

        for dir in dirs {
            let Ok(ok_dir) = dir else {
                continue;
            };
            if ok_dir.path().is_dir() {

                directories.push(
                    Directory { 
                        name: String::from(ok_dir.file_name().to_str().unwrap_or("?")),
                        path: ok_dir.path() }
                    );    
                }
            }

        directories

    }

    pub fn GetFile(&self, path: PathBuf) -> Vec<File> {
        let Ok(files) =read_dir(path) else {
            return Vec::new();
        };

        let mut vec_files: Vec<File> = Vec::new();

        for file in files {
            let Ok(ok_file) = file else {
                continue;
            };
            if ok_file.path().is_file() {

                vec_files.push(
                    File {
                        name: String::from(ok_file.file_name().to_str().unwrap_or("?")),
                        size: ok_file.metadata().map(|op| op.len() as u32).unwrap_or(0),
                        path: ok_file.path(),
                        extension: String::from( ok_file.path().extension().and_then(|f| f.to_str()).unwrap_or("?") )
                        }
                );    
            }
        }
        vec_files

    }

}
    