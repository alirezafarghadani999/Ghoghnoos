use std::{cell::RefCell, path::PathBuf, rc::Rc};

use slint::{ComponentHandle, SharedString};

use crate::{Dashboard, DriveStruct, FileStruct, DirectoryStruct , controllers::lib::ContextViews::{ContextViews, Explore::DrivesView}, models::drive::DriveType, services::ListStorageDetailService::ListStorageDetailService};

pub fn FileExploreViewController(dashboardView : &Dashboard, storage: ListStorageDetailService, path: Rc<RefCell<Option<PathBuf>>>){
    let Some(ok_path) = path.borrow().clone() else {
        return;
    };
    let file_model = std::rc::Rc::new(
        slint::VecModel::from(
            storage.GetFile(PathBuf::from( String::from(ok_path.to_str().unwrap()) + ":\\" )).iter().map(|f| FileStruct{
                name: SharedString::from(f.name.to_string()),
                path: SharedString::from(String::from(f.path.to_str().unwrap_or("?"))),
                extension: SharedString::from(f.extension.clone()),
                size: f.size as i32
            }).collect::<Vec<_>>()
        )
    );

    let directory_model = std::rc::Rc::new(
        slint::VecModel::from(
            storage.GetDirectories(PathBuf::from( String::from(ok_path.to_str().unwrap()) + ":\\" )).iter().map(|f| DirectoryStruct{
                name: SharedString::from(f.name.to_string()),
                path: SharedString::from(String::from(f.path.to_str().unwrap_or("?"))),
            }).collect::<Vec<_>>()
        )
    );

    let weak = dashboardView.as_weak();
    dashboardView.on_back2DriveView(move || {
        if let Some(ui) = weak.upgrade(){
            ui.set_ViewID(ContextViews::ExploreView(DrivesView).to_id());
        }
    });
    dashboardView.set_directories(directory_model.clone().into());
    dashboardView.set_files(file_model.clone().into());
}