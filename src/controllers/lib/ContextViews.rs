#[derive(Copy, Clone)]
pub enum ContextViews {
    ExploreView(Explore)
}

#[derive(Copy, Clone)]
pub enum Explore {
    DrivesView,
    FileExploreView
}

impl ContextViews {
    pub fn to_id(self) -> i32 {
        match self {
            ContextViews::ExploreView(view) => {
                match view {
                    Explore::DrivesView => 0,
                    Explore::FileExploreView => 1,
                }
            }
        }
    }
}