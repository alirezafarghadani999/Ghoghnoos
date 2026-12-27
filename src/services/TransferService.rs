use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode { Copy, Move }

#[derive(Clone)]
pub struct Request {
    pub id: u32,
    pub source: Option<PathBuf>,
    pub destination: PathBuf,
    pub is_dir: bool,
    pub conflict: bool,
}

pub struct Checked {
    pub request: Request,
    pub bytes: u64,
    pub issue: Option<String>,
    pub locked: bool,
}

pub struct Report {
    pub request: Request,
    pub result: String,
    pub done: bool,
}

#[derive(Clone)]
pub struct Policy {
    pub drive: PathBuf,
    pub output: PathBuf,
}

const PERSONAL: &[&str] = &["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"];
const LOCK: &str = "Locked: system or protected path";
const RECOVERY: &str = "Ghoghnoos recovery ";
const RECOVERY_LOWER: &str = "ghoghnoos recovery ";
const STAGING: &str = ".ghoghnoos-stage-";
const SNAPSHOT: &str = ".ghoghnoos-snapshot-";
pub mod snapshot;

fn denied(message: &str) -> io::Error { io::Error::new(io::ErrorKind::PermissionDenied, message) }

fn components(path: &Path) -> Vec<String> {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
        _ => None,
    }).collect()
}

#[cfg(windows)]
fn letter(path: &Path) -> Option<char> {
    use std::path::Prefix;
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(char::from(letter).to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(windows)]
fn system_drive(path: &Path) -> bool {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, sync::OnceLock};
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32; }
    static SYSTEM: OnceLock<Option<char>> = OnceLock::new();
    let actual = SYSTEM.get_or_init(|| {
        let mut path = vec![0u16; 32768];
        let length = unsafe { GetWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
        if length == 0 || length >= path.len() { return None; }
        letter(Path::new(&OsString::from_wide(&path[..length])))
    });
    letter(path).is_some_and(|drive| drive == actual.unwrap_or('C'))
}

#[cfg(windows)]
#[repr(C)]
struct KnownFolder { a: u32, b: u16, c: u16, d: [u8; 8] }

#[cfg(windows)]
fn known_folder(id: KnownFolder) -> Option<PathBuf> {
    use std::{ffi::{c_void, OsString}, os::windows::ffi::OsStringExt};
    #[link(name = "shell32")]
    unsafe extern "system" { fn SHGetKnownFolderPath(id: *const KnownFolder, flags: u32, token: *mut c_void, path: *mut *mut u16) -> i32; }
    #[link(name = "ole32")]
    unsafe extern "system" { fn CoTaskMemFree(pointer: *mut c_void); }
    let mut pointer: *mut u16 = std::ptr::null_mut();
    // Use the current Windows token. Ask for the path without creating the folder.
    let result = unsafe { SHGetKnownFolderPath(&id, 0x4000, std::ptr::null_mut(), &mut pointer) };
    if pointer.is_null() { return None; }
    let path = if result >= 0 {
        let mut size = 0;
        while size < 32768 && unsafe { *pointer.add(size) } != 0 { size += 1; }
        (size < 32768).then(|| PathBuf::from(OsString::from_wide(unsafe { std::slice::from_raw_parts(pointer, size) })))
            .and_then(|path| local_path(&path))
    } else { None };
    unsafe { CoTaskMemFree(pointer.cast()); }
    path
}

#[cfg(windows)]
fn user_profile() -> Option<&'static Path> {
    static PROFILE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PROFILE.get_or_init(|| known_folder(KnownFolder { a: 0x5E6C858F, b: 0x0E22, c: 0x4760, d: [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73] })
        .filter(|profile| {
            let parts = components(profile);
            parts.len() == 2 && parts[0] == "users" && !["public", "default", "default user", "all users"].contains(&parts[1].as_str())
        })).as_deref()
}

#[cfg(windows)]
fn configured_personal_roots() -> &'static [(String, PathBuf, Vec<String>)] {
    static ROOTS: std::sync::OnceLock<Vec<(String, PathBuf, Vec<String>)>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        let Some(profile) = user_profile() else { return Vec::new() };
        let owner = components(profile);
        let known = [
            KnownFolder { a: 0xB4BFCC3A, b: 0xDB2C, c: 0x424C, d: [0xB0,0x29,0x7F,0xE9,0x9A,0x87,0xC6,0x41] },
            KnownFolder { a: 0xFDD39AD0, b: 0x238F, c: 0x46AF, d: [0xAD,0xB4,0x6C,0x85,0x48,0x03,0x69,0xC7] },
            KnownFolder { a: 0x374DE290, b: 0x123F, c: 0x4565, d: [0x91,0x64,0x39,0xC4,0x92,0x5E,0x46,0x7B] },
            KnownFolder { a: 0x33E28130, b: 0x4E1E, c: 0x4676, d: [0x83,0x5A,0x98,0x39,0x5C,0x3B,0xC3,0xBB] },
            KnownFolder { a: 0x4BD8D571, b: 0x6D19, c: 0x48D3, d: [0xBE,0x97,0x42,0x22,0x20,0x08,0x0E,0x43] },
            KnownFolder { a: 0x18989B1D, b: 0x99B5, c: 0x455B, d: [0x84,0x1C,0xAB,0x7C,0x74,0xE4,0xDD,0xFC] },
        ];
        let mut roots = Vec::new();
        for (label, id) in PERSONAL.iter().zip(known) {
            let fallback = profile.join(label);
            for path in [known_folder(id), Some(fallback)].into_iter().flatten() {
                let parts = components(&path);
                if letter(&path) != letter(profile) || parts.len() <= owner.len() || !parts.starts_with(&owner)
                    || windows_locked_parts(&parts, true, true) || ensure_ancestors(&path, false).is_err()
                    || !path.is_dir() || roots.iter().any(|(_, _, old)| old == &parts) { continue; }
                roots.push((label.to_string(), path, parts));
            }
        }
        roots
    })
}

#[cfg(windows)]
fn personal_root(path: &Path) -> Option<&'static Path> {
    let parts = components(path);
    personal_root_from_parts(path, &parts)
}

#[cfg(windows)]
fn personal_root_from_parts(path: &Path, parts: &[String]) -> Option<&'static Path> {
    let drive = letter(path);
    configured_personal_roots().iter()
        .filter(|(_, root, normalized)| letter(root) == drive && parts.starts_with(normalized))
        .max_by_key(|(_, _, normalized)| normalized.len())
        .map(|(_, root, _)| root.as_path())
}

pub fn personal_shortcuts(drive: &Path) -> Option<Vec<(String, PathBuf)>> {
    #[cfg(windows)]
    if system_drive(drive) {
        let mut shortcuts = configured_personal_roots().iter().filter(|(_, path, _)| letter(path) == letter(drive))
            .map(|(label, path, _)| (label.clone(), path.clone())).collect::<Vec<_>>();
        let labels: Vec<_> = shortcuts.iter().map(|(label, _)| label.clone()).collect();
        for (label, path) in &mut shortcuts {
            if labels.iter().filter(|other| *other == label).count() > 1 {
                let short = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
                *label = format!("{label} · {short}");
            }
        }
        return Some(shortcuts);
    }
    None
}

pub fn is_personal_anchor(path: &Path) -> bool {
    #[cfg(windows)]
    if system_drive(path) { return personal_root(path).is_some_and(|root| components(root) == components(path)); }
    false
}

pub fn windows_name_allowed(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved_port = ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(prefix)
        .is_some_and(|suffix| matches!(suffix, "0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")));
    !name.is_empty() && !name.ends_with([' ', '.']) && !name.starts_with(' ')
        && !name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") && !reserved_port
}

fn safe_lexical(path: &Path) -> bool {
    if !path.is_absolute() { return false; }
    #[cfg(windows)]
    {
        if letter(path).is_none() {
            return false;
        }
    }
    path.components().all(|part| match part {
        Component::ParentDir | Component::CurDir => false,
        Component::Normal(name) => name.to_str().is_some_and(windows_name_allowed),
        _ => true,
    })
}

/// Converts local Win32 and extended-length drive paths to a common representation.
pub fn local_path(path: &Path) -> Option<PathBuf> {
    if !safe_lexical(path) { return None; }
    #[cfg(windows)]
    {
        let drive = letter(path)?;
        let mut local = PathBuf::from(format!("{drive}:\\"));
        local.extend(path.components().filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        }));
        Some(local)
    }
    #[cfg(not(windows))]
    Some(path.to_path_buf())
}

fn windows_locked_parts(parts: &[String], system: bool, inside_personal: bool) -> bool {
    let system_roots = ["windows", "windows.old", "program files", "program files (x86)", "programdata", "boot", "recovery",
        "system volume information", "$recycle.bin", "documents and settings", "windowsapps", "wpsystem", "config.msi",
        "perflogs", "msocache", "$windows.~bt", "$windows.~ws", "$winreagent", "drivers", "efi",
        "bootmgr", "bootmgr.efi", "bootnxt", "boot.ini", "ntldr", "ntdetect.com", "pagefile.sys", "hiberfil.sys", "swapfile.sys",
        "dumpstack.log", "dumpstack.log.tmp", "memory.dmp"];
    if parts.first().is_some_and(|part| system_roots.contains(&part.as_str())) { return true; }
    if !system { return false; }
    // Only the current user's verified personal roots may be entered under Users.
    // Other ordinary top-level folders/files are eligible, regardless of extension.
    if parts.first().is_some_and(|part| part == "users") && !inside_personal { return true; }
    if parts.iter().any(|part| part.starts_with('.') || ["appdata", "desktop.ini", "thumbs.db"].contains(&part.as_str())) { return true; }
    parts.len() == 1 && parts[0].ends_with(".sys")
}

fn reserved(path: &Path) -> bool {
    reserved_with_parts(path, &components(path))
}

fn reserved_with_parts(path: &Path, parts: &[String]) -> bool {
    if parts.iter().any(|part| part.starts_with(STAGING) || part.starts_with(RECOVERY_LOWER) || part.starts_with(SNAPSHOT)) {
        return true;
    }
    #[cfg(windows)]
    if windows_locked_parts(parts, system_drive(path), personal_root_from_parts(path, parts).is_some()) { return true; }
    #[cfg(not(windows))]
    {
        if parts.first().is_some_and(|part| ["etc", "usr", "opt", "bin", "sbin", "lib", "lib64", "boot", "dev", "proc", "sys", "run", "var", "root"].contains(&part.as_str())) {
            return true;
        }
        if parts.iter().any(|part| [".ssh", ".gnupg", ".config", ".git", ".local"].contains(&part.as_str())) {
            return true;
        }
    }
    false
}

fn traversal_blocked(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_OR_OFFLINE: u32 = 0x400 | 0x1000;
        if meta.file_attributes() & REPARSE_OR_OFFLINE != 0 { return true; }
    }
    false
}

fn protected_metadata(meta: &Metadata) -> bool {
    if traversal_blocked(meta) { return true; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x4 != 0 { return true; }
    }
    false
}

pub fn source_entry_allowed(path: &Path, meta: &Metadata) -> bool {
    if !plan_source_allowed(path) || protected_metadata(meta) || !(meta.is_dir() || meta.is_file()) { return false; }
    #[cfg(windows)]
    if system_drive(path) {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x2 != 0 { return false; }
    }
    true
}

pub fn browse_allowed(path: &Path) -> bool {
    safe_lexical(path) && (!reserved(path) || path.parent().is_none())
        && ensure_ancestors(path, false).is_ok()
}

fn ensure_ancestors(path: &Path, allow_missing: bool) -> io::Result<()> {
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    for ancestor in ancestors {
        if !ancestor.is_absolute() { continue; }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if traversal_blocked(&meta) => return Err(denied("Locked: link, junction or offline entry")),
            Ok(meta) if ancestor != path && !meta.is_dir() => return Err(denied("Destination parent is not a folder")),
            Ok(_) => {},
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn pin_parents(path: &Path) -> io::Result<Vec<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut ancestors: Vec<_> = path.ancestors().skip(1).filter(|ancestor| ancestor.is_absolute()).collect();
    ancestors.reverse();
    ancestors.into_iter().map(|directory| {
        // Hold every parent without delete sharing, and open the reparse point itself if present.
        let handle = OpenOptions::new().access_mode(0).share_mode(0x1 | 0x2)
            .custom_flags(0x02000000 | 0x00200000).open(directory)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || traversal_blocked(&metadata) { return Err(denied(LOCK)); }
        Ok(handle)
    }).collect()
}

#[cfg(not(windows))]
fn pin_parents(_: &Path) -> io::Result<Vec<File>> { Ok(Vec::new()) }

fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || protected_metadata(&metadata) { return Err(denied(LOCK)); }
    Ok(file)
}

fn path_key(path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    if cfg!(windows) { key.to_lowercase() } else { key }
}

pub fn within_output(path: &Path, root: &Path) -> bool {
    if path.starts_with(root) { return true; }
    #[cfg(windows)]
    if let (Some(parent), Some(name)) = (root.parent(), root.file_name()) {
        // Scan entries share the selected root's spelling; only the output folder name may differ in case.
        if let Ok(relative) = path.strip_prefix(parent) {
            return relative.components().next().is_some_and(|part| part.as_os_str().to_string_lossy().eq_ignore_ascii_case(&name.to_string_lossy()));
        }
    }
    false
}

pub fn output_root(drive: &Path) -> Option<PathBuf> {
    if !safe_lexical(drive) { return None; }
    #[cfg(windows)]
    if system_drive(drive) {
        let home = user_profile()?;
        let local = home.join("Documents");
        let docs = configured_personal_roots().iter().find(|(label, candidate, _)| label == "Documents" && candidate == &local)
            .or_else(|| configured_personal_roots().iter().find(|(label, candidate, _)| label == "Documents" && letter(candidate) == letter(drive)))?;
        if letter(&docs.1) != letter(drive) || ensure_ancestors(&docs.1, false).is_err() { return None; }
        return Some(docs.1.clone());
    }
    #[cfg(not(windows))]
    if drive == Path::new("/") {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        if !safe_lexical(&home) || reserved(&home) || ensure_ancestors(&home, false).is_err() { return None; }
        return Some(home);
    }
    if reserved(drive) || !drive.is_dir() || ensure_ancestors(drive, false).is_err() { return None; }
    Some(drive.to_path_buf())
}

impl Policy {
    pub fn for_drive(drive: PathBuf) -> Option<Self> {
        let output = output_root(&drive)?;
        Some(Self { drive, output })
    }

    pub fn for_folder(drive: PathBuf, folder: PathBuf) -> Option<Self> {
        if !folder.starts_with(&drive) || !folder.is_dir() || !browse_allowed(&folder) || reserved(&folder) { return None; }
        let output = folder;
        if !safe_lexical(&output) || reserved(&output) || ensure_ancestors(&output, false).is_err() { return None; }
        Some(Self { drive, output })
    }

    fn destination(&self, path: &Path) -> io::Result<()> {
        if !safe_lexical(path) || reserved(path) || path == self.output || !path.starts_with(&self.output) {
            return Err(denied(LOCK));
        }
        ensure_ancestors(&self.output, false)?;
        if !self.output.is_dir() { return Err(denied(LOCK)); }
        ensure_ancestors(path, true)
    }
}

pub fn plan_source_allowed(path: &Path) -> bool {
    if !safe_lexical(path) || path.parent().is_none() { return false; }
    let parts = components(path);
    if reserved_with_parts(path, &parts) { return false; }
    #[cfg(windows)]
    if system_drive(path) && configured_personal_roots().iter().any(|(_, root, normalized)| {
        letter(root) == letter(path) && normalized == &parts
    }) { return false; }
    true
}

#[cfg(windows)]
fn protect_nested_personal_ancestors(path: &Path) -> io::Result<()> {
    if !system_drive(path) { return Ok(()); }
    let root_parts = personal_root(path).map(components).unwrap_or_default();
    for ancestor in path.ancestors().skip(1) {
        if ancestor.parent().is_none() || components(ancestor) == root_parts { break; }
        if protected_metadata(&fs::symlink_metadata(ancestor)?) {
            return Err(denied("Locked: protected folder inside a personal source"));
        }
    }
    Ok(())
}

pub fn inspect_source(path: &Path) -> io::Result<Metadata> {
    if !plan_source_allowed(path) { return Err(denied(LOCK)); }
    ensure_ancestors(path, false)?;
    #[cfg(windows)]
    protect_nested_personal_ancestors(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !source_entry_allowed(path, &meta) { return Err(denied("Locked: hidden, system, link or unsupported source")); }
    Ok(meta)
}

fn cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) { Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped")) } else { Ok(()) }
}

fn tree_size(path: &Path, cancel: &AtomicBool) -> io::Result<u64> {
    cancelled(cancel)?;
    let meta = inspect_source(path).map_err(|error| io::Error::new(error.kind(), format!("{} · {}", error, path.display())))?;
    if !meta.is_dir() {
        // Opening verifies actual read access, not just lexical eligibility.
        open_regular(path).map_err(|error| io::Error::new(error.kind(), format!("{} · {}", error, path.display())))?;
        return Ok(meta.len());
    }
    fs::read_dir(path)?.try_fold(0u64, |total, entry| {
        Ok(total.saturating_add(tree_size(&entry?.path(), cancel)?))
    })
}

#[cfg(windows)]
fn probe_move_access(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // DELETE access is checked without modifying the source. Share all access; an
    // existing incompatible handle or ACL is reported instead of guessing from extension.
    let _handle = OpenOptions::new().access_mode(0x00010000).share_mode(0x1 | 0x2 | 0x4)
        .custom_flags(0x02000000 | 0x00200000).open(path)
        .map_err(|error| denied(&format!("Locked: cannot move {} · {error}", path.display())))?;
    Ok(())
}
#[cfg(not(windows))]
fn probe_move_access(_: &Path) -> io::Result<()> { Ok(()) }

fn status(policy: &Policy, request: &Request, mode: Mode, cancel: &AtomicBool) -> io::Result<u64> {
    cancelled(cancel)?;
    policy.destination(&request.destination)?;
    if let Some(source) = &request.source {
        let meta = inspect_source(source)?;
        if meta.is_dir() != request.is_dir { return Err(denied("Source type changed")); }
        if request.conflict { return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Conflict inside the plan")); }
        // A file already at its intended location is a successful no-op, not an overwrite.
        if source == &request.destination { return Ok(0); }
        if mode == Mode::Move { probe_move_access(source)?; }

        let actual_source = fs::canonicalize(source)?;
        let mut existing = request.destination.as_path();
        while !existing.exists() { existing = existing.parent().ok_or_else(|| denied(LOCK))?; }
        let canonical_target = fs::canonicalize(existing)?;
        if canonical_target.starts_with(&actual_source) || request.destination.starts_with(source) {
            return Err(denied("Destination is inside the source"));
        }
        match fs::symlink_metadata(&request.destination) {
            Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Destination already exists")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        tree_size(source, cancel)
    } else {
        match fs::symlink_metadata(&request.destination) {
            Ok(meta) if meta.is_dir() => Ok(0),
            Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "Destination already exists as a file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }
}

pub fn check(policy: &Policy, requests: Vec<Request>, mode: Mode, cancel: &AtomicBool) -> Vec<Checked> {
    let mut sources = HashSet::new();
    let mut duplicate_sources = HashSet::new();
    for source in requests.iter().filter_map(|r| r.source.as_ref()) {
        let key = path_key(source);
        if !sources.insert(key.clone()) { duplicate_sources.insert(key); }
    }
    let moving_dirs: HashSet<_> = requests.iter().filter(|r| r.is_dir)
        .filter_map(|r| r.source.as_ref().filter(|src| *src != &r.destination))
        .map(|p| path_key(p)).collect();
    requests.into_iter().map(|request| {
        let inside_moving_folder = request.destination.ancestors().skip(1).any(|p| moving_dirs.contains(&path_key(p)));
        let result = if request.source.as_ref().is_some_and(|p| duplicate_sources.contains(&path_key(p))) {
            Err(denied("Locked: source appears more than once in the plan"))
        } else if request.source.as_ref().is_some_and(|path| path.ancestors().skip(1).any(|p| moving_dirs.contains(&path_key(p)))) {
            Err(denied("Locked: source is already included in another arranged folder"))
        } else if inside_moving_folder {
            Err(denied("Locked: destination is inside another arranged source folder"))
        } else { status(policy, &request, mode, cancel) };
        match result {
            Ok(bytes) => Checked { request, bytes, issue: None, locked: false },
            Err(error) => Checked { request, bytes: 0, locked: error.to_string().starts_with("Locked:"), issue: Some(error.to_string()) },
        }
    }).collect()
}

fn mount_info(path: &Path) -> Option<(PathBuf, u64)> {
    sysinfo::Disks::new_with_refreshed_list().list().iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| (disk.mount_point().to_path_buf(), disk.available_space()))
}

pub fn space(policy: &Policy, rows: &[Checked], mode: Mode) -> (u64, Option<u64>) {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mount = |path: &Path| disks.list().iter().filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len());
    let target = mount(&policy.output);
    let required = rows.iter().filter(|row| row.issue.is_none()).filter(|row| {
        mode == Mode::Copy || row.request.source.as_ref().is_some_and(|src| {
            match (mount(src), target) { (Some(a), Some(b)) => a.mount_point() != b.mount_point(), _ => true }
        })
    }).fold(0u64, |sum, row| sum.saturating_add(row.bytes));
    (required, target.map(|disk| disk.available_space()))
}

fn make_folders(policy: &Policy, path: &Path) -> io::Result<()> {
    make_folders_internal(policy, path, false)
}

fn make_folders_internal(policy: &Policy, path: &Path, track: bool) -> io::Result<()> {
    if path != policy.output { policy.destination(path)?; }
    // The chosen root must already exist. Never attempt to create a drive root or
    // recreate a removed scope after the user confirmed a plan.
    ensure_ancestors(&policy.output, false)?;
    let root_meta = fs::symlink_metadata(&policy.output)?;
    if !root_meta.is_dir() || traversal_blocked(&root_meta) { return Err(denied(LOCK)); }
    let relative = path.strip_prefix(&policy.output).map_err(|_| denied(LOCK))?;
    let mut current = policy.output.clone();
    for part in relative.iter() {
        current.push(part);
        ensure_ancestors(&current, true)?;
        let _parents = pin_parents(&current)?;
        match fs::create_dir(&current) {
            Ok(()) => {
                // Record only folders this transfer actually created, never pre-existing folders.
                if track { let _ = snapshot::record_directory(&current); }
            },
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&current)?;
                if protected_metadata(&meta) || !meta.is_dir() { return Err(denied(LOCK)); }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn copy_tree(source: &Path, target: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let mut buffer = vec![0; 128 * 1024];
    copy_tree_buffered(source, target, cancel, &mut buffer)
}

fn copy_tree_buffered(source: &Path, target: &Path, cancel: &AtomicBool, buffer: &mut [u8]) -> io::Result<()> {
    cancelled(cancel)?;
    let meta = inspect_source(source)?;
    if meta.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree_buffered(&entry.path(), &target.join(entry.file_name()), cancel, buffer)?;
        }
    } else {
        let _parents = pin_parents(source)?;
        let mut reader = open_regular(source)?;
        let mut writer = OpenOptions::new().write(true).create_new(true).open(target)?;
        loop {
            cancelled(cancel)?;
            let count = reader.read(buffer)?;
            if count == 0 { break; }
            writer.write_all(&buffer[..count])?;
        }
        if let Ok(date) = meta.modified() { writer.set_modified(date)?; }
        writer.sync_all()?;
    }
    Ok(())
}

pub fn byte_equal(first: &Path, second: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    let _first_parents = pin_parents(first)?;
    let _second_parents = pin_parents(second)?;
    let mut a = open_regular(first)?;
    let mut b = open_regular(second)?;
    let mut left = vec![0; 128 * 1024];
    let mut right = vec![0; 128 * 1024];
    fn block(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buffer.len() {
            let count = reader.read(&mut buffer[filled..])?;
            if count == 0 { break; }
            filled += count;
        }
        Ok(filled)
    }
    loop {
        cancelled(cancel)?;
        let len = block(&mut a, &mut left)?;
        if len != block(&mut b, &mut right)? || left[..len] != right[..len] { return Ok(false); }
        if len == 0 { return Ok(true); }
    }
}

fn verify_tree(source: &Path, target: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    cancelled(cancel)?;
    let meta = inspect_source(source)?;
    let backup = fs::symlink_metadata(target)?;
    if protected_metadata(&backup) || meta.is_dir() != backup.is_dir() { return Ok(false); }
    if !meta.is_dir() { return byte_equal(source, target, cancel); }
    let mut target_names: HashSet<_> = fs::read_dir(target)?.map(|entry| entry.map(|e| e.file_name())).collect::<io::Result<_>>()?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if !target_names.remove(&entry.file_name()) || !verify_tree(&entry.path(), &target.join(entry.file_name()), cancel)? {
            return Ok(false);
        }
    }
    Ok(target_names.is_empty())
}

#[cfg(windows)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" { fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32; }
    let wide = |path: &Path| {
        let local = local_path(path).unwrap_or_else(|| path.to_path_buf());
        let mut result: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        result.extend(local.as_os_str().encode_wide());
        result.push(0);
        result
    };
    let (a, b) = (wide(from), wide(to));
    // Zero flags forbid overwrite and cross-volume copy. The UTF-16 buffers are NUL-terminated.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } != 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::{c_char, c_int, c_uint, CString}, os::unix::ffi::OsStrExt};
    unsafe extern "C" { fn renameat2(oldfd: c_int, old: *const c_char, newfd: c_int, new: *const c_char, flags: c_uint) -> c_int; }
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // AT_FDCWD and RENAME_NOREPLACE. Both C strings stay alive during the call.
    if unsafe { renameat2(-100, a.as_ptr(), -100, b.as_ptr(), 1) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn rename_exclusive(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Safe publishing is unavailable on this platform"))
}

fn unique_name(prefix: &str) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{prefix}{}-{now}", std::process::id())
}

fn perform(policy: &Policy, request: &Request, mode: Mode, cancel: &AtomicBool) -> io::Result<String> {
    let bytes = status(policy, request, mode, cancel)?;
    let target = &request.destination;
    let Some(source) = &request.source else {
        make_folders_internal(policy, target, true)?;
        return Ok("Folder ready".to_string());
    };
    if source == target { return Ok("Already in place · no changes".into()); }
    let parent = target.parent().ok_or_else(|| denied(LOCK))?;
    make_folders_internal(policy, parent, true)?;
    let _target_parents = pin_parents(target)?;
    let _source_parents = pin_parents(source)?;
    if mode == Mode::Move {
        inspect_source(source)?;
        policy.destination(target)?;
        cancelled(cancel)?;
        match rename_exclusive(source, target) {
            Ok(()) => return Ok("Moved".into()),
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {},
            Err(error) => return Err(error),
        }
    }
    if bytes > 0 && mount_info(parent).is_some_and(|(_, available)| bytes > available) {
        return Err(io::Error::other("Not enough destination space"));
    }
    let staging = parent.join(unique_name(STAGING));
    fs::create_dir(&staging)?;
    let staged = staging.join("data");
    let result = (|| {
        copy_tree(source, &staged, cancel)?;
        if !verify_tree(source, &staged, cancel)? { return Err(io::Error::other("Source changed during copy")); }
        policy.destination(target)?;
        cancelled(cancel)?;
        rename_exclusive(&staged, target)?;
        if mode == Mode::Copy { return Ok("Copied and verified".into()); }
        let recovery_dir = source.with_file_name(unique_name(RECOVERY));
        let recovery = recovery_dir.join(source.file_name().ok_or_else(|| denied(LOCK))?);
        let recovery_result = inspect_source(source).and_then(|_| {
            if !verify_tree(source, target, cancel)? { return Err(io::Error::other("source changed")); }
            inspect_source(source)?;
            fs::create_dir(&recovery_dir)?;
            if let Err(error) = rename_exclusive(source, &recovery) {
                let _ = fs::remove_dir(&recovery_dir);
                return Err(error);
            }
            Ok(())
        });
        match recovery_result {
            Ok(()) => Ok(format!("Moved · recovery copy: {}", recovery.display())),
            Err(error) => Err(io::Error::other(format!("Copy published; source kept: {error}"))),
        }
    })();
    if ensure_ancestors(&staging, false).is_ok() { let _ = fs::remove_dir_all(staging); }
    result
}

pub fn run(policy: &Policy, rows: Vec<Checked>, mode: Mode, cancel: &AtomicBool, mut progress: impl FnMut(Report)) {
    for row in rows {
        if cancel.load(Ordering::Relaxed) { break; }
        let request = row.request;
        let result = match row.issue {
            Some(issue) => Err(io::Error::other(issue)),
            None => perform(policy, &request, mode, cancel),
        };
        let done = result.is_ok();
        let mut result = result.unwrap_or_else(|error| error.to_string());
        let same_volume_move = done && mode == Mode::Move && result == "Moved";
        if done && request.is_dir && request.source.as_ref().is_some_and(|source| source != &request.destination) {
            if snapshot::record_directory(&request.destination).is_err() { result.push_str(" · folder history unavailable"); }
        }
        if same_volume_move {
            if let Some(source) = &request.source {
                if snapshot::record_move(source, &request.destination, request.is_dir).is_err() {
                    result.push_str(" · restore history unavailable");
                }
            }
        }
        progress(Report { request, result, done });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_windows_paths_and_names_are_rejected() {
        let parts = |path: &str| path.split('/').map(str::to_string).collect::<Vec<_>>();
        assert!(windows_locked_parts(&parts("windows/system32/calc.exe"), true, false));
        assert!(windows_locked_parts(&parts("program files/app/data.txt"), false, false));
        assert!(windows_locked_parts(&parts("users/another/documents/report.pdf"), true, false));
        assert!(!windows_locked_parts(&parts("users/current/documents/update.exe"), true, true));
        assert!(!windows_locked_parts(&parts("myphotos/album"), true, false));
        assert!(!windows_locked_parts(&parts("installers/setup.exe"), true, false));
        assert!(windows_locked_parts(&parts("pagefile.sys"), true, false));
        assert!(windows_locked_parts(&parts("users/current/documents/.config/a.txt"), true, true));
        assert!(!windows_locked_parts(&parts("users/current/downloads/report.pdf"), true, true));
        assert!(!windows_name_allowed("report.txt:stream"));
        assert!(!windows_name_allowed("COM¹.txt"));
        assert!(!windows_name_allowed("folder. "));
        assert!(windows_name_allowed("report.pdf"));
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use std::os::unix::fs::symlink;

        struct Fixture(PathBuf);
        impl Fixture {
            fn new() -> Self {
                let root = std::env::temp_dir().join(unique_name("ghoghnoos-test-"));
                fs::create_dir(&root).unwrap();
                Fixture(root)
            }
            fn policy(&self) -> Policy { Policy::for_drive(self.0.clone()).unwrap() }
            fn file(&self, name: &str, data: &[u8]) -> PathBuf {
                let path = self.0.join(name);
                fs::write(&path, data).unwrap();
                path
            }
        }
        impl Drop for Fixture {
            fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
        }
        fn request(source: PathBuf, destination: PathBuf, is_dir: bool) -> Request {
            Request { id: 1, source: Some(source), destination, is_dir, conflict: false }
        }
        fn execute(policy: &Policy, rows: Vec<Checked>, mode: Mode, cancel: &AtomicBool) -> Vec<Report> {
            let mut reports = Vec::new();
            run(policy, rows, mode, cancel, |event| reports.push(event));
            reports
        }

        #[test]
        fn folder_policy_cannot_write_outside_its_output() {
            let fixture = Fixture::new();
            let folder = fixture.0.join("chosen");
            fs::create_dir(&folder).unwrap();
            let policy = Policy::for_folder(fixture.0.clone(), folder.clone()).unwrap();
            assert_eq!(policy.output, folder);
            assert!(policy.destination(&policy.output.join("a.txt")).is_ok());
            assert!(policy.destination(&fixture.0.join("outside.txt")).is_err());
            assert!(policy.destination(&folder.join("outside.txt")).is_ok());
            assert!(policy.destination(&folder).is_err());
        }

        #[test]
        fn direct_scope_moves_and_same_path_are_safe() {
            let fixture = Fixture::new();
            let chosen = fixture.0.join("chosen");
            fs::create_dir(&chosen).unwrap();
            let source = chosen.join("a.txt");
            fs::write(&source, b"hello").unwrap();
            let policy = Policy::for_folder(fixture.0.clone(), chosen.clone()).unwrap();
            let stop = AtomicBool::new(false);
            let same = check(&policy, vec![request(source.clone(), source.clone(), false)], Mode::Move, &stop);
            assert!(same[0].issue.is_none());
            assert_eq!(same[0].bytes, 0);
            assert!(execute(&policy, same, Mode::Move, &stop)[0].done);
            assert!(source.exists());
            let dest = chosen.join("Documents/a.txt");
            let rows = check(&policy, vec![request(source.clone(), dest.clone(), false)], Mode::Move, &stop);
            assert!(execute(&policy, rows, Mode::Move, &stop)[0].done);
            assert_eq!(fs::read(dest).unwrap(), b"hello");
            assert!(!chosen.join("Ghoghnoos").exists());
        }

        #[test]
        fn destinations_inside_another_moving_folder_are_blocked() {
            let fixture = Fixture::new();
            let source_dir = fixture.0.join("source-dir");
            fs::create_dir(&source_dir).unwrap();
            let file = fixture.file("file.txt", b"safe");
            let policy = fixture.policy();
            let stop = AtomicBool::new(false);
            let rows = check(&policy, vec![
                request(source_dir.clone(), fixture.0.join("renamed"), true),
                request(file.clone(), source_dir.join("new.txt"), false),
            ], Mode::Move, &stop);
            assert!(rows[0].issue.is_none());
            assert!(rows[1].locked);
            assert!(file.exists());
        }

        #[test]
        fn copy_and_same_volume_move_never_overwrite_an_existing_file() {
            let fixture = Fixture::new();
            let policy = fixture.policy();
            let stop = AtomicBool::new(false);
            let source = fixture.file("source.txt", b"verified contents");
            let target = policy.output.join("folder").join("copy.txt");
            let rows = check(&policy, vec![request(source.clone(), target.clone(), false)], Mode::Copy, &stop);
            assert!(rows[0].issue.is_none());
            let reports = execute(&policy, rows, Mode::Copy, &stop);
            assert!(reports[0].done, "{}", reports[0].result);
            assert_eq!(fs::read(&target).unwrap(), b"verified contents");
            assert!(source.exists());

            let next = policy.output.join("moved.txt");
            let rows = check(&policy, vec![request(source.clone(), next.clone(), false)], Mode::Copy, &stop);
            fs::write(&next, b"other owner's data").unwrap();
            assert!(!execute(&policy, rows, Mode::Move, &stop)[0].done);
            assert_eq!(fs::read(&next).unwrap(), b"other owner's data");
            assert!(source.exists());
            let fresh = policy.output.join("fresh.txt");
            let rows = check(&policy, vec![request(source.clone(), fresh.clone(), false)], Mode::Copy, &stop);
            assert!(execute(&policy, rows, Mode::Move, &stop)[0].done);
            assert!(!source.exists());
            assert_eq!(fs::read(&fresh).unwrap(), b"verified contents");
        }

        #[test]
        fn directory_with_link_is_locked_and_does_not_create_destination() {
            let fixture = Fixture::new();
            let policy = fixture.policy();
            let outside = fixture.file("outside.txt", b"untouched");
            let source = fixture.0.join("source");
            fs::create_dir(&source).unwrap();
            symlink(&outside, source.join("linked.txt")).unwrap();
            let destination = policy.output.join("sorted");
            let stop = AtomicBool::new(false);
            let rows = check(&policy, vec![request(source.clone(), destination.clone(), true)], Mode::Move, &stop);
            assert!(rows[0].locked);
            assert!(!execute(&policy, rows, Mode::Move, &stop)[0].done);
            assert!(!destination.exists());
            assert!(source.exists());
            assert_eq!(fs::read(&outside).unwrap(), b"untouched");
        }

        #[test]
        fn changed_destination_and_cancellation_are_rechecked() {
            let fixture = Fixture::new();
            let policy = fixture.policy();
            let source = fixture.file("source.txt", b"input");
            let outside = fixture.0.join("outside");
            fs::create_dir(&outside).unwrap();
            let stop = AtomicBool::new(false);
            let target = policy.output.join("sub").join("new.txt");
            let rows = check(&policy, vec![request(source.clone(), target.clone(), false)], Mode::Copy, &stop);
            symlink(&outside, policy.output.join("sub")).unwrap();
            assert!(!execute(&policy, rows, Mode::Copy, &stop)[0].done);
            assert!(!outside.join("new.txt").exists());
            fs::remove_file(policy.output.join("sub")).unwrap();
            let rows = check(&policy, vec![request(source.clone(), target.clone(), false)], Mode::Copy, &stop);
            stop.store(true, Ordering::Relaxed);
            assert!(execute(&policy, rows, Mode::Move, &stop).is_empty());
            assert!(source.exists());
            assert!(!target.exists());
        }
    }
}

#[cfg(all(test, windows))]
mod windows_paths {
    use super::*;

    #[test]
    fn extended_local_drive_paths_are_supported() {
        assert_eq!(local_path(Path::new(r"\\?\d:\Downloads\Report.pdf")), Some(PathBuf::from(r"D:\Downloads\Report.pdf")));
        assert!(local_path(Path::new(r"\\server\share\Report.pdf")).is_none());
        assert!(local_path(Path::new(r"D:\Downloads\file.txt:stream")).is_none());
    }
}
