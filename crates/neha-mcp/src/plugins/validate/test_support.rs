use std::collections::BTreeMap;

use super::PLUGIN_SCHEMA;

pub(super) fn package(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    entries
        .iter()
        .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
        .collect()
}

/// The `plugin.json` of a valid package.
pub(super) fn plugin_json(name: &str) -> String {
    format!("{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"{name}\"}}")
}

/// One `SKILL.md`.
pub(super) fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nFollow the steps.\n")
}
