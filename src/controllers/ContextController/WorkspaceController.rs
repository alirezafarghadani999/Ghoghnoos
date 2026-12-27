use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::mpsc};

use slint::{ComponentHandle, DataTransfer, Model, ModelRc, SharedString, VecModel};

use crate::{
    controllers::{
        ContextController::FilesViewController,
        lib::AppState::{lazy, rebind_left, refresh_drives, toast, Shared},
    },
    services::{FormatService::{format_count, format_size}, TransferService},
    Actions, CrumbStruct, Dashboard, ItemStruct, Store, WFolderStruct,
};

type FolderChildren = Vec<(PathBuf, String, u64, bool)>;

pub struct FolderOpenJob {
    plan: Rc<RefCell<crate::models::workspace::Plan>>,
    item: crate::models::workspace::VItem,
    rx: mpsc::Receiver<Result<FolderChildren, String>>,
}

pub fn WorkspaceController(ui: &Dashboard, st: &Shared) {
    refresh(ui, st);
    let a = ui.global::<Actions>();

    macro_rules! on {
        ($callback:ident, |$ui:ident, $state:ident $(, $arg:ident)*| $body:block) => {{
            let (weak, state) = (ui.as_weak(), st.clone());
            a.$callback(move |$($arg),*| {
                let Some($ui) = weak.upgrade() else { return };
                let $state = &state;
                $body
            });
        }};
    }

    on!(on_selection_mode, |ui, st, kind| {
        if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active != 0 { return; }
        let Ok(kind) = usize::try_from(kind) else { return };
        let mut s = st.borrow_mut();
        let Some(selection) = s.selections.get_mut(kind) else { return };
        selection.active = !selection.active;
        selection.clear();
        selection.publish(&ui, kind);
    });
    on!(on_selection_toggle, |ui, st, kind, row| {
        if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active != 0 { return; }
        let Ok(kind) = usize::try_from(kind) else { return };
        let mut s = st.borrow_mut();
        let Some(selection) = s.selections.get_mut(kind) else { return };
        selection.toggle(row);
        selection.publish(&ui, kind);
    });
    on!(on_selection_all, |ui, st, kind| {
        if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active != 0 { return; }
        let Ok(kind) = usize::try_from(kind) else { return };
        let mut s = st.borrow_mut();
        let Some(selection) = s.selections.get_mut(kind) else { return };
        selection.all();
        selection.publish(&ui, kind);
    });
    on!(on_selection_clear, |ui, st, kind| {
        let Ok(kind) = usize::try_from(kind) else { return };
        let mut s = st.borrow_mut();
        let Some(selection) = s.selections.get_mut(kind) else { return };
        selection.clear();
        selection.publish(&ui, kind);
    });
    on!(on_stage_selected, |ui, st, kind| {
        if kind == 0 || kind == 1 { stage_selected(&ui, st, kind as usize); }
    });
    on!(on_board_remove_selected, |ui, st| {
        if st.borrow().workspace_search_due.is_some() { refresh_contents(&ui, st); toast(&ui, st, "Search updated · check selection again"); return; }
        let ids = st.borrow().selections[2].ids();
        if ids.is_empty() { return; }
        if edit(&ui, st, |plan| { for id in &ids { plan.unstage(*id as u32); } }) {
            { let mut s = st.borrow_mut(); s.selections[2].reset(); s.selections[2].publish(&ui, 2); }
            toast(&ui, st, &format!("{} removed from plan · Undo is available", ids.len()));
        }
    });
    on!(on_board_move_selected, |ui, st, folder| {
        if st.borrow().workspace_search_due.is_some() { refresh_contents(&ui, st); toast(&ui, st, "Search updated · check selection again"); return; }
        let Ok(folder) = u32::try_from(folder) else { return };
        let ids = st.borrow().selections[2].ids();
        if ids.is_empty() { return; }
        if edit(&ui, st, |plan| { if plan.valid_folder(folder) { for id in &ids { plan.move_item(*id as u32, folder); } } }) {
            navigate(&ui, st, folder);
            { let mut s = st.borrow_mut(); s.selections[2].reset(); s.selections[2].publish(&ui, 2); }
            toast(&ui, st, &format!("{} items rearranged · no files moved", ids.len()));
        }
    });

    on!(on_load_move_history, |ui, st| {
        let roots = {
            let s = st.borrow();
            if s.scan.all_drives { s.drives.iter().map(|d| d.mount.clone()).collect::<Vec<_>>() }
            else { s.scan.root.iter().cloned().collect() }
        };
        let store = ui.global::<Store>();
        let revision = store.get_scope_revision();
        store.set_experience_moves(ModelRc::default());
        store.set_experience_moves_status("Loading move history…".into());
        let weak = ui.as_weak();
        if std::thread::Builder::new().name("ghoghnoos-history".into()).spawn(move || {
            let result = TransferService::snapshot::recent_moves(&roots);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let store = ui.global::<Store>();
                if store.get_scope_revision() != revision { return; }
                match result {
                    Ok(moves) => {
                        store.set_experience_moves_status(if moves.is_empty() { "No recorded same-drive moves for this scope".into() } else { format!("{} recent recorded moves · newest first", moves.len()).into() });
                        let rows = moves.into_iter().enumerate().map(|(i, (from, to))| crate::ToolRow {
                            id: i as i32, title: from.to_string_lossy().as_ref().into(), detail: to.to_string_lossy().as_ref().into(), ..Default::default()
                        }).collect::<Vec<_>>();
                        store.set_experience_moves(ModelRc::new(VecModel::from(rows)));
                    }
                    Err(error) => store.set_experience_moves_status(error.to_string().into()),
                }
            });
        }).is_err() { store.set_experience_moves_status("Could not load move history".into()); }
    });

    on!(on_browse_category, |ui, st, category| {
        let Some(cat) = crate::models::category::Category::ALL.get(category as usize).copied() else { return };
        { let mut s = st.borrow_mut(); s.ff.category = Some(cat); s.ff.ext = None; s.ff.smart.clear(); s.ff.query.clear(); }
        ui.global::<Store>().set_focus_mode(false);
        ui.global::<Store>().set_view_id(2);
        FilesViewController::refresh(&ui, st);
    });
    on!(on_suggest_category, |ui, st, category| {
        if ui.global::<Store>().get_scope_picking_folder() { toast(&ui, st, "Choose your folder scope first"); return; }
        let Some(cat) = crate::models::category::Category::ALL.get(category as usize).copied() else { return };
        let candidates = {
            let s = st.borrow();
            if s.scan.running { return; }
            let files = s.scan.files.borrow();
            let staged = s.staged.borrow();
            files.iter().filter(|f| s.source_in_scope(&f.path, false) && f.category == cat && !f.path.ancestors().any(|p| staged.contains_key(p)) && !s.unavailable_sources.contains(&f.path) && TransferService::plan_source_allowed(&f.path)).take(250).cloned().collect::<Vec<_>>()
        };
        if candidates.is_empty() { return; }
        let mut added = 0;
        edit(&ui, st, |plan| {
            let Some(folder) = plan.ensure_folder(0, cat.label()) else { return };
            for f in candidates { if plan.stage(f.path, f.name, f.size, false, folder) { added += 1; } }
        });
        if added > 0 {
            let store = ui.global::<Store>();
            store.set_ws_add_pulse(store.get_ws_add_pulse().wrapping_add(1));
            toast(&ui, st, &format!("{} suggestions added to the plan", added));
        }
    });
    a.on_make_drag(DataTransfer::from);
    {
        let (weak, state) = (ui.as_weak(), st.clone());
        a.on_accepts_drop(move |data, _| {
            let Some(ui) = weak.upgrade() else { return false };
            if ui.global::<Store>().get_scope_picking_folder() { return false; }
            let Ok(text) = data.plain_text() else { return false };
            let Some((kind, value)) = drag_parts(text.as_str()) else { return false };
            if kind == "F" || kind == "D" {
                let Some(path) = TransferService::local_path(std::path::Path::new(value)) else { return false };
                state.try_borrow().ok().is_some_and(|s| s.source_in_scope(&path, kind == "D"))
            } else { true }
        });
    }
    on!(on_drop_on, |ui, st, data, target| {
        let Ok(text) = data.plain_text() else { return };
        let Some((kind, value)) = drag_parts(text.as_str()) else { return };
        let Ok(target) = u32::try_from(target) else { return };
        match kind {
            "F" | "D" => stage(&ui, st, PathBuf::from(value), kind == "D", Some(target)),
            "W" => {
                if let Ok(id) = value.parse() { edit(&ui, st, |plan| plan.move_item(id, target)); }
            }
            "V" => {
                let Ok(id) = value.parse() else { return };
                let mut valid = false;
                edit(&ui, st, |plan| { valid = plan.move_folder(id, target); });
                if !valid { toast(&ui, st, "Can't move a folder there"); }
            }
            _ => {}
        }
    });
    on!(on_stage_path, |ui, st, path, is_dir| {
        stage(&ui, st, PathBuf::from(path.as_str()), is_dir, None);
    });
    on!(on_select_target_drive, |ui, st, index| {
        let Ok(index) = usize::try_from(index) else { return };
        {
            let mut s = st.borrow_mut();
            if s.tools.active != 0 || s.scope_kind() == 1 || s.scope_kind() == 2 || ui.global::<Store>().get_scope_picking_folder() || index >= s.drives.len() || s.target == index { return; }
            s.set_target(index);
            s.workspace.selected = None;
            s.workspace.query.clear();
            s.workspace.review = false;
            s.workspace.conflicts_only = false;
            s.workspace_search_due = None;
            s.mark_workspace_dirty();
        }
        refresh(&ui, st);
        rebind_left(&ui, st);
        if st.borrow().editing.is_some() {
            let s = st.borrow();
            ui.global::<Store>().set_edit_apply_label(format!("Apply to {}", s.drives[index].title()).into());
        }
    });
    on!(on_ws_open, |ui, st, id| {
        let Ok(id) = u32::try_from(id) else { return };
        navigate(&ui, st, id);
    });
    on!(on_ws_open_item, |ui, st, id| {
        let Ok(id) = u32::try_from(id) else { return };
        open_item(&ui, st, id);
    });
    on!(on_ws_up, |ui, st| {
        let Some(plan) = st.borrow().plan() else { return };
        let parent = plan.borrow().parent_of_current();
        navigate(&ui, st, parent);
    });
    on!(on_ws_use_existing_folder, |ui, st, path| {
        if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active != 0 { return; }
        let Some(path) = TransferService::local_path(std::path::Path::new(path.as_str())) else { return };
        let Some(policy) = st.borrow().destination_policy() else { return };
        let Ok(relative) = path.strip_prefix(&policy.output) else { toast(&ui, st, "This folder is outside the destination scope"); return };
        if !path.is_dir() || !TransferService::browse_allowed(&path) { toast(&ui, st, "This folder is unavailable or protected"); return; }
        if relative.as_os_str().is_empty() { navigate(&ui, st, 0); return; }
        let Some(parts) = relative.iter().map(|p| p.to_str()).collect::<Option<Vec<_>>>() else { return };
        if parts.iter().any(|p| !TransferService::windows_name_allowed(p)) { return; }
        let mut target = 0;
        edit(&ui, st, |plan| { target = plan.ensure_path(0, &parts.join("/")); });
        if target != 0 { navigate(&ui, st, target); toast(&ui, st, "Existing folder selected · no files moved"); }
    });
    {
        let (weak, state) = (ui.as_weak(), st.clone());
        a.on_ws_new_folder(move |name| {
        let Some(ui) = weak.upgrade() else { return false };
        let st = &state;
        if name.as_str().split(['/', '\\']).any(|part| !TransferService::windows_name_allowed(part)) {
            toast(&ui, st, "Enter a valid folder name or relative path");
            return false;
        }
        if matches!(st.borrow().tools.active, 1 | 5) || st.borrow().plan().is_none() || ui.global::<Store>().get_scope_picking_folder() { return false; }
        let mut valid = false;
        edit(&ui, st, |plan| { let base = plan.current; valid = plan.ensure_path(base, name.as_str()) != base; });
        valid
        });
    }
    on!(on_ws_rename_folder, |ui, st, id, name| {
        let mut valid = false;
        edit(&ui, st, |plan| { valid = plan.rename_folder(id as u32, name.as_str()); });
        if !valid { toast(&ui, st, "That name is empty or already used here"); }
    });
    on!(on_ws_delete_folder, |ui, st, id| {
        if edit(&ui, st, |plan| { plan.remove_folder(id as u32); }) {
            toast(&ui, st, "Folder removed from the plan · Undo is available");
        }
    });
    on!(on_ws_rename_item, |ui, st, id, name| {
        let mut valid = false;
        edit(&ui, st, |plan| { valid = plan.rename_item(id as u32, name.as_str()); });
        if !valid { toast(&ui, st, "Choose a valid name without a path"); }
        else { ui.global::<Actions>().invoke_ws_select_item(-1); }
    });
    on!(on_ws_move_item, |ui, st, id, folder| {
        if edit(&ui, st, |plan| plan.move_item(id as u32, folder as u32)) {
            navigate(&ui, st, folder as u32);
        }
    });
    on!(on_ws_unstage, |ui, st, id| {
        edit(&ui, st, |plan| plan.unstage(id as u32));
    });
    on!(on_ws_clear, |ui, st| {
        if edit(&ui, st, |plan| plan.clear()) {
            toast(&ui, st, "Plan cleared · Undo is available");
        }
    });
    on!(on_ws_history, |ui, st, redo| {
        if matches!(st.borrow().tools.active, 1 | 5) || ui.global::<Store>().get_scope_picking_folder() { return; }
        let Some(plan) = st.borrow().plan() else { return };
        let changed = if redo { plan.borrow_mut().redo() } else { plan.borrow_mut().undo() };
        if changed { st.borrow_mut().selections[2].reset(); publish_edit(&ui, st); }
    });
    on!(on_ws_query, |ui, st, query| {
        let mut s = st.borrow_mut();
        let query = query.trim().to_lowercase();
        if s.workspace.query != query {
            s.workspace.query = query;
            s.workspace_search_due = Some(std::time::Instant::now() + std::time::Duration::from_millis(160));
        }
    });
    on!(on_ws_sort, |ui, st, order| {
        if (0..=2).contains(&order) {
            st.borrow_mut().workspace.sort = order as u8;
            refresh_contents(&ui, st);
        }
    });
    on!(on_ws_conflicts, |ui, st, enabled| {
        {
            let mut s = st.borrow_mut();
            s.workspace.conflicts_only = enabled;
            if enabled { s.workspace.review = true; }
        }
        refresh_contents(&ui, st);
    });
    on!(on_ws_review, |ui, st, enabled| {
        {
            let mut s = st.borrow_mut();
            s.workspace.review = enabled;
            if !enabled { s.workspace.conflicts_only = false; }
        }
        refresh_contents(&ui, st);
    });
    on!(on_ws_select_item, |ui, st, id| {
        let mut s = st.borrow_mut();
        let next = u32::try_from(id).ok();
        s.workspace.selected = if ui.global::<Store>().get_ws_selected() == id { None } else { next };
        drop(s);
        refresh_selection(&ui, st);
    });
}

/// Open a real staged folder by converting its direct contents into a virtual folder.
/// Listing is done off the UI thread; stale results never modify a different board.
fn open_item(ui: &Dashboard, st: &Shared, id: u32) {
    let (plan, item) = {
        let s = st.borrow();
        if s.folder_open_job.is_some() || s.tools.active != 0 || ui.global::<Store>().get_scope_picking_folder() { return; }
        let Some(plan) = s.plan() else { return };
        let Some(item) = plan.borrow().items.get(&id).cloned() else { return };
        if !item.is_dir || !s.source_in_scope(&item.src, true) { return; }
        (plan, item)
    };
    let source = item.src.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new().name("ghoghnoos-folder-open".into()).spawn(move || {
        let result = (|| -> Result<FolderChildren, String> {
            let md = TransferService::inspect_source(&source).map_err(|e| e.to_string())?;
            if !md.is_dir() { return Err("The source is no longer a folder".into()); }
            let mut children = Vec::new();
            for entry in std::fs::read_dir(&source).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if children.len() >= 20_000 { return Err("This folder has over 20,000 direct entries. Use a smaller scope to edit its contents.".into()); }
                let path = TransferService::local_path(&entry.path()).ok_or("Unsupported child path")?;
                // Fail closed rather than silently dropping a protected or unreadable child.
                let md = TransferService::inspect_source(&path).map_err(|e| format!("Cannot open the whole folder safely: {e}"))?;
                let name = entry.file_name().into_string().map_err(|_| "Unsupported filename")?;
                children.push((path, name, if md.is_dir() { 0 } else { md.len() }, md.is_dir()));
            }
            Ok(children)
        })();
        let _ = tx.send(result);
    });
    if worker.is_err() { toast(ui, st, "Couldn't start folder preview"); return; }
    st.borrow_mut().folder_open_job = Some(FolderOpenJob { plan, item, rx });
    ui.global::<Store>().set_ws_opening_folder(true);
}

pub fn poll_folder_open(ui: &Dashboard, st: &Shared) {
    let (job, result) = {
        let mut s = st.borrow_mut();
        let Some(job) = s.folder_open_job.as_ref() else { return };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Folder listing ended early".into()),
        };
        (s.folder_open_job.take().unwrap(), result)
    };
    ui.global::<Store>().set_ws_opening_folder(false);
    {
        let s = st.borrow();
        if s.tools.active != 0 || ui.global::<Store>().get_scope_picking_folder() || !s.plan().is_some_and(|p| Rc::ptr_eq(&p, &job.plan)) { return; }
        let p = job.plan.borrow();
        if p.items.get(&job.item.id) != Some(&job.item) || (!s.workspace.review && p.current != job.item.folder) { return; }
    }
    let mut children = match result {
        Ok(children) if children.is_empty() => { toast(ui, st, "This source folder is empty · it remains in the plan"); return; }
        Ok(children) => children,
        Err(error) => { toast(ui, st, &error); return; }
    };
    {
        let s = st.borrow();
        if children.iter().any(|(path, _, _, is_dir)| !s.source_in_scope(path, *is_dir)) { toast(ui, st, "Some contents are outside the selected scope"); return; }
        let dirs = s.scan.dirs.borrow();
        let sizes: HashMap<_, _> = dirs.iter().filter(|d| d.path.parent() == Some(job.item.src.as_path())).map(|d| (d.path.as_path(), d.size)).collect();
        for (path, _, size, is_dir) in &mut children { if *is_dir { *size = sizes.get(path.as_path()).copied().unwrap_or(0); } }
    }
    let mut opened = None;
    if edit(ui, st, |plan| { opened = plan.expand_item(job.item.id, children); }) {
        if let Some(id) = opened { navigate(ui, st, id); toast(ui, st, "Folder opened · remove unwanted items with ×. Nothing has moved."); }
    } else { toast(ui, st, "Resolve overlapping sources or destination names before opening this folder"); }
}

fn drag_parts(text: &str) -> Option<(&str, &str)> {
    let (kind, value) = text.split_once('|')?;
    match kind {
        "F" | "D" if !value.is_empty() => Some((kind, value)),
        "V" | "W" if value.parse::<u32>().is_ok() => Some((kind, value)),
        _ => None,
    }
}

fn navigate(ui: &Dashboard, st: &Shared, id: u32) {
    let Some(plan) = st.borrow().plan() else { return };
    {
        let mut plan = plan.borrow_mut();
        if !plan.valid_folder(id) { return; }
        plan.current = id;
    }
    {
        let mut s = st.borrow_mut();
        s.workspace.review = false;
        s.workspace.conflicts_only = false;
        s.workspace.selected = None;
        s.selections[2].reset();
        s.mark_workspace_dirty();
    }
    refresh(ui, st);
}

pub fn edit(ui: &Dashboard, st: &Shared, apply: impl FnOnce(&mut crate::models::workspace::Plan)) -> bool {
    if ui.global::<Store>().get_scope_picking_folder() { toast(ui, st, "Finish choosing your folder first"); return false; }
    if matches!(st.borrow().tools.active, 1 | 5) {
        toast(ui, st, "Close the active tool before editing the workspace");
        return false;
    }
    let Some(plan) = st.borrow().plan() else { return false };
    let changed = plan.borrow_mut().edit(apply);
    if changed { publish_edit(ui, st); }
    changed
}

fn publish_edit(ui: &Dashboard, st: &Shared) {
    { let mut s = st.borrow_mut(); s.mark_workspace_dirty(); s.tools.source_issues.clear(); }
    refresh(ui, st);
    rebind_left(ui, st);
}

/// Puts a real file/folder onto the table. `folder` = target virtual folder (None = current one).
pub fn stage(ui: &Dashboard, st: &Shared, path: PathBuf, is_dir: bool, folder: Option<u32>) {
    let Some(path) = TransferService::local_path(&path) else {
        toast(ui, st, "This path isn't a supported local file or folder");
        return;
    };
    if ui.global::<Store>().get_scope_picking_folder() || !st.borrow().source_in_scope(&path, is_dir) {
        toast(ui, st, "Choose a scope that includes this item before adding it");
        return;
    }
    let metadata = match TransferService::inspect_source(&path) {
        Ok(metadata) => metadata,
        Err(error) => {
            if matches!(error.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound) {
                st.borrow_mut().unavailable_sources.insert(path.clone());
                rebind_left(ui, st);
            }
            toast(ui, st, &error.to_string());
            return;
        }
    };
    if (is_dir && !metadata.is_dir()) || (!is_dir && !metadata.is_file()) {
        toast(ui, st, "This item can't be added to the plan");
        return;
    }
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() { return; }
    let size = if is_dir {
        st.borrow().scan.dirs.borrow().iter().find(|dir| dir.path == path).map(|dir| dir.size)
            .unwrap_or_else(|| bounded_dir_size(&path))
    } else {
        metadata.len()
    };
    let mut placed = false;
    let changed = edit(ui, st, |plan| {
        let target = folder.unwrap_or(plan.current);
        if plan.valid_folder(target) { placed = plan.stage(path, name, size, is_dir, target); }
    });
    if changed && placed {
        let store = ui.global::<Store>();
        store.set_ws_add_pulse(store.get_ws_add_pulse().wrapping_add(1));
        toast(ui, st, "Added to the workspace");
    } else if !changed { toast(ui, st, "Already covered by the plan or overlapping another arranged folder"); }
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

/// Stage a selected set in a single plan edit (one undo, one refresh). Source IDs
/// are resolved against the current scan or Explorer listing, not a stale UI row.
fn stage_selected(ui: &Dashboard, st: &Shared, kind: usize) {
    if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active != 0 { return; }
    if kind == 0 && st.borrow().files_search_due.is_some() {
        FilesViewController::refresh(ui, st);
        toast(ui, st, "Search updated · check selection again"); return;
    }
    let (total, candidates) = {
        let s = st.borrow();
        let ids = s.selections[kind].ids();
        let total = ids.len();
        let files = s.scan.files.borrow();
        let staged = s.staged.borrow();
        let candidates = ids.into_iter().filter_map(|id| {
            let (path, name, size) = if kind == 0 {
                let f = files.get(id as usize)?;
                (&f.path, &f.name, f.size)
            } else {
                let f = s.explore.get(id as usize)?;
                if f.is_dir { return None; }
                (&f.path, &f.name, f.size)
            };
            if !s.source_in_scope(path, false) || s.unavailable_sources.contains(path) || path.ancestors().any(|p| staged.contains_key(p)) || !TransferService::plan_source_allowed(path) { return None; }
            Some((path.clone(), name.clone(), size))
        }).collect::<Vec<_>>();
        (total, candidates)
    };
    if candidates.is_empty() { toast(ui, st, "No eligible files selected"); return; }
    let mut added = 0;
    if edit(ui, st, |p| {
        let folder = p.current;
        for (path, name, size) in candidates { if p.stage(path, name, size, false, folder) { added += 1; } }
    }) {
        let store = ui.global::<Store>();
        store.set_ws_add_pulse(store.get_ws_add_pulse().wrapping_add(1));
    }
    if added > 0 && added == total {
        let mut s = st.borrow_mut(); s.selections[kind].reset(); s.selections[kind].publish(ui, kind);
    }
    toast(ui, st, &format!("{added} added here · {} skipped", total - added));
}

/// Add all eligible results to the current destination, without inventing a folder name.
pub fn stage_filtered(ui: &Dashboard, st: &Shared) {
    if ui.global::<Store>().get_scope_picking_folder() { toast(ui, st, "Choose your folder scope first"); return; }
    // Never stage an old search result while a debounced query is pending.
    if st.borrow().files_search_due.is_some() {
        FilesViewController::refresh(ui, st);
        toast(ui, st, "Search updated · review results before adding files");
        return;
    }
    let (idx, files, staged, unavailable) = {
        let s = st.borrow();
        let files = s.scan.files.borrow();
        let eligible = Rc::new(s.files_idx.iter().copied().filter(|i| files.get(*i as usize).is_some_and(|f| s.source_in_scope(&f.path, false))).collect::<Vec<_>>());
        (eligible, s.scan.files.clone(), s.staged.clone(), s.unavailable_sources.clone())
    };
    let mut added = 0u64;
    edit(ui, st, |p| {
        let cur = p.current;
        let files = files.borrow();
        for i in idx.iter() {
            let Some(f) = files.get(*i as usize) else { continue };
            if f.path.ancestors().any(|p| staged.borrow().contains_key(p)) || unavailable.contains(&f.path) || !TransferService::plan_source_allowed(&f.path) {
                continue;
            }
            if p.stage(f.path.clone(), f.name.clone(), f.size, false, cur) {
                added += 1;
            }
        }
    });
    toast(ui, st, &format!("{} files added to the plan", format_count(added)));
}

fn collect_nav_folders(
    plan: &crate::models::workspace::Plan,
    parent: u32,
    depth: i32,
    stats: &HashMap<u32, (u32, u64)>,
    out: &mut Vec<WFolderStruct>,
) {
    let mut children: HashMap<u32, Vec<&crate::models::workspace::VFolder>> = HashMap::new();
    for folder in plan.folders.values() { children.entry(folder.parent).or_default().push(folder); }
    for siblings in children.values_mut() { siblings.sort_by_cached_key(|folder| folder.name.to_lowercase()); }
    let mut stack: Vec<_> = children.get(&parent).into_iter().flatten().rev().map(|folder| (*folder, depth)).collect();
    while let Some((folder, depth)) = stack.pop() {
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
        if let Some(siblings) = children.get(&folder.id) {
            stack.extend(siblings.iter().rev().map(|child| (*child, depth + 1)));
        }
    }
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    refresh_drives(ui, st);
    st.borrow().publish_selections(ui);
    let store = ui.global::<Store>();
    let current = st.borrow().plan().map(|plan| { let id = plan.borrow().current as i32; id });
    if current.is_some_and(|id| id != store.get_ws_current()) {
        let mut s = st.borrow_mut();
        s.workspace.query.clear();
        s.workspace_search_due = None;
    }
    let s = st.borrow();
    let (Some(plan_rc), Some(drive)) = (s.plan(), s.drives.get(s.target)) else {
        return;
    };
    let plan = plan_rc.borrow();

    // crumbs
    let policy = s.destination_policy();
    let root_label = policy.as_ref().and_then(|p| p.output.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| drive.title());
    let mut crumbs = vec![CrumbStruct { id: 0, name: root_label.into() }];
    crumbs.extend(plan.breadcrumb().into_iter().map(|(id, name)| CrumbStruct { id: id as i32, name: name.into() }));
    store.set_ws_crumbs(ModelRc::new(VecModel::from(crumbs)));
    store.set_ws_current(plan.current as i32);

    // folder tiles
    let stats = plan.folder_stats();
    let mut nav_folders = Vec::new();
    collect_nav_folders(&plan, 0, 0, &stats, &mut nav_folders);
    store.set_ws_nav_folders(ModelRc::new(VecModel::from(nav_folders)));

    store.set_ws_project_name(s.target_project().into());
    store.set_ws_execution_locked(policy.is_none());
    store.set_ws_destination_path(policy.map(|p| plan.path_at(&p.output, plan.current).to_string_lossy().into_owned()).unwrap_or_else(|| "No verified destination".into()).into());
    store.set_ws_can_undo(plan.can_undo());
    store.set_ws_can_redo(plan.can_redo());

    // capacity
    let (incoming, estimated) = plan.incoming_bytes(|path| {
        s.drive_of(path).map_or_else(|| !path.starts_with(&drive.mount), |source| source != s.target)
    });
    let estimate = if estimated { "~" } else { "" };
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
            format!("+{estimate}{} incoming · over capacity", format_size(incoming))
        } else if incoming > 0 {
            format!("+{estimate}{} incoming · {:.0}% full", format_size(incoming), (used + incoming) as f64 / total as f64 * 100.0)
        } else if estimated {
            "Incoming folder size unknown".to_string()
        } else if count > 0 {
            "No extra space estimated".to_string()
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
    drop(plan);
    drop(s);
    crate::controllers::ContextController::FileExploreViewController::update_destination_hint(ui, st);
    refresh_contents(ui, st);
    refresh_experience(ui, st);
}

pub fn refresh_contents(ui: &Dashboard, st: &Shared) {
    st.borrow_mut().workspace_search_due = None;
    let store = ui.global::<Store>();
    let s = st.borrow();
    let Some(plan_rc) = s.plan() else { return };
    let plan = plan_rc.borrow();
    let view = &s.workspace;
    let output_root = s.destination_policy().map(|policy| policy.output);
    let clashes = Rc::new(plan.conflicts());
    let issues = Rc::new(s.tools.source_issues.clone());
    // The navigation model already contains names, counts and sizes. Reuse it for
    // the current folder's tiles, including search, without recomputing stats.
    let nav = store.get_ws_nav_folders();
    let tiles: Vec<_> = (0..nav.row_count()).filter_map(|row| nav.row_data(row)).filter(|folder| {
        folder.parent_id == plan.current as i32 &&
            (view.query.is_empty() || folder.name.to_lowercase().contains(&view.query))
    }).collect();
    store.set_ws_folders(ModelRc::new(VecModel::from(tiles)));
    let matching = |item: &&crate::models::workspace::VItem| {
        if !view.review && item.folder != plan.current { return false; }
        if view.conflicts_only && !clashes.contains_key(&item.id) && !issues.contains_key(&item.src) { return false; }
        view.query.is_empty() || item.name.to_lowercase().contains(&view.query)
            || item.src.to_string_lossy().to_lowercase().contains(&view.query)
    };
    let mut items: Vec<_> = plan.items.values().filter(matching).collect();
    match view.sort {
        1 => items.sort_by_cached_key(|item| (std::cmp::Reverse(item.size), item.name.to_lowercase())),
        2 => items.sort_by_key(|item| std::cmp::Reverse(item.id)),
        _ => items.sort_by_cached_key(|item| (!item.is_dir, item.name.to_lowercase())),
    }
    let selected = view.selected.and_then(|id| items.iter().find(|item| item.id == id).copied());
    publish_selection(ui, &plan, selected, &issues, &clashes, output_root.as_deref());
    store.set_ws_sort_order(view.sort.into());
    store.set_ws_conflicts_only(view.conflicts_only);
    store.set_ws_reviewing(view.review);
    store.set_ws_clashes(plan.items.values().filter(|item| clashes.contains_key(&item.id) || issues.contains_key(&item.src)).count() as i32);

    let ids: Vec<_> = items.iter().map(|item| item.id).collect();
    let n = ids.len();
    let review = view.review;
    drop(plan);
    drop(s);
    {
        let mut s = st.borrow_mut();
        s.selections[2].sync(ids.iter().map(|id| *id as i32).collect());
        s.selections[2].publish(ui, 2);
    }
    store.set_ws_items(lazy(n, move |row| {
        let Ok(plan) = plan_rc.try_borrow() else { return ItemStruct::default() };
        let Some(item) = plan.items.get(&ids[row]) else { return ItemStruct::default() };
        ItemStruct {
            id: item.id as i32,
            name: item.name.as_str().into(),
            path: item.src.to_string_lossy().as_ref().into(),
            destination: if review {
                output_root.as_ref().map_or_else(|| "Destination locked".into(), |root| {
                    plan.path_at(root, item.folder).join(&item.name).to_string_lossy().as_ref().into()
                })
            } else { SharedString::default() },
            size_text: if item.is_dir { format!("~{}", format_size(item.size)).into() } else { format_size(item.size).into() },
            is_dir: item.is_dir,
            locked: !TransferService::plan_source_allowed(&item.src)
                || issues.get(&item.src).is_some_and(|reason| reason.starts_with("Locked:")),
            tag: if clashes.contains_key(&item.id) || issues.contains_key(&item.src) { "clash".into() }
                else if output_root.as_ref().is_some_and(|root| plan.path_at(root, item.folder).join(&item.name) == item.src) { "in-place".into() }
                else { SharedString::default() },
            ..Default::default()
        }
    }));
}

/// Update only the inspector on row selection. Do not rebuild/sort the lazy list,
/// which would also reset the user's scroll position on large plans.
fn refresh_selection(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let Some(plan_rc) = s.plan() else { return };
    let plan = plan_rc.borrow();
    let selected = s.workspace.selected.and_then(|id| plan.items.get(&id));
    let clashes = if selected.is_some() { plan.conflicts() } else { HashMap::new() };
    let output_root = s.destination_policy().map(|policy| policy.output);
    publish_selection(ui, &plan, selected, &s.tools.source_issues, &clashes, output_root.as_deref());
}

fn publish_selection(
    ui: &Dashboard,
    plan: &crate::models::workspace::Plan,
    selected: Option<&crate::models::workspace::VItem>,
    issues: &HashMap<PathBuf, String>,
    clashes: &HashMap<u32, &'static str>,
    output_root: Option<&std::path::Path>,
) {
    let store = ui.global::<Store>();
    store.set_ws_selected_name(selected.map_or_else(SharedString::default, |item| item.name.as_str().into()));
    store.set_ws_selected_path(selected.map_or_else(SharedString::default, |item| item.src.to_string_lossy().as_ref().into()));
    let issue = selected.and_then(|item| {
        issues.get(&item.src).map(String::as_str).or_else(|| clashes.get(&item.id).copied())
            .or_else(|| (!TransferService::plan_source_allowed(&item.src)).then_some("Locked: protected source"))
    });
    store.set_ws_selected_issue(issue.unwrap_or_default().into());
    store.set_ws_selected_destination(selected.map_or_else(SharedString::default, |item| {
        output_root.map_or_else(|| "Destination locked".into(), |root| {
            plan.path_at(root, item.folder).join(&item.name).to_string_lossy().as_ref().into()
        })
    }));
    store.set_ws_selected(selected.map_or(-1, |item| item.id as i32));
}

/// Scope coverage is a planning metric, not a filesystem health or safety rating.
pub fn refresh_experience(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let s = st.borrow();
    let files = s.scan.files.borrow();
    let total = s.scan.cat_counts.map(|count| count as i32);
    let mut arranged = [0i32; 11];
    // Loose files are an observable organization signal, not a judgment of disk health.
    let roots: std::collections::HashSet<&std::path::Path> = if s.scan.all_drives {
        s.drives.iter().map(|drive| drive.mount.as_path()).collect()
    } else { s.scan.root.iter().map(|root| root.as_path()).collect() };
    let loose = files.iter().filter(|file| file.path.parent().is_some_and(|parent| roots.contains(parent))).count();
    store.set_experience_loose(loose as i32);
    store.set_experience_partial(s.scan.truncated || s.scan.stopped || s.scan.skipped > 0);
    let mut history = Vec::new();
    if let Some(plan) = s.plan() {
        let plan = plan.borrow();
        let mut folders = std::collections::HashSet::<&std::path::Path>::new();
        let mut paths = std::collections::HashSet::<&std::path::Path>::new();
        for item in plan.items.values() {
            if item.is_dir { folders.insert(item.src.as_path()); } else { paths.insert(item.src.as_path()); }
        }
        if !paths.is_empty() || !folders.is_empty() {
            for f in files.iter() {
                if paths.contains(f.path.as_path()) || (!folders.is_empty() && f.path.ancestors().skip(1).any(|p| folders.contains(p))) {
                    arranged[f.category.index()] += 1;
                }
            }
        }
        let counts = plan.history_counts();
        let last = counts.len().saturating_sub(1);
        for (i, (items, dirs)) in counts.into_iter().enumerate().rev() {
            history.push(crate::ToolRow { id: i as i32, title: if i == last { "Current plan".into() } else { format!("Revision {}", i).into() }, detail: format!("{} items · {} folders", items, dirs).into(), ..Default::default() });
        }
    }
    let n: i32 = total.iter().sum(); let a: i32 = arranged.iter().sum();
    store.set_experience_total(n); store.set_experience_arranged(a);
    store.set_experience_score(if n == 0 { -1 } else { ((a as i64 * 100) / n as i64) as i32 });
    let rows = crate::models::category::Category::ALL.iter().enumerate().filter(|(i, _)| total[*i] > 0).map(|(i, cat)| crate::ToolRow {
        id: i as i32, title: cat.label().into(), detail: format!("{} planned / {} scanned", arranged[i], total[i]).into(), status: total[i]-arranged[i], ratio: arranged[i] as f32 / total[i] as f32, ..Default::default()
    }).collect::<Vec<_>>();
    store.set_experience_collections(ModelRc::new(VecModel::from(rows)));
    store.set_experience_history(ModelRc::new(VecModel::from(history)));
}
