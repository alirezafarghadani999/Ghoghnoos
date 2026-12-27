use std::{collections::BTreeMap, time::{SystemTime, UNIX_EPOCH}};

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    controllers::{
        ContextController::WorkspaceController,
        lib::AppState::{rebind_left, toast, Editing, Shared},
    },
    models::template::{clean_path, Template, TemplateRule},
    services::{FormatService::format_count, TemplateStoreService, TransferService},
    Actions, Dashboard, Store, TFolderRow, TRuleRow, TemplateStruct,
};

pub fn TemplatesViewController(ui: &Dashboard, st: &Shared) {
    {
        let mut templates = Template::builtins();
        match TemplateStoreService::LoadCustom() {
            Ok(custom) => templates.extend(custom),
            Err(_) => {
                st.borrow_mut().templates_load_failed = true;
                toast(ui, st, "Couldn't open saved templates. The saved file was kept.");
            }
        }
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
        ui.global::<Store>().set_edit_preview("".into());
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if let Some(r) = e.template.rules.get_mut(i as usize) { r.exts = t.to_string(); }
        }
    });
    on!(on_edit_rule_folder, |ui, st, i, t| {
        ui.global::<Store>().set_edit_preview("".into());
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            if let Some(r) = e.template.rules.get_mut(i as usize) { r.folder = t.to_string(); }
        }
    });
    on!(on_edit_rule_condition, |ui, st, i, kind, value| {
        ui.global::<Store>().set_edit_preview("".into());
        if let Some(editor) = st.borrow_mut().editing.as_mut() {
            if let Some(rule) = editor.template.rules.get_mut(i as usize) {
                match kind {
                    0 => rule.name_contains = value.to_string(),
                    1 => rule.min_mib = value.to_string(),
                    _ => {},
                }
            }
        }
    });
    on!(on_template_preview, |ui, st| { preview(&ui, st); });
    on!(on_add_rule, |ui, st| {
        if let Some(e) = st.borrow_mut().editing.as_mut() {
            e.template.rules.push(TemplateRule::default());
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
        let index = st.borrow().editing.as_ref().and_then(|e| e.index);
        if let Some(index) = index { remove(&ui, st, index); }
    });
    on!(on_template_remove, |ui, st, index| {
        if let Ok(index) = usize::try_from(index) { remove(&ui, st, index); }
    });
}

fn remove(ui: &Dashboard, st: &Shared, index: usize) {
    let removed = {
        let mut s = st.borrow_mut();
        if !s.templates.get(index).is_some_and(|template| !template.builtin) { return; }
        let mut templates = s.templates.clone();
        templates.remove(index);
        if s.templates_load_failed || TemplateStoreService::SaveCustom(&templates).is_err() { false }
        else { s.templates = templates; true }
    };
    if removed { close(ui, st); }
    toast(ui, st, if removed { "Template removed · files unchanged" } else { "Couldn't delete the saved template" });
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
    store.set_edit_preview("".into());
    let mut s = st.borrow_mut();
    let target = if s.scope_kind() == 1 { "selected folder".to_string() } else { s.drives.get(s.target).map(|d| d.title()).unwrap_or_default() };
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
            .map(|(i, r)| TRuleRow {
                exts: r.exts.as_str().into(), folder: r.folder.as_str().into(), fresh: fresh_r == Some(i),
                name_contains: r.name_contains.as_str().into(), min_mib: r.min_mib.as_str().into(),
            })
            .collect::<Vec<_>>(),
    )));
    store.set_editing(true);
}

fn save(ui: &Dashboard, st: &Shared) {
    let saved = {
        let mut s = st.borrow_mut();
        let Some(editor) = s.editing.as_ref() else { return };
        let overwrite = editor.index.filter(|&index| s.templates.get(index).is_some_and(|template| !template.builtin));
        let mut template = editor.template.clone();
        if template.name.trim().is_empty() { template.name = "Untitled".into(); }
        template.builtin = false;
        let mut templates = s.templates.clone();
        let index = if let Some(index) = overwrite {
            templates[index] = template.clone();
            index
        } else {
            if templates.iter().any(|existing| existing.builtin && existing.name == template.name) {
                template.name.push_str(" (mine)");
            }
            template.id = format!("custom-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
            templates.push(template.clone());
            templates.len() - 1
        };
        if s.templates_load_failed || TemplateStoreService::SaveCustom(&templates).is_err() {
            false
        } else {
            s.templates = templates;
            s.selected_template = Some(index);
            s.editing = Some(Editing { template, index: Some(index), is_new: false, fresh_folder: None, fresh_rule: None });
            true
        }
    };
    if saved { close(ui, st); }
    toast(ui, st, if saved { "Template saved" } else { "Couldn't save the template. Your edits are still open." });
}

fn preview(ui: &Dashboard, st: &Shared) {
    let store = ui.global::<Store>();
    let s = st.borrow();
    let Some(editor) = &s.editing else { return };
    if !editor.template.sort_files {
        store.set_edit_preview("This template creates folders only".into());
        return;
    }
    let rules = match editor.template.matchers() {
        Ok(rules) => rules,
        Err(error) => { store.set_edit_preview(error.into()); return; }
    };
    if s.scan.drive.is_none() || s.scan.running || s.scan.stopped {
        store.set_edit_preview("Complete a source scan to preview these rules".into());
        return;
    }
    let misc = clean_path(&editor.template.misc_name);
    let staged = s.staged.borrow();
    let mut counts = BTreeMap::new();
    for file in s.scan.files.borrow().iter() {
        if !s.source_in_scope(&file.path, false) || file.path.ancestors().any(|p| staged.contains_key(p)) || !TransferService::plan_source_allowed(&file.path) { continue; }
        let path = rules.iter().find(|rule| rule.matches(file)).map(|rule| rule.folder.as_str())
            .or_else(|| (editor.template.misc_enabled && !misc.is_empty()).then_some(misc.as_str()));
        if let Some(path) = path { *counts.entry(path).or_insert(0u64) += 1; }
    }
    let count = counts.values().sum::<u64>();
    let mut summary = counts.iter().take(6).map(|(folder, count)| format!("{folder}: {}", format_count(*count))).collect::<Vec<_>>().join(" · ");
    if counts.len() > 6 { summary.push_str(&format!(" · +{} folders", counts.len() - 6)); }
    store.set_edit_preview(if count == 0 { "No unarranged files match".into() } else { format!("{} files · {summary}", format_count(count)).into() });
}

/// Creates the template's folders in the open virtual folder and (optionally) places scanned files by rule.
fn apply(ui: &Dashboard, st: &Shared) {
    if ui.global::<Store>().get_scope_picking_folder() { toast(ui, st, "Choose your folder scope first"); return; }
    let (template, files, staged, scan_ready, scan_running, eligible) = {
        let s = st.borrow();
        let Some(e) = s.editing.as_ref() else { return };
        let relevant_scan = s.scan.drive.is_some();
        let eligible = s.scan.files.borrow().iter().map(|f| s.source_in_scope(&f.path, false)).collect::<Vec<_>>();
        (e.template.clone(), s.scan.files.clone(), s.staged.clone(),
            relevant_scan && !s.scan.running && !s.scan.stopped, relevant_scan && s.scan.running, eligible)
    };
    if template.sort_files && scan_running {
        toast(ui, st, "Wait for the scan to finish before sorting files");
        return;
    }
    let rules = match template.matchers() {
        Ok(rules) => rules,
        Err(error) => { toast(ui, st, &error); return; }
    };
    let valid_path = |raw: &str| {
        let cleaned = clean_path(raw);
        !cleaned.is_empty() && cleaned.split('/').all(crate::services::TransferService::windows_name_allowed)
    };
    if template.folders.iter().any(|f| !valid_path(f)) || rules.iter().any(|r| !valid_path(&r.folder))
        || (template.misc_enabled && !valid_path(&template.misc_name)) {
        toast(ui, st, "Template contains an invalid destination folder name");
        return;
    }
    if matches!(st.borrow().tools.active, 1 | 5) || st.borrow().plan().is_none() {
        toast(ui, st, "Close the active tool and choose a destination first"); return;
    }
    let mut folders_made = 0;
    let mut placed = 0u64;
    WorkspaceController::edit(ui, st, |p| {
        let base = p.current;
        let before = p.folders.len();
        for f in &template.folders {
            p.ensure_path(base, f);
        }
        let rules: Vec<_> = rules.iter().map(|rule| (rule, p.ensure_path(base, &rule.folder))).collect();
        let misc = if template.misc_enabled && !clean_path(&template.misc_name).is_empty() {
            Some(p.ensure_path(base, &template.misc_name))
        } else {
            None
        };
        folders_made = p.folders.len() - before;

        if template.sort_files && scan_ready {
            let files = files.borrow();
            for (index, f) in files.iter().enumerate() {
                if !eligible.get(index).copied().unwrap_or(false) || f.path.ancestors().any(|p| staged.borrow().contains_key(p)) || !TransferService::plan_source_allowed(&f.path) {
                    continue; // keep manual placements
                }
                let target = rules.iter().find(|(rule, _)| rule.matches(f)).map(|(_, id)| *id).or(misc);
                if let Some(t) = target {
                    if p.stage(f.path.clone(), f.name.clone(), f.size, false, t) {
                        placed += 1;
                    }
                }
            }
        }
    });
    let msg = if placed > 0 {
        format!("{} folders created · {} files placed", folders_made, format_count(placed))
    } else if template.sort_files && !scan_ready && !template.rules.is_empty() {
        format!("{} folders created · scan a drive to auto-place files", folders_made)
    } else {
        format!("{} folders created", folders_made)
    };
    close(ui, st);
    toast(ui, st, &msg);
}
