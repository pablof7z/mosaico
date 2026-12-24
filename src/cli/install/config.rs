//! Harness discovery and hook entry configuration.

use anyhow::{bail, Result};
use std::path::PathBuf;

pub const OPENCODE_PLUGIN_TS: &str = include_str!("../../../integrations/opencode/mosaico.ts");
pub const PI_EXTENSION_TS: &str = include_str!("../../../integrations/pi/mosaico.ts");
pub const PI_COMMAND_TS: &str = include_str!("../../../integrations/pi/command.ts");
pub const PI_DAEMON_TS: &str = include_str!("../../../integrations/pi/daemon.ts");
pub const PI_DELIVERY_TS: &str = include_str!("../../../integrations/pi/delivery.ts");
pub const PI_DISPLAY_TS: &str = include_str!("../../../integrations/pi/display.ts");
pub const PI_PANEL_TS: &str = include_str!("../../../integrations/pi/panel.ts");
pub const PI_PANEL_MODEL_TS: &str = include_str!("../../../integrations/pi/panel-model.ts");
pub const PI_PANEL_VIEW_TS: &str = include_str!("../../../integrations/pi/panel-view.ts");
pub const PI_PROTOCOL_TS: &str = include_str!("../../../integrations/pi/protocol.ts");
pub const PI_STATUS_TS: &str = include_str!("../../../integrations/pi/status.ts");
pub const PI_TOOLS_TS: &str = include_str!("../../../integrations/pi/tools.ts");
pub const PI_EXTENSION_FILES: &[(&str, &str)] = &[
    ("index.ts", PI_EXTENSION_TS),
    ("command.ts", PI_COMMAND_TS),
    ("daemon.ts", PI_DAEMON_TS),
    ("delivery.ts", PI_DELIVERY_TS),
    ("display.ts", PI_DISPLAY_TS),
    ("panel.ts", PI_PANEL_TS),
    ("panel-model.ts", PI_PANEL_MODEL_TS),
    ("panel-view.ts", PI_PANEL_VIEW_TS),
    ("protocol.ts", PI_PROTOCOL_TS),
    ("status.ts", PI_STATUS_TS),
    ("tools.ts", PI_TOOLS_TS),
];
pub const HERMES_PLUGIN_YAML: &str = include_str!("../../../integrations/hermes/plugin.yaml");
pub const HERMES_PLUGIN_PY: &str = include_str!("../../../integrations/hermes/__init__.py");

#[derive(Debug)]
pub struct Harness {
    pub id: &'static str,
    pub display: &'static str,
    pub config_path: PathBuf,
    pub detected: bool,
}

impl Harness {
    /// Native executable and default Mosaico launch target for this harness.
    pub fn command(&self) -> &'static str {
        crate::session::Harness::from_str(self.id).executable()
    }
}

pub fn harnesses() -> Result<Vec<Harness>> {
    let home = home_dir()?;
    let available = crate::config::detect_available_harnesses()?;
    let entry = |harness: crate::session::Harness, config_path: PathBuf| Harness {
        id: harness.as_str(),
        display: harness.display_name(),
        config_path,
        detected: available.contains(&harness),
    };
    Ok(vec![
        entry(
            crate::session::Harness::ClaudeCode,
            crate::session::Harness::ClaudeCode
                .config_home(&home)
                .join("settings.json"),
        ),
        entry(
            crate::session::Harness::Codex,
            crate::session::Harness::Codex
                .config_home(&home)
                .join("hooks.json"),
        ),
        entry(
            crate::session::Harness::Opencode,
            crate::session::Harness::Opencode
                .config_home(&home)
                .join("plugin/mosaico.ts"),
        ),
        entry(
            crate::session::Harness::Grok,
            crate::session::Harness::Grok
                .config_home(&home)
                .join("hooks/mosaico.json"),
        ),
        entry(
            crate::session::Harness::Goose,
            crate::goose_integration::plugin_root()?,
        ),
        entry(
            crate::session::Harness::Hermes,
            crate::session::Harness::Hermes
                .config_home(&home)
                .join("plugins/mosaico"),
        ),
        entry(
            crate::session::Harness::Kimi,
            crate::session::Harness::Kimi
                .config_home(&home)
                .join("config.toml"),
        ),
        entry(
            crate::session::Harness::Pi,
            crate::session::Harness::Pi
                .config_home(&home)
                .join("extensions/mosaico"),
        ),
        entry(
            crate::session::Harness::Agy,
            crate::session::Harness::Agy
                .config_home(&home)
                .join("hooks.json"),
        ),
    ])
}

pub(super) fn home_dir() -> Result<PathBuf> {
    home_dir_from_env(std::env::var("HOME").ok())
}

fn home_dir_from_env(home: Option<String>) -> Result<PathBuf> {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        bail!(
            "HOME is not set: refusing to install harness hooks under the current directory. \
             Set HOME to the real user home; MOSAICO and MOSAICO_HOME only select mosaico daemon state."
        );
    };
    Ok(PathBuf::from(home))
}

pub(super) fn claude_detected() -> Result<bool> {
    Ok(crate::config::detect_available_harnesses()?.contains(&crate::session::Harness::ClaudeCode))
}

pub(super) fn agy_detected() -> Result<bool> {
    Ok(crate::config::detect_available_harnesses()?.contains(&crate::session::Harness::Agy))
}

/// The hook signature we dedupe by: `mosaico harness hook <host> --type <type>`.
fn sig(host: &str, ty: &str) -> String {
    format!("mosaico harness hook {host} --type {ty}")
}

fn claude_hook_entries() -> Vec<(&'static str, serde_json::Value)> {
    let mk = |ty: &str, timeout: u64| {
        serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": sig("claude-code", ty),
                "timeout": timeout,
            }]
        })
    };
    vec![
        ("SessionStart", mk("session-start", 5)),
        ("SessionEnd", mk("session-end", 5)),
        ("UserPromptSubmit", mk("user-prompt-submit", 5)),
        (
            "PreToolUse",
            with_matcher(
                mk("pre-tool-use", 5),
                "Read|Write|Edit|MultiEdit|NotebookEdit|Glob|Grep",
            ),
        ),
        ("PostToolUse", mk("post-tool-use", 5)),
        ("Stop", mk("stop", 5)),
    ]
}

pub fn codex_hook_entries() -> Vec<(&'static str, serde_json::Value)> {
    let mk = |ty: &str, timeout: u64, matcher: Option<&str>| {
        let mut entry = serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": sig("codex", ty),
                "timeout": timeout,
            }]
        });
        if let Some(m) = matcher {
            entry["matcher"] = serde_json::Value::String(m.into());
        }
        entry
    };
    vec![
        (
            "SessionStart",
            mk("session-start", 5, Some("startup|resume")),
        ),
        ("UserPromptSubmit", mk("user-prompt-submit", 5, None)),
        (
            "PreToolUse",
            mk(
                "pre-tool-use",
                5,
                Some("Read|Write|Edit|MultiEdit|NotebookEdit|Glob|Grep|view_image"),
            ),
        ),
        ("PostToolUse", mk("post-tool-use", 5, None)),
        ("Stop", mk("stop", 5, None)),
    ]
}

fn with_matcher(mut entry: serde_json::Value, matcher: &str) -> serde_json::Value {
    entry["matcher"] = matcher.into();
    entry
}

fn grok_hook_entries() -> Vec<(&'static str, serde_json::Value)> {
    let mk = |ty: &str, timeout: u64| {
        serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": sig("grok", ty),
                "timeout": timeout,
            }]
        })
    };
    vec![
        ("SessionStart", mk("session-start", 5)),
        ("SessionEnd", mk("session-end", 5)),
        ("UserPromptSubmit", mk("user-prompt-submit", 5)),
        ("PostToolUse", mk("post-tool-use", 5)),
        ("Stop", mk("stop", 5)),
    ]
}

pub fn hook_entries(h: &Harness) -> Vec<(&'static str, serde_json::Value)> {
    match h.id {
        "claude-code" => claude_hook_entries(),
        "codex" => codex_hook_entries(),
        "grok" => grok_hook_entries(),
        _ => Vec::new(),
    }
}

pub fn host_for_harness(h: &Harness) -> &'static str {
    h.id
}

#[cfg(test)]
#[path = "config/tests.rs"]
mod tests;
