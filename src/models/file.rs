use std::path::PathBuf;

use super::category::Category;

#[derive(Clone, Debug)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub path: PathBuf,
    /// lower-case, no dot ("" when the file has none)
    pub extension: String,
    pub category: Category,
    /// seconds since unix epoch, 0 = unknown
    pub modified: u64,
    /// same name + size as another file on the drive
    pub dup: bool,
}
