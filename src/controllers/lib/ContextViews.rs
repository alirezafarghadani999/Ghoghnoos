#[derive(Copy, Clone, PartialEq, Eq)]
pub enum ContextViews {
    ExploreView(Explore),
    FoldersView,
    FilesView,
    TemplatesView,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum Explore {
    DrivesView,
    FileExploreView,
}

impl ContextViews {
    pub fn to_id(self) -> i32 {
        match self {
            ContextViews::ExploreView(_) => 0,
            ContextViews::FoldersView => 1,
            ContextViews::FilesView => 2,
            ContextViews::TemplatesView => 3,
        }
    }
}
