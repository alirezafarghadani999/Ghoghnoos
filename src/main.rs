#![allow(non_snake_case, non_camel_case_types, dead_code, unused_imports, unused_variables)]
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

use crate::controllers::{
    lib::ContextViews::{ContextViews, Explore::DrivesView},
    DashboardController,
};

mod controllers;
mod models;
mod services;

slint::include_modules!();

fn main() {
    let dashboard = DashboardController::DashboardController {
        ContextView: ContextViews::ExploreView(DrivesView),
    };
    dashboard.show();
}
