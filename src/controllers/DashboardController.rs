use std::time::Duration;

use slint::ComponentHandle;

use crate::{
    controllers::{
        lib::{
            AppState::{AppState, Shared, UserPreferences},
            ContextViews::{ContextViews, Explore::DrivesView},
            ScanDriver,
        },
        ContextController::{
            DriveViewController, FileExploreViewController, FilesViewController, FoldersViewController,
            TemplatesViewController, WorkspaceController,
        },
    },
    services::ListStorageDetailService::ListStorageDetailService,
    Actions, Dashboard, Store,
};

pub struct DashboardController {
    pub ContextView: ContextViews,
}

impl DashboardController {
    pub fn show(&self) {
        let ui = Dashboard::new().unwrap();
        let st: Shared = std::rc::Rc::new(std::cell::RefCell::new(AppState::new(ListStorageDetailService.GetDrives())));

        ui.global::<Store>().set_view_id(self.ContextView.to_id());
        {
            let state = st.borrow();
            ui.global::<Store>().set_sidebar_folders_visible(state.preferences.sidebar_folders_visible);
            ui.global::<Store>().set_compact_mode(state.preferences.compact_mode);
            ui.global::<Store>().set_show_file_details(state.preferences.show_file_details);
            ui.global::<Store>().set_reduce_motion(state.preferences.reduce_motion);
            ui.global::<Store>().set_hide_staged_items(state.preferences.hide_staged_items);
            ui.global::<Store>().set_drag_hints_visible(state.preferences.drag_hints_visible);
        }

        DriveViewController::DriveViewController(&ui, &st);
        FileExploreViewController::FileExploreViewController(&ui, &st);
        FoldersViewController::FoldersViewController(&ui, &st);
        FilesViewController::FilesViewController(&ui, &st);
        TemplatesViewController::TemplatesViewController(&ui, &st);
        WorkspaceController::WorkspaceController(&ui, &st);

        // menu
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_select_view(move |id| {
                let Some(ui) = weak.upgrade() else { return };
                ui.global::<Store>().set_view_id(id);
                match id {
                    1 | 2 => {
                        ScanDriver::ensure(&ui, &st);
                        ScanDriver::status(&ui, &st);
                        ScanDriver::refresh_active(&ui, &st);
                    }
                    3 => {}
                    _ => {}
                }
                if id != 3 && st.borrow().editing.is_some() {
                    st.borrow_mut().editing = None;
                    st.borrow_mut().selected_template = None;
                    ui.global::<Store>().set_editing(false);
                    TemplatesViewController::refresh(&ui, &st);
                }
            });
        }

        // Persist UI preferences and immediately reflect changes in the source lists.
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_set_preference(move |key, value| {
                let Some(ui) = weak.upgrade() else { return };
                let affects_source_lists = {
                    let mut state = st.borrow_mut();
                    match key {
                        0 => {
                            state.preferences.sidebar_folders_visible = value;
                            ui.global::<Store>().set_sidebar_folders_visible(value);
                        }
                        1 => {
                            state.preferences.compact_mode = value;
                            ui.global::<Store>().set_compact_mode(value);
                        }
                        2 => {
                            state.preferences.show_file_details = value;
                            ui.global::<Store>().set_show_file_details(value);
                        }
                        3 => {
                            state.preferences.reduce_motion = value;
                            ui.global::<Store>().set_reduce_motion(value);
                        }
                        4 => {
                            state.preferences.hide_staged_items = value;
                            state.hide_staged = value;
                            ui.global::<Store>().set_hide_staged_items(value);
                        }
                        5 => {
                            state.preferences.drag_hints_visible = value;
                            ui.global::<Store>().set_drag_hints_visible(value);
                        }
                        _ => return,
                    }
                    state.preferences.save();
                    key == 4
                };
                if affects_source_lists {
                    crate::controllers::lib::AppState::rebind_left(&ui, &st);
                }
            });
        }
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_reset_preferences(move || {
                let Some(ui) = weak.upgrade() else { return };
                let defaults = UserPreferences::default();
                {
                    let mut state = st.borrow_mut();
                    state.preferences = defaults.clone();
                    state.hide_staged = defaults.hide_staged_items;
                    state.preferences.save();
                }
                ui.global::<Store>().set_sidebar_folders_visible(defaults.sidebar_folders_visible);
                ui.global::<Store>().set_compact_mode(defaults.compact_mode);
                ui.global::<Store>().set_show_file_details(defaults.show_file_details);
                ui.global::<Store>().set_reduce_motion(defaults.reduce_motion);
                ui.global::<Store>().set_hide_staged_items(defaults.hide_staged_items);
                ui.global::<Store>().set_drag_hints_visible(defaults.drag_hints_visible);
                crate::controllers::lib::AppState::rebind_left(&ui, &st);
            });
        }

        // scanner results arrive through a channel; this timer moves them into the UI
        let timer = slint::Timer::default();
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(80), move || {
                if let Some(ui) = weak.upgrade() {
                    ScanDriver::poll(&ui, &st);
                }
            });
        }

        ui.run().unwrap();
        drop(timer);
    }
}
