fn main() {
    slint_build::compile("src/views/DashboardView.slint")
        .expect("Slint UI compilation failed");
}
