use super::*;

/// Resolve a backend label (from `slug@backend-label`) to the backend's pubkey.
/// The label is exactly config.json `backendName`; it is not an OS/DNS hostname,
/// pubkey, npub, NIP-05 address, or slugified display string.
pub(in crate::daemon::server) async fn resolve_backend_pubkey(
    state: &Arc<DaemonState>,
    label: &str,
) -> Result<String> {
    if let Ok(pk) = nostr::key::PublicKey::parse(label) {
        return Ok(pk.to_hex());
    }

    if label == state.host() {
        return Ok(state.backend_pubkey());
    }

    if let Some(pk) = state.view().pubkey_for_backend_label(label) {
        return Ok(pk);
    }

    anyhow::bail!(
        "cannot resolve backend label {label:?}: no backend profile advertises that config.json backendName"
    )
}

pub(in crate::daemon::server) async fn resolve_channel_member_pubkey_hex(
    input: &str,
) -> Result<String> {
    resolve_pubkey_hex(input)
        .await
        .with_context(|| format!("resolving {input:?} as a pubkey, npub, or NIP-05 address"))
}

pub(in crate::daemon::server) async fn resolve_pubkey_hex(input: &str) -> Result<String> {
    use nostr::key::PublicKey;

    // hex / npub / nostr: URI
    if let Ok(pk) = PublicKey::parse(input) {
        return Ok(pk.to_hex());
    }

    // NIP-05: name@domain
    if let Some((name, domain)) = input.split_once('@') {
        if !domain.is_empty() {
            if domain
                .bytes()
                .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'@'))
            {
                anyhow::bail!("NIP-05 domain {domain:?} is invalid");
            }
            let mut url = url::Url::parse(&format!("https://{domain}/.well-known/nostr.json"))
                .with_context(|| format!("building NIP-05 URL for {domain:?}"))?;
            url.query_pairs_mut().append_pair("name", name);
            crate::attachment_receive::verify_public_target(&url)
                .await
                .with_context(|| format!("NIP-05 target {domain:?} rejected"))?;
            let response = nip05_client()?
                .get(url)
                .send()
                .await
                .with_context(|| format!("NIP-05 HTTP request to {domain} failed"))?;
            let status = response.status();
            if !status.is_success() {
                anyhow::bail!("NIP-05 HTTP request to {domain} returned {status}");
            }
            let bytes = response
                .bytes()
                .await
                .with_context(|| format!("reading NIP-05 response from {domain}"))?;
            const MAX_NIP05_BYTES: usize = 1024 * 1024;
            if bytes.len() > MAX_NIP05_BYTES {
                anyhow::bail!("NIP-05 response from {domain} exceeded 1 MiB");
            }
            let json: serde_json::Value =
                serde_json::from_slice(&bytes).context("NIP-05 response is not valid JSON")?;
            let hex = json["names"][name]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("NIP-05: name {name:?} not found at {domain}"))?;
            return PublicKey::from_hex(hex)
                .map(|pk| pk.to_hex())
                .context("NIP-05 returned invalid pubkey");
        }
    }

    anyhow::bail!("cannot parse {input:?} as pubkey (hex/npub) or NIP-05 (user@domain)")
}

fn nip05_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(15))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(client) => Ok(client),
        Err(error) => anyhow::bail!("building NIP-05 HTTP client: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nip05_rejects_path_injection_and_loopback() {
        assert!(resolve_pubkey_hex("alice@127.0.0.1:8080/admin#")
            .await
            .is_err());
        assert!(resolve_pubkey_hex("alice@127.0.0.1").await.is_err());
    }
}

// ── channel read (backfill + optional live stream) ────────────────────────────
