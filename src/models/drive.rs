pub enum DriveType {
    SSD,
    HDD,
    Unknown
}

pub struct Drive {

    pub drive_type: DriveType,
    pub letter: char,
    pub size: u32,
    pub available_space: u32,

}