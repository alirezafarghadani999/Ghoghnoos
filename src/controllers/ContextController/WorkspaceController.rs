use std::{collections::{HashMap, HashSet}, path::PathBuf, rc::Rc};

use slint::{ComponentHandle, DataTransfer, ModelRc, SharedString, VecModel};

use crate::{
    controllers::{
        ContextController::FilesViewController,
        lib::AppState::{lazy, rebind_left, refresh_drives, toast, Shared},
    },
    services::FormatService::{format_count, format_size},
    Actions, CrumbStruct, Dashboard, ItemStruct, Store, WFolderStruct,
};

pub fn WorkspaceController(ui: &Dashboard, st: &Shared) {
    refresh(ui, st);
    let a = ui.global::<Actions>();

    // ---- drag payloads: "F|path", "D|path", "W|itemId", "V|folderId"
    a.on_make_drag(|s| DataTransfer::from(s));
    {
        a.on_accepts_drop(move |data, _target| {
            data.plain_text()
                .map(|t| {
                    let t = t.as_str();
                    t.starts_with("F|") || t.starts_with("D|") || t.starts_with("W|") || t.starts_with("V|")
                })
                .unwrap_or(false)
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_drop_on(move |data, target| {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(text) = data.plain_text() else { return };
            let text = text.to_string();
            let (kind, value) = text.split_at(2);
            let target = target.max(0) as u32;
            match kind {
                "F|" => stage(&ui, &st, PathBuf::from(value), false, Some(target)),
                "D|" => stage(&ui, &st, PathBuf::from(value), true, Some(target)),
                "W|" => {
                    if let (Some(plan), Ok(id)) = (st.borrow().plan(), value.parse::<u32>()) {
                        plan.borrow_mut().move_item(id, target);
                    }
                    refresh(&ui, &st);
                }
                "V|" => {
                    if let (Some(plan), Ok(id)) = (st.borrow().plan(), value.parse::<u32>()) {
                        if !plan.borrow_mut().move_folder(id, target) {
                            drop(plan);
                            toast(&ui, &st, "Can't move a folder there");
                        }
                    }
                    refresh(&ui, &st);
                }
                _ => {}
            }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_stage_path(move |path, is_dir| {
            let Some(ui) = weak.upgrade() else { return };
            stage(&ui, &st, PathBuf::from(path.as_str()), is_dir, None);
        });
    }

    // ---- target drive
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_select_target_drive(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                if i < 0 || i as usize >= s.drives.len() {
                    return;
                }
                s.target = i as usize;
            }
            refresh(&ui, &st);
        });
    }

    // ---- navigation / folder management
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_open(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(plan) = st.borrow().plan() {
                plan.borrow_mut().current = id.max(0) as u32;
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_up(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(plan) = st.borrow().plan() {
                let mut p = plan.borrow_mut();
                p.current = p.parent_of_current();
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_new_folder(move |name| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(plan) = st.borrow().plan() {
                let mut p = plan.borrow_mut();
                let cur = p.current;
                p.ensure_path(cur, name.as_str());
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_rename_folder(move |id, name| {
            let Some(ui) = weak.upgrade() else { return };
            let ok = st
                .borrow()
                .plan()
                .map(|p| p.borrow_mut().rename_folder(id as u32, name.as_str()))
                .unwrap_or(false);
            refresh(&ui, &st);
            if !ok {
                toast(&ui, &st, "That name is empty or already used here");
            }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_delete_folder(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let n = st.borrow().plan().map(|p| p.borrow_mut().remove_folder(id as u32)).unwrap_or(0);
            refresh(&ui, &st);
            rebind_left(&ui, &st);
            if n > 0 {
                toast(&ui, &st, &format!("Folder removed · {} items released", format_count(n as u64)));
            }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_unstage(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(plan) = st.borrow().plan() {
                plan.borrow_mut().unstage(id as u32);
            }
            refresh(&ui, &st);
            rebind_left(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_ws_clear(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(plan) = st.borrow().plan() {
                plan.borrow_mut().clear();
            }
            refresh(&ui, &st);
            rebind_left(&ui, &st);
            toast(&ui, &st, "Table cleared");
        });
    }
}

/// Puts a real file/folder onto the table. `folder` = target virtual folder (None = current one).
pub fn stage(ui: &Dashboard, st: &Shared, path: PathBuf, is_dir: bool, folder: Option<u32>) {
    let Some(plan) = st.borrow().plan() else { return };
    let (size, name) = {
        let s = st.borrow();
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string());
        let size = if is_dir {
            // use the scan result when we have it
            s.scan
                .dirs
                .borrow()
                .iter()
                .find(|d| d.path == path)
                .map(|d| d.size)
                .unwrap_or_else(|| bounded_dir_size(&path))
        } else {
            std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
        };
        (size, name)
    };
    let is_new = {
        let mut p = plan.borrow_mut();
        let target = folder.unwrap_or(p.current);
        p.stage(path, name, size, is_dir, target)
    };
    refresh(ui, st);
    rebind_left(ui, st);
    let _ = is_new;
}

/// Size of a folder that was never scanned. Gives up (returns what it has) after 150 ms / 40k entries
/// so a huge folder can never freeze the UI.
fn bounded_dir_size(root: &std::path::Path) -> u64 {
    let start = std::time::Instant::now();
    let (mut total, mut seen) = (0u64, 0usize);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 40_000 || start.elapsed().as_millis() > 150 {
                return total;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(e.path());
            } else if let Ok(md) = e.metadata() {
                total += md.len();
            }
        }
    }
    total
}

/// Everything matching the current Files filter goes into a new folder named after the filter.
pub fn stage_filtered(ui: &Dashboard, st: &Shared) {
    let Some(plan) = st.borrow().plan() else { return };
    let (idx, files, label, staged) = {
        let s = st.borrow();
        (s.files_idx.clone(), s.scan.files.clone(), FilesViewController::filter_label(&s), s.staged.clone())
    };
    let mut added = 0u64;
    {
        let mut p = plan.borrow_mut();
        let cur = p.current;
        let Some(folder) = p.ensure_folder(cur, &label) else { return };
        let files = files.borrow();
        for i in idx.iter() {
            let Some(f) = files.get(*i as usize) else { continue };
            if staged.borrow().contains(&f.path) {
                continue;
            }
            if p.stage(f.path.clone(), f.name.clone(), f.size, false, folder) {
                added += 1;
            }
        }
    }
    refresh(ui, st);
    rebind_left(ui, st);
    toast(ui, st, &format!("{} files spread onto the table", format_count(added)));
}

fn collect_nav_folders(
    plan: &crate::models::workspace::Plan,
    parent: u32,
    depth: i32,
    stats: &HashMap<u32, (u32, u64)>,
    out: &mut Vec<WFolderStruct>,
) {
    for folder in plan.child_folders(parent) {
        let (count, bytes) = stats.get(&folder.id).copied().unwrap_or((0, 0));
        out.push(WFolderStruct {
            id: folder.id as i32,
            parent_id: folder.parent as i32,
            depth,
            name: folder.name.as_str().into(),
            count_text: if count == 0 {
                "empty".into()
            } else if count == 1 {
                "1 item".into()
            } else {
                format!("{} items", format_count(count as u64)).into()
            },
            size_text: if count == 0 { SharedString::default() } else { format_size(bytes).into() },
            items: count as i32,
        });
        collect_nav_folders(plan, folder.id, depth + 1, stats, out);
    }
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    refresh_drives(ui, st);
    let store = ui.global::<Store>();
    let s = st.borrow();
    let (Some(plan_rc), Some(drive)) = (s.plan(), s.drives.get(s.target)) else {
        return;
    };
    let plan = plan_rc.borrow();

    // crumbs
    let mut crumbs = vec![CrumbStruct { id: 0, name: drive.title().into() }];
    crumbs.extend(plan.breadcrumb().into_iter().map(|(id, name)| CrumbStruct { id: id as i32, name: name.into() }));
    store.set_ws_crumbs(ModelRc::new(VecModel::from(crumbs)));
    store.set_ws_current(plan.current as i32);

    // folder tiles
    let stats = plan.folder_stats();
    let mut nav_folders = Vec::new();
    collect_nav_folders(&plan, 0, 0, &stats, &mut nav_folders);
    store.set_ws_nav_folders(ModelRc::new(VecModel::from(nav_folders)));

    let tiles: Vec<WFolderStruct> = plan
        .child_folders(plan.current)
        .into_iter()
        .map(|f| {
            let (n, bytes) = stats.get(&f.id).copied().unwrap_or((0, 0));
            WFolderStruct {
                id: f.id as i32,
                parent_id: f.parent as i32,
                depth: 0,
                name: f.name.as_str().into(),
                count_text: if n == 0 { "empty".into() } else { if n == 1 { "1 item".into() } else { format!("{} items", format_count(n as u64)).into() } },
                size_text: if n == 0 { SharedString::default() } else { format_size(bytes).into() },
                items: n as i32,
            }
        })
        .collect();
    store.set_ws_folders(ModelRc::new(VecModel::from(tiles)));

    // items in the open folder (lazy)
    let ids = Rc::new(plan.items_in(plan.current));
    let clashes: Rc<HashSet<u32>> = Rc::new(plan.clashes());
    store.set_ws_clashes(clashes.len() as i32);
    let plan_for_rows = plan_rc.clone();
    let clash_rows = clashes.clone();
    let n = ids.len();
    store.set_ws_items(lazy(n, move |row| {
        let Ok(p) = plan_for_rows.try_borrow() else { return ItemStruct::default() };
        let Some(it) = p.items.get(&ids[row]) else { return ItemStruct::default() };
        ItemStruct {
            id: it.id as i32,
            name: it.name.as_str().into(),
            path: it.src.to_string_lossy().as_ref().into(),
            size_text: if it.size == 0 && it.is_dir { "size unknown".into() } else { format_size(it.size).into() },
            is_dir: it.is_dir,
            tag: if clash_rows.contains(&it.id) { "clash".into() } else { "".into() },
            ..Default::default()
        }
    }));

    // capacity
    let incoming = plan.incoming_bytes();
    let used = drive.used();
    let total = drive.size.max(1);
    let over = incoming > drive.available_space;
    store.set_ws_used_ratio(used as f32 / total as f32);
    store.set_ws_planned_ratio(incoming as f32 / total as f32);
    store.set_ws_over_capacity(over);
    store.set_ws_capacity_text(format!("{} used of {}", format_size(used), format_size(drive.size)).into());
    let (count, bytes) = plan.totals();
    store.set_ws_planned_text(
        if over {
            format!("+{} incoming · won't fit", format_size(incoming))
        } else if incoming > 0 {
            format!("+{} incoming · {:.0}% full", format_size(incoming), (used + incoming) as f64 / total as f64 * 100.0)
        } else if count > 0 {
            "rearranged in place · no extra space".to_string()
        } else {
            String::new()
        }
        .into(),
    );
    store.set_ws_total_items(count as i32);
    store.set_ws_summary_text(
        if count == 0 && plan.folders.is_empty() {
            "Nothing on the table yet".to_string()
        } else {
            format!(
                "{} folder{} · {} item{} · {}",
                format_count(plan.folders.len() as u64),
                if plan.folders.len() == 1 { "" } else { "s" },
                format_count(count as u64),
                if count == 1 { "" } else { "s" },
                format_size(bytes)
            )
        }
        .into(),
    );
}
