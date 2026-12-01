//! Pure session-host policy shared by the daemon and harness adapters.
//!
//! Session identity does not live here: the signing pubkey is authoritative,
//! while harness-native ids, resume tokens, endpoints, and PIDs are typed local
//! locators. This module owns the canonical harness vocabulary.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Which agent harness produced an observation. The string form is persisted
/// with typed runtime locators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    ClaudeCode,
    Codex,
    Opencode,
    Grok,
    Goose,
    Hermes,
    Kimi,
    Pi,
    Agy,
    Unknown,
}

impl Harness {
    pub const ALL: [Self; 9] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Opencode,
        Self::Grok,
        Self::Goose,
        Self::Hermes,
        Self::Kimi,
        Self::Pi,
        Self::Agy,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude-code",
            Harness::Codex => "codex",
            Harness::Opencode => "opencode",
            Harness::Grok => "grok",
            Harness::Goose => "goose",
            Harness::Hermes => "hermes",
            Harness::Kimi => "kimi",
            Harness::Pi => "pi",
            Harness::Agy => "agy",
            Harness::Unknown => "unknown",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "claude-code" => Harness::ClaudeCode,
            "codex" => Harness::Codex,
            "opencode" => Harness::Opencode,
            "grok" => Harness::Grok,
            "goose" => Harness::Goose,
            "hermes" => Harness::Hermes,
            "kimi" => Harness::Kimi,
            "pi" => Harness::Pi,
            "agy" => Harness::Agy,
            _ => Harness::Unknown,
        }
    }

    /// User-facing agent slug for launching a harness with its default profile.
    pub fn agent_slug(&self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude",
            Harness::Codex => "codex",
            Harness::Opencode => "opencode",
            Harness::Grok => "grok",
            Harness::Goose => "goose",
            Harness::Hermes => "hermes",
            Harness::Kimi => "kimi",
            Harness::Pi => "pi",
            Harness::Agy => "agy",
            Harness::Unknown => "unknown",
        }
    }

    /// Native CLI executable name for this harness.
    pub fn executable(&self) -> &'static str {
        self.agent_slug()
    }

    /// Human-readable display label for this harness.
    pub fn display_name(&self) -> &'static str {
        match self {
            Harness::ClaudeCode => "Claude Code",
            Harness::Codex => "Codex",
            Harness::Opencode => "opencode",
            Harness::Grok => "Grok Build",
            Harness::Goose => "Goose",
            Harness::Hermes => "Hermes Agent",
            Harness::Kimi => "Kimi Code",
            Harness::Pi => "Pi",
            Harness::Agy => "AGY",
            Harness::Unknown => "Unknown",
        }
    }

    /// Resolve this harness's config/home directory using the current process environment.
    pub fn config_home(&self, home: &Path) -> PathBuf {
        self.config_home_with(home, |key| std::env::var_os(key))
    }

    /// Resolve this harness's config/home directory using an injected env lookup.
    pub fn config_home_with(&self, home: &Path, env: impl Fn(&str) -> Option<OsString>) -> PathBuf {
        let non_empty = |key: &str| {
            env(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        match self {
            Harness::ClaudeCode => home.join(".claude"),
            Harness::Codex => non_empty("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            Harness::Opencode => non_empty("XDG_CONFIG_HOME")
                .map(|root| root.join("opencode"))
                .unwrap_or_else(|| home.join(".config/opencode")),
            Harness::Grok => non_empty("GROK_HOME").unwrap_or_else(|| home.join(".grok")),
            Harness::Goose => non_empty("GOOSE_PATH_ROOT")
                .map(|root| root.join("config"))
                .or_else(|| non_empty("XDG_CONFIG_HOME").map(|root| root.join("goose")))
                .unwrap_or_else(|| home.join(".config/goose")),
            Harness::Hermes => non_empty("HERMES_HOME").unwrap_or_else(|| home.join(".hermes")),
            Harness::Kimi => non_empty("KIMI_CODE_HOME").unwrap_or_else(|| home.join(".kimi-code")),
            Harness::Pi => {
                non_empty("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi/agent"))
            }
            Harness::Agy => home.join(".gemini/config"),
            Harness::Unknown => home.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests;
