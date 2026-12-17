use std::path::PathBuf;
use slint::SharedString;

use crate::{controllers::{DashboardController, lib::ContextViews::{ContextViews, Explore::DrivesView}}, models::drive::{self, DriveType}};

mod models;
mod services;
mod controllers;

slint::include_modules!();

fn main() {
    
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


    // let app = Dashboard::new().unwrap();

    // app.run().unwrap();

    let dashboard = DashboardController::DashboardController{
        ContextView: ContextViews::ExploreView(DrivesView),
    };
    dashboard.show();
    
}
