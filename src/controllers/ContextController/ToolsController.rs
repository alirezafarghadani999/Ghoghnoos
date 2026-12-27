use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, AtomicU32, Ordering}, mpsc::{self, Receiver}, Arc},
};

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    controllers::{ContextController::{FileExploreViewController, WorkspaceController}, lib::{AppState::{rebind_left, toast, Shared}, ScanDriver}},
    models::workspace::Plan,
    services::{
        FormatService::format_size,
        InventoryService::{self, DuplicateGroup},
        ScanService::{self, ScanMsg},
        TransferService::{self, snapshot, Checked, Mode, Policy, Report, Request},
    },
    Actions, Dashboard, Store, ToolRow,
};

const TRANSFER: i32 = 1;
const PROJECTS: i32 = 2;
const DUPLICATES: i32 = 3;
const MAP: i32 = 4;
const SNAPSHOTS: i32 = 5;

struct Preview {
    policy: Policy,
    mode: Mode,
    rows: Vec<Checked>,
    allowed: bool,
}

enum Event {
    Preview(Preview, u64, Option<u64>),
    Transfer(Report),
    Finished,
    Duplicates(Vec<DuplicateGroup>, usize),
    Picker(Result<(Vec<(String, PathBuf, bool)>, bool), String>),
    SnapshotProgress(usize, usize),
    SnapshotReview(Result<snapshot::Review, String>),
    SnapshotDone { result: Result<snapshot::Summary, String>, restoring: bool, partial: bool },
}

#[derive(Default)]
pub struct ToolsState {
    pub active: i32,
    pub running: bool,
    pub source_issues: HashMap<PathBuf, String>,
    worker: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    preview: Option<Preview>,
    results: Vec<Report>,
    total: usize,
    duplicates: Vec<DuplicateGroup>,
    keeper: HashMap<usize, PathBuf>,
    map_path: Option<PathBuf>,
    map_folders: Vec<PathBuf>,
    group: Option<usize>,
    scan_id: u32,
    wait_for_scan: bool,
    snapshot_review: Option<snapshot::Review>,
    recent: Vec<RecentSnapshot>,
    picker_path: Option<PathBuf>,
}

// A small local catalog is only a convenience; every restore revalidates the manifest and scope.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RecentSnapshot { path: PathBuf, kind: snapshot::Kind, partial: bool, scope: String }
fn recent_path() -> PathBuf { crate::services::LocalStore::path("restore-catalog.json") }
fn publish_recent(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let rows = s.tools.recent.iter().enumerate().map(|(i, entry)| ToolRow {
        id: i as i32, title: format!("{}{}", entry.kind.label(), if entry.partial { " · partial" } else { "" }).into(),
        detail: entry.path.to_string_lossy().as_ref().into(), note: entry.scope.as_str().into(), ..Default::default()
    }).collect();
    ui.global::<Store>().set_snapshot_recent(vec_model(rows));
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    let actions = ui.global::<Actions>();
    macro_rules! on {
        ($callback:ident, |$ui:ident, $state:ident $(, $arg:ident)*| $body:block) => {{
            let (weak, state) = (ui.as_weak(), st.clone());
            actions.$callback(move |$($arg),*| {
                let Some($ui) = weak.upgrade() else { return };
                let $state = &state;
                $body
            });
        }};
    }
    on!(on_open_tool, |ui, st, id| { open(&ui, st, id); });
    on!(on_close_tool, |ui, st| {
        if st.borrow().tools.running { return; }
        {
            let mut s = st.borrow_mut();
            s.tools.cancel.store(true, Ordering::Relaxed);
            s.tools.worker = None;
            s.tools.preview = None;
            s.tools.snapshot_review = None;
            s.tools.wait_for_scan = false;
            s.tools.active = 0;
            s.tools.picker_path = None;
        }
        ui.global::<Store>().set_snapshot_picker_mode(0);
        ui.global::<Store>().set_snapshot_picker_loading(false);
        ui.global::<Store>().set_active_tool(0);
    });
    on!(on_tool_preview, |ui, st, move_items| {
        prepare(&ui, st, if move_items { Mode::Move } else { Mode::Copy });
    });
    on!(on_tool_execute, |ui, st| { execute(&ui, st); });
    on!(on_tool_stop, |ui, st| {
        st.borrow().tools.cancel.store(true, Ordering::Relaxed);
        ui.global::<Store>().set_tool_status("Stopping…".into());
    });
    on!(on_tool_pick, |ui, st, row| { choose(&ui, st, row); });
    on!(on_tool_up, |ui, st| {
        let kind = st.borrow().tools.active;
        if kind == MAP {
            let parent = st.borrow().tools.map_path.as_ref().and_then(|path| path.parent()).map(Path::to_path_buf);
            st.borrow_mut().tools.map_path = parent;
            refresh_map(&ui, st);
        } else if kind == DUPLICATES {
            st.borrow_mut().tools.group = None;
            publish_duplicates(&ui, st);
        }
    });
    on!(on_tool_explore, |ui, st, row| {
        let path = {
            let s = st.borrow();
            if s.tools.active == MAP {
                if row < 0 { s.tools.map_path.clone() } else { s.tools.map_folders.get(row as usize).cloned() }
            } else if s.tools.active == DUPLICATES {
                s.tools.group.and_then(|group| s.tools.duplicates.get(group)).and_then(|group| group.paths.get(row as usize))
                    .and_then(|path| path.parent()).map(Path::to_path_buf)
            } else { None }
        };
        if let Some(path) = path {
            ui.global::<Actions>().invoke_close_tool();
            FileExploreViewController::reveal(&ui, st, path);
        }
    });
    on!(on_snapshot_picker_open, |ui, st, recovery| {
        if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
        ui.global::<Store>().set_snapshot_picker_mode(if recovery { 2 } else { 1 });
        picker_browse(&ui, st, None);
    });
    on!(on_snapshot_picker_browse, |ui, st, path| {
        if ui.global::<Store>().get_snapshot_picker_mode() == 0 { return; }
        if let Some(path) = TransferService::local_path(Path::new(path.as_str())) { picker_browse(&ui, st, Some(path)); }
    });
    on!(on_snapshot_picker_up, |ui, st| {
        if ui.global::<Store>().get_snapshot_picker_mode() == 0 { return; }
        let parent = st.borrow().tools.picker_path.as_ref().and_then(|path| path.parent()).map(Path::to_path_buf);
        let parent = parent.filter(|path| TransferService::browse_allowed(path));
        picker_browse(&ui, st, parent);
    });
    on!(on_snapshot_picker_close, |ui, st| { picker_close(&ui, st); });
    on!(on_snapshot_picker_select, |ui, st| {
        let store = ui.global::<Store>();
        if store.get_snapshot_picker_mode() == 0 || !store.get_snapshot_picker_valid() || store.get_snapshot_picker_loading() { return; }
        let path = st.borrow().tools.picker_path.clone();
        if let Some(path) = path {
            let recovery = store.get_snapshot_picker_mode() == 2;
            if recovery {
                store.set_snapshot_path(path.to_string_lossy().as_ref().into());
                ui.global::<Actions>().invoke_snapshot_path_edited();
            } else { store.set_snapshot_parent(path.to_string_lossy().as_ref().into()); }
            picker_close(&ui, st);
        }
    });
    on!(on_snapshot_path_edited, |ui, st| {
        if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
        if st.borrow_mut().tools.snapshot_review.take().is_some() {
            let store = ui.global::<Store>();
            store.set_tool_can_run(false);
            store.set_tool_phase(0);
            store.set_tool_status("Location changed · review the restore point again".into());
        }
    });
    on!(on_snapshot_create, |ui, st, path, layout| { snapshot_create(&ui, st, PathBuf::from(path.as_str()), if layout { snapshot::Kind::Layout } else { snapshot::Kind::Full }); });
    on!(on_snapshot_recent_pick, |ui, st, index| {
        if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
        let path = usize::try_from(index).ok().and_then(|i| st.borrow().tools.recent.get(i).map(|entry| entry.path.clone()));
        if let Some(path) = path {
            ui.global::<Store>().set_snapshot_path(path.to_string_lossy().as_ref().into());
            snapshot_review(&ui, st, path);
        }
    });
    on!(on_snapshot_review, |ui, st, path| { snapshot_review(&ui, st, PathBuf::from(path.as_str())); });
    on!(on_snapshot_restore, |ui, st, layout| { snapshot_restore(&ui, st, layout); });
    on!(on_tool_stage_copies, |ui, st, _row| { stage_copies(&ui, st); });
    on!(on_project_change, |ui, st, name, command| {
        if st.borrow().tools.active != PROJECTS || !(0..=2).contains(&command) { return; }
        let changed = st.borrow_mut().make_project(name.as_str(), command);
        if changed {
            updated_project(&ui, st);
            ui.global::<Actions>().invoke_close_tool();
            toast(&ui, st, "Project ready");
        } else {
            toast(&ui, st, "Choose a unique project name (1–64 characters)");
        }
    });
    on!(on_project_remove, |ui, st, name| {
        if st.borrow().tools.active != PROJECTS || st.borrow().tools.running { return; }
        let removed = st.borrow_mut().remove_project(name.as_str());
        if removed { updated_project(&ui, st); toast(&ui, st, "Project removed · files unchanged"); }
        else { toast(&ui, st, "Could not remove this project"); }
    });
}

fn picker_close(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    if store.get_snapshot_picker_mode() == 0 { return; }
    {
        let mut s = st.borrow_mut();
        s.tools.cancel.store(true, Ordering::Relaxed);
        s.tools.worker = None;
        s.tools.picker_path = None;
    }
    store.set_snapshot_picker_mode(0);
    store.set_snapshot_picker_loading(false);
    store.set_snapshot_picker_valid(false);
    store.set_snapshot_picker_rows(ModelRc::default());
}

fn picker_browse(ui: &Dashboard, st: &Shared, path: Option<PathBuf>) {
    let store = ui.global::<Store>();
    if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running || store.get_snapshot_picker_mode() == 0 { return; }
    let recovery = store.get_snapshot_picker_mode() == 2;
    {
        let mut s = st.borrow_mut();
        s.tools.cancel.store(true, Ordering::Relaxed);
        s.tools.worker = None;
        s.tools.picker_path = path.clone();
    }
    store.set_snapshot_picker_rows(ModelRc::default());
    store.set_snapshot_picker_valid(false);
    store.set_snapshot_picker_path(path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().into());
    let Some(path) = path else {
        let rows = st.borrow().drives.iter().enumerate().map(|(i, drive)| ToolRow {
            id: i as i32, title: drive.title().into(), detail: drive.mount.to_string_lossy().as_ref().into(), ..Default::default()
        }).collect();
        store.set_snapshot_picker_rows(vec_model(rows));
        store.set_snapshot_picker_loading(false);
        store.set_snapshot_picker_status("Choose a drive, then open a folder.".into());
        return;
    };
    store.set_snapshot_picker_loading(true);
    store.set_snapshot_picker_status("Loading folders…".into());
    start_worker(ui, st, move |tx, cancel| {
        let result = (|| -> std::io::Result<(Vec<(String, PathBuf, bool)>, bool)> {
            if recovery && snapshot::selectable_backup(&path) { return Ok((Vec::new(), true)); }
            if !TransferService::browse_allowed(&path) || !path.is_dir() {
                return Err(std::io::Error::other("Folder is unavailable or protected"));
            }
            let mut rows = Vec::new();
            if let Some(shortcuts) = (path.parent().is_none()).then(|| TransferService::personal_shortcuts(&path)).flatten() {
                rows.extend(shortcuts.into_iter().map(|(name, path)| (name, path, false)));
            }
            for entry in std::fs::read_dir(&path)? {
                if cancel.load(Ordering::Relaxed) { return Err(std::io::Error::other("Folder listing cancelled")); }
                let Ok(entry) = entry else { continue };
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
                if !meta.is_dir() { continue; }
                let backup = recovery && snapshot::selectable_backup(&p);
                if backup || TransferService::source_entry_allowed(&p, &meta) {
                    rows.push((entry.file_name().to_string_lossy().into_owned(), p, backup));
                }
                if rows.len() >= 20_000 { return Err(std::io::Error::other("Too many folders here. Enter a more specific path in the location field.")); }
            }
            rows.sort_by_cached_key(|(name, _, _)| name.to_lowercase());
            rows.dedup_by(|a, b| a.1 == b.1);
            Ok((rows, !recovery && snapshot::check_space(&path, 0).is_ok()))
        })().map_err(|error| error.to_string());
        let _ = tx.send(Event::Picker(result));
    });
    if st.borrow().tools.worker.is_none() {
        store.set_snapshot_picker_loading(false);
        store.set_snapshot_picker_status("Couldn't start folder listing".into());
    }
}

fn open(ui: &Dashboard, st: &Shared, id: i32) {
    {
        let mut s = st.borrow_mut();
        if s.tools.running || ui.global::<Store>().get_scope_picking_folder() || !(TRANSFER..=SNAPSHOTS).contains(&id) { return; }
        s.tools.cancel.store(true, Ordering::Relaxed);
        s.tools.worker = None;
        s.tools.preview = None;
        s.tools.snapshot_review = None;
        s.tools.active = id;
        s.tools.wait_for_scan = false;
    }
    let store = ui.global::<Store>();
    store.set_snapshot_picker_mode(0);
    store.set_snapshot_picker_loading(false);
    store.set_active_tool(id);
    store.set_tool_phase(0);
    store.set_tool_status("".into());
    store.set_tool_detail("".into());
    store.set_tool_rows(ModelRc::default());
    store.set_tool_can_run(false);
    store.set_tool_can_up(false);
    match id {
        TRANSFER => prepare(ui, st, Mode::Copy),
        SNAPSHOTS => {
            store.set_tool_title("Time Machine / Restore points".into());
            store.set_tool_status("Choose a restore point type or load an existing one.".into());
            store.set_snapshot_layout_only(false);
            let mut recent = crate::services::LocalStore::load::<Vec<RecentSnapshot>>(&recent_path()).ok().flatten().unwrap_or_default();
            recent.truncate(100);
            st.borrow_mut().tools.recent = recent;
            publish_recent(ui, st);
        }
        PROJECTS => publish_projects(ui, st),
        DUPLICATES => { ScanDriver::ensure(ui, st); begin_duplicates(ui, st); }
        MAP => {
            ScanDriver::ensure(ui, st);
            let mut s = st.borrow_mut();
            s.tools.map_path = s.scan.root.clone();
            drop(s);
            refresh_map(ui, st);
        }
        _ => {},
    }
}

fn snapshot_scope(st: &Shared) -> Option<snapshot::Scope> {
    let s = st.borrow();
    let roots = if s.scan.all_drives { s.drives.iter().map(|d| d.mount.clone()).collect() }
        else { vec![s.scan.root.clone()?] };
    Some(snapshot::Scope { roots, recursive: s.scan.recursive })
}

fn snapshot_begin(ui: &Dashboard, st: &Shared, message: &str) {
    st.borrow_mut().tools.running = true;
    let store = ui.global::<Store>();
    store.set_tool_phase(3);
    store.set_tool_can_run(false);
    store.set_tool_rows(ModelRc::default());
    store.set_tool_status(message.into());
    store.set_tool_detail("No existing files will be overwritten or deleted.".into());
}

fn snapshot_create(ui: &Dashboard, st: &Shared, path: PathBuf, kind: snapshot::Kind) {
    if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
    let Some(scope) = snapshot_scope(st) else { toast(ui, st, "Choose and scan a scope first"); return; };
    if st.borrow().scan.running { toast(ui, st, "Wait for the scan to finish first"); return; }
    st.borrow_mut().tools.snapshot_review = None;
    ui.global::<Store>().set_snapshot_parent(path.to_string_lossy().as_ref().into());
    snapshot_begin(ui, st, if kind == snapshot::Kind::Layout { "Scanning paths for a layout snapshot…" } else { "Scanning the current scope for a full backup…" });
    start_worker(ui, st, move |tx, cancel| {
        let result = (|| -> std::io::Result<(snapshot::Summary, bool)> {
            snapshot::check_space(&path, 0)?;
            // A fresh scan avoids silently using an old inventory after files changed on disk.
            let (scan_tx, scan_rx) = mpsc::sync_channel(ScanService::SCAN_QUEUE_CAPACITY);
            let generation = Arc::new(AtomicU32::new(1));
            ScanService::StartMultiScopeScan(scope.roots.clone(), scope.recursive, 1, generation.clone(), scan_tx)?;
            let mut paths = Vec::new();
            let mut bytes = 0u64;
            let mut partial = loop {
                if cancel.load(Ordering::Relaxed) {
                    generation.store(2, Ordering::Relaxed);
                    return Err(std::io::Error::other("Backup scan stopped; no restore point created"));
                }
                match scan_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(ScanMsg::Files { batch, .. }) => {
                        for file in batch { bytes = bytes.saturating_add(file.size); paths.push((file.path, false)); }
                    }
                    Ok(ScanMsg::Dirs { batch, .. }) => paths.extend(batch.into_iter()
                        .filter(|dir| TransferService::plan_source_allowed(&dir.path)).map(|dir| (dir.path, true))),
                    Ok(ScanMsg::Done { skipped, truncated, .. }) => break skipped > 0 || truncated,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(std::io::Error::other("Backup scan ended early")),
                }
            };
            // Direct-folder scopes still remember immediate folder names, but never scan their contents.
            if !scope.recursive {
                for root in &scope.roots {
                    match std::fs::read_dir(root) {
                        Ok(entries) => for entry in entries {
                            if cancel.load(Ordering::Relaxed) { return Err(std::io::Error::other("Backup scan stopped")); }
                            match entry {
                                Ok(entry) => {
                                    let path = entry.path();
                                    match std::fs::symlink_metadata(&path) {
                                        Ok(meta) if meta.is_dir() && TransferService::source_entry_allowed(&path, &meta) => paths.push((path, true)),
                                        Ok(_) => {},
                                        Err(_) => partial = true,
                                    }
                                }
                                Err(_) => partial = true,
                            }
                        },
                        Err(_) => partial = true,
                    }
                }
            }
            // An empty scope is a valid layout: future app-created folders can be rolled back.
            // Layout mode stores metadata only; never require free space equal to source data.
            snapshot::check_space(&path, if kind == snapshot::Kind::Full { bytes } else { 0 })?;
            let summary = snapshot::create(&path, scope, kind, paths, partial, &cancel, |done, total| {
                let _ = tx.send(Event::SnapshotProgress(done, total));
            })?;
            Ok((summary, partial))
        })();
        let (result, partial) = match result { Ok((summary, partial)) => (Ok(summary), partial), Err(error) => (Err(error.to_string()), false) };
        let _ = tx.send(Event::SnapshotDone { result, restoring: false, partial });
    });
}

fn snapshot_review(ui: &Dashboard, st: &Shared, path: PathBuf) {
    if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
    let Some(scope) = snapshot_scope(st) else { toast(ui, st, "Choose the original scope first"); return; };
    st.borrow_mut().tools.snapshot_review = None;
    snapshot_begin(ui, st, "Reading restore point…");
    start_worker(ui, st, move |tx, cancel| {
        let result = snapshot::review(&path, &scope).map_err(|e| e.to_string());
        let result = if cancel.load(Ordering::Relaxed) { Err("Review stopped".into()) } else { result };
        let _ = tx.send(Event::SnapshotReview(result));
    });
}

fn snapshot_restore(ui: &Dashboard, st: &Shared, layout: bool) {
    if st.borrow().tools.active != SNAPSHOTS || st.borrow().tools.running { return; }
    let Some(review) = st.borrow_mut().tools.snapshot_review.take() else { return; };
    if !snapshot_scope(st).is_some_and(|scope| review.matches_scope(&scope)) {
        let store = ui.global::<Store>();
        store.set_tool_can_run(false); store.set_tool_phase(0);
        store.set_tool_status("Scope changed · review the restore point again".into()); return;
    }
    let layout = layout || review.kind() == snapshot::Kind::Layout;
    snapshot_begin(ui, st, if layout { "Restoring original layout…" } else { "Restoring missing originals…" });
    if layout { ui.global::<Store>().set_tool_detail("Existing files are kept. Layout restore may remove verified, empty folders created by Ghoghnoos.".into()); }
    start_worker(ui, st, move |tx, cancel| {
        let summary = snapshot::restore(review, layout, &cancel, |done, total| {
            let _ = tx.send(Event::SnapshotProgress(done, total));
        });
        let _ = tx.send(Event::SnapshotDone { result: Ok(summary), restoring: true, partial: false });
    });
}

fn workspace_requests(plan: &Plan, policy: &Policy) -> Vec<Request> {
    let conflicts = plan.conflicts();
    let mut requests: Vec<_> = plan.items.values().map(|item| Request {
        id: item.id,
        source: Some(item.src.clone()),
        destination: plan.path_at(&policy.output, item.folder).join(&item.name),
        is_dir: item.is_dir,
        conflict: conflicts.contains_key(&item.id),
    }).collect();
    // Create empty virtual folders as well. Folders used by files are prepared by the transfer.
    let occupied: HashSet<_> = plan.items.values().map(|item| item.folder)
        .chain(plan.folders.values().map(|folder| folder.parent)).collect();
    requests.extend(plan.folders.keys().filter(|id| !occupied.contains(id)).map(|id| Request {
        id: *id,
        source: None,
        destination: plan.path_at(&policy.output, *id),
        is_dir: true,
        conflict: false,
    }));
    requests
}

fn prepare(ui: &Dashboard, st: &Shared, mode: Mode) {
    let store = ui.global::<Store>();
    store.set_tool_title("Apply plan".into());
    let work = {
        let mut s = st.borrow_mut();
        if s.tools.active != TRANSFER || s.tools.running { return; }
        s.tools.cancel.store(true, Ordering::Relaxed);
        s.tools.preview = None;
        s.tools.worker = None;
        let Some(plan) = s.plan() else { return };
        let plan = plan.borrow();
        if ui.global::<Store>().get_scope_picking_folder() || plan.items.values().any(|item| !s.source_in_scope(&item.src, item.is_dir)) {
            store.set_tool_is_move(mode == Mode::Move);
            store.set_tool_can_run(false);
            store.set_tool_rows(ModelRc::default());
            store.set_tool_phase(0);
            store.set_tool_status("Plan includes items outside the selected scope".into());
            store.set_tool_detail("Close this check, choose a wider scope or remove out-of-scope entries from the plan. No files have been changed.".into());
            return;
        }
        s.destination_policy().map(|policy| {
            let requests = workspace_requests(&plan, &policy);
            (policy, requests)
        })
    };
    store.set_tool_is_move(mode == Mode::Move);
    store.set_tool_can_run(false);
    store.set_tool_rows(ModelRc::default());
    let Some((policy, requests)) = work else {
        store.set_tool_status("Locked: no verified destination on this drive".into());
        store.set_tool_detail("Choose an accessible, unprotected folder or drive. The system drive uses a verified personal destination.".into());
        store.set_tool_phase(0);
        return;
    };
    store.set_tool_phase(1);
    store.set_tool_status("Checking source paths, conflicts and free space…".into());
    store.set_tool_detail(policy.output.to_string_lossy().as_ref().into());
    start_worker(ui, st, move |tx, cancel| {
        let rows = TransferService::check(&policy, requests, mode, &cancel);
        if cancel.load(Ordering::Relaxed) { let _ = tx.send(Event::Finished); return; }
        let (bytes, free) = TransferService::space(&policy, &rows, mode);
        let allowed = free.is_some_and(|available| available >= bytes) || bytes == 0;
        let _ = tx.send(Event::Preview(Preview { policy, mode, rows, allowed }, bytes, free));
    });
}

fn start_worker(ui: &Dashboard, st: &Shared, work: impl FnOnce(mpsc::SyncSender<Event>, Arc<AtomicBool>) + Send + 'static) {
    let (tx, rx) = mpsc::sync_channel(256);
    let cancel = Arc::new(AtomicBool::new(false));
    st.borrow_mut().tools.cancel = cancel.clone();
    match std::thread::Builder::new().name("ghoghnoos-tool".into()).spawn(move || work(tx, cancel)) {
        Ok(_) => st.borrow_mut().tools.worker = Some(rx),
        Err(_) => {
            st.borrow_mut().tools.running = false;
            ui.global::<Store>().set_tool_phase(0);
            ui.global::<Store>().set_tool_status("Couldn't start background work".into());
        }
    }
}

fn execute(ui: &Dashboard, st: &Shared) {
    // A project is saved before disk writes so an interrupted run can be retried from its saved plan.
    if st.borrow().workspace_load_failed {
        toast(ui, st, "A damaged workspace must be recovered before disk changes");
        return;
    }
    let needs_save = st.borrow().workspace_needs_save();
    if needs_save && st.borrow_mut().save_workspace().is_err() {
        toast(ui, st, "Save the workspace before applying the plan");
        return;
    }
    let preview = {
        let mut s = st.borrow_mut();
        if s.tools.active != TRANSFER || s.tools.running { return; }
        let Some(preview) = s.tools.preview.take() else { return };
        if ui.global::<Store>().get_scope_picking_folder() || preview.rows.iter().any(|row| row.request.source.as_ref().is_some_and(|path| !s.source_in_scope(path, row.request.is_dir))) {
            let store = ui.global::<Store>();
            store.set_tool_can_run(false);
            store.set_tool_status("Scope changed · close and review the plan again".into());
            return;
        }
        if !preview.allowed || !preview.rows.iter().any(|row| row.issue.is_none()) { return; }
        s.tools.running = true;
        s.tools.results.clear();
        s.tools.total = preview.rows.len();
        preview
    };
    let store = ui.global::<Store>();
    store.set_session_before(store.get_ws_total_items());
    store.set_tool_phase(3);
    store.set_tool_can_run(false);
    store.set_tool_status("Applying the plan…".into());
    start_worker(ui, st, move |tx, cancel| {
        TransferService::run(&preview.policy, preview.rows, preview.mode, &cancel, |status| { let _ = tx.send(Event::Transfer(status)); });
        let _ = tx.send(Event::Finished);
    });
}

pub fn poll(ui: &Dashboard, st: &Shared) {
    let (events, disconnected) = {
        let s = st.borrow();
        let Some(rx) = &s.tools.worker else { return };
        let mut events = Vec::new();
        let mut disconnected = false;
        for _ in 0..256 {
            match rx.try_recv() {
                Ok(event) => events.push(event),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => { disconnected = true; break; }
            }
        }
        (events, disconnected)
    };
    let store = ui.global::<Store>();
    let mut terminal = false;
    for event in events {
        match event {
            Event::Preview(preview, needed, available) => {
                let ready = preview.rows.iter().filter(|row| row.issue.is_none()).count();
                let locked = preview.rows.iter().filter(|row| row.locked).count();
                let skipped = preview.rows.len() - ready;
                let free = available.map(format_size).unwrap_or_else(|| "unknown".into());
                store.set_tool_status(format!("{ready} ready · {skipped} skipped ({locked} locked) · {} needed · {free} free", format_size(needed)).into());
                store.set_tool_detail(format!("{} · existing files are skipped{}", preview.policy.output.display(),
                    if preview.allowed { "" } else { " · insufficient or unverified space" }).into());
                store.set_tool_can_run(preview.allowed && ready > 0);
                store.set_tool_phase(2);
                let rows = preview.rows.iter().enumerate().map(|(index, row)| transfer_row(index, &row.request,
                    row.issue.as_deref().unwrap_or_else(|| if row.request.source.as_ref() == Some(&row.request.destination) { "Already in place · no changes" } else { "Ready" }), if row.locked { 2 } else { i32::from(row.issue.is_some()) })).collect();
                store.set_tool_rows(vec_model(rows));
                st.borrow_mut().tools.preview = Some(preview);
                terminal = true;
            }
            Event::Transfer(report) => st.borrow_mut().tools.results.push(report),
            Event::Finished => {
                if st.borrow().tools.running { finish_transfer(ui, st); }
                else { store.set_tool_status("Stopped".into()); store.set_tool_phase(0); }
                terminal = true;
            }
            Event::Picker(result) => {
                store.set_snapshot_picker_loading(false);
                match result {
                    Ok((rows, valid)) => {
                        store.set_snapshot_picker_valid(valid);
                        store.set_snapshot_picker_status(if valid { "Ready · select this folder".into() } else { "Open a folder to continue".into() });
                        store.set_snapshot_picker_rows(vec_model(rows.into_iter().enumerate().map(|(i, (name, path, backup))| ToolRow {
                            id: i as i32, title: name.into(), detail: path.to_string_lossy().as_ref().into(), status: if backup { 3 } else { 0 }, ..Default::default()
                        }).collect()));
                    }
                    Err(error) => { store.set_snapshot_picker_status(error.into()); store.set_snapshot_picker_valid(false); }
                }
                terminal = true;
            }
            Event::SnapshotProgress(done, total) => {
                if !st.borrow().tools.cancel.load(Ordering::Relaxed) {
                    store.set_tool_status(format!("{done} / {total} entries processed…").into());
                }
            }
            Event::SnapshotReview(result) => {
                st.borrow_mut().tools.running = false;
                match result {
                    Ok(review) => {
                        let layout = review.kind() == snapshot::Kind::Layout;
                        store.set_snapshot_path(review.path().to_string_lossy().as_ref().into());
                        store.set_snapshot_layout_only(layout);
                        store.set_tool_status(format!("{} · {} entries · {}{}", review.kind().label(), review.count(),
                            if layout { "no file contents stored".into() } else { format_size(review.bytes()) },
                            if review.incomplete() { " · PARTIAL" } else { "" }).into());
                        store.set_tool_detail(format!("{} · {}{}", review.path().display(), if layout {
                            "Reverses recorded same-drive moves, recreates missing folders and removes verified empty app-created folders. Cannot recover deleted or changed files."
                        } else { "Reverses verified app moves or copies missing originals. Layout restore can remove verified empty app-created folders; existing files stay untouched." },
                        if review.folder_cleanup_available() { "" } else { " · Folder cleanup unavailable for this older or partial point." }).into());
                        store.set_tool_can_run(true);
                        st.borrow_mut().tools.snapshot_review = Some(review);
                        store.set_tool_phase(2);
                    }
                    Err(error) => { store.set_tool_status(error.into()); store.set_tool_phase(4); }
                }
                terminal = true;
            }
            Event::SnapshotDone { result, restoring, partial } => {
                st.borrow_mut().tools.running = false;
                store.set_tool_phase(4);
                match result {
                    Ok(summary) => {
                        let status = if restoring { "Restored" } else if summary.stopped { "Stopped · incomplete backup, cannot restore" }
                            else if partial || summary.failed > 0 { "Partial restore point saved" } else { "Restore point saved" };
                        store.set_tool_status(format!("{status} · {} completed · {} skipped · {} failed{}{}", summary.completed, summary.skipped, summary.failed,
                            if restoring { format!(" · {} moved back · {} folders recreated · {} empty folders removed · {} folders kept", summary.moved_back, summary.recreated_dirs, summary.removed_dirs, summary.kept_dirs) } else { String::new() },
                            if restoring && summary.stopped { " · stopped" } else { "" }).into());
                        store.set_tool_detail(summary.folder.to_string_lossy().as_ref().into());
                        if !restoring && !summary.stopped {
                            store.set_snapshot_path(summary.folder.to_string_lossy().as_ref().into());
                            let scope = store.get_scope_label().to_string();
                            let saved = {
                                let mut s = st.borrow_mut();
                                s.tools.recent.retain(|entry| entry.path != summary.folder);
                                s.tools.recent.insert(0, RecentSnapshot { path: summary.folder.clone(), kind: summary.kind, partial: partial || summary.failed > 0, scope });
                                s.tools.recent.truncate(100);
                                crate::services::LocalStore::save(&recent_path(), &s.tools.recent).is_ok()
                            };
                            publish_recent(ui, st);
                            if !saved { store.set_tool_detail(format!("{} · Catalog could not be saved; keep this path", summary.folder.display()).into()); }
                            else if !partial && summary.failed == 0 {
                                ui.global::<Actions>().invoke_close_tool();
                                toast(ui, st, "Restore point saved · available in Time Machine / Recover");
                            }
                        }
                        let rows = summary.notes.iter().enumerate().map(|(index, (path, note))| ToolRow {
                            id: index as i32, title: path.to_string_lossy().as_ref().into(), detail: note.as_str().into(), status: 1, ..Default::default()
                        }).collect();
                        store.set_tool_rows(vec_model(rows));
                        if restoring && (summary.completed > 0 || summary.removed_dirs > 0) {
                            ScanDriver::rescan(ui, st);
                            FileExploreViewController::refresh(ui, st);
                            refresh_workspace(ui, st);
                        }
                        if restoring && !summary.stopped && summary.failed == 0 && summary.kept_dirs == 0 && summary.notes.is_empty() {
                            let message = format!("Restore completed · {} folders recreated · {} empty folders removed", summary.recreated_dirs, summary.removed_dirs);
                            ui.global::<Actions>().invoke_close_tool();
                            toast(ui, st, &message);
                        }
                    }
                    Err(error) => store.set_tool_status(error.into()),
                }
                terminal = true;
            }
            Event::Duplicates(groups, skipped) => {
                let count = groups.len();
                st.borrow_mut().tools.duplicates = groups;
                store.set_tool_phase(2);
                publish_duplicates(ui, st);
                store.set_tool_status(format!("{count} verified groups · {skipped} unreadable or locked candidates").into());
                terminal = true;
            }
        }
    }
    if terminal || disconnected {
        st.borrow_mut().tools.worker = None;
        if disconnected && !terminal && store.get_snapshot_picker_mode() > 0 {
            store.set_snapshot_picker_loading(false);
            store.set_snapshot_picker_valid(false);
            store.set_snapshot_picker_status("Folder listing ended early. Go back and try again.".into());
        } else if disconnected && !terminal {
            if st.borrow().tools.active == SNAPSHOTS { st.borrow_mut().tools.running = false; }
            else if st.borrow().tools.running { finish_transfer(ui, st); }
            store.set_tool_status("Background work ended early. Review completed rows before retrying.".into());
            store.set_tool_phase(4);
        }
    } else {
        let s = st.borrow();
        if s.tools.active == TRANSFER && s.tools.running && !s.tools.cancel.load(Ordering::Relaxed) {
            store.set_tool_status(format!("{} of {} operations processed", s.tools.results.len(), s.tools.total).into());
        }
    }
}

fn transfer_row(index: usize, request: &Request, note: &str, status: i32) -> ToolRow {
    ToolRow {
        id: index as i32,
        title: request.destination.to_string_lossy().as_ref().into(),
        detail: request.source.as_ref().map_or_else(|| "Create folder".into(), |path| path.to_string_lossy().as_ref().into()),
        note: note.into(), status, ratio: 0.0,
    }
}

fn finish_transfer(ui: &Dashboard, st: &Shared) {
    let (total, done, file_ops, rows, has_warning) = {
        let mut s = st.borrow_mut();
        s.tools.running = false;
        let reports = &s.tools.results;
        let completed: Vec<_> = reports.iter().filter(|report| report.done && report.request.source.is_some())
            .map(|report| report.request.id).collect();
        let rows = reports.iter().enumerate().map(|(index, report)| transfer_row(index, &report.request, &report.result, i32::from(!report.done))).collect();
        let total = s.tools.total;
        let done = reports.iter().filter(|report| report.done).count();
        let has_warning = reports.iter().any(|report| report.result.contains("recovery copy:") || report.result.contains("history unavailable"));
        let file_ops = reports.iter().filter(|report| report.done && report.request.source.as_ref().is_some_and(|source| source != &report.request.destination)).count();
        let issues: Vec<_> = reports.iter().filter_map(|report| report.request.source.as_ref()
            .map(|path| (path.clone(), (!report.done).then(|| report.result.clone())))).collect();
        for (path, reason) in issues {
            if let Some(reason) = reason { s.tools.source_issues.insert(path, reason); }
            else { s.tools.source_issues.remove(&path); }
        }
        if !completed.is_empty() {
            if let Some(plan) = s.plan() { plan.borrow_mut().complete_transfer(&completed); }
            s.mark_workspace_dirty();
        }
        (total, done, file_ops, rows, has_warning)
    };
    let store = ui.global::<Store>();
    store.set_tool_rows(vec_model(rows));
    store.set_tool_phase(4);
    store.set_tool_status(format!("{done} completed · {} skipped, stopped or failed", total.saturating_sub(done)).into());
    if done > 0 && store.get_tool_is_move() {
        let source = st.borrow().scan.drive;
        if source.is_some() { ScanDriver::rescan(ui, st); }
        FileExploreViewController::refresh(ui, st);
    }
    refresh_workspace(ui, st);
    store.set_session_has_transfer(true);
    store.set_session_after(store.get_ws_total_items());
    if store.get_tool_is_move() { store.set_session_moved(store.get_session_moved().saturating_add(file_ops as i32)); }
    else { store.set_session_copied(store.get_session_copied().saturating_add(file_ops as i32)); }
    store.set_session_issues(store.get_session_issues().saturating_add(total.saturating_sub(done) as i32));
    if total > 0 && done == total && !has_warning {
        ui.global::<Actions>().invoke_close_tool();
        ui.global::<Actions>().invoke_ws_review(false);
        toast(ui, st, &format!("Plan applied · {done} operations completed"));
    }
}

fn vec_model(rows: Vec<ToolRow>) -> ModelRc<ToolRow> { ModelRc::new(VecModel::from(rows)) }

fn publish_projects(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let active = s.target_project();
    let store = ui.global::<Store>();
    store.set_tool_title("Projects".into());
    store.set_tool_status(format!("Active project: {active}").into());
    let rows = s.project_names().iter().enumerate().map(|(index, name)| ToolRow {
        id: index as i32, title: name.as_str().into(), status: if name == &active { 3 } else { 0 }, ..Default::default()
    }).collect();
    store.set_tool_rows(vec_model(rows));
}

fn updated_project(ui: &Dashboard, st: &Shared) {
    refresh_workspace(ui, st);
    publish_projects(ui, st);
}

fn refresh_workspace(ui: &Dashboard, st: &Shared) {
    WorkspaceController::refresh(ui, st);
    rebind_left(ui, st);
}

fn begin_duplicates(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    store.set_tool_title("Find identical files".into());
    let files = {
        let mut s = st.borrow_mut();
        if s.scan.running || s.scan.drive.is_none() {
            s.tools.wait_for_scan = s.scan.running;
            store.set_tool_status(if s.scan.running { "Waiting for the source scan…".into() } else { "Choose a source drive first".into() });
            return;
        }
        s.tools.wait_for_scan = false;
        s.tools.duplicates.clear();
        s.tools.keeper.clear();
        s.tools.group = None;
        s.tools.scan_id = s.scan.id;
        let files = s.scan.files.borrow().iter().map(|file| (file.path.clone(), file.size)).collect();
        files
    };
    store.set_tool_phase(1);
    store.set_tool_status("Comparing file contents…".into());
    store.set_tool_detail("Review verified copies and choose which one to keep. This tool does not delete files.".into());
    start_worker(ui, st, move |tx, cancel| {
        let (groups, skipped) = InventoryService::duplicates(files, &cancel);
        if cancel.load(Ordering::Relaxed) { let _ = tx.send(Event::Finished); }
        else { let _ = tx.send(Event::Duplicates(groups, skipped)); }
    });
}

fn publish_duplicates(ui: &Dashboard, st: &Shared) {
    let mut s = st.borrow_mut();
    let store = ui.global::<Store>();
    let selected = s.tools.group;
    store.set_tool_can_up(selected.is_some());
    if let Some(index) = selected {
        let group = &s.tools.duplicates[index];
        let default_path = group.paths.first().cloned();
        if let Some(path) = default_path { s.tools.keeper.entry(index).or_insert(path); }
        let group = &s.tools.duplicates[index];
        let keeper = s.tools.keeper.get(&index);
        let rows = group.paths.iter().enumerate().map(|(id, path)| ToolRow {
            id: id as i32,
            title: path.file_name().unwrap_or_default().to_string_lossy().as_ref().into(),
            detail: path.to_string_lossy().as_ref().into(),
            status: if keeper == Some(path) { 3 } else { 0 },
            ..Default::default()
        }).collect();
        store.set_tool_rows(vec_model(rows));
        store.set_tool_status(format!("{} identical files · {} each", group.paths.len(), format_size(group.bytes)).into());
        store.set_tool_detail("Select the file to keep. Add the other copies to the current plan for review.".into());
    } else {
        let rows = s.tools.duplicates.iter().enumerate().map(|(id, group)| ToolRow {
            id: id as i32,
            title: group.paths[0].file_name().unwrap_or_default().to_string_lossy().as_ref().into(),
            detail: format!("{} identical files · {} each", group.paths.len(), format_size(group.bytes)).into(),
            ..Default::default()
        }).collect();
        store.set_tool_rows(vec_model(rows));
        if store.get_tool_phase() == 2 {
            store.set_tool_status(format!("{} verified groups", s.tools.duplicates.len()).into());
        }
        store.set_tool_detail("File groups are verified byte for byte. Select a group to review its copies.".into());
    }
}

fn stage_copies(ui: &Dashboard, st: &Shared) {
    if ui.global::<Store>().get_scope_picking_folder() { toast(ui, st, "Choose your folder scope first"); return; }
    let (paths, bytes) = {
        let s = st.borrow();
        if s.tools.active != DUPLICATES || s.tools.scan_id != s.scan.id { return; }
        let Some(group) = s.tools.group else { return };
        let Some(keeper) = s.tools.keeper.get(&group) else { return };
        let group = &s.tools.duplicates[group];
        (group.paths.iter().filter(|path| *path != keeper && s.source_in_scope(path, false)).cloned().collect::<Vec<_>>(), group.bytes)
    };
    let mut added = 0;
    WorkspaceController::edit(ui, st, |plan| {
        let mut folder = None;
        for path in paths {
            if !TransferService::plan_source_allowed(&path) || plan.staged_paths().borrow().contains_key(&path) { continue; }
            let id = *folder.get_or_insert_with(|| plan.ensure_path(plan.current, "Duplicates to review"));
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if plan.stage(path, name, bytes, false, id) { added += 1; }
        }
    });
    if added > 0 { ui.global::<Actions>().invoke_close_tool(); }
    toast(ui, st, &format!("{added} copies added to the plan"));
}

fn choose(ui: &Dashboard, st: &Shared, row: i32) {
    let Ok(index) = usize::try_from(row) else { return };
    let kind = st.borrow().tools.active;
    match kind {
        PROJECTS => {
            let names = st.borrow().project_names();
            if let Some(name) = names.get(index) {
                let already_active = st.borrow().target_project().as_str() == name.as_str();
                let changed = if already_active { true } else { st.borrow_mut().select_project(name) };
                if changed { updated_project(ui, st); ui.global::<Actions>().invoke_close_tool(); }
            }
        }
        DUPLICATES => {
            let mut s = st.borrow_mut();
            if let Some(group) = s.tools.group {
                if let Some(path) = s.tools.duplicates[group].paths.get(index).cloned() { s.tools.keeper.insert(group, path); }
            } else if index < s.tools.duplicates.len() { s.tools.group = Some(index); }
            drop(s);
            publish_duplicates(ui, st);
        }
        MAP => {
            let mut s = st.borrow_mut();
            if let Some(path) = s.tools.map_folders.get(index).cloned() { s.tools.map_path = Some(path); }
            drop(s);
            refresh_map(ui, st);
        }
        _ => {},
    }
}

pub fn scan_changed(ui: &Dashboard, st: &Shared) {
    let (active, waiting, running) = { let s = st.borrow(); (s.tools.active, s.tools.wait_for_scan, s.scan.running) };
    if active == MAP { refresh_map(ui, st); }
    if active == DUPLICATES && waiting && !running { begin_duplicates(ui, st); }
}

fn refresh_map(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    store.set_tool_title("Space map".into());
    let mut s = st.borrow_mut();
    if s.scan.all_drives {
        s.tools.map_folders.clear();
        store.set_tool_rows(vec_model(Vec::new()));
        store.set_tool_can_up(false);
        store.set_tool_status("Space map needs a single drive or folder".into());
        store.set_tool_detail("Choose a smaller scope to explore its space map. All-drive files remain available in Files.".into());
        return;
    }
    let Some(root) = s.scan.root.clone() else { return };
    let path = s.tools.map_path.as_ref().filter(|path| path.starts_with(&root)).cloned().unwrap_or_else(|| root.clone());
    s.tools.map_path = Some(path.clone());
    let (rows, paths) = {
        let dirs = s.scan.dirs.borrow();
        let shortcuts = (path == root).then(|| TransferService::personal_shortcuts(&root)).flatten();
        let mut children: Vec<_> = dirs.iter().filter(|d| {
            if let Some(shortcuts) = &shortcuts { d.path.parent() == Some(path.as_path()) || shortcuts.iter().any(|(_, shortcut)| shortcut == &d.path) }
            else { d.path.parent() == Some(path.as_path()) }
        }).collect();
        children.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        let bytes = if path == root { s.scan.total_size } else { dirs.iter().find(|dir| dir.path == path).map_or(0, |dir| dir.size) };
        let children_size = children.iter().fold(0u64, |sum, child| sum.saturating_add(child.size));
        let suffix = if s.scan.running { " · scanning" } else if s.scan.stopped || s.scan.truncated || s.scan.skipped > 0 { " · partial scan" } else { "" };
        store.set_tool_status(format!("{} scanned · {} in files directly here{suffix}", format_size(bytes), format_size(bytes.saturating_sub(children_size))).into());
        store.set_tool_detail(path.to_string_lossy().as_ref().into());
        store.set_tool_can_up(path != root);
        let rows = children.iter().enumerate().map(|(id, dir)| ToolRow {
            id: id as i32, title: dir.name.as_str().into(), detail: format!("{} · {} files", format_size(dir.size), dir.total_files).into(),
            ratio: if bytes == 0 { 0.0 } else { (dir.size as f64 / bytes as f64).clamp(0.0, 1.0) as f32 }, ..Default::default()
        }).collect();
        (rows, children.iter().map(|dir| dir.path.clone()).collect())
    };
    s.tools.map_folders = paths;
    store.set_tool_rows(vec_model(rows));
}
