use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TemplateRule {
    /// "jpg, png, webp"
    pub exts: String,
    pub folder: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub description: String,
    /// paths like "Media/Photos"
    pub folders: Vec<String>,
    pub rules: Vec<TemplateRule>,
    pub sort_files: bool,
    pub misc_enabled: bool,
    pub misc_name: String,
    #[serde(skip)]
    pub builtin: bool,
}

fn rule(exts: &str, folder: &str) -> TemplateRule {
    TemplateRule { exts: exts.into(), folder: folder.into() }
}

fn tpl(id: &str, name: &str, desc: &str, folders: &[&str], rules: Vec<TemplateRule>) -> Template {
    Template {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        folders: folders.iter().map(|s| s.to_string()).collect(),
        rules,
        sort_files: true,
        misc_enabled: true,
        misc_name: "Other".into(),
        builtin: true,
    }
}

/// Normalises "A\B//C" into "A/B/C" and strips characters Windows does not allow.
pub fn clean_path(raw: &str) -> String {
    raw.split(|c| c == '/' || c == '\\')
        .map(|p| p.trim().replace(|c| "<>:\"|?*".contains(c), ""))
        .filter(|p| !p.is_empty() && p != "." && p != "..")
        .collect::<Vec<_>>()
        .join("/")
}

impl Template {
    pub fn blank() -> Template {
        Template {
            id: String::new(),
            name: "New template".into(),
            description: String::new(),
            folders: vec![],
            rules: vec![],
            sort_files: true,
            misc_enabled: false,
            misc_name: "Other".into(),
            builtin: false,
        }
    }

    pub fn builtins() -> Vec<Template> {
        vec![
            tpl(
                "builtin-everyday",
                "Everyday",
                "Simple home for photos, video, music, documents",
                &["Pictures", "Videos", "Music", "Documents", "Archives", "Installers"],
                vec![
                    rule("jpg, jpeg, png, gif, webp, heic, bmp, svg", "Pictures"),
                    rule("mp4, mkv, avi, mov, wmv, webm", "Videos"),
                    rule("mp3, wav, flac, aac, m4a, ogg", "Music"),
                    rule("pdf, doc, docx, txt, xls, xlsx, ppt, pptx, odt", "Documents"),
                    rule("zip, rar, 7z, tar, gz, iso", "Archives"),
                    rule("exe, msi, apk", "Installers"),
                ],
            ),
            tpl(
                "builtin-developer",
                "Developer",
                "Source, docs, assets, builds and data",
                &["Source", "Docs", "Assets/Images", "Assets/Fonts", "Builds", "Data", "Archives"],
                vec![
                    rule("rs, py, js, ts, jsx, tsx, php, cpp, c, h, cs, java, kt, go, html, css, sql, vue, slint", "Source"),
                    rule("md, txt, pdf, docx", "Docs"),
                    rule("png, jpg, jpeg, svg, webp, ico", "Assets/Images"),
                    rule("ttf, otf, woff, woff2", "Assets/Fonts"),
                    rule("exe, msi, dll, apk, jar", "Builds"),
                    rule("json, xml, yaml, yml, toml, csv, db, sqlite, log", "Data"),
                    rule("zip, 7z, rar, tar, gz", "Archives"),
                ],
            ),
            tpl(
                "builtin-university",
                "University",
                "Books, slides, notes, assignments and projects",
                &["Books", "Slides", "Notes", "Assignments", "Projects/Code", "Media"],
                vec![
                    rule("pdf, epub, mobi, djvu", "Books"),
                    rule("ppt, pptx, odp", "Slides"),
                    rule("doc, docx, txt, md, odt", "Notes"),
                    rule("xls, xlsx, csv", "Assignments"),
                    rule("py, cpp, c, java, rs, js, ipynb", "Projects/Code"),
                    rule("jpg, png, mp4, mp3", "Media"),
                ],
            ),
            tpl(
                "builtin-creator",
                "Content creator",
                "Raw footage, edits, audio, design and exports",
                &["Photos/RAW", "Photos/Edited", "Video/Clips", "Video/Exports", "Audio", "Design"],
                vec![
                    rule("raw, cr2, cr3, nef, arw, dng", "Photos/RAW"),
                    rule("jpg, jpeg, png, webp, heic", "Photos/Edited"),
                    rule("mov, mp4, mkv, avi", "Video/Clips"),
                    rule("mp3, wav, flac, aac", "Audio"),
                    rule("psd, ai, xd, fig, sketch, indd, eps", "Design"),
                ],
            ),
            tpl(
                "builtin-photographer",
                "Photographer",
                "Originals vs. edits, split by format",
                &["Originals/RAW", "Originals/JPEG", "Edits", "Exports", "Presets"],
                vec![
                    rule("raw, cr2, cr3, nef, arw, dng", "Originals/RAW"),
                    rule("jpg, jpeg, heic", "Originals/JPEG"),
                    rule("psd, tif, tiff", "Edits"),
                    rule("png, webp", "Exports"),
                ],
            ),
            {
                let mut t = tpl(
                    "builtin-para",
                    "PARA method",
                    "Projects · Areas · Resources · Archive (structure only)",
                    &["1 Projects", "2 Areas", "3 Resources", "4 Archive"],
                    vec![],
                );
                t.sort_files = false;
                t.misc_enabled = false;
                t
            },
        ]
    }

    pub fn preview(&self) -> String {
        let tops: Vec<&str> = self.folders.iter().map(|f| f.split('/').next().unwrap_or("")).collect();
        let mut seen: Vec<&str> = vec![];
        for t in tops {
            if !t.is_empty() && !seen.contains(&t) {
                seen.push(t);
            }
        }
        let shown: Vec<&str> = seen.iter().take(4).copied().collect();
        let mut s = shown.join(" · ");
        if seen.len() > 4 {
            s.push_str(&format!(" +{}", seen.len() - 4));
        }
        s
    }

    pub fn stats(&self) -> String {
        format!("{} folders · {} rules", self.folders.len(), self.rules.len())
    }

    pub fn rule_exts(rule: &TemplateRule) -> Vec<String> {
        rule.exts
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .map(|e| e.trim().trim_start_matches('.').to_lowercase())
            .filter(|e| !e.is_empty())
            .collect()
    }

    /// extension -> folder path, first rule wins.
    pub fn ext_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for r in &self.rules {
            let folder = clean_path(&r.folder);
            if folder.is_empty() {
                continue;
            }
            for e in Template::rule_exts(r) {
                map.entry(e).or_insert_with(|| folder.clone());
            }
        }
        map
    }
}
