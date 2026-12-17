use std::rc::Rc;

use slint::ComponentHandle;

use crate::{
    controllers::lib::AppState::{dir_item, lazy, rebind_left, Shared},
    services::FormatService::{format_count, format_size},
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
        a.on_folders_query(move |q| {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().fof.query = q.to_lowercase();
            refresh(&ui, &st);
        });
    }
}

/// Rebuilds the visible list: only folders that (recursively) hold files, filtered + sorted.
pub fn refresh(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    {
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        let dirs = s.scan.dirs.borrow();
        let mut idx: Vec<u32> = dirs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                (s.fof.depth == 0 || d.depth <= s.fof.depth)
                    && (s.fof.query.is_empty() || d.name.to_lowercase().contains(&s.fof.query))
            })
            .map(|(i, _)| i as u32)
            .collect();
        match s.fof.sort {
            0 => idx.sort_by(|a, b| dirs[*b as usize].size.cmp(&dirs[*a as usize].size)),
            1 => idx.sort_by(|a, b| dirs[*b as usize].total_files.cmp(&dirs[*a as usize].total_files)),
            _ => idx.sort_by_key(|i| dirs[*i as usize].name.to_lowercase()),
        }
        let total: u64 = idx.iter().map(|i| dirs[*i as usize].size).sum::<u64>();
        let _ = total;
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
                "{} folders with files{}",
                format_count(shown as u64),
                if shown != total_dirs { format!(" of {}", format_count(total_dirs as u64)) } else { String::new() }
            )
            .into(),
        );
        store.set_folders_hidden_text(
            if s.scan.empty_dirs > 0 {
                format!("{} empty hidden", format_count(s.scan.empty_dirs))
            } else {
                String::new()
            }
            .into(),
        );
    }
    bind(ui, st);
    let _ = rebind_left;
    let _ = format_size;
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    let (dirs, idx, staged, hide_staged) = {
        let s = st.borrow();
        (s.scan.dirs.clone(), s.dirs_idx.clone(), s.staged.clone(), s.hide_staged)
    };

    // Keep arranged folders out of the source list, but retain them in the plan.
    let visible_idx: Rc<Vec<u32>> = {
        let dirs_guard = dirs.borrow();
        let staged_guard = staged.borrow();
        Rc::new(idx.iter().copied().filter(|i| {
            dirs_guard.get(*i as usize).map(|d| !hide_staged || !staged_guard.contains(&d.path)).unwrap_or(false)
        }).collect())
    };
    let hidden_count = idx.len().saturating_sub(visible_idx.len());
    let max = visible_idx
        .iter()
        .filter_map(|i| dirs.try_borrow().ok().and_then(|d| d.get(*i as usize).map(|x| x.size)))
        .max()
        .unwrap_or(0);
    let n = visible_idx.len();
    ui.global::<Store>().set_folders_summary(
        if hidden_count > 0 {
            format!("{} visible · {} arranged hidden", format_count(n as u64), format_count(hidden_count as u64)).into()
        } else {
            format!("{} folders with files", format_count(n as u64)).into()
        },
    );
    let model = lazy(n, move |row| {
        let Ok(dirs) = dirs.try_borrow() else { return Default::default() };
        let Some(d) = dirs.get(visible_idx[row] as usize) else { return Default::default() };
        let is_staged = staged.try_borrow().map(|s| s.contains(&d.path)).unwrap_or(false);
        dir_item(d, visible_idx[row] as usize, is_staged, max)
    });
    ui.global::<Store>().set_folders(model);
}
