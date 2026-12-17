use std::{
    sync::{atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

use crate::{
    controllers::{
        lib::AppState::{refresh_drives, toast, Shared},
        ContextController::{FilesViewController, FoldersViewController},
    },
    services::{
        FormatService::{compact_count, format_count, format_size},
        ScanService::{ScanMsg, StartScan},
    },
    Dashboard, Store,
};
use slint::ComponentHandle;

/// Makes sure a scan exists for the current source drive (starts one if needed).
pub fn ensure(ui: &Dashboard, st: &Shared) {
    let need = {
        let mut s = st.borrow_mut();
        if s.source.is_none() && !s.drives.is_empty() {
            s.source = Some(s.target.min(s.drives.len() - 1));
        }
        s.source.is_some() && s.scan.drive != s.source
    };
    if need {
        let idx = st.borrow().source.unwrap();
        start(ui, st, idx);
    }
}

pub fn start(ui: &Dashboard, st: &Shared, drive: usize) {
    {
        let mut s = st.borrow_mut();
        let Some(root) = s.drives.get(drive).map(|d| d.mount.clone()) else { return };
        s.scan.id += 1;
        let id = s.scan.id;
        s.scan.current.store(id, Ordering::Relaxed);
        s.scan.drive = Some(drive);
        s.source = Some(drive);
        s.scan.running = true;
        s.scan.files.borrow_mut().clear();
        s.scan.dirs.borrow_mut().clear();
        s.scan.cat_counts = [0; 11];
        s.scan.exts.clear();
        s.scan.total_size = 0;
        s.scan.empty_dirs = 0;
        s.scan.truncated = false;
        s.scan.dirty = true;
        s.scan.last_refresh = Instant::now() - Duration::from_secs(5);
        s.ff.category = None;
        s.ff.ext = None;
        s.ff.smart.clear();
        let (tx, rx) = mpsc::channel();
        s.scan.rx = Some(rx);
        StartScan(root, id, s.scan.current.clone(), tx);
    }
    refresh_drives(ui, st);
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
    let files = s.scan.files.borrow().len() as u64;
    if s.scan.running {
        store.set_scan_state(1);
        store.set_scan_text(format!("Scanning {} · {} files", d.title(), format_count(files)).into());
    } else {
        store.set_scan_state(2);
        store.set_scan_text(
            format!(
                "{} · {} files · {}{}",
                d.title(),
                format_count(files),
                format_size(s.scan.total_size),
                if s.scan.truncated { " · limit reached" } else { "" }
            )
            .into(),
        );
    }
}

pub fn refresh_active(ui: &Dashboard, st: &Shared) {
    match ui.global::<Store>().get_view_id() {
        1 => FoldersViewController::refresh(ui, st),
        2 => FilesViewController::refresh(ui, st),
        _ => {}
    }
}

/// Called by a timer on the UI thread; drains what the scanner thread produced.
pub fn poll(ui: &Dashboard, st: &Shared) {
    let msgs: Vec<ScanMsg> = {
        let s = st.borrow();
        match &s.scan.rx {
            Some(rx) => rx.try_iter().take(64).collect(),
            None => return,
        }
    };
    let mut finished: Option<(u128, bool)> = None;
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
                ScanMsg::Done { scan, dups, empty_dirs, truncated, elapsed_ms } if scan == current => {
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
                    s.scan.truncated = truncated;
                    s.scan.elapsed_ms = elapsed_ms;
                    s.scan.dirty = true;
                    s.scan.last_refresh = Instant::now() - Duration::from_secs(5);
                    finished = Some((elapsed_ms, truncated));
                }
                _ => {} // stale message from a cancelled scan
            }
        }
    }

    let due = {
        let s = st.borrow();
        s.scan.dirty && s.scan.last_refresh.elapsed() > Duration::from_millis(450)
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
    if let Some((ms, truncated)) = finished {
        let n = st.borrow().scan.files.borrow().len() as u64;
        toast(
            ui,
            st,
            &format!(
                "Scan done · {} files in {:.1}s{}",
                compact_count(n),
                ms as f64 / 1000.0,
                if truncated { " (limit reached)" } else { "" }
            ),
        );
    }
}
