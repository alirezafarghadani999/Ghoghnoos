use std::path::PathBuf;
use slint::SharedString;

use crate::models::drive::{self, DriveType};

mod models;
mod services;

slint::include_modules!();

fn main() {
    
    let mut a= services::ListStorageDetailService::ListStorageDetailService;
    let s = a.GetDrives();
    // let ss = a.GetDirectories(PathBuf::from("C:\\"));
    // let sss = a.GetFile(PathBuf::from("C:\\"));

    
    // for b in &s{

    //     println!("{}: {} {}/{}",
    //         b.letter,
    //         match b.drive_type {
    //         drive::DriveType::HDD => "HDD",
    //         drive::DriveType::SSD => "SSD",
    //         drive::DriveType::Unknown => "Unknown",
    //     },
    //     b.size,b.free_space);
    // }

    // for b in &ss{

    //     println!("{}: {:?}" ,b.name,b.path);
    // }

    // for b in &sss{
    //     println!("{}: {:?} {} | {}",
    //         b.name,
    //         b.path,
    //         b.size,
    //         b.extension);
    // }


    let app = Dashboard::new().unwrap();
    let drive_model = std::rc::Rc::new(
        slint::VecModel::from(
            s.iter()
                .map(|f| DriveStruct {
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
                })
                .collect::<Vec<_>>()
        )
    );

    app.set_drives(drive_model.clone().into());
    app.run().unwrap();

}
