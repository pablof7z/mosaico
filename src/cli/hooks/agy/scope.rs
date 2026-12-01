//! Distinguish CLI callbacks from the other Antigravity products sharing the hook file.

use super::super::observation::{find_ancestor_harness, harness_for_process};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AgyScopeRejection {
    NonCliSurface,
    MissingCliAncestry,
}

impl AgyScopeRejection {
    pub(super) fn note(self) -> &'static str {
        match self {
            Self::NonCliSurface => "agy-non-cli-surface",
            Self::MissingCliAncestry => "agy-missing-cli-ancestry",
        }
    }
}

/// Detect non-CLI Antigravity product directories in `transcriptPath` or
/// `artifactDirectoryPath`. Antigravity CLI uses `antigravity-cli/`, whereas
/// Antigravity App uses `antigravity/` and IDE uses `antigravity-ide/`.
fn path_is_non_cli_surface(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_lowercase();
    if normalized.contains("/antigravity-cli/") {
        return false;
    }
    normalized.contains("/.gemini/antigravity/")
        || normalized.contains("/.gemini/antigravity-ide/")
        || normalized.contains("/antigravity-ide/")
}

pub(super) fn check_cli_scope(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    env: impl Fn(&str) -> Option<String>,
    observed_harness: Option<&str>,
) -> std::result::Result<(), AgyScopeRejection> {
    if let Some(obj) = obj {
        for key in ["transcriptPath", "artifactDirectoryPath"] {
            if let Some(path) = obj.get(key).and_then(|v| v.as_str()) {
                if path_is_non_cli_surface(path) {
                    return Err(AgyScopeRejection::NonCliSurface);
                }
            }
        }
    }
    let var = |key: &str| env(key).filter(|s| !s.is_empty());
    let has_hosted_identity = var("MOSAICO_PTY_SESSION").is_some()
        || var("MOSAICO_PUBKEY").is_some()
        || var("MOSAICO_OBSERVED_HARNESS").as_deref() == Some("agy");
    let has_cli_ancestry = observed_harness == Some("agy");
    if has_hosted_identity || has_cli_ancestry {
        Ok(())
    } else {
        Err(AgyScopeRejection::MissingCliAncestry)
    }
}

pub(super) fn is_managed_transport(env: impl Fn(&str) -> Option<String>) -> bool {
    env("MOSAICO_TRANSPORT")
        .filter(|s| !s.is_empty())
        .is_some_and(|transport| transport != "pty")
}

pub(super) fn observed_agy_process(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> (Option<i32>, Option<&'static str>) {
    let watch_pid = obj
        .and_then(|o| o.get("pid").or_else(|| o.get("watch_pid")))
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| find_ancestor_harness().map(|(_, pid)| pid));
    let observed = std::env::var("MOSAICO_OBSERVED_HARNESS")
        .ok()
        .filter(|value| !value.is_empty())
        .and_then(|value| match crate::session::Harness::from_str(&value) {
            crate::session::Harness::Unknown => None,
            harness => Some(harness.as_str()),
        })
        .or_else(|| watch_pid.and_then(harness_for_process))
        .or_else(|| find_ancestor_harness().map(|(harness, _)| harness));
    (watch_pid, observed)
}
