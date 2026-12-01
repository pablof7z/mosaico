use crate::session::Harness;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DiscoveryRoots {
    pub codex: PathBuf,
    pub codex_profiles: PathBuf,
    pub claude: PathBuf,
    pub opencode: PathBuf,
    pub hermes: PathBuf,
    pub kimi: PathBuf,
    pub shared_agents: PathBuf,
    pub pi: PathBuf,
    pub agy: PathBuf,
}

impl DiscoveryRoots {
    #[cfg(test)]
    pub fn for_user_home(home: &Path) -> Self {
        let no_env = |_key: &str| None;
        let codex_home = Harness::Codex.config_home_with(home, no_env);
        Self {
            codex: codex_home.join("agents"),
            codex_profiles: codex_home,
            claude: Harness::ClaudeCode
                .config_home_with(home, no_env)
                .join("agents"),
            opencode: Harness::Opencode
                .config_home_with(home, no_env)
                .join("agents"),
            hermes: Harness::Hermes
                .config_home_with(home, no_env)
                .join("profiles"),
            kimi: Harness::Kimi.config_home_with(home, no_env).join("agents"),
            shared_agents: home.join(".agents/agents"),
            pi: home.join(".pi"),
            agy: Harness::Agy.config_home_with(home, no_env).join("agents"),
        }
    }

    pub fn installed() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is required to discover installed harness agents")?;
        let codex_home = Harness::Codex.config_home(&home);
        let hermes_home = Harness::Hermes.config_home(&home);
        Ok(Self {
            codex: codex_home.join("agents"),
            codex_profiles: codex_home,
            claude: Harness::ClaudeCode.config_home(&home).join("agents"),
            opencode: Harness::Opencode.config_home(&home).join("agents"),
            hermes: hermes_profiles_root(&home, &hermes_home),
            kimi: Harness::Kimi.config_home(&home).join("agents"),
            shared_agents: home.join(".agents/agents"),
            pi: home.join(".pi"),
            agy: Harness::Agy.config_home(&home).join("agents"),
        })
    }
}

fn hermes_profiles_root(home: &Path, hermes_home: &Path) -> PathBuf {
    let native_root = home.join(".hermes");
    if hermes_home.starts_with(&native_root) {
        return native_root.join("profiles");
    }
    if hermes_home.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("profiles")) {
        return hermes_home.parent().unwrap().to_path_buf();
    }
    hermes_home.join("profiles")
}
