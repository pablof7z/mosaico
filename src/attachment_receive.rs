//! Materialize received chat attachments in one shared, collision-safe tree.
//!
//! # The HTTP here is a gap, not a preference
//!
//! The engine has no blob retrieval primitive, so this module owns the bounded
//! HTTP fetch and its local-network admission policy.
//!
//! The fetch is ours because only it can decide where verified bytes belong.
//! The thing that made the old code a hole was not the `reqwest` call: it was
//! that nothing checked the bytes. `crate::asset_hash::Sha256Hash` — the same exact-byte
//! identity sent in the upload descriptor — does that here.

use crate::asset_hash::Sha256Hash;
use crate::domain::ChatAttachment;
use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::attachment_contract::EVENT_MARKER;

const MAX_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

pub(crate) async fn download(
    root: &Path,
    event_id: &str,
    attachments: &[ChatAttachment],
    allowed_local_origin: Option<&url::Url>,
) -> Result<Option<PathBuf>> {
    download_with_limit(
        root,
        event_id,
        attachments,
        allowed_local_origin,
        MAX_ATTACHMENT_BYTES,
    )
    .await
}

async fn download_with_limit(
    root: &Path,
    event_id: &str,
    attachments: &[ChatAttachment],
    allowed_local_origin: Option<&url::Url>,
    max_bytes: usize,
) -> Result<Option<PathBuf>> {
    if attachments.is_empty() {
        return Ok(None);
    }
    crate::attachment_contract::validate_attachments(attachments)?;
    let directory = event_directory(root, event_id)?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building attachment download client")?;
    for attachment in attachments {
        let expected = Sha256Hash::from_hex(&attachment.sha256).map_err(|error| {
            anyhow::anyhow!(
                "attachment [{}] declares an unusable sha256: {error}",
                attachment.label
            )
        })?;
        let url = url::Url::parse(&attachment.url)
            .with_context(|| format!("parsing attachment URL for [{}]", attachment.label))?;
        verify_download_target(&url, allowed_local_origin).await?;
        let mut response = client
            .get(url.as_str())
            .send()
            .await
            .with_context(|| format!("downloading attachment [{}]", attachment.label))?;
        let status = response.status();
        if !status.is_success() {
            bail!(
                "downloading attachment [{}] failed with HTTP {status}",
                attachment.label
            );
        }
        if let Some(len) = response.content_length() {
            if len > max_bytes as u64 {
                bail!(
                    "attachment [{}] is {len} bytes, over the {max_bytes}-byte ceiling",
                    attachment.label
                );
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .with_context(|| format!("reading attachment [{}]", attachment.label))?
        {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                bail!(
                    "attachment [{}] exceeded the {max_bytes}-byte ceiling",
                    attachment.label
                );
            }
            bytes.extend_from_slice(&chunk);
        }
        let observed = Sha256Hash::of(&bytes);
        if observed != expected {
            bail!(
                "attachment [{}] does not match its declared sha256: expected {}, got {}",
                attachment.label,
                expected.to_hex(),
                observed.to_hex()
            );
        }
        write_new(&directory.join(&attachment.label), &bytes)?;
    }
    Ok(Some(directory))
}

async fn verify_download_target(
    url: &url::Url,
    allowed_local_origin: Option<&url::Url>,
) -> Result<()> {
    if allowed_local_origin.is_some_and(|allowed| allowed.origin() == url.origin()) {
        return Ok(());
    }
    let host = url
        .host_str()
        .context("attachment URL must include a host")?;
    let port = url
        .port_or_known_default()
        .context("attachment URL must include a valid port")?;
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("resolving attachment host {host:?}"))?;
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        if is_blocked_ip(addr.ip()) {
            bail!(
                "refusing attachment download from non-public address {} ({host})",
                addr.ip()
            );
        }
    }
    if !saw_any {
        bail!("attachment host {host:?} resolved to no addresses");
    }
    Ok(())
}

fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

pub(crate) fn copy_local(
    root: &Path,
    event_id: &str,
    attachments: &[crate::attachment::Attachment],
) -> Result<Option<PathBuf>> {
    if attachments.is_empty() {
        return Ok(None);
    }
    crate::attachment_contract::validate_labels(
        attachments
            .iter()
            .map(|attachment| attachment.label.as_str()),
    )?;
    let directory = event_directory(root, event_id)?;
    for attachment in attachments {
        let bytes = std::fs::read(&attachment.path).with_context(|| {
            format!(
                "copying attachment [{}] from {}",
                attachment.label,
                attachment.path.display()
            )
        })?;
        write_new(&directory.join(&attachment.label), &bytes)?;
    }
    Ok(Some(directory))
}

/// Return the marker-verified directory when every declared attachment is
/// already present, as happens when a local publication returns through Nostr runtime.
pub(crate) fn existing_complete(
    root: &Path,
    event_id: &str,
    attachments: &[ChatAttachment],
) -> Option<PathBuf> {
    if attachments.is_empty()
        || event_id.is_empty()
        || !event_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let first_len = event_id.len().min(6);
    (first_len..=event_id.len())
        .map(|length| root.join(&event_id[..length]))
        .find(|directory| {
            marker_matches(directory, event_id)
                && attachments
                    .iter()
                    .all(|attachment| directory.join(&attachment.label).is_file())
        })
}

fn event_directory(root: &Path, event_id: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        !event_id.is_empty() && event_id.bytes().all(|b| b.is_ascii_hexdigit()),
        "attachment event id must be non-empty ASCII hex"
    );
    std::fs::create_dir_all(root)
        .with_context(|| format!("creating attachment root {}", root.display()))?;
    let first_len = event_id.len().min(6);
    for length in first_len..=event_id.len() {
        let directory = root.join(&event_id[..length]);
        match std::fs::create_dir(&directory) {
            Ok(()) => {
                write_marker(&directory, event_id)?;
                return Ok(directory);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if marker_matches(&directory, event_id) {
                    return Ok(directory);
                }
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("creating attachment directory {}", directory.display())
                })
            }
        }
    }
    bail!("attachment directory collision for event {event_id}")
}

fn write_marker(directory: &Path, event_id: &str) -> Result<()> {
    write_new(&directory.join(EVENT_MARKER), event_id.as_bytes())
}

fn marker_matches(directory: &Path, event_id: &str) -> bool {
    std::fs::read_to_string(directory.join(EVENT_MARKER)).is_ok_and(|stored| stored == event_id)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating attachment directory {}", parent.display()))?;
    }
    match OpenOptions::new().create_new(true).write(true).open(path) {
        Ok(mut file) => file
            .write_all(bytes)
            .with_context(|| format!("writing attachment {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error).with_context(|| format!("creating attachment {}", path.display())),
    }
}

#[cfg(test)]
#[path = "attachment_receive/tests.rs"]
mod tests;
