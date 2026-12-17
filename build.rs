fn main() {
    // Force the dark Fluent style so std-widgets (ListView / ScrollView scrollbars)
    // always match the dark UI, regardless of the OS theme.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("src/views/DashboardView.slint", config)
        .expect("Slint UI compilation failed");
}
