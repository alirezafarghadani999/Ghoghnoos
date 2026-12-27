use slint::ComponentHandle;

use crate::{
    controllers::{
        lib::{
            AppState::{refresh_drives, Shared},
            ScanDriver,
        },
        ContextController::FileExploreViewController,
    },
    Actions, Dashboard,
};

/// Drive list (Explore home) + choosing the *source* drive.
pub fn DriveViewController(ui: &Dashboard, st: &Shared) {
    refresh_drives(ui, st);
    let actions = ui.global::<Actions>();

    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_select_drive(move |drive| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                let idx = drive.ID as usize;
                let Some(mount) = s.drives.get(idx).map(|d| d.mount.clone()) else { return };
                s.source = Some(idx);
                s.explore_path = Some(mount);
            }
            refresh_drives(&ui, &st);
            FileExploreViewController::refresh(&ui, &st);
        });
    }

    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_set_source_drive(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            if st.borrow().tools.active != 0 { return; }
            if i < 0 || i as usize >= st.borrow().drives.len() {
                return;
            }
            ScanDriver::start(&ui, &st, i as usize);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_scan_drive_scope(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            if st.borrow().tools.active != 0 { return; }
            if i < 0 || i as usize >= st.borrow().drives.len() { return; }
            ui.global::<crate::Store>().set_view_id(2);
            ScanDriver::start(&ui, &st, i as usize);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_scan_all_drives(move || {
            let Some(ui) = weak.upgrade() else { return };
            if st.borrow().tools.active != 0 { return; }
            ui.global::<crate::Store>().set_view_id(2);
            ScanDriver::start_all(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_rescan(move || {
            let Some(ui) = weak.upgrade() else { return };
            if st.borrow().tools.active != 0 { return; }
            ScanDriver::rescan(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_scan_folder(move |recursive| {
            let Some(ui) = weak.upgrade() else { return };
            if st.borrow().tools.active != 0 { return; }
            let (path, drive) = { let s = st.borrow(); (s.explore_path.clone(), s.source) };
            if let (Some(path), Some(drive)) = (path, drive) {
                ui.global::<crate::Store>().set_view_id(2);
                ScanDriver::start_scope(&ui, &st, drive, path, recursive);
            }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_stop_scan(move || {
            if let Some(ui) = weak.upgrade() { ScanDriver::stop(&ui, &st); }
        });
    }

}
