/// File "families" used to browse everything that was found on a drive.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Category {
    Images,
    Videos,
    Audio,
    Documents,
    Archives,
    Code,
    Data,
    Apps,
    Design,
    Fonts,
    Other,
}

impl Category {
    pub const ALL: [Category; 11] = [
        Category::Images,
        Category::Videos,
        Category::Audio,
        Category::Documents,
        Category::Archives,
        Category::Code,
        Category::Data,
        Category::Apps,
        Category::Design,
        Category::Fonts,
        Category::Other,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Category::Images => "Images",
            Category::Videos => "Videos",
            Category::Audio => "Audio",
            Category::Documents => "Documents",
            Category::Archives => "Archives",
            Category::Code => "Code",
            Category::Data => "Data",
            Category::Apps => "Apps",
            Category::Design => "Design",
            Category::Fonts => "Fonts",
            Category::Other => "Other",
        }
    }

    pub fn key(self) -> &'static str {
        self.label()
    }

    pub fn from_key(key: &str) -> Option<Category> {
        Category::ALL.iter().copied().find(|c| c.key() == key)
    }

    /// Classify extensions regardless of case or leading dot.
    pub fn from_ext(ext: &str) -> Category {
        let ext = ext.trim_start_matches('.');
        let normalized;
        let ext = if ext.bytes().any(|b| b.is_ascii_uppercase()) { normalized = ext.to_ascii_lowercase(); normalized.as_str() } else { ext };
        match ext {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "svg" | "heic" | "heif" | "tif"
            | "tiff" | "ico" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "jfif" => {
                Category::Images
            }
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg"
            | "3gp" | "vob" => Category::Videos,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "mid"
            | "midi" => Category::Audio,
            "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "epub" | "mobi" | "azw3"
            | "ppt" | "pptx" | "odp" | "xls" | "xlsx" | "ods" | "tex" | "djvu" => {
                Category::Documents
            }
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "iso" | "img" | "tgz" | "cab"
            | "zst" => Category::Archives,
            "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "php" | "c" | "cpp" | "cc" | "h" | "hpp"
            | "cs" | "java" | "kt" | "go" | "rb" | "swift" | "html" | "htm" | "css" | "scss"
            | "sql" | "sh" | "bat" | "ps1" | "lua" | "dart" | "vue" | "slint" | "ipynb"
            | "blade" => Category::Code,
            "json" | "xml" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" | "csv" | "tsv"
            | "db" | "sqlite" | "sqlite3" | "log" | "dat" | "bin" => Category::Data,
            "exe" | "msi" | "msix" | "dll" | "apk" | "appx" | "dmg" | "deb" | "rpm" | "jar"
            | "lnk" => Category::Apps,
            "psd" | "ai" | "xd" | "fig" | "sketch" | "indd" | "eps" | "blend" | "kra" | "xcf" => {
                Category::Design
            }
            "ttf" | "otf" | "woff" | "woff2" | "fon" => Category::Fonts,
            _ => Category::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn executable_extensions_are_apps() {
        for ext in ["exe", "EXE", ".Exe", "msi", "MSIX"] { assert_eq!(Category::from_ext(ext), Category::Apps); }
    }
}
