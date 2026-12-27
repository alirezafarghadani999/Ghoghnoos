use std::{collections::{HashMap, HashSet}, path::PathBuf, rc::Rc};

use slint::ComponentHandle;

use crate::{
    controllers::lib::AppState::{dir_item, lazy, Shared},
    services::FormatService::format_count,
    Actions, Dashboard, Store,
};

pub fn FoldersViewController(ui: &Dashboard, st: &Shared) {
    let a = ui.global::<Actions>();
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_folders_sort(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().fof.sort = i as u8;
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_folders_depth(move || {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                s.fof.depth = (s.fof.depth + 1) % 4;
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_folders_toggle(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            let path = PathBuf::from(path.as_str());
            let mut s = st.borrow_mut();
            if !s.folder_expanded.remove(&path) { s.folder_expanded.insert(path); }
            drop(s);
            bind(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_folders_query(move |q| {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = st.borrow_mut();
            let query = q.to_lowercase();
            if s.fof.query != query {
                s.fof.query = query;
                s.folders_search_due = Some(std::time::Instant::now() + std::time::Duration::from_millis(160));
            }
        });
    }
}

/// Rebuilds the visible list: folders in the active scope, filtered + sorted.
pub fn refresh(ui: &Dashboard, st: &Shared) {
    st.borrow_mut().folders_search_due = None;
    let store = ui.global::<Store>();
    {
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        let dirs = s.scan.dirs.borrow();
        let mut idx: Vec<u32> = dirs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                crate::services::TransferService::plan_source_allowed(&d.path)
                    && s.source_in_scope(&d.path, true)
                    && (s.fof.depth == 0 || d.depth <= s.fof.depth)
            })
            .map(|(i, _)| i as u32)
            .collect();
        match s.fof.sort {
            0 => idx.sort_by(|a, b| dirs[*b as usize].size.cmp(&dirs[*a as usize].size)),
            1 => idx.sort_by(|a, b| dirs[*b as usize].total_files.cmp(&dirs[*a as usize].total_files)),
            _ => idx.sort_by_cached_key(|i| dirs[*i as usize].name.to_lowercase()),
        }
        let shown = idx.len();
        let total_dirs = dirs.len();
        drop(dirs);
        s.dirs_idx = std::rc::Rc::new(idx);

        store.set_folders_sort(s.fof.sort as i32);
        store.set_folders_depth_label(
            match s.fof.depth {
                0 => "All levels".to_string(),
                n => format!("Level 1–{}", n),
            }
            .as_str()
            .into(),
        );
        store.set_folders_summary(
            format!(
                "{} folders{}",
                format_count(shown as u64),
                if shown != total_dirs { format!(" of {}", format_count(total_dirs as u64)) } else { String::new() }
            )
            .into(),
        );
        store.set_folders_hidden_text(
            if s.scan.empty_dirs > 0 {
                format!("{} empty", format_count(s.scan.empty_dirs))
            } else {
                String::new()
            }
            .into(),
        );
    }
    bind(ui, st);
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    let (dirs, idx, staged, hide_staged, unavailable, expanded, origins, query) = {
        let s = st.borrow();
        (s.scan.dirs.clone(), s.dirs_idx.clone(), s.staged.clone(), s.hide_staged,
         s.unavailable_sources.clone(), s.folder_expanded.clone(),
         s.plan().map(|p| p.borrow().expanded_origins()).unwrap_or_default(), s.fof.query.clone())
    };
    // Build parent links from paths, not scan order. Sibling order follows the chosen sort.
    let (rows, hidden_count, eligible_count, max) = {
        let dirs = dirs.borrow();
        let staged = staged.borrow();
        let eligible: Vec<u32> = idx.iter().copied().filter(|i| {
            let Some(d) = dirs.get(*i as usize) else { return false };
            !unavailable.contains(&d.path) && (!hide_staged || !(origins.contains(&d.path) || d.path.ancestors().any(|p| staged.contains_key(p))))
        }).collect();
        let paths: HashMap<_, _> = eligible.iter().map(|&i| (dirs[i as usize].path.as_path(), i)).collect();
        let parents: HashMap<_, _> = eligible.iter().map(|&i| (i, dirs[i as usize].path.ancestors().skip(1).find_map(|p| paths.get(p).copied()))).collect();
        let mut matched = HashSet::new();
        if !query.is_empty() {
            for &i in &eligible {
                let d = &dirs[i as usize];
                if d.name.to_lowercase().contains(&query) || d.path.to_string_lossy().to_lowercase().contains(&query) {
                    let mut current = Some(i);
                    while let Some(id) = current {
                        if !matched.insert(id) { break; }
                        current = parents[&id];
                    }
                }
            }
        }
        let mut children: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
        for &i in &eligible {
            if query.is_empty() || matched.contains(&i) { children.entry(parents[&i]).or_default().push(i); }
        }
        let mut stack: Vec<_> = children.get(&None).into_iter().flatten().rev().map(|&i| (i, 0i32)).collect();
        let mut rows = Vec::new();
        while let Some((id, depth)) = stack.pop() {
            let kids = children.get(&Some(id));
            let has_children = kids.is_some_and(|k| !k.is_empty());
            let is_open = has_children && (!query.is_empty() || expanded.contains(&dirs[id as usize].path));
            rows.push((id, depth, has_children, is_open));
            if is_open { if let Some(kids) = kids { stack.extend(kids.iter().rev().map(|&i| (i, depth + 1))); } }
        }
        let max = eligible.iter().map(|&i| dirs[i as usize].size).max().unwrap_or(0);
        (rows, idx.len().saturating_sub(eligible.len()), eligible.len(), max)
    };
    let n = rows.len();
    ui.global::<Store>().set_folders_summary(format!("{} shown · {} available", format_count(n as u64), format_count(eligible_count as u64)).into());
    ui.global::<Store>().set_folders_hidden_text(if hidden_count > 0 { format!("{} hidden", format_count(hidden_count as u64)).into() } else { "".into() });
    let model = lazy(n, move |row| {
        let Ok(dirs) = dirs.try_borrow() else { return Default::default() };
        let (id, depth, has_children, is_open) = rows[row];
        let Some(d) = dirs.get(id as usize) else { return Default::default() };
        let is_staged = origins.contains(&d.path) || staged.try_borrow().map(|s| d.path.ancestors().any(|p| s.contains_key(p))).unwrap_or(false);
        let mut item = dir_item(d, id as usize, is_staged, max);
        item.depth = depth;
        item.tree_expandable = has_children;
        item.tree_expanded = is_open;
        item
    });
    ui.global::<Store>().set_folders(model);
}
