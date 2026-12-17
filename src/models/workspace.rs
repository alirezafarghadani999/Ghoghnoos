use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

use super::template::clean_path;

#[derive(Clone, Debug)]
pub struct VFolder {
    pub id: u32,
    pub name: String,
    pub parent: u32,
}

#[derive(Clone, Debug)]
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

/// The "table" for one drive: a purely virtual folder tree + staged items.
/// Nothing here touches the disk — `planned_moves` is the hook for the final step.
pub struct Plan {
    pub drive: PathBuf,
    pub folders: BTreeMap<u32, VFolder>,
    pub items: BTreeMap<u32, VItem>,
    by_src: HashMap<PathBuf, u32>,
    pub current: u32,
    next_id: u32,
    staged: Rc<RefCell<HashSet<PathBuf>>>,
}

impl Plan {
    pub fn new(drive: PathBuf, staged: Rc<RefCell<HashSet<PathBuf>>>) -> Plan {
        Plan {
            drive,
            folders: BTreeMap::new(),
            items: BTreeMap::new(),
            by_src: HashMap::new(),
            current: 0,
            next_id: 1,
            staged,
        }
    }

    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn child_folders(&self, parent: u32) -> Vec<&VFolder> {
        let mut v: Vec<&VFolder> = self.folders.values().filter(|f| f.parent == parent).collect();
        v.sort_by_key(|f| f.name.to_lowercase());
        v
    }

    pub fn items_in(&self, folder: u32) -> Vec<u32> {
        let mut v: Vec<&VItem> = self.items.values().filter(|i| i.folder == folder).collect();
        v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        v.into_iter().map(|i| i.id).collect()
    }

    pub fn ensure_folder(&mut self, parent: u32, name: &str) -> Option<u32> {
        let name = clean_path(name).replace('/', "");
        if name.is_empty() {
            return None;
        }
        let lower = name.to_lowercase();
        if let Some(f) = self.folders.values().find(|f| f.parent == parent && f.name.to_lowercase() == lower) {
            return Some(f.id);
        }
        let id = self.id();
        self.folders.insert(id, VFolder { id, name, parent });
        Some(id)
    }

    pub fn ensure_path(&mut self, base: u32, path: &str) -> u32 {
        let mut cur = base;
        for part in clean_path(path).split('/').filter(|p| !p.is_empty()) {
            if let Some(id) = self.ensure_folder(cur, part) {
                cur = id;
            }
        }
        cur
    }

    pub fn rename_folder(&mut self, id: u32, name: &str) -> bool {
        let name = clean_path(name).replace('/', "");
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
        let mut out = vec![id];
        let mut i = 0;
        while i < out.len() {
            let cur = out[i];
            out.extend(self.folders.values().filter(|f| f.parent == cur).map(|f| f.id));
            i += 1;
        }
        out
    }

    /// Removes a folder, its sub-folders and un-stages everything inside. Returns items released.
    pub fn remove_folder(&mut self, id: u32) -> usize {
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

    /// Returns true when the item was new (false = it was already staged and got moved).
    pub fn stage(&mut self, src: PathBuf, name: String, size: u64, is_dir: bool, folder: u32) -> bool {
        if let Some(id) = self.by_src.get(&src).copied() {
            if let Some(it) = self.items.get_mut(&id) {
                it.folder = folder;
            }
            return false;
        }
        let id = self.id();
        self.by_src.insert(src.clone(), id);
        self.staged.borrow_mut().insert(src.clone());
        self.items.insert(id, VItem { id, src, name, size, is_dir, folder });
        true
    }

    pub fn unstage(&mut self, id: u32) {
        if let Some(it) = self.items.remove(&id) {
            self.by_src.remove(&it.src);
            self.staged.borrow_mut().remove(&it.src);
        }
    }

    pub fn move_item(&mut self, id: u32, folder: u32) {
        if let Some(it) = self.items.get_mut(&id) {
            it.folder = folder;
        }
    }

    /// Re-parents a folder; refuses to move it into itself or its own descendants.
    pub fn move_folder(&mut self, id: u32, new_parent: u32) -> bool {
        if id == new_parent || self.descendants(id).contains(&new_parent) {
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
        for it in self.items.values() {
            let mut cur = it.folder;
            while cur != 0 {
                let e = m.entry(cur).or_default();
                e.0 += 1;
                e.1 += it.size;
                cur = self.folders.get(&cur).map(|f| f.parent).unwrap_or(0);
            }
        }
        m
    }

    pub fn path_of(&self, folder: u32) -> PathBuf {
        let mut parts = vec![];
        let mut cur = folder;
        while cur != 0 {
            let Some(f) = self.folders.get(&cur) else { break };
            parts.push(f.name.clone());
            cur = f.parent;
        }
        parts.reverse();
        let mut p = self.drive.clone();
        for s in parts {
            p.push(s);
        }
        p
    }

    /// Items whose target (folder + name) collides with another staged item.
    pub fn clashes(&self) -> HashSet<u32> {
        let mut seen: HashMap<(u32, String), u32> = HashMap::new();
        let mut bad = HashSet::new();
        for it in self.items.values() {
            let key = (it.folder, it.name.to_lowercase());
            if let Some(first) = seen.get(&key) {
                bad.insert(*first);
                bad.insert(it.id);
            } else {
                seen.insert(key, it.id);
            }
        }
        bad
    }

    /// bytes that would have to be copied *into* this drive (items coming from elsewhere)
    pub fn incoming_bytes(&self) -> u64 {
        self.items.values().filter(|i| !i.src.starts_with(&self.drive)).map(|i| i.size).sum()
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

    pub fn clear(&mut self) {
        let srcs: Vec<PathBuf> = self.items.values().map(|i| i.src.clone()).collect();
        {
            let mut s = self.staged.borrow_mut();
            for p in srcs {
                s.remove(&p);
            }
        }
        self.folders.clear();
        self.items.clear();
        self.by_src.clear();
        self.current = 0;
    }
}
