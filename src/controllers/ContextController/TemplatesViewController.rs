use std::time::{SystemTime, UNIX_EPOCH};

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    controllers::{
        ContextController::WorkspaceController,
        lib::AppState::{rebind_left, toast, Editing, Shared},
    },
    models::template::{clean_path, Template, TemplateRule},
    services::{FormatService::format_count, TemplateStoreService},
    Actions, Dashboard, Store, TFolderRow, TRuleRow, TemplateStruct,
};

pub fn TemplatesViewController(ui: &Dashboard, st: &Shared) {
    {
        let mut templates = Template::builtins();
        templates.extend(TemplateStoreService::LoadCustom());
        st.borrow_mut().templates = templates;
    }
    refresh(ui, st);
    let a = ui.global::<Actions>();

    macro_rules! on {
        ($reg:ident, |$ui:ident, $s:ident $(, $arg:ident)*| $body:block) => {{
            let (weak, st) = (ui.as_weak(), st.clone());
            a.$reg(move |$($arg),*| {
                let Some($ui) = weak.upgrade() else { return };
                let $s = &st;
                $body
            });
        }};
    }

    on!(on_template_select, |ui, st, id| {
        {
            let mut s = st.borrow_mut();
            let Some(t) = s.templates.get(id as usize).cloned() else { return };
            s.selected_template = Some(id as usize);
            let index = if t.builtin { None } else { Some(id as usize) };
            s.editing = Some(Editing { template: t, index, is_new: false, fresh_folder: None, fresh_rule: None });
        }
        refresh(&ui, st);
        push_editor(&ui, st);
    });
    on!(on_template_new, |ui, st| {
        {
            let mut s = st.borrow_mut();
            s.selected_template = None;
            s.editing = Some(Editing { template: Template::blank(), index: None, is_new: true, fresh_folder: None, fresh_rule: None });
        }
        refresh(&ui, st);
        push_editor(&ui, st);
    });
    on!(on_template_close, |ui, st| {
        close(&ui, st);
    });
    on!(on_edit_name, |ui, st, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() { e.template.name = t.to_string(); }
    });
    on!(on_edit_desc, |ui, st, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() { e.template.description = t.to_string(); }
    });
    on!(on_edit_folder, |ui, st, i, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if let Some(f) = e.template.folders.get_mut(i as usize) { *f = t.to_string(); }
        }
    });
    on!(on_add_folder, |ui, st| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            e.template.folders.push(String::new());
            e.fresh_folder = Some(e.template.folders.len() - 1);
        }
        push_editor(&ui, st);
    });
    on!(on_remove_folder, |ui, st, i| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if (i as usize) < e.template.folders.len() { e.template.folders.remove(i as usize); }
        }
        push_editor(&ui, st);
    });
    on!(on_edit_rule_exts, |ui, st, i, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if let Some(r) = e.template.rules.get_mut(i as usize) { r.exts = t.to_string(); }
        }
    });
    on!(on_edit_rule_folder, |ui, st, i, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if let Some(r) = e.template.rules.get_mut(i as usize) { r.folder = t.to_string(); }
        }
    });
    on!(on_add_rule, |ui, st| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            e.template.rules.push(TemplateRule { exts: String::new(), folder: String::new() });
            e.fresh_rule = Some(e.template.rules.len() - 1);
        }
        push_editor(&ui, st);
    });
    on!(on_remove_rule, |ui, st, i| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if (i as usize) < e.template.rules.len() { e.template.rules.remove(i as usize); }
        }
        push_editor(&ui, st);
    });
    on!(on_toggle_sort_files, |ui, st| {
        if let Some(e) = st.borrow_mut().editing.as_mut() { e.template.sort_files = !e.template.sort_files; }
        push_editor(&ui, st);
    });
    on!(on_toggle_misc, |ui, st| {
        if let Some(e) = st.borrow_mut().editing.as_mut() { e.template.misc_enabled = !e.template.misc_enabled; }
        push_editor(&ui, st);
    });
    on!(on_edit_misc_name, |ui, st, t| {
        if let Some(e) = st.borrow_mut().editing.as_mut() { e.template.misc_name = t.to_string(); }
    });
    on!(on_template_apply, |ui, st| { apply(&ui, st); });
    on!(on_template_save, |ui, st| { save(&ui, st); });
    on!(on_template_delete, |ui, st| {
        {
            let mut s = st.borrow_mut();
            let Some(idx) = s.editing.as_ref().and_then(|e| e.index) else { return };
            if s.templates.get(idx).map_or(false, |t| !t.builtin) {
                s.templates.remove(idx);
                TemplateStoreService::SaveCustom(&s.templates);
            }
        }
        close(&ui, st);
        toast(&ui, st, "Template deleted");
    });
}

fn close(ui: &Dashboard, st: &Shared) {
    {
        let mut s = st.borrow_mut();
        s.editing = None;
        s.selected_template = None;
    }
    ui.global::<Store>().set_editing(false);
    refresh(ui, st);
}

pub fn refresh(ui: &Dashboard, st: &Shared) {
    let s = st.borrow();
    let rows: Vec<TemplateStruct> = s
        .templates
        .iter()
        .enumerate()
        .map(|(i, t)| TemplateStruct {
            id: i as i32,
            name: t.name.as_str().into(),
            description: t.description.as_str().into(),
            preview: t.preview().into(),
            stats: t.stats().into(),
            builtin: t.builtin,
            selected: s.selected_template == Some(i),
        })
        .collect();
    ui.global::<Store>().set_templates(ModelRc::new(VecModel::from(rows)));
}

/// Pushes the working copy into the editor sheet.
pub fn push_editor(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let mut s = st.borrow_mut();
    let target = s.drives.get(s.target).map(|d| d.title()).unwrap_or_default();
    let Some(e) = s.editing.as_mut() else {
        store.set_editing(false);
        return;
    };
    let fresh_f = e.fresh_folder.take();
    let fresh_r = e.fresh_rule.take();
    let t = &e.template;
    store.set_edit_name(t.name.as_str().into());
    store.set_edit_desc(t.description.as_str().into());
    store.set_edit_builtin(t.builtin);
    store.set_edit_is_new(e.is_new);
    store.set_edit_sort_files(t.sort_files);
    store.set_edit_misc_on(t.misc_enabled);
    store.set_edit_misc_name(t.misc_name.as_str().into());
    store.set_edit_apply_label(format!("Apply to {}", target).into());
    store.set_edit_folders(ModelRc::new(VecModel::from(
        t.folders
            .iter()
            .enumerate()
            .map(|(i, f)| TFolderRow {
                path: f.as_str().into(),
                depth: clean_path(f).matches('/').count() as i32,
                fresh: fresh_f == Some(i),
            })
            .collect::<Vec<_>>(),
    )));
    store.set_edit_rules(ModelRc::new(VecModel::from(
        t.rules
            .iter()
            .enumerate()
            .map(|(i, r)| TRuleRow { exts: r.exts.as_str().into(), folder: r.folder.as_str().into(), fresh: fresh_r == Some(i) })
            .collect::<Vec<_>>(),
    )));
    store.set_editing(true);
}

fn save(ui: &Dashboard, st: &Shared) {
    let msg;
    {
        let mut s = st.borrow_mut();
        let Some(e) = s.editing.take() else { return };
        let mut t = e.template;
        if t.name.trim().is_empty() {
            t.name = "Untitled".into();
        }
        t.builtin = false;
        let overwrite = e.index.filter(|i| s.templates.get(*i).map_or(false, |x| !x.builtin));
        match overwrite {
            Some(i) => {
                s.templates[i] = t.clone();
                msg = "Template saved";
                s.selected_template = Some(i);
                s.editing = Some(Editing { template: t, index: Some(i), is_new: false, fresh_folder: None, fresh_rule: None });
            }
            None => {
                if s.templates.iter().any(|x| x.builtin && x.name == t.name) {
                    t.name = format!("{} (mine)", t.name);
                }
                t.id = format!(
                    "custom-{}",
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
                );
                s.templates.push(t.clone());
                let i = s.templates.len() - 1;
                msg = "Saved to your templates";
                s.selected_template = Some(i);
                s.editing = Some(Editing { template: t, index: Some(i), is_new: false, fresh_folder: None, fresh_rule: None });
            }
        }
        if !TemplateStoreService::SaveCustom(&s.templates) {
            // keep working even if the config folder is read-only
        }
    }
    refresh(ui, st);
    push_editor(ui, st);
    toast(ui, st, msg);
}

/// Creates the template's folders in the open virtual folder and (optionally) places scanned files by rule.
fn apply(ui: &Dashboard, st: &Shared) {
    let (template, plan, files, staged, scan_ready) = {
        let s = st.borrow();
        let Some(e) = s.editing.as_ref() else { return };
        let Some(plan) = s.plan() else { return };
        (e.template.clone(), plan, s.scan.files.clone(), s.staged.clone(), s.scan.drive.is_some())
    };

    let folders_made;
    let mut placed = 0u64;
    {
        let mut p = plan.borrow_mut();
        let base = p.current;
        let before = p.folders.len();
        for f in &template.folders {
            p.ensure_path(base, f);
        }
        for r in &template.rules {
            if !clean_path(&r.folder).is_empty() {
                p.ensure_path(base, &r.folder);
            }
        }
        let misc = if template.misc_enabled && !clean_path(&template.misc_name).is_empty() {
            Some(p.ensure_path(base, &template.misc_name))
        } else {
            None
        };
        folders_made = p.folders.len() - before;

        if template.sort_files && scan_ready {
            let map = template.ext_map();
            let files = files.borrow();
            for f in files.iter() {
                if staged.borrow().contains(&f.path) {
                    continue; // keep manual placements
                }
                let target = match map.get(&f.extension) {
                    Some(path) => Some(p.ensure_path(base, path)),
                    None => misc,
                };
                if let Some(t) = target {
                    if p.stage(f.path.clone(), f.name.clone(), f.size, false, t) {
                        placed += 1;
                    }
                }
            }
        }
    }
    WorkspaceController::refresh(ui, st);
    rebind_left(ui, st);
    let msg = if placed > 0 {
        format!("{} folders created · {} files placed", folders_made, format_count(placed))
    } else if template.sort_files && !scan_ready && !template.rules.is_empty() {
        format!("{} folders created · scan a drive to auto-place files", folders_made)
    } else {
        format!("{} folders created", folders_made)
    };
    toast(ui, st, &msg);
}
