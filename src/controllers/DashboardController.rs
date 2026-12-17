use std::path::PathBuf;

use slint::{ComponentHandle, SharedString, Weak, language::AccessibleRole::Switch};
use sysinfo::ProcessStatus::Idle;

use crate::{Dashboard, DriveStruct, controllers::{ContextController, lib::ContextViews::{ContextViews, Explore::{self, DrivesView, FileExploreView}}}, models::drive::DriveType, services::{self, ListStorageDetailService::ListStorageDetailService}};

pub struct DashboardController{
    pub ContextView: ContextViews,
}

impl DashboardController{
pub fn show(&self) {
    let dashboardView = Dashboard::new().unwrap();

    let dashboard_weak = dashboardView.as_weak();

    let current_path = std::rc::Rc::new(
        std::cell::RefCell::new(None::<PathBuf>)
    );

    let path_clone = current_path.clone();

    dashboardView.on_ViewID_changed(move |id| {
        if let Some(ui) = dashboard_weak.upgrade() {

            let view_id = ui.get_ViewID();

            let storage = services::ListStorageDetailService::ListStorageDetailService;

            Self::ContextHandler(
                &ui,
                storage,
                path_clone.clone()
            );
        }
    });

    dashboardView.set_ViewID(self.ContextView.to_id());

    dashboardView.run().unwrap();
}

 fn ContextHandler(
    dashboardView: &Dashboard,
    storage: ListStorageDetailService,
    current_path: std::rc::Rc<std::cell::RefCell<Option<PathBuf>>>
) {
    let view_id = dashboardView.get_ViewID();
    match view_id {

        id if id == ContextViews::ExploreView(DrivesView).to_id() => {

            let weak = dashboardView.as_weak();
            let path_clone = current_path.clone();

            ContextController::DriveViewController::DriveViewController(
                dashboardView,
                storage,
                move |path| {

                    *path_clone.borrow_mut() = Some(path);

                    if let Some(ui) = weak.upgrade() {
                        ui.set_ViewID(ContextViews::ExploreView(FileExploreView).to_id());
                    }
                }
            );
        },

        id if id == ContextViews::ExploreView(FileExploreView).to_id() => {

            if current_path.borrow().is_some() {
                ContextController::FileExploreViewController::FileExploreViewController(
                    dashboardView,
                    storage,
                    current_path.clone()
                );
            }
        },

        _ => {}
    }
}
}