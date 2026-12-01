//! JSON-preserving persistence for `agents.blacklist` in `config.json`.

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::Path;

/// Normalize raw `agents.blacklist` strings loaded from `config.json`.
pub(super) fn normalize(entries: Vec<String>) -> BTreeSet<String> {
    entries
        .into_iter()
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Merge one or more validated public agent slugs into `agents.blacklist` in
/// `config.json`, preserving all unrelated fields. Returns the resulting sorted
/// blacklist and the count of newly added slugs.
pub(crate) fn add_blacklisted_agents(
    path: &Path,
    slugs: &[String],
) -> Result<(Vec<String>, usize)> {
    if slugs.is_empty() {
        bail!("at least one agent slug is required");
    }
    let mut additions = BTreeSet::new();
    for raw in slugs {
        let slug = raw.trim();
        crate::identity::validate_slug(slug)?;
        additions.insert(slug.to_string());
    }

    let mut final_list = Vec::new();
    let mut added = 0usize;
    super::document::update(path, |root| {
        let object = root
            .as_object_mut()
            .context("config.json must contain a JSON object")?;
        let agents_value = object
            .entry("agents".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let agents = agents_value
            .as_object_mut()
            .context("config.json `agents` must be a JSON object")?;

        let mut merged = BTreeSet::new();
        if let Some(existing) = agents.get("blacklist") {
            let items = existing
                .as_array()
                .context("config.json `agents.blacklist` must be an array of strings")?;
            for item in items {
                let value = item
                    .as_str()
                    .context("config.json `agents.blacklist` entries must be strings")?
                    .trim();
                if !value.is_empty() {
                    merged.insert(value.to_string());
                }
            }
        }

        let before_len = merged.len();
        merged.extend(additions.iter().cloned());
        added = merged.len().saturating_sub(before_len);
        final_list = merged.into_iter().collect();

        agents.insert(
            "blacklist".to_string(),
            Value::Array(final_list.iter().cloned().map(Value::String).collect()),
        );
        Ok(())
    })?;
    Ok((final_list, added))
}
