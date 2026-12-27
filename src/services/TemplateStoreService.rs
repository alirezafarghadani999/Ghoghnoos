use std::io;

use crate::{models::template::Template, services::LocalStore};

pub fn LoadCustom() -> io::Result<Vec<Template>> {
    LocalStore::load(&LocalStore::path("templates.json")).map(Option::unwrap_or_default)
}

pub fn SaveCustom(templates: &[Template]) -> io::Result<()> {
    let custom: Vec<&Template> = templates.iter().filter(|template| !template.builtin).collect();
    LocalStore::save(&LocalStore::path("templates.json"), &custom)
}
