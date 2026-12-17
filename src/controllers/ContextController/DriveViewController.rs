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
            if i < 0 || i as usize >= st.borrow().drives.len() {
                return;
            }
            ScanDriver::start(&ui, &st, i as usize);
        });
    }
}
