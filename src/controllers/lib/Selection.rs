//! Selection is keyed by stable item IDs, not the current sort order. The small boolean
//! model is separate from the expensive lazy item model; toggling a row never re-sorts it.
use std::collections::HashSet;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use crate::{Dashboard, Store};

pub const FILES: usize = 0;
pub const EXPLORE: usize = 1;
pub const BOARD: usize = 2;

#[derive(Default)]
pub struct Selection {
    rows: Vec<i32>, // -1 = ineligible (folder in Explorer, protected or already staged)
    selected: HashSet<i32>,
    model: ModelRc<bool>,
    pub active: bool,
}

impl Selection {
    pub fn reset(&mut self) { *self = Self::default(); }
    pub fn clear(&mut self) { self.selected.clear(); self.rebuild(); }
    pub fn sync(&mut self, rows: Vec<i32>) {
        if !self.selected.is_empty() {
            let visible: HashSet<_> = rows.iter().copied().filter(|id| *id >= 0).collect();
            self.selected.retain(|id| visible.contains(id));
        }
        self.rows = rows;
        self.rebuild();
    }
    fn rebuild(&mut self) {
        self.model = if self.active { ModelRc::new(VecModel::from(self.rows.iter().map(|id| self.selected.contains(id)).collect::<Vec<_>>())) } else { ModelRc::default() };
    }
    pub fn toggle(&mut self, row: i32) {
        if !self.active { return; }
        let Ok(row) = usize::try_from(row) else { return };
        let Some(&id) = self.rows.get(row) else { return };
        if id < 0 { return; }
        let selected = if self.selected.remove(&id) { false } else { self.selected.insert(id); true };
        self.model.set_row_data(row, selected);
    }
    pub fn all(&mut self) {
        if !self.active { return; }
        self.selected = self.rows.iter().copied().filter(|id| *id >= 0).collect();
        self.rebuild();
    }
    pub fn ids(&self) -> Vec<i32> {
        self.rows.iter().copied().filter(|id| self.selected.contains(id)).collect()
    }
    pub fn publish(&self, ui: &Dashboard, kind: usize) {
        let store = ui.global::<Store>();
        let count = self.selected.len() as i32;
        match kind {
            FILES => { store.set_files_select_mode(self.active); store.set_files_selection(self.model.clone()); store.set_files_selected_count(count); }
            EXPLORE => { store.set_explore_select_mode(self.active); store.set_explore_selection(self.model.clone()); store.set_explore_selected_count(count); }
            BOARD => { store.set_board_select_mode(self.active); store.set_board_selection(self.model.clone()); store.set_board_selected_count(count); }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_survives_sort_but_never_selects_hidden_or_ineligible_rows() {
        let mut s = Selection::default();
        s.active = true;
        s.sync(vec![10, -1, 20]);
        s.toggle(0); s.toggle(1);
        assert_eq!(s.ids(), vec![10]);
        assert_eq!(s.model.row_data(0), Some(true));
        assert_eq!(s.model.row_data(1), Some(false));
        s.sync(vec![20, 10]);
        assert_eq!(s.ids(), vec![10]);
        s.all();
        assert_eq!(s.ids(), vec![20, 10]);
        s.sync(vec![20]);
        assert_eq!(s.ids(), vec![20]);
        s.reset();
        assert!(s.ids().is_empty());
    }
}
