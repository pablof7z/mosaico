//! Agent keystore (M1 §4).
//!
//! `--agent <slug>` resolves an agent configuration and persisted Nostr keypair.
//! Normal sessions derive their own signer from the backend root; agents with
//! `perSessionKey:false` sign with this persisted key across sequential runs.
//!
//! NOTE: agent keypairs live under `<mosaico_home>/agents/<slug>.json`, which
//! defaults to `~/.mosaico/agents/`. `mosaico_home()` defaults to `~/.mosaico`.

use anyhow::{bail, Context, Result};
use nostr::key::Keys;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod durable_key;
mod keys;
mod local_agent;
pub(crate) use durable_key::{create_missing_durable_key, durable_key_status, DurableKeyStatus};
pub use keys::{derive_session_keys, new_session_signer_salt, SessionIdentity};
pub(crate) use local_agent::keystore_entries;
pub use local_agent::{
    add_local_agent, agent_launch_config, list_advertised_agents, list_invitable_agents,
    list_local_agents, list_local_pubkeys, remove_local_agent, save_local_agent,
    set_local_agent_byline, AgentLaunchConfig, LocalAgentSummary, LocalAgentUpdate,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredKey {
    slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_key: Option<String>, // hex; durable agents only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_key: Option<String>, // hex; durable agents only
    created_at: u64,
    /// One-line "when to use this agent" note, surfaced in `my session`'s
    /// capability inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    byline: Option<String>,
    /// When false, this persisted key signs every fresh session for the agent.
    #[serde(rename = "perSessionKey")]
    per_session_key: bool,
    /// Canonical harness id. Transport is selected at launch time.
    harness: String,
    /// Optional harness-specific profile name. Code translates it according to
    /// the configured `(harness, transport)` driver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// A binding chosen from discovered native implementations must keep using one.
    #[serde(
        default,
        rename = "requireNativeProfile",
        skip_serializing_if = "std::ops::Not::not"
    )]
    require_native_profile: bool,
    /// Optional reusable argument preset from `~/.mosaico/presets.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
}

/// The single parser for an on-disk agent record. Directory and exact-key
/// lookups both pass through this boundary so schema changes cannot drift.
fn read_stored_key(path: &Path) -> Result<StoredKey> {
    let stored = read_stored_key_unvalidated(path)?;
    validate_harness(&stored.harness)
        .with_context(|| format!("validating agent record {}", path.display()))?;
    stored
        .identity_keys()
        .with_context(|| format!("validating agent record {}", path.display()))?;
    Ok(stored)
}

/// Parse the current schema without requiring complete durable key material.
/// The launch repair path uses this narrow boundary to fix only missing keys;
/// every ordinary reader still goes through [`read_stored_key`] and strict
/// identity validation.
fn read_stored_key_unvalidated(path: &Path) -> Result<StoredKey> {
    let body = std::fs::read_to_string(path)
        .with_context(|| format!("reading agent record {}", path.display()))?;
    let mut stored: StoredKey = serde_json::from_str(&body)
        .with_context(|| format!("parsing agent record {}", path.display()))?;
    if stored.migrate_redundant_per_session_keys() {
        atomic_write(path, &serde_json::to_string_pretty(&stored)?)
            .with_context(|| format!("migrating agent record {}", path.display()))?;
        tracing::info!(path = %path.display(), "migrated redundant per-session agent keys");
    }
    Ok(stored)
}

/// A resolved agent identity plus its harness/profile/preset binding.
#[derive(Debug, Clone)]
pub struct AgentIdentity {
    pub slug: String,
    pub keys: Option<Keys>,
    pub per_session_key: bool,
    pub harness: String,
    pub profile: Option<String>,
    pub preset: Option<String>,
}

impl AgentIdentity {
    pub fn pubkey_hex(&self) -> Option<String> {
        self.keys.as_ref().map(|keys| keys.public_key().to_hex())
    }

    pub fn per_session(slug: &str, harness: &str) -> Self {
        Self {
            slug: slug.to_string(),
            keys: None,
            per_session_key: true,
            harness: harness.to_string(),
            profile: None,
            preset: None,
        }
    }
}

pub fn is_configured(mosaico_home: &Path, slug: &str) -> bool {
    key_path(mosaico_home, slug).is_file()
}

fn agents_dir(mosaico_home: &Path) -> PathBuf {
    mosaico_home.join("agents")
}

fn key_path(mosaico_home: &Path, slug: &str) -> PathBuf {
    agents_dir(mosaico_home).join(format!("{slug}.json"))
}

/// True if `slug` satisfies the on-disk/wire slug charset as-is. Callers that
/// accept free-text display names (e.g. a cross-harness agent profile's
/// `name:`) use this to decide whether [`crate::slug::slugify`] must run
/// first, rather than duplicating the accepted charset.
pub(crate) fn is_valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub(crate) fn validate_slug(slug: &str) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid agent slug {slug:?}: use [A-Za-z0-9._-]");
    }
    Ok(())
}

/// Load an agent, creating it on first observed session with an explicit harness
/// and optional harness-specific profile. Existing configuration is never overwritten by
/// observations; operator updates go through [`add_local_agent`].
pub fn load_or_create(
    mosaico_home: &Path,
    slug: &str,
    harness: &str,
    profile: Option<&str>,
    preset: Option<&str>,
    now: u64,
) -> Result<AgentIdentity> {
    validate_slug(slug)?;
    let harness = validate_harness(harness)?;
    let profile = normalize_optional_config_name("profile", profile)?;
    let preset = normalize_optional_config_name("preset", preset)?;
    let path = key_path(mosaico_home, slug);
    if path.exists() {
        let stored = read_stored_key(&path)?;
        let keys = stored.identity_keys()?;
        return Ok(AgentIdentity {
            slug: slug.to_string(),
            keys,
            per_session_key: stored.per_session_key,
            harness: stored.harness,
            profile: stored.profile,
            preset: stored.preset,
        });
    }

    let stored = StoredKey {
        slug: slug.to_string(),
        secret_key: None,
        public_key: None,
        created_at: now,
        byline: None,
        per_session_key: true,
        harness,
        profile,
        require_native_profile: false,
        preset,
    };
    std::fs::create_dir_all(agents_dir(mosaico_home))
        .with_context(|| format!("creating {}", agents_dir(mosaico_home).display()))?;
    let body = serde_json::to_string_pretty(&stored)?;
    atomic_write(&path, &body)?;
    tracing::info!(slug, path = %path.display(), "keyless agent configuration created");
    Ok(AgentIdentity {
        slug: slug.to_string(),
        keys: None,
        per_session_key: stored.per_session_key,
        harness: stored.harness,
        profile: stored.profile,
        preset: stored.preset,
    })
}

/// Load an existing configured agent. Spawn/resume paths use this so an
/// unconfigured role cannot silently acquire an inferred launch policy.
pub fn load(mosaico_home: &Path, slug: &str) -> Result<AgentIdentity> {
    validate_slug(slug)?;
    let path = key_path(mosaico_home, slug);
    let stored = read_stored_key(&path)?;
    let keys = stored.identity_keys()?;
    Ok(AgentIdentity {
        slug: stored.slug,
        keys,
        per_session_key: stored.per_session_key,
        harness: stored.harness,
        profile: stored.profile,
        preset: stored.preset,
    })
}

impl StoredKey {
    /// Records written before the keyless per-session schema could retain a
    /// now-unused durable pair. This one-time state migration removes only
    /// those redundant fields; strict validation still owns every other
    /// malformed or contradictory record.
    fn migrate_redundant_per_session_keys(&mut self) -> bool {
        if !self.per_session_key || (self.secret_key.is_none() && self.public_key.is_none()) {
            return false;
        }
        self.secret_key = None;
        self.public_key = None;
        true
    }

    fn identity_keys(&self) -> Result<Option<Keys>> {
        if self.per_session_key {
            if self.secret_key.is_some() || self.public_key.is_some() {
                bail!("perSessionKey:true forbids secret_key and public_key");
            }
            return Ok(None);
        }
        let secret = self
            .secret_key
            .as_deref()
            .context("perSessionKey:false requires secret_key")?;
        let public = self
            .public_key
            .as_deref()
            .context("perSessionKey:false requires public_key")?;
        let keys = Keys::parse(secret)
            .with_context(|| format!("parsing durable secret key for {:?}", self.slug))?;
        if keys.public_key().to_hex() != public {
            anyhow::bail!(
                "durable agent {:?} public_key does not match secret_key",
                self.slug
            );
        }
        Ok(Some(keys))
    }
}

fn validate_config_name(field: &str, value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        bail!("agent {field} must not be empty");
    }
    Ok(value.to_string())
}

fn validate_harness(value: &str) -> Result<String> {
    let value = validate_config_name("harness", value)?;
    let harness = crate::session::Harness::from_str(&value);
    if harness == crate::session::Harness::Unknown || harness.as_str() != value {
        bail!("unknown agent harness {value:?}");
    }
    Ok(value)
}

fn normalize_optional_config_name(field: &str, value: Option<&str>) -> Result<Option<String>> {
    value
        .map(|value| validate_config_name(field, value))
        .transpose()
}

/// Write via a temp file + rename so a crash never leaves a half-written key.
fn atomic_write(path: &Path, body: &str) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming into {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests;
