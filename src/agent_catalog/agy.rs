//! Read-only discovery for Antigravity CLI (`agy`) custom agents.
//!
//! AGY discovers Markdown custom agents one level deep inside `agents/`:
//! - `agents/<name>.md`
//! - `agents/<name>/agent.md`
//!
//! Global scope lives at `~/.gemini/config/agents`. Workspace scope walks from
//! the active workspace folder up to the Git repository root (or only the
//! workspace folder if not inside a Git repo), inspecting `.agents/agents`
//! (and AGY's alternate folder names `.agent`, `_agents`, `_agent`) at each
//! level. Both frontmatter `name` and `description` are required; malformed
//! entries are skipped without suppressing valid profiles, matching `agy 1.5.21`.

use super::parse::{markdown_frontmatter, modified_at};
use super::{AgentScope, NativeAgentProfile};
use crate::session::Harness;
use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const WORKSPACE_AGENT_DIRS: &[&str] = &[
    ".agents/agents",
    ".agent/agents",
    "_agents/agents",
    "_agent/agents",
];

pub(super) fn discover_agy_global(root: &Path, out: &mut Vec<NativeAgentProfile>) -> Result<()> {
    discover_agy_roots(&[root.to_path_buf()], AgentScope::Global, out)
}

pub(super) fn discover_agy_workspace(
    workspace: &Path,
    out: &mut Vec<NativeAgentProfile>,
) -> Result<()> {
    let mut roots = Vec::new();
    for dir in workspace_ancestors_to_git_root(workspace) {
        for rel in WORKSPACE_AGENT_DIRS {
            roots.push(dir.join(rel));
        }
    }
    discover_agy_roots(&roots, AgentScope::Workspace(workspace.to_path_buf()), out)
}

fn workspace_ancestors_to_git_root(workspace: &Path) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut current = Some(workspace);
    while let Some(dir) = current {
        chain.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            return chain;
        }
        current = dir.parent();
    }
    vec![workspace.to_path_buf()]
}

fn discover_agy_roots(
    roots: &[PathBuf],
    scope: AgentScope,
    out: &mut Vec<NativeAgentProfile>,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for root in roots {
        let mut candidates = Vec::new();
        scan_agy_agents_dir(root, &scope, &mut candidates)?;
        candidates.sort_by(|left, right| left.path.cmp(&right.path));
        out.extend(
            candidates
                .into_iter()
                .filter(|profile| seen.insert(profile.slug.clone())),
        );
    }
    Ok(())
}

fn scan_agy_agents_dir(
    dir: &Path,
    scope: &AgentScope,
    out: &mut Vec<NativeAgentProfile>,
) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let path = entry?.path();
        if path.is_file() {
            if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
                if let Some(profile) = parse_agy_file(&path, scope)? {
                    out.push(profile);
                }
            }
        } else if path.is_dir() {
            let nested = path.join("agent.md");
            if nested.is_file() {
                if let Some(profile) = parse_agy_file(&nested, scope)? {
                    out.push(profile);
                }
            }
        }
    }
    Ok(())
}

fn parse_agy_file(path: &Path, scope: &AgentScope) -> Result<Option<NativeAgentProfile>> {
    let body = std::fs::read_to_string(path)
        .with_context(|| format!("reading AGY agent profile {}", path.display()))?;
    let Ok(fields) = markdown_frontmatter(&body, path) else {
        return Ok(None);
    };
    let Some(name) = fields
        .get("name")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    let Some(description) = fields
        .get("description")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(NativeAgentProfile {
        slug: name.to_string(),
        use_criteria: description.to_string(),
        harness: Harness::Agy,
        path: path.to_path_buf(),
        scope: scope.clone(),
        modified_at: modified_at(path).unwrap_or(0),
    }))
}
