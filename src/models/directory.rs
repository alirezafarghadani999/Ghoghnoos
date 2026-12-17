use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Directory {
    pub name: String,
    pub path: PathBuf,
    /// 1 = direct child of the drive root.
    pub depth: u16,
    /// Files anywhere below this folder (0 for lightweight explorer entries).
    pub total_files: u32,
    pub direct_files: u32,
    pub size: u64,
}
