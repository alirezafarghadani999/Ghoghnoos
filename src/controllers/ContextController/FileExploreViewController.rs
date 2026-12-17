use std::{path::PathBuf, rc::Rc};

use slint::{ComponentHandle, SharedString};

use crate::{
    controllers::lib::AppState::{lazy, refresh_drives, Shared, ExploreEntry},
    services::{
        FormatService::{format_size, short_parent},
        ListStorageDetailService::ListStorageDetailService,
    },
    Actions, Dashboard, ItemStruct, Store,
};
use slint::ModelRc;

pub fn FileExploreViewController(ui: &Dashboard, st: &Shared) {
    let actions = ui.global::<Actions>();

    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_explore_open(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().explore_path = Some(PathBuf::from(path.as_str()));
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_explore_up(move || {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut s = st.borrow_mut();
                let Some(cur) = s.explore_path.clone() else { return };
                let is_root = s.drives.iter().any(|d| d.mount == cur);
                s.explore_path = if is_root { None } else { cur.parent().map(|p| p.to_path_buf()) };
            }
            refresh(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_back2DriveView(move || {
            let Some(ui) = weak.upgrade() else { return };
            st.borrow_mut().explore_path = None;
            refresh(&ui, &st);
        });
    }
    {
        // from the Folders view: jump into the Explorer at that folder
        let (weak, st) = (ui.as_weak(), st.clone());
        actions.on_reveal_in_explore(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            let p = PathBuf::from(path.as_str());
            {
                let mut s = st.borrow_mut();
                if let Some(d) = s.drive_of(&p) {
                    s.source = Some(d);
                }
                s.explore_path = Some(p);
            }
            ui.global::<Store>().set_view_id(0);
            refresh_drives(&ui, &st);
            refresh(&ui, &st);
        });
    }
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let path = st.borrow().explore_path.clone();
    let Some(path) = path else {
        store.set_explore_browsing(false);
        store.set_explore_entries(ModelRc::default());
        return;
    };

    let (dirs, files) = ListStorageDetailService.List(path.clone());
    let mut entries: Vec<ExploreEntry> = Vec::with_capacity(dirs.len() + files.len());
    let (nd, nf) = (dirs.len(), files.len());
    for d in dirs {
        entries.push(ExploreEntry { is_dir: true, name: d.name, path: d.path, size: 0, ext: String::new(), category: crate::models::category::Category::Other });
    }
    for f in files {
        entries.push(ExploreEntry { is_dir: false, name: f.name, path: f.path, size: f.size, ext: f.extension, category: f.category });
    }
    st.borrow_mut().explore = Rc::new(entries);

    store.set_explore_path(path.to_string_lossy().replace('\\', "/").as_str().into());
    store.set_explore_summary(format!("{} folders · {} files", nd, nf).into());
    store.set_explore_browsing(true);
    bind(ui, st);
}

pub fn bind(ui: &Dashboard, st: &Shared) {
    let (entries, staged, hide_staged) = {
        let s = st.borrow();
        (s.explore.clone(), s.staged.clone(), s.hide_staged)
    };
    let visible: Rc<Vec<usize>> = {
        let staged_guard = staged.borrow();
        Rc::new(entries.iter().enumerate().filter_map(|(i, e)| {
            if hide_staged && staged_guard.contains(&e.path) { None } else { Some(i) }
        }).collect())
    };
    let hidden_count = entries.len().saturating_sub(visible.len());
    let folders = visible.iter().filter(|i| entries[**i].is_dir).count();
    let files = visible.len().saturating_sub(folders);
    ui.global::<Store>().set_explore_summary(
        if hidden_count > 0 {
            format!("{} folders · {} files · {} arranged hidden", folders, files, hidden_count).into()
        } else {
            format!("{} folders · {} files", folders, files).into()
        },
    );
    let n = visible.len();
    let model = lazy(n, move |row| {
        let source_index = visible[row];
        let e = &entries[source_index];
        let is_staged = staged.try_borrow().map(|s| s.contains(&e.path)).unwrap_or(false);
        ItemStruct {
            id: source_index as i32,
            name: e.name.as_str().into(),
            path: e.path.to_string_lossy().as_ref().into(),
            parent: short_parent(&e.path).into(),
            ext: e.ext.as_str().into(),
            category: e.category.label().into(),
            size_text: if e.is_dir { SharedString::default() } else { format_size(e.size).into() },
            is_dir: e.is_dir,
            staged: is_staged,
            ..Default::default()
        }
    });
    ui.global::<Store>().set_explore_entries(model);
}
