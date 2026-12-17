use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    controllers::{
        ContextController::WorkspaceController,
        lib::AppState::{file_item, lazy, Shared, LARGE},
    },
    models::category::Category,
    services::FormatService::{compact_count, format_count, format_size, now_secs},
    Actions, ChipStruct, Dashboard, Store,
};

const YEAR: u64 = 365 * 86400;
const WEEK: u64 = 7 * 86400;

pub fn FilesViewController(ui: &Dashboard, st: &Shared) {
    let a = ui.global::<Actions>();
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_files_category(move |key| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                let new = Category::from_key(key.as_str());
                s.ff.category = if s.ff.category == new { None } else { new };
                s.ff.ext = None;
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_files_ext(move |key| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                let k = key.to_string();
                s.ff.ext = if s.ff.ext.as_deref() == Some(k.as_str()) { None } else { Some(k) };
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_files_smart(move |key| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                s.ff.smart = if s.ff.smart == key.as_str() { String::new() } else { key.to_string() };
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_files_sort(move || {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                s.ff.sort = (s.ff.sort + 1) % 4;
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_files_query(move |q| {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().ff.query = q.to_lowercase();
            refresh(&ui, &st);
        });
    }
    {
        // "dump" everything that matches the current filter into a fresh virtual folder
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_stage_filtered(move || {
            let Some(ui) = weak.upgrade() else { return };
            WorkspaceController::stage_filtered(&ui, &st);
        });
    }
}

fn smart_ok(smart: &str, f: &crate::models::file::File, now: u64) -> bool {
    match smart {
        "dup" => f.dup,
        "large" => f.size >= LARGE,
        "old" => f.modified > 0 && now.saturating_sub(f.modified) > YEAR,
        "new" => f.modified > 0 && now.saturating_sub(f.modified) < WEEK,
        _ => true,
    }
}

pub fn filter_label(st: &crate::controllers::lib::AppState::AppState) -> String {
    if !st.ff.query.is_empty() {
        return "Search results".into();
    }
    if let Some(e) = &st.ff.ext {
        return if e.is_empty() { "No extension".into() } else { e.to_uppercase() };
    }
    match st.ff.smart.as_str() {
        "dup" => return "Possible duplicates".into(),
        "large" => return "Large files".into(),
        "old" => return "Old files".into(),
        "new" => return "Recent files".into(),
        _ => {}
    }
    st.ff.category.map(|c| c.label().to_string()).unwrap_or_else(|| "All files".into())
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let now = now_secs();
    {
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        let files_rc = s.scan.files.clone();
        let files = files_rc.borrow();

        // ---- filter + sort
        let mut idx: Vec<u32> = Vec::new();
        let (mut n_dup, mut n_large, mut n_old, mut n_new) = (0u64, 0u64, 0u64, 0u64);
        for (i, f) in files.iter().enumerate() {
            if f.dup { n_dup += 1; }
            if f.size >= LARGE { n_large += 1; }
            if f.modified > 0 && now.saturating_sub(f.modified) > YEAR { n_old += 1; }
            if f.modified > 0 && now.saturating_sub(f.modified) < WEEK { n_new += 1; }

            if s.ff.category.map_or(false, |c| f.category != c) { continue; }
            if let Some(e) = &s.ff.ext { if &f.extension != e { continue; } }
            if !s.ff.smart.is_empty() && !smart_ok(&s.ff.smart, f, now) { continue; }
            if !s.ff.query.is_empty() && !f.name.to_lowercase().contains(&s.ff.query) { continue; }
            idx.push(i as u32);
        }
        match s.ff.sort {
            0 => idx.sort_by(|a, b| files[*b as usize].size.cmp(&files[*a as usize].size)),
            1 => idx.sort_by(|a, b| files[*b as usize].modified.cmp(&files[*a as usize].modified)),
            2 => idx.sort_by_key(|i| {
                let m = files[*i as usize].modified;
                if m == 0 { u64::MAX } else { m }
            }),
            _ => idx.sort_by_key(|i| files[*i as usize].name.to_lowercase()),
        }
        let shown_size: u64 = idx.iter().map(|i| files[*i as usize].size).sum();
        let total = files.len();
        drop(files);

        // ---- chips
        let mut cats = vec![ChipStruct {
            key: "".into(),
            label: "All".into(),
            count_text: compact_count(total as u64).into(),
            selected: s.ff.category.is_none(),
        }];
        for c in Category::ALL {
            let n = s.scan.cat_counts[c.index()];
            if n > 0 {
                cats.push(ChipStruct {
                    key: c.key().into(),
                    label: c.label().into(),
                    count_text: compact_count(n as u64).into(),
                    selected: s.ff.category == Some(c),
                });
            }
        }
        store.set_categories(ModelRc::new(VecModel::from(cats)));

        let mut exts: Vec<(&String, &(u32, u64))> = s
            .scan
            .exts
            .iter()
            .filter(|(e, _)| s.ff.category.map_or(true, |c| Category::from_ext(e) == c))
            .collect();
        exts.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        let ext_chips: Vec<ChipStruct> = exts
            .into_iter()
            .take(80)
            .map(|(e, (n, _))| ChipStruct {
                key: e.as_str().into(),
                label: if e.is_empty() { "no ext".into() } else { format!(".{}", e).into() },
                count_text: compact_count(*n as u64).into(),
                selected: s.ff.ext.as_deref() == Some(e.as_str()),
            })
            .collect();
        store.set_extensions(ModelRc::new(VecModel::from(ext_chips)));

        let smart = [("dup", "Duplicates?", n_dup), ("large", "Large 100MB+", n_large), ("old", "Untouched 1y+", n_old), ("new", "This week", n_new)];
        let smart_chips: Vec<ChipStruct> = if total == 0 {
            vec![]
        } else {
            smart
                .iter()
                .map(|(k, l, n)| ChipStruct {
                    key: (*k).into(),
                    label: (*l).into(),
                    count_text: compact_count(*n).into(),
                    selected: s.ff.smart == *k,
                })
                .collect()
        };
        store.set_smart_chips(ModelRc::new(VecModel::from(smart_chips)));

        store.set_files_sort_label(["Biggest", "Newest", "Oldest", "A–Z"][s.ff.sort as usize].into());
        store.set_files_summary(
            format!("{} files · {}", format_count(idx.len() as u64), format_size(shown_size)).into(),
        );
        store.set_stage_label(
            if idx.is_empty() {
                String::new()
            } else {
                format!("Spread {} onto the table → \"{}\"", format_count(idx.len() as u64), filter_label(s))
            }
            .into(),
        );
        s.files_idx = Rc::new(idx);
    }
    bind(ui, st);
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    let (files, idx, staged, hide_staged, label) = {
        let s = st.borrow();
        (s.scan.files.clone(), s.files_idx.clone(), s.staged.clone(), s.hide_staged, filter_label(&s))
    };
    let now = now_secs();
    let (visible_idx, visible_size) = {
        let files_guard = files.borrow();
        let staged_guard = staged.borrow();
        let mut visible = Vec::with_capacity(idx.len());
        let mut bytes = 0u64;
        for id in idx.iter().copied() {
            let Some(file) = files_guard.get(id as usize) else { continue };
            if hide_staged && staged_guard.contains(&file.path) {
                continue;
            }
            visible.push(id);
            bytes = bytes.saturating_add(file.size);
        }
        (Rc::new(visible), bytes)
    };
    let hidden_count = idx.len().saturating_sub(visible_idx.len());
    let n = visible_idx.len();
    ui.global::<Store>().set_files_summary(
        if hidden_count > 0 {
            format!("{} visible · {} arranged hidden · {}", format_count(n as u64), format_count(hidden_count as u64), format_size(visible_size)).into()
        } else {
            format!("{} files · {}", format_count(n as u64), format_size(visible_size)).into()
        },
    );
    let stage_label = if n == 0 {
        String::new()
    } else {
        format!("Spread {} onto the table → \"{}\"", format_count(n as u64), label)
    };
    ui.global::<Store>().set_stage_label(stage_label.into());
    let model = lazy(n, move |row| {
        let Ok(files) = files.try_borrow() else { return Default::default() };
        let id = visible_idx[row] as usize;
        let Some(f) = files.get(id) else { return Default::default() };
        let is_staged = staged.try_borrow().map(|s| s.contains(&f.path)).unwrap_or(false);
        file_item(f, id, is_staged, now)
    });
    ui.global::<Store>().set_files(model);
}
