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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use crate::attachment_contract::EVENT_MARKER;

const MAX_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug)]
struct PermanentDownloadError(String);

impl std::fmt::Display for PermanentDownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PermanentDownloadError {}

fn permanent_err(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(PermanentDownloadError(message.into()))
}

pub(crate) fn is_permanent_failure(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<PermanentDownloadError>())
}

pub(crate) async fn verify_public_target(url: &url::Url) -> Result<()> {
    verify_download_target(url, None).await
}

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
    validate_event_id(event_id)?;
    crate::attachment_contract::validate_attachments(attachments)
        .map_err(|error| permanent_err(format!("{error:#}")))?;
    if let Some(existing) = existing_complete(root, event_id, attachments) {
        return Ok(Some(existing));
    }
    let client = download_client()?;
    let mut verified: Vec<(&str, Vec<u8>)> = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let expected = Sha256Hash::from_hex(&attachment.sha256).map_err(|error| {
            permanent_err(format!(
                "attachment [{}] declares an unusable sha256: {error}",
                attachment.label
            ))
        })?;
        let url = url::Url::parse(&attachment.url).map_err(|error| {
            permanent_err(format!(
                "parsing attachment URL for [{}]: {error}",
                attachment.label
            ))
        })?;
        verify_download_target(&url, allowed_local_origin).await?;
        let mut response = client
            .get(url.as_str())
            .send()
            .await
            .with_context(|| format!("downloading attachment [{}]", attachment.label))?;
        let status = response.status();
        if !status.is_success() {
            let message = format!(
                "downloading attachment [{}] failed with HTTP {status}",
                attachment.label
            );
            if status.is_client_error() && status != reqwest::StatusCode::TOO_MANY_REQUESTS {
                return Err(permanent_err(message));
            }
            bail!("{message}");
        }
        if let Some(len) = response.content_length() {
            if len > max_bytes as u64 {
                return Err(permanent_err(format!(
                    "attachment [{}] is {len} bytes, over the {max_bytes}-byte ceiling",
                    attachment.label
                )));
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .with_context(|| format!("reading attachment [{}]", attachment.label))?
        {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                return Err(permanent_err(format!(
                    "attachment [{}] exceeded the {max_bytes}-byte ceiling",
                    attachment.label
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        let observed = Sha256Hash::of(&bytes);
        if observed != expected {
            return Err(permanent_err(format!(
                "attachment [{}] does not match its declared sha256: expected {}, got {}",
                attachment.label,
                expected.to_hex(),
                observed.to_hex()
            )));
        }
        verified.push((attachment.label.as_str(), bytes));
    }
    let directory = commit_staged_directory(root, event_id, &verified)?;
    Ok(Some(directory))
}

fn download_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(client) => Ok(client),
        Err(error) => bail!("building attachment download client: {error}"),
    }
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
            return Err(permanent_err(format!(
                "refusing attachment download from non-public address {} ({host})",
                addr.ip()
            )));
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
    validate_event_id(event_id)?;
    crate::attachment_contract::validate_labels(
        attachments
            .iter()
            .map(|attachment| attachment.label.as_str()),
    )?;
    let mut staged: Vec<(&str, Vec<u8>)> = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let bytes = std::fs::read(&attachment.path).with_context(|| {
            format!(
                "copying attachment [{}] from {}",
                attachment.label,
                attachment.path.display()
            )
        })?;
        staged.push((attachment.label.as_str(), bytes));
    }
    let directory = commit_staged_directory(root, event_id, &staged)?;
    Ok(Some(directory))
}

fn validate_event_id(event_id: &str) -> Result<()> {
    if event_id.is_empty() || !event_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(permanent_err(
            "attachment event id must be non-empty ASCII hex",
        ));
    }
    Ok(())
}

/// Write `.event-id` and every verified attachment into a private staging
/// directory under `root`, then atomically publish it at the shortest
/// non-colliding hex prefix. On any error, the staging directory is removed so
/// failed attempts never leave empty or partial directories behind.
fn commit_staged_directory(
    root: &Path,
    event_id: &str,
    files: &[(&str, Vec<u8>)],
) -> Result<PathBuf> {
    std::fs::create_dir_all(root)
        .with_context(|| format!("creating attachment root {}", root.display()))?;
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let prefix = &event_id[..event_id.len().min(8)];
    let staging = root.join(format!(".tmp-{prefix}-{}-{seq}", std::process::id()));
    std::fs::create_dir(&staging)
        .with_context(|| format!("creating attachment staging dir {}", staging.display()))?;

    let publish = (|| -> Result<PathBuf> {
        write_marker(&staging, event_id)?;
        for (label, bytes) in files {
            write_new(&staging.join(label), bytes)?;
        }
        let first_len = event_id.len().min(6);
        for length in first_len..=event_id.len() {
            let target = root.join(&event_id[..length]);
            match std::fs::rename(&staging, &target) {
                Ok(()) => return Ok(target),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::AlreadyExists
                            | std::io::ErrorKind::DirectoryNotEmpty
                            | std::io::ErrorKind::PermissionDenied
                    ) && target.exists() =>
                {
                    if marker_matches_strict(&target, event_id)? {
                        return Ok(target);
                    }
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "publishing attachment directory {} -> {}",
                            staging.display(),
                            target.display()
                        )
                    })
                }
            }
        }
        bail!("attachment directory collision for event {event_id}")
    })();

    if publish.is_err() || staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    publish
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

#[cfg(test)]
fn event_directory(root: &Path, event_id: &str) -> Result<PathBuf> {
    validate_event_id(event_id)?;
    commit_staged_directory(root, event_id, &[])
}

fn write_marker(directory: &Path, event_id: &str) -> Result<()> {
    write_new(&directory.join(EVENT_MARKER), event_id.as_bytes())
}

fn marker_matches(directory: &Path, event_id: &str) -> bool {
    std::fs::read_to_string(directory.join(EVENT_MARKER)).is_ok_and(|stored| stored == event_id)
}

fn marker_matches_strict(directory: &Path, event_id: &str) -> Result<bool> {
    match std::fs::read_to_string(directory.join(EVENT_MARKER)) {
        Ok(stored) => Ok(stored == event_id),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| {
            format!(
                "reading attachment marker {}",
                directory.join(EVENT_MARKER).display()
            )
        }),
    }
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
