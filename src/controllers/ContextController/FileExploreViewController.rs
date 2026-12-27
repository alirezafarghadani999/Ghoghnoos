use std::{path::PathBuf, rc::Rc, sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc}};

enum ExploreData {
    Shortcuts(Vec<(String, PathBuf)>),
    Entries(Vec<ExploreEntry>),
}

struct ExploreJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<ExploreData, String>>,
}

/// One worker at a time; rapid navigation coalesces into the latest request.
#[derive(Default)]
pub struct ExploreLoader {
    generation: u64,
    pending: bool,
    job: Option<ExploreJob>,
    pub loading: bool,
}


use slint::{ComponentHandle, SharedString, VecModel};

use crate::{
    controllers::lib::AppState::{lazy, refresh_drives, Shared, ExploreEntry},
    services::{
        FormatService::{format_size, short_parent},
        ListStorageDetailService::ListStorageDetailService,
        TransferService,
    },
    Actions, Dashboard, ItemStruct, Store,
};
use slint::ModelRc;

pub fn FileExploreViewController(ui: &Dashboard, st: &Shared) {
    let actions = ui.global::<Actions>();

    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_explore_open(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(path) = TransferService::local_path(std::path::Path::new(path.as_str())) else { return };
            if TransferService::browse_allowed(&path) { reveal(&ui, &st, path); }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_explore_up(move || {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                let Some(cur) = s.explore_path.clone() else { return };
                let is_root = s.drives.iter().any(|d| d.mount == cur);
                s.explore_path = if is_root { None }
                    else if TransferService::is_personal_anchor(&cur) {
                        s.source.and_then(|drive| s.drives.get(drive)).map(|drive| drive.mount.clone())
                    } else { cur.parent().map(|p| p.to_path_buf()) };
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_back2DriveView(move || {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().explore_path = None;
            refresh(&ui, &st);
        });
    }
    {
        // from the Folders view: jump into the Explorer at that folder
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_reveal_in_explore(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            reveal(&ui, &st, PathBuf::from(path.as_str()));
        });
    }
}

pub fn reveal(ui: &Dashboard, st: &Shared, path: PathBuf) {
    if !TransferService::browse_allowed(&path) { return; }
    {
        let mut s = st.borrow_mut();
        if let Some(drive) = s.drive_of(&path) { s.source = Some(drive); }
        s.explore_path = Some(path);
    }
    ui.global::<Store>().set_focus_mode(false);
    ui.global::<Store>().set_view_id(0);
    refresh_drives(ui, st);
    refresh(ui, st);
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let path = {
        let mut s = st.borrow_mut();
        let path = s.explore_path.clone();
        s.selections[1].reset();
        s.selections[1].publish(ui, 1);
        s.explore = Rc::new(Vec::new());
        let loader = &mut s.explore_loader;
        loader.generation = loader.generation.wrapping_add(1);
        if let Some(job) = &loader.job { job.cancel.store(true, Ordering::Relaxed); }
        loader.pending = path.is_some();
        loader.loading = path.is_some();
        path
    };
    update_destination_hint(ui, st);
    store.set_explore_entries(ModelRc::default());
    store.set_explore_shortcuts(ModelRc::default());
    store.set_explore_personal_root(false);
    store.set_explore_browsing(path.is_some());
    store.set_explore_loading(path.is_some());
    store.set_explore_error("".into());
    if let Some(path) = path {
        store.set_explore_path(path.to_string_lossy().replace('\\', "/").as_str().into());
        store.set_explore_summary("Loading folder…".into());
        start_pending(ui, st);
    } else {
        store.set_explore_summary("".into());
    }
}

fn start_pending(ui: &Dashboard, st: &Shared) {
    let mut s = st.borrow_mut();
    if !s.explore_loader.pending || s.explore_loader.job.is_some() { return; }
    let Some(path) = s.explore_path.clone() else { return };
    let drive_root = s.drives.iter().any(|d| d.mount == path);
    let loader = &mut s.explore_loader;
    loader.pending = false;
    let generation = loader.generation;
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new().name("ghoghnoos-explore".into()).spawn(move || {
        let result: Result<ExploreData, String> = (|| {
            let shortcuts = if drive_root { TransferService::personal_shortcuts(&path).unwrap_or_default() } else { Vec::new() };
            let (dirs, files) = ListStorageDetailService.list_cancellable(path, &worker_cancel).map_err(|error| error.to_string())?;
            let mut entries = Vec::with_capacity(dirs.len() + files.len() + shortcuts.len());
            for (name, path) in shortcuts {
                entries.push(ExploreEntry { is_dir: true, name, path, size: 0, ext: String::new(), category: crate::models::category::Category::Other });
            }
            for d in dirs {
                entries.push(ExploreEntry { is_dir: true, name: d.name, path: d.path, size: 0, ext: String::new(), category: crate::models::category::Category::Other });
            }
            for f in files {
                entries.push(ExploreEntry { is_dir: false, name: f.name, path: f.path, size: f.size, ext: f.extension, category: f.category });
            }
            Ok(ExploreData::Entries(entries))
        })();
        let _ = tx.send(result);
    });
    if worker.is_ok() {
        loader.job = Some(ExploreJob { generation, cancel, rx });
    } else {
        loader.loading = false;
        drop(s);
        ui.global::<Store>().set_explore_loading(false);
        ui.global::<Store>().set_explore_summary("Listing failed".into());
        ui.global::<Store>().set_explore_error("Couldn't start folder listing".into());
    }
}

pub fn poll(ui: &Dashboard, st: &Shared) {
    let completed = {
        let mut s = st.borrow_mut();
        let loader = &mut s.explore_loader;
        let Some(job) = loader.job.as_ref() else { return };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Folder listing ended early".into()),
        };
        let current = job.generation == loader.generation;
        loader.job = None;
        if current { loader.loading = false; Some(result) } else { None }
    };
    if let Some(result) = completed {
        let store = ui.global::<Store>();
        store.set_explore_loading(false);
        match result {
            Ok(ExploreData::Shortcuts(shortcuts)) => {
                let model = shortcuts.into_iter().map(|(name, path)| ItemStruct {
                    name: name.into(), path: path.to_string_lossy().as_ref().into(), is_dir: true, ..Default::default()
                }).collect::<Vec<_>>();
                store.set_explore_personal_root(true);
                store.set_explore_shortcuts(ModelRc::new(VecModel::from(model)));
            }
            Ok(ExploreData::Entries(entries)) => {
                st.borrow_mut().explore = Rc::new(entries);
                bind(ui, st);
            }
            Err(error) => { store.set_explore_summary("Listing failed".into()); store.set_explore_error(error.into()); }
        }
    }
    start_pending(ui, st);
}

pub fn update_destination_hint(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let allowed = s.explore_path.as_ref().zip(s.destination_policy()).is_some_and(|(path, policy)| path.starts_with(&policy.output));
    ui.global::<Store>().set_explore_can_use_destination(allowed);
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    if st.borrow().explore_loader.loading || st.borrow().explore_path.is_none() || ui.global::<Store>().get_explore_personal_root() || !ui.global::<Store>().get_explore_error().is_empty() { return; }
    let picking = ui.global::<Store>().get_scope_picking_folder();
    let (entries, staged, hide_staged, unavailable, eligible, origins) = {
        let s = st.borrow();
        let eligible = s.explore.iter().map(|entry| !picking && s.source_in_scope(&entry.path, entry.is_dir)).collect::<Vec<_>>();
        (s.explore.clone(), s.staged.clone(), s.hide_staged && !picking, s.unavailable_sources.clone(), eligible, s.plan().map(|p| p.borrow().expanded_origins()).unwrap_or_default())
    };
    let visible: Rc<Vec<usize>> = {
        let staged_guard = staged.borrow();
        Rc::new(entries.iter().enumerate().filter_map(|(i, e)| {
            if unavailable.contains(&e.path) || (hide_staged && (origins.contains(&e.path) || e.path.ancestors().any(|p| staged_guard.contains_key(p)))) { None } else { Some(i) }
        }).collect())
    };
    let hidden_count = entries.len().saturating_sub(visible.len());
    let folders = visible.iter().filter(|i| entries[**i].is_dir).count();
    let files = visible.len().saturating_sub(folders);
    ui.global::<Store>().set_explore_summary(
        if hidden_count > 0 {
            format!("{} folders · {} files · {} hidden", folders, files, hidden_count).into()
        } else {
            format!("{} folders · {} files", folders, files).into()
        },
    );
    let n = visible.len();
    {
        let staged = staged.borrow();
        let rows = visible.iter().map(|&i| {
            let e = &entries[i];
            if !e.is_dir && eligible[i] && !e.path.ancestors().any(|p| staged.contains_key(p)) && TransferService::plan_source_allowed(&e.path) { i as i32 } else { -1 }
        }).collect();
        let mut s = st.borrow_mut();
        s.selections[1].sync(rows);
        s.selections[1].publish(ui, 1);
    }
    let model = lazy(n, move |row| {
        let source_index = visible[row];
        let e = &entries[source_index];
        let is_staged = origins.contains(&e.path) || staged.try_borrow().map(|s| e.path.ancestors().any(|p| s.contains_key(p))).unwrap_or(false);
        ItemStruct {
            id: source_index as i32,
            name: e.name.as_str().into(),
            path: e.path.to_string_lossy().as_ref().into(),
            parent: short_parent(&e.path).into(),
            ext: e.ext.as_str().into(),
            category: e.category.label().into(),
            size_text: if e.is_dir { SharedString::default() } else { format_size(e.size).into() },
            is_dir: e.is_dir,
            staged: is_staged && !picking,
            locked: !eligible[source_index] || !TransferService::plan_source_allowed(&e.path),
            ..Default::default()
        }
    });
    ui.global::<Store>().set_explore_entries(model);
}
