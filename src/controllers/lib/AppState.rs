use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{atomic::AtomicU32, mpsc::Receiver, Arc},
    time::{Duration, Instant},
};

use slint::{Model, ModelNotify, ModelRc, ModelTracker, SharedString};
use serde::{Deserialize, Serialize};

use crate::{
    models::{
        category::Category,
        directory::Directory,
        drive::Drive,
        file::File,
        template::Template,
        workspace::Plan,
    },
    services::{
        FormatService::{format_size, relative_time, short_parent},
        ScanService::ScanMsg,
    },
    Dashboard, DriveStruct, ItemStruct, Store,
};
use slint::ComponentHandle;

pub type Shared = Rc<RefCell<AppState>>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPreferences {
    pub sidebar_folders_visible: bool,
    pub compact_mode: bool,
    pub show_file_details: bool,
    pub reduce_motion: bool,
    pub hide_staged_items: bool,
    pub drag_hints_visible: bool,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            sidebar_folders_visible: true,
            compact_mode: false,
            show_file_details: true,
            reduce_motion: false,
            hide_staged_items: true,
            drag_hints_visible: true,
        }
    }
}

impl UserPreferences {
    fn path() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let base = std::env::var_os("APPDATA").map(PathBuf::from);

        #[cfg(not(target_os = "windows"))]
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));

        base.map(|path| path.join("Ghoghnoos").join("preferences.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else { return Self::default() };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str::<Self>(&json).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let Some(parent) = path.parent() else { return };
        if std::fs::create_dir_all(parent).is_err() { return; }
        let Ok(json) = serde_json::to_vec_pretty(self) else { return };
        let _ = std::fs::write(path, json);
    }
}

// ---------------------------------------------------------------- lazy model
/// Row data is produced on demand, so lists with 100k+ rows cost nothing until they scroll into view.
pub struct LazyModel<T: 'static> {
    count: usize,
    get: Box<dyn Fn(usize) -> T>,
    notify: ModelNotify,
}

impl<T: 'static> Model for LazyModel<T> {
    type Data = T;
    fn row_count(&self) -> usize {
        self.count
    }
    fn row_data(&self, row: usize) -> Option<T> {
        (row < self.count).then(|| (self.get)(row))
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

pub fn lazy<T: 'static>(count: usize, get: impl Fn(usize) -> T + 'static) -> ModelRc<T> {
    ModelRc::new(LazyModel { count, get: Box::new(get), notify: ModelNotify::default() })
}

// ---------------------------------------------------------------- state
pub struct ScanState {
    pub id: u32,
    pub current: Arc<AtomicU32>,
    pub drive: Option<usize>,
    pub running: bool,
    pub files: Rc<RefCell<Vec<File>>>,
    pub dirs: Rc<RefCell<Vec<Directory>>>,
    pub cat_counts: [u32; 11],
    pub exts: HashMap<String, (u32, u64)>,
    pub total_size: u64,
    pub empty_dirs: u64,
    pub truncated: bool,
    pub elapsed_ms: u128,
    pub rx: Option<Receiver<ScanMsg>>,
    pub last_refresh: Instant,
    pub dirty: bool,
}

impl ScanState {
    pub fn new() -> Self {
        ScanState {
            id: 0,
            current: Arc::new(AtomicU32::new(0)),
            drive: None,
            running: false,
            files: Rc::new(RefCell::new(Vec::new())),
            dirs: Rc::new(RefCell::new(Vec::new())),
            cat_counts: [0; 11],
            exts: HashMap::new(),
            total_size: 0,
            empty_dirs: 0,
            truncated: false,
            elapsed_ms: 0,
            rx: None,
            last_refresh: Instant::now(),
            dirty: false,
        }
    }
}

pub struct FilesFilter {
    pub category: Option<Category>,
    pub ext: Option<String>,
    /// "", "dup", "large", "old", "new"
    pub smart: String,
    /// 0 size, 1 newest, 2 oldest, 3 name
    pub sort: u8,
    pub query: String,
}

pub struct FoldersFilter {
    /// 0 size, 1 files, 2 name
    pub sort: u8,
    /// 0 = every level
    pub depth: u16,
    pub query: String,
}

pub struct ExploreEntry {
    pub is_dir: bool,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub ext: String,
    pub category: Category,
}

pub struct Editing {
    pub template: Template,
    pub index: Option<usize>,
    pub is_new: bool,
    pub fresh_folder: Option<usize>,
    pub fresh_rule: Option<usize>,
}

pub struct AppState {
    pub drives: Vec<Drive>,
    pub source: Option<usize>,
    pub target: usize,
    pub explore_path: Option<PathBuf>,
    pub explore: Rc<Vec<ExploreEntry>>,
    pub scan: ScanState,
    pub ff: FilesFilter,
    pub fof: FoldersFilter,
    pub files_idx: Rc<Vec<u32>>,
    pub dirs_idx: Rc<Vec<u32>>,
    pub staged: Rc<RefCell<HashSet<PathBuf>>>,
    /// Keep the source lists focused by hiding items already placed in the workspace.
    pub hide_staged: bool,
    /// User-level UI preferences persisted between launches.
    pub preferences: UserPreferences,
    pub plans: Vec<Rc<RefCell<Plan>>>,
    pub templates: Vec<Template>,
    pub selected_template: Option<usize>,
    pub editing: Option<Editing>,
    pub toast_timer: slint::Timer,
}

impl AppState {
    pub fn new(drives: Vec<Drive>) -> Self {
        let staged = Rc::new(RefCell::new(HashSet::new()));
        let preferences = UserPreferences::load();
        let plans = drives
            .iter()
            .map(|d| Rc::new(RefCell::new(Plan::new(d.mount.clone(), staged.clone()))))
            .collect();
        AppState {
            drives,
            source: None,
            target: 0,
            explore_path: None,
            explore: Rc::new(Vec::new()),
            scan: ScanState::new(),
            ff: FilesFilter { category: None, ext: None, smart: String::new(), sort: 0, query: String::new() },
            fof: FoldersFilter { sort: 0, depth: 0, query: String::new() },
            files_idx: Rc::new(Vec::new()),
            dirs_idx: Rc::new(Vec::new()),
            staged,
            hide_staged: preferences.hide_staged_items,
            preferences,
            plans,
            templates: Vec::new(),
            selected_template: None,
            editing: None,
            toast_timer: slint::Timer::default(),
        }
    }

    pub fn plan(&self) -> Option<Rc<RefCell<Plan>>> {
        self.plans.get(self.target).cloned()
    }

    pub fn drive_of(&self, path: &std::path::Path) -> Option<usize> {
        self.drives
            .iter()
            .enumerate()
            .filter(|(_, d)| path.starts_with(&d.mount))
            .max_by_key(|(_, d)| d.mount.as_os_str().len())
            .map(|(i, _)| i)
    }
}

// ---------------------------------------------------------------- row builders
pub fn file_item(f: &File, id: usize, staged: bool, now: u64) -> ItemStruct {
    let old = f.modified > 0 && now.saturating_sub(f.modified) > 365 * 86400;
    let tag = if f.dup {
        "dup"
    } else if f.size >= LARGE {
        "large"
    } else if old {
        "old"
    } else {
        ""
    };
    ItemStruct {
        id: id as i32,
        name: f.name.as_str().into(),
        path: f.path.to_string_lossy().as_ref().into(),
        parent: short_parent(&f.path).into(),
        ext: f.extension.as_str().into(),
        category: f.category.label().into(),
        size_text: format_size(f.size).into(),
        meta_text: relative_time(f.modified, now).into(),
        tag: tag.into(),
        staged,
        ..Default::default()
    }
}

pub const LARGE: u64 = 100 * 1024 * 1024;

pub fn dir_item(d: &Directory, id: usize, staged: bool, max_size: u64) -> ItemStruct {
    ItemStruct {
        id: id as i32,
        name: d.name.as_str().into(),
        path: d.path.to_string_lossy().as_ref().into(),
        parent: short_parent(&d.path).into(),
        size_text: format_size(d.size).into(),
        count_text: format!("{} files", crate::services::FormatService::format_count(d.total_files as u64)).into(),
        is_dir: true,
        ratio: if max_size > 0 { (d.size as f64 / max_size as f64).clamp(0.0, 1.0) as f32 } else { 0.0 },
        staged,
        depth: d.depth as i32,
        ..Default::default()
    }
}

pub fn drive_structs(st: &AppState) -> Vec<DriveStruct> {
    st.drives
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let planned = st.plans.get(i).map(|p| p.borrow().items.len()).unwrap_or(0);
            DriveStruct {
                ID: i as i32,
                drive_type: match d.drive_type {
                    crate::models::drive::DriveType::SSD => "SSD",
                    crate::models::drive::DriveType::HDD => "HDD",
                    crate::models::drive::DriveType::Unknown => "?",
                }
                .into(),
                letter: SharedString::from(d.letter.to_string()),
                size: (d.size / (1024 * 1024 * 1024)) as i32,
                available_space: (d.available_space / (1024 * 1024 * 1024)) as i32,
                title: d.title().into(),
                ratio: if d.size > 0 { d.used() as f32 / d.size as f32 } else { 0.0 },
                planned_count: planned as i32,
                planned_text: if planned > 0 {
                    format!("{} placed", planned)
                } else {
                    format!("{} free", format_size(d.available_space))
                }
                .into(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- shared UI helpers
pub fn refresh_drives(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    ui.global::<Store>().set_drives(ModelRc::new(slint::VecModel::from(drive_structs(&s))));
    ui.global::<Store>().set_source_drive(s.source.map(|i| i as i32).unwrap_or(-1));
    ui.global::<Store>().set_target_drive(s.target as i32);
}

pub fn toast(ui: &Dashboard, st: &Shared, text: &str) {
    let store = ui.global::<Store>();
    store.set_toast_text(text.into());
    store.set_toast_visible(true);
    let weak = ui.as_weak();
    st.borrow().toast_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(2800), move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Store>().set_toast_visible(false);
        }
    });
}

/// Rebinds every left list so the "placed" check marks follow the workspace (cheap: no re-sorting).
pub fn rebind_left(ui: &Dashboard, st: &Shared) {
    crate::controllers::ContextController::FileExploreViewController::bind(ui, st);
    crate::controllers::ContextController::FoldersViewController::bind(ui, st);
    crate::controllers::ContextController::FilesViewController::bind(ui, st);
}
