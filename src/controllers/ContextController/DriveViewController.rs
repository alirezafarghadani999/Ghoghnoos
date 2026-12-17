use std::path::PathBuf;

use slint::{ComponentHandle, SharedString};

use crate::{Dashboard, DriveStruct, controllers::lib::ContextViews::{ContextViews, Explore::FileExploreView}, models::drive::DriveType, services::ListStorageDetailService::ListStorageDetailService};

pub fn DriveViewController(dashboardView : &Dashboard, storage: ListStorageDetailService, on_change_path: impl Fn(PathBuf) + 'static){
    let mut path: PathBuf;
    let drive_model = std::rc::Rc::new(
        slint::VecModel::from(
            storage.GetDrives().iter().enumerate()
                .map(|(i, f)| DriveStruct {
                    drive_type: SharedString::from(
                        match f.drive_type {
                            DriveType::SSD => "SSD",
                            DriveType::HDD => "HDD",
                            DriveType::Unknown => "?",
                        }
                    ),
                    letter: SharedString::from(f.letter.to_string()),
                    size: (f.size / 1024) as i32,
                    available_space: (f.available_space / 1024) as i32,
                    ID: (i as i32)
                })
                .collect::<Vec<_>>()
        )
    );
    let weak = dashboardView.as_weak();
    dashboardView.on_selectDrive(move |driveData|{

        if let Some(ui) = weak.upgrade() {
            ui.set_selectedDriveID(driveData.ID);
        }
       on_change_path(PathBuf::from( driveData.letter.to_string() ));
    });
    dashboardView.set_drives(drive_model.clone().into());
    
}