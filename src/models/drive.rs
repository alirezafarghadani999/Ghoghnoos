use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveType {
    SSD,
    HDD,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub drive_type: DriveType,
    pub letter: char,
    pub mount: PathBuf,
    /// bytes
    pub size: u64,
    /// bytes
    pub available_space: u64,
}

impl Drive {
    pub fn used(&self) -> u64 {
        self.size.saturating_sub(self.available_space)
    }

    /// "C:/" on Windows, the mount point elsewhere.
    pub fn title(&self) -> String {
        let m = self.mount.to_string_lossy();
        let mut chars = m.chars();
        match (chars.next(), chars.next()) {
            (Some(l), Some(':')) => format!("{}:/", l.to_ascii_uppercase()),
            _ => m.to_string(),
        }
    }
}
