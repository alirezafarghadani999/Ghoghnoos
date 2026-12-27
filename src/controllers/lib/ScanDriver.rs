use std::{
    sync::{atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

use crate::{
    controllers::{
        lib::AppState::{refresh_drives, toast, Shared},
        ContextController::{FilesViewController, FoldersViewController, ToolsController},
    },
    services::{
        FormatService::{compact_count, format_count, format_size},
        ScanService::{ScanMsg, StartMultiScopeScanExcluding, SCAN_QUEUE_CAPACITY},
    },
    Dashboard, Store,
};
use slint::ComponentHandle;

/// Makes sure a scan exists for the current source drive (starts one if needed).
pub fn ensure(ui: &Dashboard, st: &Shared) {
    if ui.global::<Store>().get_scope_picking_folder() || st.borrow().tools.active == 1 { return; }
    let need = {
        let mut s = st.borrow_mut();
        if s.source.is_none() && !s.drives.is_empty() {
            s.source = Some(s.target.min(s.drives.len() - 1));
        }
        s.source.is_some() && s.scan.drive.is_none()
    };
    if need {
        let idx = st.borrow().source.unwrap();
        start(ui, st, idx);
    }
}

pub fn start(ui: &Dashboard, st: &Shared, drive: usize) {
    let root = st.borrow().drives.get(drive).map(|d| d.mount.clone());
    if let Some(root) = root { start_scope(ui, st, drive, root, true); }
}

pub fn rescan(ui: &Dashboard, st: &Shared) {
    if st.borrow().scan.all_drives { start_all(ui, st); return; }
    let (drive, root, recursive) = { let s = st.borrow(); (s.scan.drive, s.scan.root.clone(), s.scan.recursive) };
    if let (Some(drive), Some(root)) = (drive, root) { start_scope(ui, st, drive, root, recursive); }
    else { let source = st.borrow().source; if let Some(drive) = source { start(ui, st, drive); } }
}

pub fn start_scope(ui: &Dashboard, st: &Shared, drive: usize, root: std::path::PathBuf, recursive: bool) {
    let Some(root) = crate::services::TransferService::local_path(&root) else { toast(ui, st, "Unsupported folder path"); return; };
    if st.borrow().drive_of(&root) != Some(drive) || !root.is_dir() || !crate::services::TransferService::browse_allowed(&root) {
        toast(ui, st, "This source is unavailable or protected"); return;
    }
    start_roots(ui, st, drive, vec![root], recursive, false);
}

pub fn start_all(ui: &Dashboard, st: &Shared) {
    let (drive, roots) = {
        let s = st.borrow();
        (s.source.unwrap_or(0), s.drives.iter().map(|d| d.mount.clone()).collect::<Vec<_>>())
    };
    if roots.is_empty() { toast(ui, st, "No local drives found"); return; }
    start_roots(ui, st, drive.min(roots.len() - 1), roots, true, true);
}

fn start_roots(ui: &Dashboard, st: &Shared, drive: usize, roots: Vec<std::path::PathBuf>, recursive: bool, all: bool) {
    let previous_scope = { let s = st.borrow(); (s.scan.root.clone(), s.scan.recursive, s.scan.all_drives) };
    {
        let mut s = st.borrow_mut();
        s.scan.root = if all { None } else { roots.first().cloned() };
        s.scan.all_drives = all;
        s.scan.recursive = recursive;
        s.scan.id = s.scan.id.wrapping_add(1);
        let id = s.scan.id;
        s.scan.current.store(id, Ordering::Relaxed);
        s.scan.drive = Some(drive);
        s.switch_scope_workspace();
        if s.explore_path.is_none() { s.source = Some(drive); }
        s.scan.running = true;
        s.unavailable_sources.clear();
        s.scan.stopped = false;
        s.scan.skipped = 0;
        // Old lazy models must never index the new scan's data.
        s.selections[0].reset();
        s.selections[0].publish(ui, 0);
        s.scan.files = Default::default();
        s.scan.dirs = Default::default();
        s.files_idx = Default::default();
        s.dirs_idx = Default::default();
        ui.global::<Store>().set_files(Default::default());
        ui.global::<Store>().set_folders(Default::default());
        s.scan.cat_counts = [0; 11];
        s.scan.exts.clear();
        s.scan.total_size = 0;
        s.scan.empty_dirs = 0;
        s.scan.truncated = false;
        s.scan.dirty = false;
        s.scan.last_refresh = Instant::now();
        if previous_scope != (s.scan.root.clone(), s.scan.recursive, s.scan.all_drives) {
            s.reset_selections();
            s.publish_selections(ui);
            s.ff.category = None;
            s.ff.ext = None;
            s.ff.smart.clear();
            s.ff.query.clear();
            s.fof.query.clear();
            s.fof.depth = 0;
            s.workspace.query.clear();
            s.workspace.review = false;
            s.workspace.conflicts_only = false;
            s.workspace.selected = None;
            s.workspace_search_due = None;
            s.folder_expanded.clear();
            s.editing = None;
            s.selected_template = None;
        }
        s.files_search_due = None;
        s.folders_search_due = None;
        let (tx, rx) = mpsc::sync_channel(SCAN_QUEUE_CAPACITY);
        s.scan.rx = Some(rx);
        let excluded = None;
        if StartMultiScopeScanExcluding(roots, recursive, id, s.scan.current.clone(), tx, excluded).is_err() {
            s.scan.running = false;
            s.scan.stopped = true;
            s.scan.rx = None;
        }
    }
    let changed = { let s = st.borrow(); previous_scope != (s.scan.root.clone(), s.scan.recursive, s.scan.all_drives) };
    let store = ui.global::<Store>();
    store.set_scope_picking_folder(false);
    if changed {
        store.set_editing(false);
        store.set_scope_revision(store.get_scope_revision().wrapping_add(1));
        store.set_session_moved(0); store.set_session_copied(0); store.set_session_issues(0);
        store.set_session_before(0); store.set_session_after(0); store.set_session_has_transfer(false);
        crate::controllers::ContextController::TemplatesViewController::refresh(ui, st);
    }
    refresh_drives(ui, st);
    status(ui, st);
    crate::controllers::ContextController::WorkspaceController::refresh(ui, st);
    crate::controllers::lib::AppState::rebind_left(ui, st);
    refresh_active(ui, st);
}

pub fn stop(ui: &Dashboard, st: &Shared) {
    {
        let mut s = st.borrow_mut();
        if !s.scan.running { return; }
        s.scan.current.fetch_add(1, Ordering::Relaxed);
        s.scan.running = false;
        s.scan.stopped = true;
        s.scan.rx = None;
    }
    status(ui, st);
    refresh_active(ui, st);
}

pub fn status(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let store = ui.global::<Store>();
    let Some(d) = s.scan.drive.and_then(|i| s.drives.get(i)) else {
        store.set_scan_state(0);
        store.set_scan_text("".into());
        return;
    };
    store.set_scan_all_drives(s.scan.all_drives);
    store.set_scope_kind(s.scope_kind());
    store.set_scope_path(s.scan.root.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default().into());
    store.set_scan_source_drive(s.scan.drive.map(|i| i as i32).unwrap_or(-1));
    let label = if s.scan.all_drives { "All local drives".to_string() } else { d.title() };
    store.set_scope_label(if s.scan.all_drives { format!("All local drives · {} detected", s.drives.len()).into() } else {
        s.scan.root.as_ref().map(|p| format!("{} · {}", p.display(), if s.scan.recursive { "with subfolders" } else { "direct files only" })).unwrap_or_default().into()
    });
    let files = s.scan.files.borrow().len() as u64;
    if s.scan.running {
        store.set_scan_state(1);
        store.set_scan_text(format!("Scanning {} · {} files", label, format_count(files)).into());
    } else {
        store.set_scan_state(if s.scan.stopped { 3 } else { 2 });
        let suffix = if s.scan.stopped { " · scan stopped" }
            else if s.scan.truncated { " · scan limit reached" }
            else if s.scan.skipped > 0 { " · some entries unreadable" }
            else { "" };
        store.set_scan_text(
            format!(
                "{} · {} files · {}{}",
                label,
                format_count(files),
                format_size(s.scan.total_size),
                suffix
            )
            .into(),
        );
    }
}

pub fn refresh_active(ui: &Dashboard, st: &Shared) {
    ToolsController::scan_changed(ui, st);
    crate::controllers::ContextController::WorkspaceController::refresh_experience(ui, st);
    match ui.global::<Store>().get_view_id() {
        1 => FoldersViewController::refresh(ui, st),
        2 => FilesViewController::refresh(ui, st),
        _ => {}
    }
}

/// Called by a timer on the UI thread; drains what the scanner thread produced.
pub fn poll(ui: &Dashboard, st: &Shared) {
    let (msgs, disconnected) = {
        let s = st.borrow();
        let Some(rx) = &s.scan.rx else { return };
        let mut msgs = Vec::new();
        let mut disconnected = false;
        // Bound work per tick; a fast SSD must not monopolize the event loop.
        for _ in 0..6 {
            match rx.try_recv() {
                Ok(message) => msgs.push(message),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => { disconnected = true; break; }
            }
        }
        (msgs, disconnected)
    };
    let mut finished: Option<(u128, bool, u64)> = None;
    {
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        let current = s.scan.id;
        for msg in msgs {
            match msg {
                ScanMsg::Files { scan, batch } if scan == current => {
                    for f in &batch {
                        s.scan.cat_counts[f.category.index()] += 1;
                        let e = s.scan.exts.entry(f.extension.clone()).or_insert((0, 0));
                        e.0 += 1;
                        e.1 += f.size;
                        s.scan.total_size += f.size;
                    }
                    s.scan.files.borrow_mut().extend(batch);
                    s.scan.dirty = true;
                }
                ScanMsg::Dirs { scan, batch } if scan == current => {
                    s.scan.dirs.borrow_mut().extend(batch);
                    s.scan.dirty = true;
                }
                ScanMsg::Done { scan, dups, empty_dirs, skipped, truncated, elapsed_ms } if scan == current => {
                    {
                        let mut files = s.scan.files.borrow_mut();
                        for i in dups {
                            if let Some(f) = files.get_mut(i as usize) {
                                f.dup = true;
                            }
                        }
                    }
                    s.scan.running = false;
                    s.scan.rx = None;
                    s.scan.empty_dirs = empty_dirs;
                    s.scan.skipped = skipped;
                    s.scan.truncated = truncated;
                    s.scan.elapsed_ms = elapsed_ms;
                    s.scan.dirty = true;
                    s.scan.last_refresh = Instant::now() - Duration::from_secs(5);
                    finished = Some((elapsed_ms, truncated, skipped));
                }
                _ => {} // stale message from a cancelled scan
            }
        }
    }

    if disconnected && finished.is_none() {
        stop(ui, st);
        toast(ui, st, "Scan ended early · showing partial results");
        return;
    }

    let due = {
        let s = st.borrow();
        s.scan.dirty && s.scan.last_refresh.elapsed() > Duration::from_millis(650)
    };
    if due || finished.is_some() {
        {
            let mut s = st.borrow_mut();
            s.scan.dirty = false;
            s.scan.last_refresh = Instant::now();
        }
        status(ui, st);
        refresh_active(ui, st);
    }
    if let Some((ms, truncated, skipped)) = finished {
        let n = st.borrow().scan.files.borrow().len() as u64;
        let suffix = if truncated { " · scan limit reached" }
            else if skipped > 0 { " · some entries unreadable" }
            else { "" };
        toast(ui, st, &format!("{} files scanned in {:.1}s{}", compact_count(n), ms as f64 / 1000.0, suffix));
    }
}
