use std::{fs, path::PathBuf};

use crate::models::template::Template;

fn store_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("Ghoghnoos").join("templates.json")
}

/// Templates the user created (built-ins live in code).
pub fn LoadCustom() -> Vec<Template> {
    fs::read_to_string(store_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<Template>>(&s).ok())
        .unwrap_or_default()
}

pub fn SaveCustom(templates: &[Template]) -> bool {
    let path = store_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let custom: Vec<&Template> = templates.iter().filter(|t| !t.builtin).collect();
    serde_json::to_string_pretty(&custom)
        .ok()
        .map(|json| fs::write(path, json).is_ok())
        .unwrap_or(false)
}
