use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, HashMap},
    fs::File,
    hash::Hasher,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use super::TransferService::{byte_equal, inspect_source};

pub struct DuplicateGroup {
    pub bytes: u64,
    pub paths: Vec<PathBuf>,
}

fn fingerprint(path: &Path, mut remaining: u64, cancel: &AtomicBool, bytes: &mut [u8]) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut fingerprint = DefaultHasher::new();
    while remaining > 0 {
        if cancel.load(Ordering::Relaxed) { return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped")); }
        let count = remaining.min(bytes.len() as u64) as usize;
        file.read_exact(&mut bytes[..count])?;
        fingerprint.write(&bytes[..count]);
        remaining -= count as u64;
    }
    if file.read(&mut bytes[..1])? > 0 { return Err(io::Error::other("File changed while reading")); }
    Ok(fingerprint.finish())
}

pub fn duplicates(files: Vec<(PathBuf, u64)>, cancel: &AtomicBool) -> (Vec<DuplicateGroup>, usize) {
    let mut sizes: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    for (path, size) in files {
        if cancel.load(Ordering::Relaxed) { return (Vec::new(), 0); }
        sizes.entry(size).or_default().push(path);
    }
    let mut found = Vec::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut skipped = 0;
    for (bytes, mut candidates) in sizes.into_iter().rev().filter(|(_, paths)| paths.len() > 1) {
        candidates.sort_unstable();
        let mut fingerprints: HashMap<u64, Vec<Vec<PathBuf>>> = HashMap::new();
        for path in candidates {
            if cancel.load(Ordering::Relaxed) { return (found, skipped); }
            let Ok(meta) = inspect_source(&path) else { skipped += 1; continue };
            if !meta.is_file() || meta.len() != bytes { skipped += 1; continue; }
            let Ok(id) = fingerprint(&path, bytes, cancel, &mut buffer) else { skipped += 1; continue };
            let buckets = fingerprints.entry(id).or_default();
            // A fingerprint narrows candidates. Membership requires a byte-for-byte match.
            let mut matching = None;
            for (index, group) in buckets.iter().enumerate() {
                if byte_equal(&group[0], &path, cancel).unwrap_or(false) {
                    matching = Some(index);
                    break;
                }
            }
            match matching {
                Some(index) => buckets[index].push(path),
                None => buckets.push(vec![path]),
            }
        }
        for group in fingerprints.into_values().flatten().filter(|group| group.len() > 1) {
            found.push(DuplicateGroup { bytes, paths: group });
        }
    }
    found.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.paths[0].cmp(&b.paths[0])));
    (found, skipped)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn matches_content_under_different_names_and_rejects_equal_size_only() {
        let root = std::env::temp_dir().join(format!("ghoghnoos-duplicates-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let files = [("original.pdf", b"abc"), ("other name.bin", b"abc"), ("original.png", b"abd")]
            .into_iter().map(|(name, data)| {
                let path = root.join(name);
                std::fs::write(&path, data).unwrap();
                (path, data.len() as u64)
            }).collect();
        let (groups, skipped) = duplicates(files, &AtomicBool::new(false));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].paths.len(), 2);
    }
}
