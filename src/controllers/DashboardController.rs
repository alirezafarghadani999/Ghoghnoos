use std::{cell::RefCell, rc::Rc, sync::mpsc, time::{Duration, Instant}};

use slint::ComponentHandle;

use crate::{
    controllers::{
        lib::{
            AppState::{AppState, LoadedWorkspace, Shared, UserPreferences},
            ContextViews::{ContextViews, Explore::DrivesView},
            ScanDriver,
        },
        ContextController::{
            DriveViewController, FileExploreViewController, FilesViewController, FoldersViewController,
            TemplatesViewController, ToolsController, WorkspaceController, PreviewController,
        },
    },
    models::drive::Drive,
    services::ListStorageDetailService::ListStorageDetailService,
    Actions, Dashboard, Store,
};

pub struct DashboardController {
    pub ContextView: ContextViews,
}

impl DashboardController {
    pub fn show(&self) {
        let ui = Dashboard::new().unwrap();
        let preferences = UserPreferences::load();
        preferences.publish(&ui);
        let startup = Instant::now();
        let (sender, receiver) = mpsc::channel::<(Vec<Drive>, LoadedWorkspace)>();
        let _ = std::thread::Builder::new().name("ghoghnoos-startup".into()).spawn(move || {
            let _ = sender.send((ListStorageDetailService.GetDrives(), LoadedWorkspace::load()));
        });
        let state = Rc::new(RefCell::new(None::<Shared>));
        let timer = slint::Timer::default();
        {
            let (weak, state) = (ui.as_weak(), state.clone());
            let context = self.ContextView;
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(80), move || {
                let Some(ui) = weak.upgrade() else { return };
                let current = state.borrow().clone();
                if let Some(st) = current {
                    FileExploreViewController::poll(&ui, &st);
                    ScanDriver::poll(&ui, &st);
                    let (files_due, folders_due, workspace_due) = {
                        let s = st.borrow();
                        let now = Instant::now();
                        (s.files_search_due.is_some_and(|due| now >= due),
                         s.folders_search_due.is_some_and(|due| now >= due),
                         s.workspace_search_due.is_some_and(|due| now >= due))
                    };
                    if files_due { FilesViewController::refresh(&ui, &st); }
                    if folders_due { FoldersViewController::refresh(&ui, &st); }
                    if workspace_due { WorkspaceController::refresh_contents(&ui, &st); }
                    WorkspaceController::poll_folder_open(&ui, &st);
                    PreviewController::poll(&ui, &st);
                    ToolsController::poll(&ui, &st);
                    let save_error = {
                        let mut s = st.borrow_mut();
                        let result = s.poll_workspace_save();
                        if result.is_err() { true }
                        else if !s.workspace_load_failed && s.workspace_dirty.is_some_and(|change| change.elapsed() > Duration::from_millis(650)) {
                            if s.start_workspace_save().is_err() { s.mark_workspace_dirty(); true } else { false }
                        } else { false }
                    };
                    if save_error { crate::controllers::lib::AppState::toast(&ui, &st, "Couldn't save the workspace · will retry"); }
                } else if startup.elapsed() >= Duration::from_millis(500) {
                    let (drives, loaded) = match receiver.try_recv() {
                        Ok(result) => result,
                        Err(mpsc::TryRecvError::Disconnected) => (Vec::new(), LoadedWorkspace::failed()),
                        Err(mpsc::TryRecvError::Empty) => return,
                    };
                    *state.borrow_mut() = Some(Self::connect(&ui, drives, context, preferences.clone(), loaded));
                    ui.global::<Store>().set_starting(false);
                }
            });
        }
        ui.run().unwrap();
        drop(timer);
        let current = state.borrow_mut().take();
        if let Some(st) = current {
            if st.borrow().workspace_needs_save() {
                if let Err(error) = st.borrow_mut().save_workspace() {
                    eprintln!("Couldn't save the workspace: {error}");
                }
            }
        }
    }

    fn connect(ui: &Dashboard, drives: Vec<Drive>, context: ContextViews, preferences: UserPreferences, loaded: LoadedWorkspace) -> Shared {
        let st: Shared = Rc::new(RefCell::new(AppState::new(drives, preferences, loaded)));
        ui.global::<Store>().set_view_id(context.to_id());
        st.borrow().preferences.publish(&ui);
        ui.global::<Store>().set_guide_visible(!st.borrow().preferences.guide_seen);

        DriveViewController::DriveViewController(&ui, &st);
        FileExploreViewController::FileExploreViewController(&ui, &st);
        FoldersViewController::FoldersViewController(&ui, &st);
        FilesViewController::FilesViewController(&ui, &st);
        TemplatesViewController::TemplatesViewController(&ui, &st);
        WorkspaceController::WorkspaceController(&ui, &st);
        ToolsController::bind(&ui, &st);
        PreviewController::connect(&ui, &st);
        {
            let (weak, state) = (ui.as_weak(), st.clone());
            ui.window().on_close_requested(move || {
                if state.borrow().tools.running {
                    if let Some(ui) = weak.upgrade() {
                        crate::controllers::lib::AppState::toast(&ui, &state, "Stop the active operation and wait for it to finish before closing");
                    }
                    slint::CloseRequestResponse::KeepWindowShown
                } else { slint::CloseRequestResponse::HideWindow }
            });
        }

        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_dismiss_guide(move || {
                let Some(ui) = weak.upgrade() else { return };
                let saved = {
                    let mut s = st.borrow_mut();
                    s.preferences.guide_seen = true;
                    s.preferences.publish(&ui);
                    s.preferences.save()
                };
                if saved.is_err() { crate::controllers::lib::AppState::toast(&ui, &st, "Couldn't save guide preference"); }
            });
        }
        // menu
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_select_view(move |id| {
                let Some(ui) = weak.upgrade() else { return };
                if st.borrow().tools.active != 0 || (ui.global::<Store>().get_scope_picking_folder() && id != 0) { return; }
                ui.global::<Store>().set_focus_mode(false);
                ui.global::<Store>().set_view_id(id);
                match id {
                    1 | 2 => {
                        ScanDriver::ensure(&ui, &st);
                        ScanDriver::status(&ui, &st);
                        ScanDriver::refresh_active(&ui, &st);
                    }
                    0 => FileExploreViewController::bind(&ui, &st),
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

        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_set_preference(move |key, value| {
                let Some(ui) = weak.upgrade() else { return };
                let saved = {
                    let mut state = st.borrow_mut();
                    let preferences = &mut state.preferences;
                    match key {
                        0 => preferences.sidebar_folders_visible = value,
                        1 => preferences.compact_mode = value,
                        2 => preferences.show_file_details = value,
                        3 => preferences.reduce_motion = value,
                        4 => preferences.hide_staged_items = value,
                        5 => preferences.drag_hints_visible = value,
                        6 => preferences.show_row_actions = value,
                        _ => return,
                    }
                    state.hide_staged = state.preferences.hide_staged_items;
                    state.preferences.publish(&ui);
                    state.preferences.save()
                };
                if key == 4 { crate::controllers::lib::AppState::rebind_left(&ui, &st); }
                if saved.is_err() { crate::controllers::lib::AppState::toast(&ui, &st, "Couldn't save preferences"); }
            });
        }
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_set_default_sort(move |list, order| {
                let Some(ui) = weak.upgrade() else { return };
                let saved = {
                    let mut state = st.borrow_mut();
                    match (list, order) {
                        (0, 0..=3) => {
                            state.preferences.default_files_sort = order as u8;
                            state.ff.sort = order as u8;
                        }
                        (1, 0..=2) => {
                            state.preferences.default_workspace_sort = order as u8;
                            state.workspace.sort = order as u8;
                        }
                        _ => return,
                    }
                    state.preferences.publish(&ui);
                    state.preferences.save()
                };
                if list == 0 { FilesViewController::refresh(&ui, &st); }
                else { WorkspaceController::refresh_contents(&ui, &st); }
                if saved.is_err() { crate::controllers::lib::AppState::toast(&ui, &st, "Couldn't save preferences"); }
            });
        }
        {
            let (weak, st) = (ui.as_weak(), st.clone());
            ui.global::<Actions>().on_reset_preferences(move || {
                let Some(ui) = weak.upgrade() else { return };
                let defaults = UserPreferences::default();
                let saved = {
                    let mut state = st.borrow_mut();
                    state.hide_staged = defaults.hide_staged_items;
                    state.ff.sort = defaults.default_files_sort;
                    state.workspace.sort = defaults.default_workspace_sort;
                    state.preferences = defaults;
                    state.preferences.publish(&ui);
                    state.preferences.save()
                };
                FilesViewController::refresh(&ui, &st);
                WorkspaceController::refresh_contents(&ui, &st);
                crate::controllers::lib::AppState::rebind_left(&ui, &st);
                crate::controllers::lib::AppState::toast(&ui, &st, if saved.is_ok() { "Defaults restored" } else { "Defaults restored for this session" });
            });
        }
        if st.borrow().workspace_load_failed {
            crate::controllers::lib::AppState::toast(&ui, &st, "Couldn't open saved workspace. The saved file was kept.");
        }

        st
    }
}
