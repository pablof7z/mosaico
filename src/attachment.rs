//! Sending a file with a chat message.
//!
//! The exact selected key signs kind:24242 BUD-11 authorization; this module owns its
//! `t`/`x`/`expiration` rows, the `Nostr <base64url>` header encoding, the
//! `PUT /upload`, the response-size ceiling, the descriptor parse, and the
//! integrity gate that refuses a descriptor whose sha256 does not match the
//! bytes actually sent. Exact-byte identity is local SHA-256.
//!
//! What stays here is product policy: which local files a message carries,
//! what a `[label]` may look like, and the operator assumption that a group
//! relay also serves Blossom at the same host.

use crate::asset_hash::Sha256Hash;
use crate::domain::ChatAttachment;
use anyhow::{bail, Context, Result};
use nostr::key::Keys;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use url::Url;

mod authorization;

#[derive(serde::Deserialize)]
struct BlossomDescriptor {
    url: String,
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Attachment {
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn parse_spec(raw: &str) -> std::result::Result<Attachment, String> {
    if raw.is_empty() {
        return Err("attachment file path must not be empty".to_string());
    }
    if !raw.starts_with("./") && !Path::new(raw).is_absolute() {
        if let Some((label, file)) = raw.split_once('=') {
            crate::attachment_contract::validate_label(label).map_err(|error| error.to_string())?;
            if file.is_empty() {
                return Err("attachment file path must not be empty".to_string());
            }
            return Ok(Attachment {
                label: label.to_string(),
                path: PathBuf::from(file),
            });
        }
    }
    let path = PathBuf::from(raw);
    let label = infer_label(&path)?;
    Ok(Attachment { label, path })
}

fn infer_label(path: &Path) -> std::result::Result<String, String> {
    let label_path = if path.is_absolute() {
        PathBuf::from(
            path.file_name()
                .ok_or_else(|| "attachment path must name a file".to_string())?,
        )
    } else {
        let mut clean = PathBuf::new();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(value) => clean.push(value),
                Component::ParentDir => {
                    return Err("attachment path must not contain '..'".to_string())
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err("attachment label must be a safe relative path".to_string())
                }
            }
        }
        clean
    };
    let label = label_path
        .to_str()
        .ok_or_else(|| "attachment path must have a UTF-8 label".to_string())?
        .to_string();
    crate::attachment_contract::validate_label(&label).map_err(|error| error.to_string())?;
    Ok(label)
}

pub(crate) fn canonicalize(mut attachments: Vec<Attachment>) -> Result<Vec<Attachment>> {
    for attachment in &mut attachments {
        attachment.path = std::fs::canonicalize(&attachment.path).with_context(|| {
            format!(
                "reading attachment [{}] from {}",
                attachment.label,
                attachment.path.display()
            )
        })?;
        if !attachment.path.is_file() {
            bail!(
                "attachment [{}] is not a regular file: {}",
                attachment.label,
                attachment.path.display()
            );
        }
    }
    Ok(attachments)
}

pub(crate) fn prepare_message(message: &str, attachments: &[Attachment]) -> Result<String> {
    validate(attachments)?;
    let mut prepared = message.to_string();
    let missing = attachments
        .iter()
        .filter(|attachment| !message.contains(&format!("[{}]", attachment.label)))
        .map(|attachment| format!("[{}]", attachment.label))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        if !prepared.is_empty() {
            prepared.push_str("\n\n");
        }
        prepared.push_str(&missing.join("\n"));
    }
    Ok(prepared)
}

pub(crate) async fn upload_all(
    attachments: &[Attachment],
    relays: &[String],
    keys: &Keys,
) -> Result<Vec<ChatAttachment>> {
    validate(attachments)?;
    if attachments.is_empty() {
        return Ok(Vec::new());
    }

    let server = blossom_server(relays)?;
    let mut uploaded = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let descriptor = upload(&server, attachment, keys).await?;
        uploaded.push(ChatAttachment {
            url: descriptor.url,
            label: attachment.label.clone(),
            // The hash the sender actually computed over the bytes it sent,
            // carried so the receiver can check what it downloaded.
            sha256: descriptor.sha256,
        });
    }
    crate::attachment_contract::validate_attachments(&uploaded)?;
    Ok(uploaded)
}

fn validate(attachments: &[Attachment]) -> Result<()> {
    for attachment in attachments {
        if attachment.path.as_os_str().is_empty() {
            bail!("attachment [{}] has an empty file path", attachment.label);
        }
    }
    crate::attachment_contract::validate_labels(
        attachments
            .iter()
            .map(|attachment| attachment.label.as_str()),
    )
}

pub(crate) fn blossom_server(relays: &[String]) -> Result<Url> {
    let relay = relays
        .first()
        .context("cannot upload attachments without a configured relay")?;
    let mut url =
        Url::parse(relay).with_context(|| format!("invalid configured relay URL {relay:?}"))?;
    let scheme = match url.scheme() {
        "wss" => "https",
        "ws" => "http",
        "https" => "https",
        "http" => "http",
        other => bail!("configured relay uses unsupported URL scheme {other:?}"),
    };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("failed to convert relay URL to Blossom HTTP URL"))?;
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_UPLOAD_RESPONSE_BYTES: usize = 1024 * 1024;

async fn upload(server: &Url, attachment: &Attachment, keys: &Keys) -> Result<BlossomDescriptor> {
    let meta = tokio::fs::metadata(&attachment.path)
        .await
        .with_context(|| {
            format!(
                "inspecting attachment [{}] at {}",
                attachment.label,
                attachment.path.display()
            )
        })?;
    if meta.len() > MAX_UPLOAD_BYTES {
        bail!(
            "attachment [{}] is {} bytes, over the {MAX_UPLOAD_BYTES}-byte ceiling",
            attachment.label,
            meta.len()
        );
    }
    let bytes = tokio::fs::read(&attachment.path).await.with_context(|| {
        format!(
            "reading attachment [{}] from {}",
            attachment.label,
            attachment.path.display()
        )
    })?;
    let hash = Sha256Hash::of(&bytes);
    let auth_token = authorization::sign_upload(keys, &hash)?;
    let content_type = mime_guess::from_path(&attachment.path).first_or_octet_stream();
    let upload_url = server
        .join("upload")
        .context("building Blossom upload URL")?;
    let client = upload_client()?;
    let mut response = client
        .put(upload_url.as_str())
        .header("Authorization", format!("Nostr {auth_token}"))
        .header("Content-Type", content_type.as_ref())
        .header("X-SHA-256", hash.to_hex())
        .body(bytes)
        .send()
        .await
        .with_context(|| {
            format!(
                "uploading attachment [{}] to {}",
                attachment.label,
                server.as_str()
            )
        })?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::UNAUTHORIZED {
        let reason = response
            .headers()
            .get("x-reason")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        anyhow::bail!(
            "Blossom server rejected the authorization for [{}]: {} {}",
            attachment.label,
            status,
            reason
        );
    }
    let mut response_bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("reading Blossom upload response")?
    {
        if response_bytes.len().saturating_add(chunk.len()) > MAX_UPLOAD_RESPONSE_BYTES {
            bail!(
                "Blossom upload response for [{}] exceeded {MAX_UPLOAD_RESPONSE_BYTES} bytes",
                attachment.label
            );
        }
        response_bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let body = String::from_utf8_lossy(&response_bytes);
        anyhow::bail!(
            "Blossom upload of [{}] failed with {}: {body}",
            attachment.label,
            status
        );
    }
    let value: serde_json::Value =
        serde_json::from_slice(&response_bytes).context("parsing Blossom upload response")?;
    let url = value["url"]
        .as_str()
        .context("parsing Blossom upload response: missing the mandatory `url`")?
        .to_string();
    let returned_sha256 = value["sha256"]
        .as_str()
        .context("parsing Blossom upload response: missing the mandatory `sha256`")?
        .to_string();
    if returned_sha256 != hash.to_hex() {
        anyhow::bail!(
            "refusing the descriptor from [{}]: server returned sha256 {} but the bytes are hashing to {}",
            attachment.label,
            returned_sha256,
            hash.to_hex()
        );
    }
    Ok(BlossomDescriptor {
        url,
        sha256: returned_sha256,
    })
}

fn upload_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(60))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(client) => Ok(client),
        Err(error) => bail!("building Blossom upload client: {error}"),
    }
}

#[cfg(test)]
mod tests;
