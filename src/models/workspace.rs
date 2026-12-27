use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

use serde::{Deserialize, Serialize};

use super::template::clean_path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VFolder {
    pub id: u32,
    pub name: String,
    pub parent: u32,
    /// Original source when an atomic folder was opened for selective planning.
    #[serde(default)]
    pub source_origin: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VItem {
    pub id: u32,
    pub src: PathBuf,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub folder: u32,
}

#[derive(Clone, Debug)]
pub struct PlannedMove {
    pub from: PathBuf,
    pub to: PathBuf,
    pub is_dir: bool,
}

pub type StagedPaths = Rc<RefCell<HashMap<PathBuf, usize>>>;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanSnapshot {
    folders: BTreeMap<u32, VFolder>,
    items: BTreeMap<u32, VItem>,
    current: u32,
}

impl PlanSnapshot {
    pub fn valid(&self) -> bool {
        let mut visited = HashSet::from([0]);
        for (&id, folder) in &self.folders {
            if id == 0 || id >= i32::MAX as u32 || id != folder.id || folder.name.contains(['/', '\\']) { return false; }
            let mut active = HashSet::new();
            let mut current = id;
            while !visited.contains(&current) {
                if !active.insert(current) { return false; }
                let Some(node) = self.folders.get(&current) else { return false };
                current = node.parent;
            }
            visited.extend(active);
        }
        let mut paths = HashSet::new();
        self.items.iter().all(|(&id, item)| id != 0 && id < i32::MAX as u32 && id == item.id && !self.folders.contains_key(&id)
            && visited.contains(&item.folder) && !item.name.contains(['/', '\\']) && paths.insert(&item.src))
    }

    fn len(&self) -> usize {
        self.folders.len() + self.items.len()
    }
}

const HISTORY_LIMIT: usize = 16;
const HISTORY_ITEM_BUDGET: usize = 300_000;

/// The "table" for one drive: a purely virtual folder tree + staged items.
/// Nothing here touches the disk — `planned_moves` is the hook for the final step.
pub struct Plan {
    pub drive: PathBuf,
    pub folders: BTreeMap<u32, VFolder>,
    pub items: BTreeMap<u32, VItem>,
    by_src: HashMap<PathBuf, u32>,
    pub current: u32,
    next_id: u32,
    staged: StagedPaths,
    undo: Vec<PlanSnapshot>,
    redo: Vec<PlanSnapshot>,
}

impl Plan {
    pub fn new(drive: PathBuf, staged: StagedPaths) -> Plan {
        Plan {
            drive,
            folders: BTreeMap::new(),
            items: BTreeMap::new(),
            by_src: HashMap::new(),
            current: 0,
            next_id: 1,
            staged,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn expanded_origins(&self) -> HashSet<PathBuf> {
        self.folders.values().filter_map(|f| f.source_origin.clone()).collect()
    }

    /// Split only the opened level. Descendant directories stay atomic until opened.
    /// This is a plan edit, not a filesystem operation.
    pub fn expand_item(&mut self, id: u32, children: Vec<(PathBuf, String, u64, bool)>) -> Option<u32> {
        let item = self.items.get(&id)?.clone();
        if self.staged_parent(&item).is_some() || !item.is_dir || children.is_empty() || clean_path(&item.name) != item.name || item.name.contains('/') { return None; }
        if self.folders.values().any(|f| f.parent == item.folder && f.name.eq_ignore_ascii_case(&item.name))
            || self.items.values().any(|other| other.id != id && ((other.folder == item.folder && other.name.eq_ignore_ascii_case(&item.name)) || other.src.starts_with(&item.src))) { return None; }
        let mut unique = HashSet::new();
        if children.iter().any(|(path, name, _, _)| !crate::services::TransferService::windows_name_allowed(name) || path.parent() != Some(item.src.as_path()) || !unique.insert(path.clone())
            || self.folders.values().any(|f| f.source_origin.as_ref().is_some_and(|origin| origin.starts_with(path)))) { return None; }
        let folder = self.ensure_folder(item.folder, &item.name)?;
        self.folders.get_mut(&folder)?.source_origin = Some(item.src.clone());
        self.unstage(id);
        for (path, name, size, is_dir) in children { self.stage(path, name, size, is_dir, folder); }
        self.current = folder;
        Some(folder)
    }

    pub fn staged_paths(&self) -> StagedPaths { self.staged.clone() }

    pub fn snapshot(&self) -> PlanSnapshot {
        PlanSnapshot { folders: self.folders.clone(), items: self.items.clone(), current: self.current }
    }

    pub fn restore(&mut self, snapshot: PlanSnapshot) {
        self.clear();
        self.folders = snapshot.folders;
        self.items = snapshot.items;
        self.current = if self.folders.contains_key(&snapshot.current) { snapshot.current } else { 0 };
        self.next_id = self.folders.keys().chain(self.items.keys()).copied().max().unwrap_or(1);
        self.by_src = self.items.values().map(|item| (item.src.clone(), item.id)).collect();
        let mut staged = self.staged.borrow_mut();
        for path in self.by_src.keys() {
            *staged.entry(path.clone()).or_default() += 1;
        }
    }

    pub fn edit(&mut self, apply: impl FnOnce(&mut Self)) -> bool {
        let before = self.snapshot();
        apply(self);
        if self.folders == before.folders && self.items == before.items {
            return false;
        }
        self.redo.clear();
        Self::push_history(&mut self.undo, before);
        true
    }

    fn push_history(history: &mut Vec<PlanSnapshot>, snapshot: PlanSnapshot) {
        history.push(snapshot);
        let mut count: usize = history.iter().map(PlanSnapshot::len).sum();
        while history.len() > HISTORY_LIMIT || (count > HISTORY_ITEM_BUDGET && history.len() > 1) {
            count -= history.remove(0).len();
        }
    }

    pub fn history_counts(&self) -> Vec<(usize, usize)> {
        self.undo.iter().map(|s| (s.items.len(), s.folders.len())).chain(std::iter::once((self.items.len(), self.folders.len()))).collect()
    }

    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        let current = self.snapshot();
        Self::push_history(&mut self.redo, current);
        self.restore(previous);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        let current = self.snapshot();
        Self::push_history(&mut self.undo, current);
        self.restore(next);
        true
    }

    pub fn valid_folder(&self, id: u32) -> bool {
        id == 0 || self.folders.contains_key(&id)
    }

    pub fn rename_item(&mut self, id: u32, name: &str) -> bool {
        let name = name.trim();
        if !crate::services::TransferService::windows_name_allowed(name) || name.is_empty() || name.contains(['/', '\\']) || clean_path(name) != name || name.ends_with('.') {
            return false;
        }
        let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9") || name.chars().any(char::is_control) {
            return false;
        }
        let Some(item) = self.items.get_mut(&id) else { return false };
        item.name = name.to_string();
        true
    }

    fn release_path(&self, path: &std::path::Path) {
        let mut staged = self.staged.borrow_mut();
        if let Some(count) = staged.get_mut(path) {
            *count -= 1;
            if *count == 0 { staged.remove(path); }
        }
    }

    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn child_folders(&self, parent: u32) -> Vec<&VFolder> {
        let mut v: Vec<&VFolder> = self.folders.values().filter(|f| f.parent == parent).collect();
        v.sort_by_cached_key(|f| f.name.to_lowercase());
        v
    }

    pub fn items_in(&self, folder: u32) -> Vec<u32> {
        let mut v: Vec<&VItem> = self.items.values().filter(|i| i.folder == folder).collect();
        v.sort_by_cached_key(|item| (!item.is_dir, item.name.to_lowercase()));
        v.into_iter().map(|i| i.id).collect()
    }

    pub fn ensure_folder(&mut self, parent: u32, name: &str) -> Option<u32> {
        if !self.valid_folder(parent) || !crate::services::TransferService::windows_name_allowed(name) { return None; }
        let name = name.to_string();
        if name.is_empty() {
            return None;
        }
        let lower = name.to_lowercase();
        if let Some(f) = self.folders.values().find(|f| f.parent == parent && f.name.to_lowercase() == lower) {
            return Some(f.id);
        }
        let id = self.id();
        self.folders.insert(id, VFolder { id, name, parent, source_origin: None });
        Some(id)
    }

    pub fn ensure_path(&mut self, base: u32, path: &str) -> u32 {
        let cleaned = clean_path(path);
        if !self.valid_folder(base) || cleaned.is_empty() || cleaned.split('/').any(|p| !crate::services::TransferService::windows_name_allowed(p)) { return base; }
        let mut cur = base;
        for part in cleaned.split('/').filter(|p| !p.is_empty()) {
            if let Some(id) = self.ensure_folder(cur, part) {
                cur = id;
            }
        }
        cur
    }

    pub fn rename_folder(&mut self, id: u32, name: &str) -> bool {
        if !crate::services::TransferService::windows_name_allowed(name) { return false; }
        let name = name.to_string();
        let Some(parent) = self.folders.get(&id).map(|f| f.parent) else { return false };
        if name.is_empty() {
            return false;
        }
        let lower = name.to_lowercase();
        if self.folders.values().any(|f| f.id != id && f.parent == parent && f.name.to_lowercase() == lower) {
            return false;
        }
        if let Some(f) = self.folders.get_mut(&id) {
            f.name = name;
        }
        true
    }

    fn descendants(&self, id: u32) -> Vec<u32> {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for folder in self.folders.values() { children.entry(folder.parent).or_default().push(folder.id); }
        let mut out = vec![id];
        let mut i = 0;
        while i < out.len() {
            if let Some(ids) = children.get(&out[i]) { out.extend_from_slice(ids); }
            i += 1;
        }
        out
    }

    /// Removes a folder, its sub-folders and un-stages everything inside. Returns items released.
    pub fn remove_folder(&mut self, id: u32) -> usize {
        if id == 0 || !self.folders.contains_key(&id) { return 0; }
        let ids: HashSet<u32> = self.descendants(id).into_iter().collect();
        let parent = self.folders.get(&id).map(|f| f.parent).unwrap_or(0);
        let doomed: Vec<u32> = self.items.values().filter(|i| ids.contains(&i.folder)).map(|i| i.id).collect();
        for item in &doomed {
            self.unstage(*item);
        }
        for f in &ids {
            self.folders.remove(f);
        }
        if ids.contains(&self.current) {
            self.current = parent;
        }
        doomed.len()
    }

    /// Adding an existing source is idempotent. Only explicit Move changes its destination.
    pub fn stage(&mut self, src: PathBuf, name: String, size: u64, is_dir: bool, folder: u32) -> bool {
        if !self.valid_folder(folder) || !crate::services::TransferService::windows_name_allowed(&name) || self.by_src.contains_key(&src) { return false; }
        // An atomic parent already covers every descendant. Never create overlapping moves.
        if src.ancestors().skip(1).any(|p| self.by_src.get(p).and_then(|id| self.items.get(id)).is_some_and(|i| i.is_dir)) { return false; }
        if is_dir && (self.by_src.keys().any(|p| p.starts_with(&src)) || self.folders.values().any(|f| f.source_origin.as_ref().is_some_and(|p| p.starts_with(&src)))) { return false; }
        let id = self.id();
        self.by_src.insert(src.clone(), id);
        *self.staged.borrow_mut().entry(src.clone()).or_default() += 1;
        self.items.insert(id, VItem { id, src, name, size, is_dir, folder });
        true
    }

    pub fn unstage(&mut self, id: u32) {
        if let Some(it) = self.items.remove(&id) {
            self.by_src.remove(&it.src);
            self.release_path(&it.src);
        }
    }

    pub fn move_item(&mut self, id: u32, folder: u32) {
        if self.valid_folder(folder) {
            if let Some(it) = self.items.get_mut(&id) {
                it.folder = folder;
            }
        }
    }

    /// Re-parents a folder; refuses to move it into itself or its own descendants.
    pub fn move_folder(&mut self, id: u32, new_parent: u32) -> bool {
        if !self.valid_folder(new_parent) || id == new_parent || self.descendants(id).contains(&new_parent) {
            return false;
        }
        let Some(name) = self.folders.get(&id).map(|f| f.name.to_lowercase()) else { return false };
        if self.folders.values().any(|f| f.id != id && f.parent == new_parent && f.name.to_lowercase() == name) {
            return false;
        }
        if let Some(f) = self.folders.get_mut(&id) {
            f.parent = new_parent;
        }
        true
    }

    pub fn breadcrumb(&self) -> Vec<(u32, String)> {
        let mut chain = vec![];
        let mut cur = self.current;
        while cur != 0 {
            match self.folders.get(&cur) {
                Some(f) => {
                    chain.push((f.id, f.name.clone()));
                    cur = f.parent;
                }
                None => break,
            }
        }
        chain.reverse();
        chain
    }

    pub fn parent_of_current(&self) -> u32 {
        self.folders.get(&self.current).map(|f| f.parent).unwrap_or(0)
    }

    /// recursive (item count, bytes) for every folder
    pub fn folder_stats(&self) -> HashMap<u32, (u32, u64)> {
        let mut m: HashMap<u32, (u32, u64)> = HashMap::new();
        // Accumulate direct items once, then propagate each folder's aggregate once.
        for item in self.items.values().filter(|item| item.folder != 0) {
            let entry = m.entry(item.folder).or_default();
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.saturating_add(item.size);
        }
        let mut remaining: HashMap<u32, usize> = self.folders.keys().map(|&id| (id, 0)).collect();
        for folder in self.folders.values() {
            if let Some(count) = remaining.get_mut(&folder.parent) { *count += 1; }
        }
        let mut leaves: Vec<u32> = remaining.iter().filter_map(|(&id, &count)| (count == 0).then_some(id)).collect();
        while let Some(id) = leaves.pop() {
            let parent = self.folders[&id].parent;
            if parent == 0 { continue; }
            if let Some((count, bytes)) = m.get(&id).copied() {
                let entry = m.entry(parent).or_default();
                entry.0 = entry.0.saturating_add(count);
                entry.1 = entry.1.saturating_add(bytes);
            }
            if let Some(left) = remaining.get_mut(&parent) {
                *left -= 1;
                if *left == 0 { leaves.push(parent); }
            }
        }
        m
    }

    pub fn path_of(&self, folder: u32) -> PathBuf {
        self.path_at(&self.drive, folder)
    }

    pub fn path_at(&self, root: &std::path::Path, folder: u32) -> PathBuf {
        let mut parts = vec![];
        let mut cur = folder;
        while cur != 0 {
            let Some(f) = self.folders.get(&cur) else { break };
            parts.push(f.name.clone());
            cur = f.parent;
        }
        parts.reverse();
        let mut p = root.to_path_buf();
        for s in parts {
            p.push(s);
        }
        p
    }

    pub fn conflicts(&self) -> HashMap<u32, &'static str> {
        let mut seen: HashMap<(u32, String), u32> = HashMap::new();
        let folder_names: HashSet<_> = self.folders.values()
            .map(|folder| (folder.parent, folder.name.to_lowercase()))
            .collect();
        let mut issues = HashMap::new();
        for item in self.items.values() {
            let key = (item.folder, item.name.to_lowercase());
            if folder_names.contains(&key) {
                issues.insert(item.id, "A planned folder uses this destination name");
            }
            if let Some(first) = seen.insert(key, item.id) {
                issues.insert(first, "Two or more items share a destination name");
                issues.insert(item.id, "Two or more items share a destination name");
            }
            if let Some(parent) = self.staged_parent(item) {
                issues.entry(parent.id).or_insert("This source folder contains another arranged item");
                issues.entry(item.id).or_insert("A parent of this source is also arranged");
            }
        }
        issues
    }

    fn staged_parent(&self, item: &VItem) -> Option<&VItem> {
        item.src.ancestors().skip(1)
            .filter_map(|path| self.by_src.get(path).and_then(|id| self.items.get(id)))
            .find(|parent| parent.is_dir)
    }

    pub fn incoming_bytes(&self, from_other_drive: impl Fn(&std::path::Path) -> bool) -> (u64, bool) {
        let mut bytes = 0u64;
        let mut estimated = false;
        for item in self.items.values().filter(|item| from_other_drive(&item.src)) {
            if self.staged_parent(item).is_some_and(|parent| from_other_drive(&parent.src)) { continue; }
            estimated |= item.is_dir;
            bytes = bytes.saturating_add(item.size);
        }
        (bytes, estimated)
    }

    pub fn totals(&self) -> (usize, u64) {
        (self.items.len(), self.items.values().map(|i| i.size).sum())
    }

    /// Everything the final "apply" step has to do. Not executed anywhere yet.
    #[allow(dead_code)]
    pub fn planned_moves(&self) -> Vec<PlannedMove> {
        self.items
            .values()
            .map(|i| PlannedMove {
                from: i.src.clone(),
                to: self.path_of(i.folder).join(&i.name),
                is_dir: i.is_dir,
            })
            .collect()
    }

    pub fn complete_transfer(&mut self, completed: &[u32]) {
        for &id in completed { self.unstage(id); }
        let stats = self.folder_stats();
        for folder in self.folders.values_mut() {
            if !stats.contains_key(&folder.id) { folder.source_origin = None; }
        }
        self.undo.clear();
        self.redo.clear();
    }

    pub fn clear(&mut self) {
        for path in self.by_src.keys() {
            self.release_path(path);
        }
        self.folders.clear();
        self.items.clear();
        self.by_src.clear();
        self.current = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> StagedPaths {
        Rc::new(RefCell::new(HashMap::new()))
    }

    #[test]
    fn restaging_does_not_change_destination_and_bulk_edits_undo_together() {
        let mut plan = Plan::new("dest".into(), paths());
        let folder = plan.ensure_path(0, "Photos");
        let first = PathBuf::from("source/a.jpg");
        assert!(plan.edit(|p| {
            assert!(p.stage(first.clone(), "a.jpg".into(), 10, false, folder));
            assert!(p.stage("source/b.jpg".into(), "b.jpg".into(), 10, false, folder));
        }));
        assert!(!plan.edit(|p| { assert!(!p.stage(first.clone(), "a.jpg".into(), 10, false, 0)); }));
        assert!(plan.items.values().all(|i| i.folder == folder));
        assert!(plan.undo());
        assert!(plan.items.is_empty());
        assert!(plan.redo());
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.remove_folder(0), 0);
        assert!(plan.ensure_folder(0, "CON").is_none());
    }

    #[test]
    fn expand_and_exclude_are_undoable_without_overlapping_moves() {
        let staged = paths();
        let mut plan = Plan::new("dest".into(), staged.clone());
        let root = PathBuf::from("source/photos");
        let child = root.join("keep.jpg");
        let sub = root.join("sub");
        assert!(plan.stage(root.clone(), "photos".into(), 30, true, 0));
        assert!(!plan.stage(child.clone(), "keep.jpg".into(), 10, false, 0));
        let id = plan.items.values().next().unwrap().id;
        assert!(plan.edit(|p| { assert!(p.expand_item(id, vec![(child.clone(), "keep.jpg".into(), 10, false), (sub.clone(), "sub".into(), 20, true)]).is_some()); }));
        assert!(plan.expanded_origins().contains(&root));
        assert!(!staged.borrow().contains_key(&root));
        let child_id = plan.items.values().find(|i| i.src == child).unwrap().id;
        assert!(plan.edit(|p| p.unstage(child_id)));
        assert!(!staged.borrow().contains_key(&child));
        assert!(plan.conflicts().is_empty());
        assert_eq!(plan.planned_moves().len(), 1);
        assert!(plan.undo());
        assert!(staged.borrow().contains_key(&child));
        assert!(plan.undo());
        assert!(staged.borrow().contains_key(&root));
        assert!(plan.expanded_origins().is_empty());
        assert!(plan.redo());
        assert!(plan.expanded_origins().contains(&root));
    }

    #[test]
    fn removing_expanded_subtree_releases_its_sources() {
        let staged = paths();
        let mut plan = Plan::new("dest".into(), staged.clone());
        let root = PathBuf::from("source/photos");
        let sub = root.join("sub");
        let file = sub.join("a.jpg");
        plan.stage(root.clone(), "photos".into(), 10, true, 0);
        let root_id = plan.items.values().next().unwrap().id;
        let root_folder = plan.expand_item(root_id, vec![(sub.clone(), "sub".into(), 10, true)]).unwrap();
        let sub_id = plan.items.values().next().unwrap().id;
        let sub_folder = plan.expand_item(sub_id, vec![(file.clone(), "a.jpg".into(), 10, false)]).unwrap();
        assert_eq!(plan.remove_folder(sub_folder), 1);
        assert!(plan.expanded_origins().contains(&root));
        assert!(!plan.expanded_origins().contains(&sub));
        assert!(!staged.borrow().contains_key(&file));
        assert!(plan.stage(sub, "sub".into(), 10, true, root_folder));
    }

    #[test]
    fn aggregate_folder_stats_and_descendants_preserve_nested_counts() {
        let mut plan = Plan::new("destination".into(), paths());
        let a = plan.ensure_path(0, "A");
        let b = plan.ensure_path(a, "B");
        let c = plan.ensure_path(b, "C");
        let empty = plan.ensure_path(a, "Empty");
        plan.stage("source/root.txt".into(), "root.txt".into(), 10, false, 0);
        plan.stage("source/a.txt".into(), "a.txt".into(), 20, false, a);
        plan.stage("source/c.txt".into(), "c.txt".into(), 30, false, c);
        let stats = plan.folder_stats();
        assert_eq!(stats.get(&a), Some(&(2, 50)));
        assert_eq!(stats.get(&b), Some(&(1, 30)));
        assert_eq!(stats.get(&c), Some(&(1, 30)));
        assert!(!stats.contains_key(&empty));
        assert!(!stats.contains_key(&0));
        assert!(!plan.move_folder(a, c));
        assert_eq!(plan.remove_folder(a), 2);
        assert_eq!(plan.items.len(), 1);
        assert!(plan.folders.is_empty());
    }

    #[test]
    #[ignore = "synthetic performance benchmark; run in release mode"]
    fn benchmark_large_plan() {
        use std::{hint::black_box, time::Instant};
        let mut plan = Plan::new("destination".into(), paths());
        let folder = plan.ensure_path(0, "A/B/C/D/E/F/G/H/I/J");
        for i in 0..250_000u32 {
            let name = format!("File_{:06}.txt", (i * 7919) % 250_003);
            plan.stage(PathBuf::from("source").join(&name), name, i as u64, false, folder);
        }
        let mut old = plan.items.values().collect::<Vec<_>>();
        let mut new = old.clone();
        let start = Instant::now();
        old.sort_by_key(|item| item.name.to_lowercase());
        let old_sort = start.elapsed();
        let start = Instant::now();
        new.sort_by_cached_key(|item| item.name.to_lowercase());
        let new_sort = start.elapsed();
        assert!(old.iter().zip(&new).all(|(a, b)| a.id == b.id));
        let start = Instant::now();
        let mut old_stats = HashMap::<u32, (u32, u64)>::new();
        for item in plan.items.values() {
            let mut cur = item.folder;
            while cur != 0 {
                let entry = old_stats.entry(cur).or_default();
                entry.0 += 1;
                entry.1 += item.size;
                cur = plan.folders[&cur].parent;
            }
        }
        let old_stats_time = start.elapsed();
        let start = Instant::now();
        let new_stats = black_box(plan.folder_stats());
        let new_stats_time = start.elapsed();
        assert_eq!(old_stats, new_stats);
        println!("250k items: old sort {old_sort:?}, cached sort {new_sort:?}; old stats {old_stats_time:?}, aggregate stats {new_stats_time:?}");
    }

    #[test]
    fn batch_undo_and_redo_update_cross_drive_staged_counts() {
        let staged = paths();
        let src = PathBuf::from("source/report.txt");
        let mut first = Plan::new("first".into(), staged.clone());
        let mut second = Plan::new("second".into(), staged.clone());
        assert!(first.edit(|plan| {
            let folder = plan.ensure_path(0, "Work/Drafts");
            plan.stage(src.clone(), "report.txt".into(), 5, false, folder);
        }));
        second.stage(src.clone(), "report.txt".into(), 5, false, 0);
        assert!(first.undo());
        assert!(first.folders.is_empty());
        assert_eq!(staged.borrow().get(&src), Some(&1));
        assert!(first.redo());
        assert_eq!(staged.borrow().get(&src), Some(&2));
        assert!(first.undo());
        assert!(first.edit(|plan| { plan.ensure_path(0, "Different"); }));
        assert!(!first.can_redo());
    }

    #[test]
    fn round_trip_keeps_destination_and_allows_subsequent_edits() {
        let staged = paths();
        let mut original = Plan::new("destination".into(), staged);
        let folder = original.ensure_path(0, "Work/Drafts");
        original.current = folder;
        original.stage("source/report.txt".into(), "report.txt".into(), 5, false, folder);
        let bytes = serde_json::to_vec(&original.snapshot()).unwrap();
        let new_paths = paths();
        let mut restored = Plan::new("destination".into(), new_paths.clone());
        restored.restore(serde_json::from_slice(&bytes).unwrap());
        assert_eq!(restored.current, folder);
        assert_eq!(restored.planned_moves()[0].to, PathBuf::from("destination").join("Work").join("Drafts").join("report.txt"));
        assert!(new_paths.borrow().contains_key(&PathBuf::from("source/report.txt")));
        let id = restored.items.values().next().unwrap().id;
        assert!(restored.ensure_path(0, "New") > id);
        assert!(!restored.can_undo());
    }

    #[test]
    fn rename_resolves_destination_conflicts_and_rejects_path_names() {
        let mut plan = Plan::new("destination".into(), paths());
        plan.ensure_path(0, "Report");
        plan.stage("source/report".into(), "report".into(), 5, false, 0);
        let id = *plan.items.keys().next().unwrap();
        assert!(plan.conflicts().contains_key(&id));
        assert!(!plan.rename_item(id, "../report.txt"));
        assert!(plan.rename_item(id, "report.txt"));
        assert!(plan.conflicts().is_empty());
        assert_eq!(plan.items[&id].src, PathBuf::from("source/report"));
    }

    #[test]
    fn source_overlap_flags_both_items_and_counts_incoming_bytes_once() {
        let mut plan = Plan::new("destination".into(), paths());
        plan.stage("source/folder".into(), "folder".into(), 120, true, 0);
        assert!(!plan.stage("source/folder/item.txt".into(), "item.txt".into(), 80, false, 0));
        assert!(plan.conflicts().is_empty());
        // Old saved plans may still contain overlaps. Keep the existing review protection.
        let mut legacy = plan.snapshot();
        legacy.items.insert(100, VItem { id: 100, src: "source/folder/item.txt".into(), name: "item.txt".into(), size: 80, is_dir: false, folder: 0 });
        plan.restore(legacy);
        assert_eq!(plan.conflicts().len(), 2);
        assert_eq!(plan.incoming_bytes(|_| true), (120, true));
    }
}
