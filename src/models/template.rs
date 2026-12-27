use super::file::File;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TemplateRule {
    /// "jpg, png, webp"
    pub exts: String,
    pub folder: String,
    pub name_contains: String,
    pub min_mib: String,
}

pub struct RuleMatcher {
    pub folder: String,
    extensions: Vec<String>,
    contains: String,
    min_bytes: u64,
}

impl RuleMatcher {
    pub fn matches(&self, file: &File) -> bool {
        (self.extensions.is_empty() || self.extensions.contains(&file.extension))
            && (self.contains.is_empty() || file.name.to_lowercase().contains(&self.contains))
            && file.size >= self.min_bytes
    }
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
    TemplateRule { exts: exts.into(), folder: folder.into(), ..Default::default() }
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

    pub fn matchers(&self) -> Result<Vec<RuleMatcher>, String> {
        let mut matchers = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            let extensions = Self::rule_exts(rule);
            let contains = rule.name_contains.trim().to_lowercase();
            let folder = clean_path(&rule.folder);
            let raw_min = rule.min_mib.trim();
            if folder.is_empty() && extensions.is_empty() && contains.is_empty() && raw_min.is_empty() { continue; }
            if folder.is_empty() || folder.split('/').any(|name| !crate::services::TransferService::windows_name_allowed(name)) {
                return Err(format!("Rule {} needs a valid destination folder", index + 1));
            }
            let min_bytes = if raw_min.is_empty() { 0 } else {
                raw_min.parse::<u64>().ok().and_then(|size| size.checked_mul(1024 * 1024))
                    .ok_or_else(|| format!("Rule {} needs a whole number for minimum MiB", index + 1))?
            };
            if extensions.is_empty() && contains.is_empty() && raw_min.is_empty() {
                return Err(format!("Rule {} needs at least one condition", index + 1));
            }
            matchers.push(RuleMatcher { folder, extensions, contains, min_bytes });
        }
        Ok(matchers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::category::Category;

    #[test]
    fn legacy_rules_and_combined_conditions_match_in_order() {
        let mut template = Template::blank();
        let old = serde_json::from_str::<TemplateRule>(r#"{"exts":"pdf","folder":"Other"}"#).unwrap();
        template.rules = vec![TemplateRule { exts: "pdf".into(), folder: "Invoices".into(), name_contains: "invoice".into(), min_mib: "2".into() }, old];
        let rules = template.matchers().unwrap();
        let mut file = File { name: "INVOICE.pdf".into(), extension: "pdf".into(), size: 2 * 1024 * 1024,
            path: "test.pdf".into(), category: Category::Documents, modified: 0, dup: false };
        assert_eq!(rules.iter().find(|rule| rule.matches(&file)).unwrap().folder, "Invoices");
        file.size -= 1;
        assert_eq!(rules.iter().find(|rule| rule.matches(&file)).unwrap().folder, "Other");
        template.rules[0].min_mib = "invalid".into();
        assert!(template.matchers().is_err());
    }
}
