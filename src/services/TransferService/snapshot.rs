//! Local layout-only and content-bearing restore points. Never overwrite user files.
use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, io::BufRead};

const MAX_ENTRIES: usize = 370_000;
const MANIFEST: &str = "snapshot.json";
const MAX_MANIFEST: u64 = 256 * 1024 * 1024;
const MAX_JOURNAL: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scope {
    pub roots: Vec<PathBuf>,
    pub recursive: bool,
}
impl Scope {
    fn root_for(&self, path: &Path, _is_dir: bool) -> Option<&Path> {
        self.roots.iter().filter(|root| {
            path != root.as_path() && path.starts_with(root) &&
                (self.recursive || path.parent() == Some(root.as_path()))
        }).max_by_key(|root| root.components().count()).map(PathBuf::as_path)
    }
    fn matches(&self, other: &Self) -> bool {
        let keys = |scope: &Self| scope.roots.iter().map(|root| path_key(root)).collect::<HashSet<_>>();
        self.recursive == other.recursive && keys(self) == keys(other)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Layout, #[default] Full }
impl Kind {
    pub fn label(self) -> &'static str { match self { Self::Layout => "Layout snapshot", Self::Full => "Full backup" } }
}

// Identity survives a same-volume rename. Metadata is not a content checksum.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity { volume: u64, file: u64, modified: (u64, u32), bytes: u64 }

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[repr(C)]
    struct Info { attributes: u32, creation: [u32; 2], access: [u32; 2], write: [u32; 2],
        volume: u32, size_high: u32, size_low: u32, links: u32, index_high: u32, index_low: u32 }
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetFileInformationByHandle(handle: *mut c_void, info: *mut Info) -> i32; }
    let mut info = std::mem::MaybeUninit::<Info>::uninit();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 { return Err(io::Error::last_os_error()); }
    let info = unsafe { info.assume_init() };
    let index = (u64::from(info.index_high) << 32) | u64::from(info.index_low);
    if index == 0 { return Err(io::Error::other("File identity unavailable")); }
    Ok((u64::from(info.volume), index))
}
#[cfg(unix)]
fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}
#[cfg(not(any(windows, unix)))]
fn file_identity(_: &File) -> io::Result<(u64, u64)> { Err(io::Error::other("File identity unavailable")) }

fn identity(path: &Path) -> io::Result<Identity> {
    let _parents = pin_parents(path)?;
    inspect_source(path)?;
    // Open for metadata only on Windows; never read file contents in layout mode.
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x80).share_mode(0x1 | 0x2 | 0x4).custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || protected_metadata(&meta) { return Err(denied(LOCK)); }
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    let (volume, index) = file_identity(&file)?;
    Ok(Identity { volume, file: index, modified: (modified.as_secs(), modified.subsec_nanos()), bytes: meta.len() })
}

// Directory identity deliberately excludes mtime: moving files in/out changes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DirectoryIdentity { volume: u64, file: u64, created: Option<(u64, u32)> }

fn directory_identity(path: &Path) -> io::Result<DirectoryIdentity> {
    let _parents = pin_parents(path)?;
    if !inspect_source(path)?.is_dir() { return Err(denied("Not a safe directory")); }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x80).share_mode(0x1 | 0x2 | 0x4).custom_flags(0x02000000 | 0x00200000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || protected_metadata(&meta) { return Err(denied(LOCK)); }
    let (volume, index) = file_identity(&file)?;
    let created = meta.created().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|time| (time.as_secs(), time.subsec_nanos()));
    Ok(DirectoryIdentity { volume, file: index, created })
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    original: PathBuf,
    is_dir: bool,
    slot: usize,
    bytes: u64,
    crc32: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_identity: Option<DirectoryIdentity>,
}
#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    #[serde(default)]
    kind: Kind,
    created_ms: u64,
    scope: Scope,
    entries: Vec<Entry>,
    failed: usize,
    partial_scan: bool,
}
pub struct Review {
    folder: PathBuf,
    manifest: Manifest,
}
impl Review {
    pub fn kind(&self) -> Kind { self.manifest.kind }
    pub fn matches_scope(&self, scope: &Scope) -> bool { self.manifest.scope.matches(scope) }
    pub fn path(&self) -> &Path { &self.folder }
    pub fn count(&self) -> usize { self.manifest.entries.len() }
    pub fn bytes(&self) -> u64 { self.manifest.entries.iter().fold(0u64, |sum, entry| sum.saturating_add(entry.bytes)) }
    pub fn incomplete(&self) -> bool { self.manifest.failed > 0 || self.manifest.partial_scan }
    pub fn folder_cleanup_available(&self) -> bool { self.manifest.version >= 3 && !self.incomplete() }
}
#[derive(Default)]
pub struct Summary {
    pub kind: Kind,
    pub folder: PathBuf,
    pub completed: usize,
    pub moved_back: usize,
    pub recreated_dirs: usize,
    pub removed_dirs: usize,
    pub kept_dirs: usize,
    pub skipped: usize,
    pub failed: usize,
    pub stopped: bool,
    pub notes: Vec<(PathBuf, String)>,
}
impl Summary {
    fn note(&mut self, path: &Path, message: String) {
        if self.notes.len() < 100 { self.notes.push((path.to_path_buf(), message)); }
    }
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64 }

#[derive(Debug, Serialize, Deserialize)]
struct MoveRecord { at: u64, from: PathBuf, to: PathBuf, is_dir: bool }
#[derive(Clone, Debug, Serialize, Deserialize)]
struct DirectoryRecord { at: u64, path: PathBuf, identity: DirectoryIdentity }
fn directory_journal_path() -> PathBuf { crate::services::LocalStore::path("directory-journal.jsonl") }

#[cfg(not(test))]
pub fn record_directory(path: &Path) -> io::Result<()> {
    let record = DirectoryRecord { at: now_ms(), path: path.to_path_buf(), identity: directory_identity(path)? };
    let journal = directory_journal_path();
    if let Some(parent) = journal.parent() { fs::create_dir_all(parent)?; }
    if fs::symlink_metadata(&journal).is_ok_and(|meta| traversal_blocked(&meta)) { return Err(denied("Directory journal is a link")); }
    let mut file = OpenOptions::new().create(true).append(true).open(journal)?;
    if file.metadata()?.len() >= MAX_JOURNAL { return Err(io::Error::other("Directory history is full")); }
    let mut line = serde_json::to_vec(&record).map_err(io::Error::other)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()
}
#[cfg(test)]
pub fn record_directory(_: &Path) -> io::Result<()> { Ok(()) }

fn created_directories(since: u64) -> Vec<DirectoryRecord> {
    let Ok(file) = File::open(directory_journal_path()) else { return Vec::new() };
    if file.metadata().map_or(true, |meta| meta.len() > MAX_JOURNAL) { return Vec::new(); }
    io::BufReader::new(file).lines().map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<DirectoryRecord>(&line).ok())
        .filter(|record| record.at > since && safe_lexical(&record.path)).collect()
}

fn journal_path() -> PathBuf { crate::services::LocalStore::path("move-journal.jsonl") }

/// Record only successful same-volume renames. No journal entry can authorize overwrites.
#[cfg(not(test))]
pub fn record_move(from: &Path, to: &Path, is_dir: bool) -> io::Result<()> {
    let path = journal_path();
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    if fs::symlink_metadata(&path).is_ok_and(|meta| traversal_blocked(&meta)) { return Err(denied("Move journal is a link")); }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    if file.metadata()?.len() >= MAX_JOURNAL { return Err(io::Error::other("Move history is full")); }
    let mut line = serde_json::to_vec(&MoveRecord { at: now_ms(), from: from.to_path_buf(), to: to.to_path_buf(), is_dir }).map_err(io::Error::other)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()
}

#[cfg(test)]
pub fn record_move(_: &Path, _: &Path, _: bool) -> io::Result<()> { Ok(()) }

/// Bounded, read-only view of the persistent same-volume move journal for Mission Control.
pub fn recent_moves(roots: &[PathBuf]) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let file = match File::open(journal_path()) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_JOURNAL { return Err(io::Error::other("Move history exceeds its size limit")); }
    let mut recent = std::collections::VecDeque::with_capacity(50);
    for line in io::BufReader::new(file).lines() {
        let Ok(record) = serde_json::from_str::<MoveRecord>(&line?) else { continue };
        if !safe_lexical(&record.from) || !safe_lexical(&record.to) { continue; }
        if !roots.iter().any(|root| record.from.starts_with(root) || record.to.starts_with(root)) { continue; }
        if recent.len() == 50 { recent.pop_front(); }
        recent.push_back((record.from, record.to));
    }
    Ok(recent.into_iter().rev().collect())
}

#[derive(Default)]
struct MoveIndex { records: Vec<MoveRecord>, by_source: HashMap<String, Vec<usize>> }
impl MoveIndex {
    fn load(since: u64) -> Self {
        let Ok(file) = File::open(journal_path()) else { return Self::default() };
        if file.metadata().map_or(true, |meta| meta.len() > MAX_JOURNAL) { return Self::default(); }
        let records = io::BufReader::new(file).lines().map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<MoveRecord>(&line).ok())
            .filter(|record| record.at >= since && safe_lexical(&record.from) && safe_lexical(&record.to))
            .collect::<Vec<_>>();
        Self::from_records(records)
    }
    fn from_records(records: Vec<MoveRecord>) -> Self {
        let mut by_source: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, record) in records.iter().enumerate() { by_source.entry(path_key(&record.from)).or_default().push(index); }
        Self { records, by_source }
    }
    fn current_path(&self, original: &Path) -> PathBuf {
        let mut path = original.to_path_buf();
        let mut after = 0;
        loop {
            let next = path.ancestors().enumerate().filter_map(|(depth, ancestor)| {
                let indexes = self.by_source.get(&path_key(ancestor))?;
                let start = indexes.partition_point(|index| *index < after);
                indexes[start..].iter().copied().find(|index| depth == 0 || self.records[*index].is_dir)
            }).min();
            let Some(index) = next else { break };
            let record = &self.records[index];
            let Ok(relative) = path.strip_prefix(&record.from) else { break };
            path = if relative.as_os_str().is_empty() { record.to.clone() } else { record.to.join(relative) };
            after = index + 1;
        }
        path
    }
}

fn checksum(path: &Path, cancel: &AtomicBool) -> io::Result<(u64, u32)> {
    ensure_ancestors(path, false)?;
    let mut file = open_regular(path)?;
    let mut crc = crc32fast::Hasher::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut bytes = 0u64;
    loop {
        cancelled(cancel)?;
        let n = file.read(&mut buffer)?;
        if n == 0 { break; }
        bytes = bytes.saturating_add(n as u64);
        crc.update(&buffer[..n]);
    }
    Ok((bytes, crc.finalize()))
}

fn backup_folder(path: &Path) -> io::Result<PathBuf> {
    let path = local_path(path).ok_or_else(|| denied("Choose an absolute local folder path"))?;
    if !path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with(SNAPSHOT)) {
        return Err(denied("Choose the generated .ghoghnoos-snapshot-… folder"));
    }
    let parent = path.parent().ok_or_else(|| denied(LOCK))?;
    if !browse_allowed(parent) || !parent.is_dir() { return Err(denied("Backup parent is unavailable or protected")); }
    ensure_ancestors(&path, false)?;
    if !path.is_dir() || protected_metadata(&fs::symlink_metadata(&path)?) { return Err(denied(LOCK)); }
    Ok(path)
}
/// Picker-only validation; actual restore still validates the complete manifest and scope.
pub fn selectable_backup(path: &Path) -> bool {
    backup_folder(path).is_ok_and(|folder| open_regular(&folder.join(MANIFEST)).is_ok())
}
fn data_path(folder: &Path, slot: usize) -> PathBuf { folder.join(format!("data-{slot:08}")) }

/// Stream data into a new file, verify against the source, and retain a checksum for future restores.
fn copy_verified(source: &Path, target: &Path, cancel: &AtomicBool) -> io::Result<(u64, u32)> {
    let _source_parents = pin_parents(source)?;
    let _target_parents = pin_parents(target)?;
    let mut reader = open_regular(source)?;
    let before = reader.metadata()?;
    let mut writer = OpenOptions::new().write(true).create_new(true).open(target)?;
    let result = (|| {
        let mut crc = crc32fast::Hasher::new();
        let mut buffer = vec![0u8; 128 * 1024];
        let mut bytes = 0u64;
        loop {
            cancelled(cancel)?;
            let n = reader.read(&mut buffer)?;
            if n == 0 { break; }
            writer.write_all(&buffer[..n])?;
            crc.update(&buffer[..n]);
            bytes = bytes.saturating_add(n as u64);
        }
        if let Ok(date) = before.modified() { writer.set_modified(date)?; }
        writer.sync_all()?;
        let after = reader.metadata()?;
        if before.len() != bytes || after.len() != bytes || before.modified().ok() != after.modified().ok() {
            return Err(io::Error::other("Source changed during backup"));
        }
        Ok((bytes, crc.finalize()))
    })();
    drop(writer);
    let result = result.and_then(|info| {
        if byte_equal(source, target, cancel)? { Ok(info) } else { Err(io::Error::other("Copy verification failed")) }
    });
    if result.is_err() { let _ = fs::remove_file(target); }
    result
}

pub fn check_space(parent: &Path, bytes: u64) -> io::Result<()> {
    let parent = local_path(parent).ok_or_else(|| denied("Choose an absolute local backup folder"))?;
    if !browse_allowed(&parent) || !parent.is_dir() || reserved(&parent) { return Err(denied("Backup location is unavailable or protected")); }
    if mount_info(&parent).is_some_and(|(_, free)| bytes > free) {
        return Err(io::Error::other("Not enough free space for the backup"));
    }
    Ok(())
}

pub fn create(parent: &Path, scope: Scope, kind: Kind, mut paths: Vec<(PathBuf, bool)>, partial_scan: bool,
    cancel: &AtomicBool, mut progress: impl FnMut(usize, usize)) -> io::Result<Summary> {
    let parent = local_path(parent).ok_or_else(|| denied("Choose an absolute local backup folder"))?;
    if !browse_allowed(&parent) || !parent.is_dir() || reserved(&parent) { return Err(denied("Backup location is unavailable or protected")); }
    if paths.len() > MAX_ENTRIES { return Err(io::Error::other("Too many entries for one restore point")); }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths.dedup_by(|a, b| path_key(&a.0) == path_key(&b.0));
    let created_ms = now_ms();
    let folder = parent.join(unique_name(SNAPSHOT));
    let _parents = pin_parents(&folder)?;
    cancelled(cancel)?;
    fs::create_dir(&folder)?;
    let mut summary = Summary { kind, folder: folder.clone(), ..Default::default() };
    let mut entries = Vec::new();
    let total = paths.len();
    for (slot, (path, is_dir)) in paths.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) { summary.stopped = true; break; }
        if slot % 64 == 0 { progress(slot, total); }
        let result = (|| -> io::Result<Entry> {
            if scope.root_for(&path, is_dir).is_none() { return Err(denied("Outside snapshot scope")); }
            let meta = inspect_source(&path)?;
            if meta.is_dir() != is_dir { return Err(io::Error::other("Source type changed")); }
            let (bytes, crc32, identity) = if is_dir { (0, 0, None) }
                else if kind == Kind::Layout { let id = identity(&path)?; (id.bytes, 0, Some(id)) }
                else { let (bytes, crc) = copy_verified(&path, &data_path(&folder, slot), cancel)?; (bytes, crc, None) };
            let directory_identity = if is_dir { directory_identity(&path).ok() } else { None };
            Ok(Entry { original: path.clone(), is_dir, slot, bytes, crc32, identity, directory_identity })
        })();
        match result {
            Ok(entry) => { entries.push(entry); summary.completed += 1; }
            Err(error) => { summary.failed += 1; summary.note(&path, error.to_string()); }
        }
    }
    if summary.stopped || cancel.load(Ordering::Relaxed) {
        summary.stopped = true;
        summary.skipped = total.saturating_sub(summary.completed + summary.failed);
        return Ok(summary); // No manifest: an interrupted snapshot cannot be loaded as complete.
    }
    let manifest = Manifest { version: 3, kind, created_ms, scope, entries, failed: summary.failed, partial_scan };
    // Publish only after all copies have been closed and verified.
    let pending = folder.join("manifest.pending");
    ensure_ancestors(&folder, false)?;
    let _manifest_parents = pin_parents(&pending)?;
    let mut writer = io::BufWriter::new(OpenOptions::new().write(true).create_new(true).open(&pending)?);
    serde_json::to_writer(&mut writer, &manifest).map_err(io::Error::other)?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    if writer.get_ref().metadata()?.len() > MAX_MANIFEST { return Err(io::Error::other("Snapshot manifest exceeds size limit; no restore point published")); }
    drop(writer);
    rename_exclusive(&pending, &folder.join(MANIFEST))?;
    progress(total, total);
    Ok(summary)
}

pub fn review(folder: &Path, scope: &Scope) -> io::Result<Review> {
    let folder = backup_folder(folder)?;
    let path = folder.join(MANIFEST);
    ensure_ancestors(&path, false)?;
    let _parents = pin_parents(&path)?;
    let file = open_regular(&path)?;
    if file.metadata()?.len() > MAX_MANIFEST { return Err(io::Error::other("Snapshot manifest is too large")); }
    let manifest: Manifest = serde_json::from_reader(io::BufReader::new(file)).map_err(io::Error::other)?;
    if !matches!(manifest.version, 1 | 2 | 3) || (manifest.version == 1 && manifest.kind != Kind::Full) || manifest.entries.len() > MAX_ENTRIES || !manifest.scope.matches(scope) {
        return Err(io::Error::other("Unsupported snapshot or different scope. Select the original scope first."));
    }
    let mut paths = HashSet::new();
    let mut slots = HashSet::new();
    for entry in &manifest.entries {
        if local_path(&entry.original).as_ref() != Some(&entry.original) || !plan_source_allowed(&entry.original)
            || scope.root_for(&entry.original, entry.is_dir).is_none() || !paths.insert(path_key(&entry.original))
            || entry.slot >= MAX_ENTRIES || !slots.insert(entry.slot)
            || (manifest.kind == Kind::Layout && !entry.is_dir && entry.identity.as_ref().is_none_or(|id| id.bytes != entry.bytes)) {
            return Err(denied("Snapshot contains an invalid, protected or duplicate original path"));
        }
    }
    Ok(Review { folder, manifest })
}

/// Restore missing originals. Existing paths are left untouched, even if they differ.
/// Only unchanged, journaled app moves may be reversed; unrelated files are not removed.
pub fn restore(review: Review, restore_layout: bool, cancel: &AtomicBool, progress: impl FnMut(usize, usize)) -> Summary {
    let restore_layout = restore_layout || review.kind() == Kind::Layout;
    let moves = if restore_layout { MoveIndex::load(review.manifest.created_ms) } else { MoveIndex::default() };
    let created = if restore_layout { created_directories(review.manifest.created_ms) } else { Vec::new() };
    restore_with_history(review, restore_layout, moves, created, cancel, progress)
}

#[cfg(test)]
fn restore_with_moves(review: Review, restore_layout: bool, moves: MoveIndex, cancel: &AtomicBool, progress: impl FnMut(usize, usize)) -> Summary {
    restore_with_history(review, restore_layout, moves, Vec::new(), cancel, progress)
}

fn restore_with_history(review: Review, restore_layout: bool, moves: MoveIndex, created: Vec<DirectoryRecord>, cancel: &AtomicBool, mut progress: impl FnMut(usize, usize)) -> Summary {
    let Review { folder, manifest } = review;
    let kind = manifest.kind;
    let mut summary = Summary { kind, folder: folder.clone(), ..Default::default() };
    let cleanup = restore_layout && manifest.version >= 3 && !manifest.partial_scan && manifest.failed == 0;
    if restore_layout && !cleanup {
        summary.note(&folder, "Folder cleanup skipped: older or partial snapshot. Missing originals can still be restored.".into());
    }
    let scope = manifest.scope;
    let mut entries = manifest.entries;
    let original_paths: HashSet<_> = entries.iter().map(|entry| path_key(&entry.original)).collect();
    // Never remove an original directory, any ancestor of an original, or a backup location.
    let mut original_ancestors = HashSet::new();
    let mut candidates: HashMap<String, (PathBuf, DirectoryIdentity)> = HashMap::new();
    if cleanup {
        for entry in &entries {
            original_ancestors.extend(entry.original.ancestors().map(path_key));
            if let Some(id) = &entry.directory_identity {
                let current = moves.current_path(&entry.original);
                if path_key(&current) != path_key(&entry.original) {
                    candidates.insert(path_key(&current), (current, id.clone()));
                }
            }
        }
        for record in created {
            candidates.insert(path_key(&record.path), (record.path, record.identity));
        }
    }
    // Parents before children; directories before files at the same depth.
    entries.sort_by_key(|entry| (entry.original.components().count(), !entry.is_dir));
    let total = entries.len();
    for (index, entry) in entries.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) { summary.stopped = true; break; }
        if index % 64 == 0 { progress(index, total); }
        let path = &entry.original;
        let result = (|| -> io::Result<bool> {
            backup_folder(&folder)?;
            let root = scope.root_for(path, entry.is_dir).ok_or_else(|| denied(LOCK))?;
            if !plan_source_allowed(path) { return Err(denied(LOCK)); }
            #[cfg(windows)]
            let output = personal_root(path).filter(|anchor| anchor.starts_with(root)).unwrap_or(root);
            #[cfg(not(windows))]
            let output = root;
            let policy = Policy { drive: root.to_path_buf(), output: output.to_path_buf() };
            policy.destination(path)?;
            match fs::symlink_metadata(path) {
                Ok(meta) if !protected_metadata(&meta) && meta.is_dir() == entry.is_dir => {
                    if !entry.is_dir {
                        let same = if kind == Kind::Layout { entry.identity.as_ref() == Some(&identity(path)?) }
                            else { meta.len() == entry.bytes && checksum(path, cancel)? == (entry.bytes, entry.crc32) };
                        if !same { return Err(io::Error::other("Original differs from snapshot · existing version kept")); }
                    }
                    return Ok(false);
                }
                Ok(_) => return Err(denied("Existing protected path or different item type; not changed")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {},
                Err(error) => return Err(error),
            }
            if entry.is_dir { make_folders(&policy, path)?; summary.recreated_dirs += 1; return Ok(true); }
            let parent = path.parent().ok_or_else(|| denied(LOCK))?;
            if kind == Kind::Layout {
                let candidate = moves.current_path(path);
                // A direct-folder scope can move a file into a new subfolder of that same root.
                // Never follow a move outside the selected roots or into another original's path.
                if path_key(&candidate) == path_key(path) || original_paths.contains(&path_key(&candidate))
                    || !scope.roots.iter().any(|root| candidate.as_path() != root.as_path() && candidate.starts_with(root)) {
                    return Err(io::Error::other("No safe recorded move · layout snapshot contains no file data"));
                }
                let _candidate_parents = pin_parents(&candidate)?;
                if entry.identity.as_ref() != Some(&identity(&candidate)?) {
                    return Err(io::Error::other("Moved file identity or metadata changed · kept in place"));
                }
                probe_move_access(&candidate)?;
                make_folders(&policy, parent)?;
                let _parents = pin_parents(path)?;
                policy.destination(path)?;
                cancelled(cancel)?;
                rename_exclusive(&candidate, path)?;
                summary.moved_back += 1;
                let _ = record_move(&candidate, path, false);
                return Ok(true);
            }
            make_folders(&policy, parent)?;
            let _parents = pin_parents(path)?;
            let source = data_path(&folder, entry.slot);
            ensure_ancestors(&source, false)?;
            // Prefer a verified reversal of a known app move, never a guess based on a filename.
            // If a file changed, moved across drives, or is not in the journal, restore a copy instead.
            if restore_layout {
                let candidate = moves.current_path(path);
                if path_key(&candidate) != path_key(path) && !original_paths.contains(&path_key(&candidate))
                    && scope.roots.iter().any(|root| candidate.as_path() != root.as_path() && candidate.starts_with(root)) {
                    let reversed = (|| -> io::Result<()> {
                        let meta = inspect_source(&candidate)?;
                        if !meta.is_file() || meta.len() != entry.bytes { return Err(io::Error::other("Moved file changed")); }
                        let _candidate_parents = pin_parents(&candidate)?;
                        if checksum(&source, cancel)? != (entry.bytes, entry.crc32) || !byte_equal(&candidate, &source, cancel)? {
                            return Err(io::Error::other("Moved file or backup changed"));
                        }
                        policy.destination(path)?;
                        probe_move_access(&candidate)?;
                        cancelled(cancel)?;
                        rename_exclusive(&candidate, path)?;
                        Ok(())
                    })();
                    if reversed.is_ok() {
                        summary.moved_back += 1;
                        let _ = record_move(&candidate, path, false);
                        return Ok(true);
                    }
                }
            }
            cancelled(cancel)?;
            let staging = parent.join(unique_name(STAGING));
            fs::create_dir(&staging)?;
            let staged = staging.join("data");
            let result = (|| {
                let (bytes, crc32) = copy_verified(&source, &staged, cancel)?;
                if bytes != entry.bytes || crc32 != entry.crc32 { return Err(io::Error::other("Backup checksum mismatch")); }
                policy.destination(path)?;
                cancelled(cancel)?;
                rename_exclusive(&staged, path)?;
                Ok(true)
            })();
            let _ = fs::remove_file(&staged);
            let _ = fs::remove_dir(&staging);
            result
        })();
        match result {
            Ok(true) => summary.completed += 1,
            Ok(false) => { summary.skipped += 1; }
            Err(error) => { summary.failed += 1; summary.note(path, error.to_string()); }
        }
    }
    if cancel.load(Ordering::Relaxed) { summary.stopped = true; }
    if cleanup && !summary.stopped {
        let mut candidates = candidates.into_values().collect::<Vec<_>>();
        candidates.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
        for (path, id) in candidates {
            if cancel.load(Ordering::Relaxed) { summary.stopped = true; break; }
            if original_ancestors.contains(&path_key(&path)) || folder.starts_with(&path)
                || scope.roots.iter().any(|root| root.starts_with(&path))
                || !scope.roots.iter().any(|root| path.starts_with(root)) { continue; }
            let result = (|| -> io::Result<bool> {
                if !plan_source_allowed(&path) { return Err(denied(LOCK)); }
                match fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Err(error) => return Err(error),
                    Ok(_) => {},
                }
                let _parents = pin_parents(&path)?;
                if directory_identity(&path)? != id { return Err(denied("Folder identity changed · kept")); }
                if fs::read_dir(&path)?.next().is_some() { return Err(io::Error::other("Folder contains items · kept")); }
                cancelled(cancel)?;
                // Atomic empty-directory removal only. Never remove_dir_all or delete files.
                fs::remove_dir(&path)?;
                Ok(true)
            })();
            match result {
                Ok(true) => summary.removed_dirs += 1,
                Ok(false) => {},
                Err(error) => { summary.kept_dirs += 1; summary.note(&path, error.to_string()); }
            }
        }
    }
    if summary.stopped { summary.skipped += total.saturating_sub(summary.completed + summary.skipped + summary.failed); }
    progress(summary.completed + summary.skipped + summary.failed, total);
    summary
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    #[test]
    fn direct_scope_includes_immediate_folder_names_but_not_descendants() {
        let root = PathBuf::from("scope");
        let scope = Scope { roots: vec![root.clone()], recursive: false };
        assert!(scope.root_for(&root.join("empty"), true).is_some());
        assert!(scope.root_for(&root.join("a.txt"), false).is_some());
        assert!(scope.root_for(&root.join("empty/a.txt"), false).is_none());
        assert!(scope.root_for(&root, true).is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn move_index_follows_folder_and_file_renames_in_order() {
        let root = PathBuf::from("/tmp/example");
        let a = root.join("a"); let b = root.join("b"); let c = root.join("c.txt");
        let moves = MoveIndex::from_records(vec![
            MoveRecord { at: 1, from: a.clone(), to: b.clone(), is_dir: true },
            MoveRecord { at: 2, from: b.join("x.txt"), to: c.clone(), is_dir: false },
        ]);
        assert_eq!(moves.current_path(&a.join("x.txt")), c);
        assert_eq!(moves.current_path(&a.join("y.txt")), b.join("y.txt"));
    }
    #[test]
    fn layout_restore_reverses_verified_moves_and_keeps_changed_files() {
        let base = std::env::temp_dir().join(unique_name("ghoghnoos-layout-test-"));
        let root = base.join("source"); let backups = base.join("backups");
        fs::create_dir_all(root.join("sorted")).unwrap(); fs::create_dir_all(&backups).unwrap();
        let a = root.join("a.exe"); let b = root.join("b.txt");
        let moved_a = root.join("sorted/a.exe"); let moved_b = root.join("sorted/b.txt");
        fs::write(&a, b"a").unwrap(); fs::write(&b, b"b").unwrap();
        let scope = Scope { roots: vec![root.clone()], recursive: true };
        let stop = AtomicBool::new(false);
        let saved = create(&backups, scope.clone(), Kind::Full, vec![(a.clone(), false), (b.clone(), false)], false, &stop, |_, _| {}).unwrap();
        fs::rename(&a, &moved_a).unwrap(); fs::rename(&b, &moved_b).unwrap(); fs::write(&moved_b, b"changed").unwrap();
        let moves = MoveIndex::from_records(vec![
            MoveRecord { at: 1, from: a.clone(), to: moved_a.clone(), is_dir: false },
            MoveRecord { at: 2, from: b.clone(), to: moved_b.clone(), is_dir: false },
        ]);
        let result = restore_with_moves(review(&saved.folder, &scope).unwrap(), true, moves, &stop, |_, _| {});
        assert_eq!(result.completed, 2); assert_eq!(result.moved_back, 1);
        assert!(!moved_a.exists()); assert_eq!(fs::read(a).unwrap(), b"a");
        assert_eq!(fs::read(b).unwrap(), b"b"); assert_eq!(fs::read(moved_b).unwrap(), b"changed");
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn layout_only_writes_manifest_and_reverses_known_identity() {
        let base = std::env::temp_dir().join(unique_name("ghoghnoos-paths-test-"));
        let root = base.join("source"); let backups = base.join("backups");
        fs::create_dir_all(root.join("sorted")).unwrap(); fs::create_dir_all(&backups).unwrap();
        let a = root.join("a.exe"); let b = root.join("b.txt"); let c = root.join("c.txt");
        fs::write(&a, b"original").unwrap(); fs::write(&b, b"lost").unwrap(); fs::write(&c, b"before").unwrap();
        let scope = Scope { roots: vec![root.clone()], recursive: false };
        let stop = AtomicBool::new(false);
        let saved = create(&backups, scope.clone(), Kind::Layout, vec![(a.clone(), false), (b.clone(), false), (c.clone(), false)], false, &stop, |_, _| {}).unwrap();
        assert_eq!(fs::read_dir(&saved.folder).unwrap().count(), 1);
        let moved = root.join("sorted/a.exe"); let changed = root.join("sorted/c.txt");
        fs::rename(&a, &moved).unwrap(); fs::remove_file(&b).unwrap(); fs::rename(&c, &changed).unwrap(); fs::write(&changed, b"changed length").unwrap();
        let moves = MoveIndex::from_records(vec![MoveRecord { at: 1, from: a.clone(), to: moved.clone(), is_dir: false }, MoveRecord { at: 2, from: c.clone(), to: changed.clone(), is_dir: false }]);
        let loaded = review(&saved.folder, &scope).unwrap(); assert_eq!(loaded.kind(), Kind::Layout);
        let result = restore_with_moves(loaded, true, moves, &stop, |_, _| {});
        assert_eq!(result.moved_back, 1); assert_eq!(result.failed, 2);
        assert_eq!(fs::read(a).unwrap(), b"original"); assert!(!b.exists()); assert!(!c.exists()); assert!(changed.exists());
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn layout_restore_recreates_missing_folders_and_only_removes_tracked_empty_ones() {
        let base = std::env::temp_dir().join(unique_name("ghoghnoos-dirs-test-"));
        let root = base.join("source"); let backups = base.join("backups");
        let original = root.join("original"); let existing = root.join("existing");
        fs::create_dir_all(&original).unwrap(); fs::create_dir_all(&existing).unwrap(); fs::create_dir_all(&backups).unwrap();
        let file = root.join("a.txt"); fs::write(&file, b"a").unwrap();
        let scope = Scope { roots: vec![root.clone()], recursive: false };
        let stop = AtomicBool::new(false);
        let saved = create(&backups, scope.clone(), Kind::Layout, vec![(file.clone(), false), (original.clone(), true), (existing.clone(), true)], false, &stop, |_, _| {}).unwrap();
        fs::remove_dir(&original).unwrap();
        let new = root.join("new"); let child = new.join("child"); let occupied = root.join("occupied"); let unrelated = root.join("unrelated");
        for dir in [&child, &occupied, &unrelated] { fs::create_dir_all(dir).unwrap(); }
        fs::write(occupied.join("new.txt"), b"new data").unwrap();
        let moved = child.join("a.txt"); fs::rename(&file, &moved).unwrap();
        let created = [&new, &child, &occupied, &existing].into_iter().map(|path| DirectoryRecord { at: 1, path: path.to_path_buf(), identity: directory_identity(path).unwrap() }).collect();
        let moves = MoveIndex::from_records(vec![MoveRecord { at: 1, from: file.clone(), to: moved, is_dir: false }]);
        let result = restore_with_history(review(&saved.folder, &scope).unwrap(), true, moves, created, &stop, |_, _| {});
        assert_eq!(result.recreated_dirs, 1); assert_eq!(result.removed_dirs, 2); assert_eq!(result.kept_dirs, 1);
        assert_eq!(fs::read(file).unwrap(), b"a"); assert!(original.is_dir()); assert!(existing.is_dir());
        assert!(unrelated.is_dir()); assert!(!new.exists()); assert_eq!(fs::read(occupied.join("new.txt")).unwrap(), b"new data");
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn legacy_manifest_defaults_to_full_backup() {
        let manifest: Manifest = serde_json::from_str(r#"{"version":1,"created_ms":0,"scope":{"roots":[],"recursive":true},"entries":[],"failed":0,"partial_scan":false}"#).unwrap();
        assert_eq!(manifest.kind, Kind::Full);
    }
    #[test]
    fn corrupted_backup_is_not_published() {
        let base = std::env::temp_dir().join(unique_name("ghoghnoos-crc-test-"));
        let root = base.join("source"); let backups = base.join("backups");
        fs::create_dir_all(&root).unwrap(); fs::create_dir_all(&backups).unwrap();
        let a = root.join("a.txt"); fs::write(&a, b"abc").unwrap();
        let scope = Scope { roots: vec![root], recursive: true }; let stop = AtomicBool::new(false);
        let saved = create(&backups, scope.clone(), Kind::Full, vec![(a.clone(), false)], false, &stop, |_, _| {}).unwrap();
        fs::remove_file(&a).unwrap(); fs::write(data_path(&saved.folder, 0), b"xyz").unwrap();
        let result = restore(review(&saved.folder, &scope).unwrap(), false, &stop, |_, _| {});
        assert_eq!(result.failed, 1); assert!(!a.exists());
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn snapshot_restores_missing_files_and_never_overwrites() {
        let base = std::env::temp_dir().join(unique_name("ghoghnoos-snapshot-test-"));
        let root = base.join("source"); let backups = base.join("backups");
        fs::create_dir_all(root.join("empty")).unwrap(); fs::create_dir_all(&backups).unwrap();
        let a = root.join("setup.exe"); let b = root.join("keep.txt");
        fs::write(&a, b"original executable bytes").unwrap(); fs::write(&b, b"old").unwrap();
        let scope = Scope { roots: vec![root.clone()], recursive: true };
        let stop = AtomicBool::new(false);
        let saved = create(&backups, scope.clone(), Kind::Full, vec![(a.clone(), false), (b.clone(), false), (root.join("empty"), true)], false, &stop, |_, _| {}).unwrap();
        assert_eq!(saved.completed, 3);
        fs::remove_file(&a).unwrap(); fs::write(&b, b"new").unwrap(); fs::remove_dir(root.join("empty")).unwrap();
        let loaded = review(&saved.folder, &scope).unwrap();
        let restored = restore(loaded, false, &stop, |_, _| {});
        assert_eq!(restored.completed, 2); assert_eq!(restored.failed, 1);
        assert_eq!(fs::read(a).unwrap(), b"original executable bytes"); assert_eq!(fs::read(b).unwrap(), b"new");
        assert!(root.join("empty").is_dir());
        assert!(review(&saved.folder, &Scope { roots: vec![backups], recursive: true }).is_err());
        fs::remove_dir_all(base).unwrap();
    }
}
