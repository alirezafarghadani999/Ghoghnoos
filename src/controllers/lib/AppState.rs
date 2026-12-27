use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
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
        workspace::{Plan, PlanSnapshot, StagedPaths},
    },
    services::{
        FormatService::{format_size, relative_time, short_parent},
        LocalStore,
        ScanService::ScanMsg,
    },
    Dashboard, DriveStruct, ItemStruct, Store,
};
use slint::ComponentHandle;

pub type Shared = Rc<RefCell<AppState>>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPreferences {
    pub guide_seen: bool,
    pub sidebar_folders_visible: bool,
    pub compact_mode: bool,
    pub show_file_details: bool,
    pub reduce_motion: bool,
    pub hide_staged_items: bool,
    pub drag_hints_visible: bool,
    pub show_row_actions: bool,
    pub default_files_sort: u8,
    pub default_workspace_sort: u8,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            guide_seen: false,
            sidebar_folders_visible: true,
            compact_mode: false,
            show_file_details: true,
            reduce_motion: false,
            hide_staged_items: true,
            drag_hints_visible: true,
            show_row_actions: true,
            default_files_sort: 0,
            default_workspace_sort: 0,
        }
    }
}

impl UserPreferences {
    pub fn load() -> Self {
        let mut preferences: Self = LocalStore::load(&LocalStore::path("preferences.json"))
            .ok().flatten().unwrap_or_default();
        if preferences.default_files_sort > 3 { preferences.default_files_sort = 0; }
        if preferences.default_workspace_sort > 2 { preferences.default_workspace_sort = 0; }
        preferences
    }

    pub fn save(&self) -> std::io::Result<()> {
        LocalStore::save(&LocalStore::path("preferences.json"), self)
    }

    pub fn publish(&self, ui: &Dashboard) {
        let store = ui.global::<Store>();
        store.set_guide_seen(self.guide_seen);
        store.set_sidebar_folders_visible(self.sidebar_folders_visible);
        store.set_compact_mode(self.compact_mode);
        store.set_show_file_details(self.show_file_details);
        store.set_reduce_motion(self.reduce_motion);
        store.set_hide_staged_items(self.hide_staged_items);
        store.set_drag_hints_visible(self.drag_hints_visible);
        store.set_show_row_actions(self.show_row_actions);
        store.set_default_files_sort(self.default_files_sort.into());
        store.set_default_workspace_sort(self.default_workspace_sort.into());
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedWorkspace {
    target: Option<PathBuf>,
    plans: BTreeMap<PathBuf, PlanSnapshot>,
    projects: BTreeMap<PathBuf, NamedPlans>,
    scopes: BTreeMap<String, ScopedWorkspace>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ScopedWorkspace {
    plan: PlanSnapshot,
    projects: NamedPlans,
}

// A scope's path and depth form its identity; never reuse a broader plan silently.
fn scope_key(root: &std::path::Path, recursive: bool) -> String {
    format!("{}:{}", if recursive { "tree" } else { "direct" }, root.display())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct NamedPlans {
    current: String,
    inactive: BTreeMap<String, PlanSnapshot>,
}

#[derive(Default)]
pub struct WorkspaceViewState {
    pub query: String,
    pub sort: u8,
    pub conflicts_only: bool,
    pub review: bool,
    pub selected: Option<u32>,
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
    pub root: Option<PathBuf>,
    pub all_drives: bool,
    pub recursive: bool,
    pub running: bool,
    pub stopped: bool,
    pub skipped: u64,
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
            root: None,
            all_drives: false,
            recursive: true,
            running: false,
            stopped: false,
            skipped: 0,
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
    pub selections: [crate::controllers::lib::Selection::Selection; 3],
    pub files_search_due: Option<Instant>,
    pub folders_search_due: Option<Instant>,
    pub workspace_search_due: Option<Instant>,
    pub drives: Vec<Drive>,
    pub source: Option<usize>,
    pub target: usize,
    unrestricted_target: usize,
    active_scope: Option<String>,
    scoped_plan: Option<Rc<RefCell<Plan>>>,
    pub explore_path: Option<PathBuf>,
    pub explore_loader: crate::controllers::ContextController::FileExploreViewController::ExploreLoader,
    pub explore: Rc<Vec<ExploreEntry>>,
    pub scan: ScanState,
    pub ff: FilesFilter,
    pub fof: FoldersFilter,
    pub folder_expanded: HashSet<PathBuf>,
    pub folder_open_job: Option<crate::controllers::ContextController::WorkspaceController::FolderOpenJob>,
    pub preview: crate::controllers::ContextController::PreviewController::PreviewState,
    pub files_idx: Rc<Vec<u32>>,
    pub dirs_idx: Rc<Vec<u32>>,
    pub staged: StagedPaths,
    pub unavailable_sources: HashSet<PathBuf>,
    pub workspace: WorkspaceViewState,
    pub tools: crate::controllers::ContextController::ToolsController::ToolsState,
    pub workspace_dirty: Option<Instant>,
    workspace_writer: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    pub workspace_load_failed: bool,
    saved_workspace: SavedWorkspace,
    /// Keep the source lists focused by hiding items already placed in the workspace.
    pub hide_staged: bool,
    /// User-level UI preferences persisted between launches.
    pub preferences: UserPreferences,
    pub plans: Vec<Rc<RefCell<Plan>>>,
    pub templates: Vec<Template>,
    pub templates_load_failed: bool,
    pub selected_template: Option<usize>,
    pub editing: Option<Editing>,
    pub toast_timer: slint::Timer,
}

/// Sendable startup data; no Slint handles or Rc values cross threads.
pub struct LoadedWorkspace {
    saved_workspace: SavedWorkspace,
    workspace_load_failed: bool,
}

impl LoadedWorkspace {
    pub fn failed() -> Self { Self { saved_workspace: SavedWorkspace::default(), workspace_load_failed: true } }

    pub fn load() -> Self {
        let loaded: std::io::Result<Option<SavedWorkspace>> = LocalStore::load(&LocalStore::path("workspace.json"));
        let loaded = loaded.and_then(|workspace| {
            if workspace.as_ref().is_some_and(|workspace| {
                workspace.plans.values().chain(workspace.projects.values().flat_map(|projects| projects.inactive.values())).chain(workspace.scopes.values().flat_map(|scope| std::iter::once(&scope.plan).chain(scope.projects.inactive.values()))).any(|snapshot| !snapshot.valid())
            }) { Err(std::io::Error::other("Invalid workspace structure")) }
            else { Ok(workspace) }
        });
        let workspace_load_failed = loaded.is_err();
        let mut saved_workspace: SavedWorkspace = loaded.ok().flatten().unwrap_or_default();
        #[cfg(windows)]
        {
            use crate::services::TransferService::local_path;
            if let Some(target) = saved_workspace.target.as_mut() {
                if let Some(normalized) = local_path(target) { *target = normalized; }
            }
            for path in saved_workspace.plans.keys().chain(saved_workspace.projects.keys()).cloned().collect::<HashSet<_>>() {
                if let Some(normalized) = local_path(&path) {
                    if path != normalized {
                        if !saved_workspace.plans.contains_key(&normalized) {
                            if let Some(plan) = saved_workspace.plans.remove(&path) { saved_workspace.plans.insert(normalized.clone(), plan); }
                        }
                        if !saved_workspace.projects.contains_key(&normalized) {
                            if let Some(projects) = saved_workspace.projects.remove(&path) { saved_workspace.projects.insert(normalized, projects); }
                        }
                    }
                }
            }
        }
        Self { saved_workspace, workspace_load_failed }
    }
}

impl AppState {
    pub fn new(drives: Vec<Drive>, preferences: UserPreferences, loaded: LoadedWorkspace) -> Self {
        let staged = Rc::new(RefCell::new(HashMap::new()));
        let LoadedWorkspace { mut saved_workspace, workspace_load_failed } = loaded;
        let target = drives.iter().position(|drive| Some(&drive.mount) == saved_workspace.target.as_ref()).unwrap_or(0);
        let plans: Vec<_> = drives.iter().map(|drive| {
            let mut plan = Plan::new(drive.mount.clone(), Rc::new(RefCell::new(HashMap::new())));
            if let Some(snapshot) = saved_workspace.plans.remove(&drive.mount) {
                plan.restore(snapshot);
            }
            Rc::new(RefCell::new(plan))
        }).collect();
        let staged = plans.get(target).map(|p| p.borrow().staged_paths()).unwrap_or(staged);
        AppState {
            selections: Default::default(),
            files_search_due: None,
            folders_search_due: None,
            workspace_search_due: None,
            drives,
            source: None,
            target,
            unrestricted_target: target,
            active_scope: None,
            scoped_plan: None,
            explore_path: None,
            explore_loader: Default::default(),
            explore: Rc::new(Vec::new()),
            scan: ScanState::new(),
            ff: FilesFilter { category: None, ext: None, smart: String::new(), sort: preferences.default_files_sort, query: String::new() },
            fof: FoldersFilter { sort: 0, depth: 0, query: String::new() },
            folder_expanded: HashSet::new(),
            folder_open_job: None,
            preview: Default::default(),
            files_idx: Rc::new(Vec::new()),
            dirs_idx: Rc::new(Vec::new()),
            staged,
            unavailable_sources: HashSet::new(),
            workspace: WorkspaceViewState { sort: preferences.default_workspace_sort, ..Default::default() },
            tools: Default::default(),
            workspace_dirty: None,
            workspace_writer: None,
            workspace_load_failed,
            saved_workspace,
            hide_staged: preferences.hide_staged_items,
            preferences,
            plans,
            templates: Vec::new(),
            templates_load_failed: false,
            selected_template: None,
            editing: None,
            toast_timer: slint::Timer::default(),
        }
    }

    pub fn reset_selections(&mut self) {
        for selection in &mut self.selections { selection.reset(); }
    }

    pub fn publish_selections(&self, ui: &Dashboard) {
        for (kind, selection) in self.selections.iter().enumerate() { selection.publish(ui, kind); }
    }

    pub fn mark_workspace_dirty(&mut self) {
        self.workspace_dirty = Some(Instant::now());
    }

    /// Snapshot only on the UI thread; JSON serialization, fsync and rename run on a worker.
    fn workspace_snapshot(&self) -> std::io::Result<SavedWorkspace> {
        if self.workspace_load_failed {
            return Err(std::io::Error::other("existing workspace could not be loaded"));
        }
        // saved_workspace.plans contains disconnected drives only. Keep those plans intact.
        let mut snapshot = self.saved_workspace.clone();
        snapshot.target = self.drives.get(self.unrestricted_target).map(|drive| drive.mount.clone());
        for plan in &self.plans {
            let plan = plan.borrow();
            snapshot.plans.insert(plan.drive.clone(), plan.snapshot());
        }
        if let (Some(key), Some(plan)) = (&self.active_scope, &self.scoped_plan) {
            snapshot.scopes.entry(key.clone()).or_default().plan = plan.borrow().snapshot();
        }
        Ok(snapshot)
    }

    pub fn workspace_needs_save(&self) -> bool {
        self.workspace_dirty.is_some() || self.workspace_writer.is_some()
    }

    pub fn start_workspace_save(&mut self) -> std::io::Result<()> {
        if self.workspace_writer.is_some() || self.workspace_dirty.is_none() { return Ok(()); }
        let snapshot = self.workspace_snapshot()?;
        let writer = std::thread::Builder::new().name("ghoghnoos-save".into()).spawn(move || {
            LocalStore::save(&LocalStore::path("workspace.json"), &snapshot)
        })?;
        self.workspace_writer = Some(writer);
        self.workspace_dirty = None;
        Ok(())
    }

    fn finish_workspace_writer(&mut self) -> std::io::Result<()> {
        let Some(writer) = self.workspace_writer.take() else { return Ok(()) };
        let result = writer.join().unwrap_or_else(|_| Err(std::io::Error::other("Workspace writer stopped unexpectedly")));
        if result.is_err() { self.mark_workspace_dirty(); }
        result
    }

    pub fn poll_workspace_save(&mut self) -> std::io::Result<()> {
        if self.workspace_writer.as_ref().is_some_and(|writer| writer.is_finished()) {
            self.finish_workspace_writer()?;
        }
        Ok(())
    }

    /// Durability barrier before physical transfers and normal shutdown.
    /// Never allow a newer snapshot to race an older background writer.
    pub fn save_workspace(&mut self) -> std::io::Result<()> {
        let _ = self.finish_workspace_writer();
        if self.workspace_dirty.is_none() { return Ok(()); }
        let snapshot = self.workspace_snapshot()?;
        LocalStore::save(&LocalStore::path("workspace.json"), &snapshot)?;
        self.workspace_dirty = None;
        Ok(())
    }

    fn named_plans(&self) -> Option<&NamedPlans> {
        if let Some(key) = &self.active_scope {
            self.saved_workspace.scopes.get(key).map(|scope| &scope.projects)
        } else {
            self.drives.get(self.target).and_then(|drive| self.saved_workspace.projects.get(&drive.mount))
        }
    }

    fn named_plans_mut(&mut self, drive: PathBuf) -> &mut NamedPlans {
        if let Some(key) = &self.active_scope {
            &mut self.saved_workspace.scopes.entry(key.clone()).or_default().projects
        } else {
            self.saved_workspace.projects.entry(drive).or_default()
        }
    }

    pub fn target_project(&self) -> String {
        self.named_plans()
            .map(|set| set.current.as_str()).filter(|name| !name.is_empty()).unwrap_or("Default").to_string()
    }

    pub fn project_names(&self) -> Vec<String> {
        if self.drives.get(self.target).is_none() { return Vec::new(); }
        let mut names = vec![self.target_project()];
        if let Some(set) = self.named_plans() {
            names.extend(set.inactive.keys().cloned());
        }
        names.sort_by_cached_key(|name| name.to_lowercase());
        names
    }

    pub fn select_project(&mut self, name: &str) -> bool {
        let Some(plan) = self.plan() else { return false };
        let current = self.target_project();
        let drive = plan.borrow().drive.clone();
        let set = self.named_plans_mut(drive);
        let Some(snapshot) = set.inactive.remove(name) else { return false };
        set.inactive.insert(current, plan.borrow().snapshot());
        set.current = name.to_string();
        self.replace_active(snapshot);
        true
    }

    pub fn make_project(&mut self, name: &str, action: i32) -> bool {
        let name = name.trim();
        let Some(plan) = self.plan() else { return false };
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control)
            || self.project_names().iter().any(|existing| existing.to_lowercase() == name.to_lowercase()) { return false; }
        let current = self.target_project();
        let drive = plan.borrow().drive.clone();
        let set = self.named_plans_mut(drive);
        set.current = name.to_string();
        if action == 2 { self.mark_workspace_dirty(); return true; }
        let previous = plan.borrow().snapshot();
        set.inactive.insert(current, previous.clone());
        self.replace_active(if action == 1 { previous } else { PlanSnapshot::default() });
        true
    }

    /// Delete only a virtual project. Never touches files on disk.
    pub fn remove_project(&mut self, name: &str) -> bool {
        if self.workspace_load_failed { return false; }
        let Some(plan) = self.plan() else { return false };
        let current = self.target_project();
        let drive = plan.borrow().drive.clone();
        let set = self.named_plans_mut(drive);
        if name != current {
            if set.inactive.remove(name).is_none() { return false; }
            self.mark_workspace_dirty();
            return true;
        }
        let next = if set.inactive.contains_key("Default") { Some("Default".to_string()) }
            else { set.inactive.keys().next().cloned() };
        let snapshot = if let Some(next) = next {
            let snapshot = set.inactive.remove(&next).unwrap_or_default();
            set.current = next;
            snapshot
        } else {
            set.current = "Default".into();
            PlanSnapshot::default()
        };
        self.replace_active(snapshot);
        true
    }

    fn replace_active(&mut self, snapshot: PlanSnapshot) {
        self.reset_selections();
        let drive = self.drives[self.target].mount.clone();
        let mut plan = Plan::new(drive, Rc::new(RefCell::new(HashMap::new())));
        plan.restore(snapshot);
        self.staged = plan.staged_paths();
        if self.active_scope.is_some() { self.scoped_plan = Some(Rc::new(RefCell::new(plan))); }
        else { self.plans[self.target] = Rc::new(RefCell::new(plan)); }
        self.workspace.selected = None;
        self.workspace.conflicts_only = false;
        self.mark_workspace_dirty();
    }

    pub fn set_target(&mut self, index: usize) {
        if self.active_scope.is_some() || index >= self.drives.len() { return; }
        self.reset_selections();
        self.target = index;
        self.unrestricted_target = index;
        if let Some(plan) = self.plan() { self.staged = plan.borrow().staged_paths(); }
    }

    pub fn plan(&self) -> Option<Rc<RefCell<Plan>>> {
        self.scoped_plan.clone().or_else(|| self.plans.get(self.target).cloned())
    }

    pub fn scope_kind(&self) -> i32 {
        if self.scan.all_drives { return 3; }
        match (&self.scan.root, self.scan.drive.and_then(|i| self.drives.get(i))) {
            (Some(root), Some(drive)) if self.scan.recursive && root == &drive.mount => 2,
            (Some(_), Some(_)) => 1,
            _ => 0,
        }
    }

    pub fn destination_policy(&self) -> Option<crate::services::TransferService::Policy> {
        use crate::services::TransferService::Policy;
        let drive = self.drives.get(self.target)?.mount.clone();
        if self.scope_kind() == 1 { Policy::for_folder(drive, self.scan.root.as_ref()?.clone()) }
        else { Policy::for_drive(drive) }
    }

    // Called after the new scan scope is set. Keep the old plan and its named projects.
    pub fn switch_scope_workspace(&mut self) {
        let key = self.scan.root.as_ref().map(|root| scope_key(root, self.scan.recursive));
        if key == self.active_scope { return; } // rescan retains the live plan and undo history
        if let (Some(old), Some(plan)) = (&self.active_scope, &self.scoped_plan) {
            self.saved_workspace.scopes.entry(old.clone()).or_default().plan = plan.borrow().snapshot();
        }
        self.reset_selections();
        self.active_scope = key;
        self.scoped_plan = None;
        if let (Some(key), Some(index)) = (&self.active_scope, self.scan.drive) {
            self.target = index;
            let mut plan = Plan::new(self.drives[index].mount.clone(), Rc::new(RefCell::new(HashMap::new())));
            if let Some(saved) = self.saved_workspace.scopes.get(key) { plan.restore(saved.plan.clone()); }
            self.scoped_plan = Some(Rc::new(RefCell::new(plan)));
        } else { self.target = self.unrestricted_target; }
        if let Some(plan) = self.plan() { self.staged = plan.borrow().staged_paths(); }
        self.workspace = WorkspaceViewState { sort: self.preferences.default_workspace_sort, ..Default::default() };
        self.workspace_search_due = None;
        self.tools.source_issues.clear();
        self.mark_workspace_dirty();
    }

    /// Scope constrains both the source and the destination; the selected root itself is not a source.
    pub fn source_in_scope(&self, path: &std::path::Path, is_dir: bool) -> bool {
        if self.scan.all_drives { return self.drive_of(path).is_some(); }
        let Some(root) = self.scan.root.as_ref() else { return true };
        let Ok(relative) = path.strip_prefix(root) else { return false };
        if relative.components().next().is_none() { return false; }
        if self.drive_of(path) != self.scan.drive { return false; }
        self.scan.recursive || (!is_dir && path.parent() == Some(root.as_path()))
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
            let planned = if st.active_scope.is_some() {
                if i == st.target { st.plan().map(|p| p.borrow().items.len()).unwrap_or(0) } else { 0 }
            } else { st.plans.get(i).map(|p| p.borrow().items.len()).unwrap_or(0) };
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
                free_text: format!("{} free", format_size(d.available_space)).into(),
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

/// Only rebuild the visible source list. Other lists are refreshed on navigation.
pub fn rebind_left(ui: &Dashboard, st: &Shared) {
    use crate::controllers::ContextController::{FileExploreViewController, FoldersViewController, FilesViewController};
    match ui.global::<Store>().get_view_id() {
        0 => FileExploreViewController::bind(ui, st),
        1 => FoldersViewController::bind(ui, st),
        2 => FilesViewController::bind(ui, st),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_boards_are_isolated_and_saved() {
        use crate::models::drive::DriveType;
        let drive = |name: &str| Drive { drive_type: DriveType::Unknown, letter: '?', mount: PathBuf::from(name), size: 100, available_space: 50 };
        let mut state = AppState::new(vec![drive("drive-a"), drive("drive-b")], UserPreferences::default(), LoadedWorkspace { saved_workspace: SavedWorkspace::default(), workspace_load_failed: false });
        state.set_target(1);
        let legacy = state.plan().unwrap();
        legacy.borrow_mut().ensure_path(0, "Legacy");
        let folder = PathBuf::from("drive-a").join("Photos");
        state.scan.drive = Some(0);
        state.scan.root = Some(folder.clone());
        state.scan.recursive = false;
        state.switch_scope_workspace();
        assert_eq!(state.target, 0);
        assert_eq!(state.scope_kind(), 1);
        state.set_target(1);
        assert_eq!(state.target, 0);
        assert!(state.source_in_scope(&folder.join("a.jpg"), false));
        assert!(!state.source_in_scope(&folder.join("child/a.jpg"), false));
        assert!(!state.source_in_scope(&folder.join("child"), true));
        assert!(!state.source_in_scope(&folder.join("Ghoghnoos"), true));
        state.plan().unwrap().borrow_mut().stage(folder.join("a.jpg"), "a.jpg".into(), 1, false, 0);
        assert!(state.make_project("Second", 0));
        assert!(state.select_project("Default"));
        state.scan.recursive = true;
        state.switch_scope_workspace();
        assert!(state.plan().unwrap().borrow().items.is_empty());
        assert!(state.source_in_scope(&folder.join("child/a.jpg"), false));
        assert!(state.source_in_scope(&folder.join("Ghoghnoos/a.jpg"), false));
        state.scan.root = None;
        state.scan.all_drives = true;
        state.switch_scope_workspace();
        assert_eq!(state.target, 1);
        assert_eq!(state.plan().unwrap().borrow().folders.len(), 1);
        state.scan.all_drives = false;
        state.scan.root = Some(folder.clone());
        state.scan.recursive = false;
        state.switch_scope_workspace();
        assert_eq!(state.plan().unwrap().borrow().items.len(), 1);
        assert!(state.project_names().contains(&"Second".to_string()));
        assert!(state.remove_project("Second"));
        assert!(!state.project_names().contains(&"Second".to_string()));
        assert_eq!(state.plan().unwrap().borrow().items.len(), 1);
        assert!(state.make_project("Temporary", 0));
        assert!(state.remove_project("Temporary"));
        assert_eq!(state.target_project(), "Default");
        assert_eq!(state.plan().unwrap().borrow().items.len(), 1);
        let snapshot = state.workspace_snapshot().unwrap();
        let restored: SavedWorkspace = serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert!(restored.scopes.get(&scope_key(&folder, false)).unwrap().plan.valid());
        assert!(restored.scopes.contains_key(&scope_key(&folder, true)));
    }

    #[test]
    fn existing_preferences_keep_their_values_and_get_new_defaults() {
        let prefs: UserPreferences = serde_json::from_str(r#"{"compact_mode":true,"reduce_motion":false}"#).unwrap();
        assert!(prefs.compact_mode);
        assert!(!prefs.guide_seen);
        assert!(!prefs.reduce_motion);
        assert!(prefs.show_row_actions);
        assert_eq!(prefs.default_workspace_sort, 0);
    }
}
