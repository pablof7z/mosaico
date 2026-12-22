//! Shared single-shot, bounded-timeout typed JSON-line UDS client for PTY
//! supervisor control requests.

use super::meta;
use serde::de::DeserializeOwned;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Debug)]
pub(crate) struct SupervisorRpcError {
    detail: String,
}

impl SupervisorRpcError {
    pub(crate) fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SupervisorRpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PTY supervisor RPC failed: {}", self.detail)
    }
}

impl std::error::Error for SupervisorRpcError {}

pub(super) fn request<T: DeserializeOwned>(
    id_or_path: &str,
    command: &str,
    timeout: Duration,
) -> Result<T, SupervisorRpcError> {
    request_with_payload(id_or_path, command, &[], timeout)
}

pub(super) fn request_with_payload<T: DeserializeOwned>(
    id_or_path: &str,
    header_line: &str,
    payload: &[u8],
    timeout: Duration,
) -> Result<T, SupervisorRpcError> {
    let path = meta::resolve_socket(id_or_path);
    let mut stream = UnixStream::connect(&path)
        .map_err(|error| SupervisorRpcError::new(format!("{}: {error}", path.display())))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|error| SupervisorRpcError::new(format!("write timeout failed: {error}")))?;
    stream
        .write_all(header_line.as_bytes())
        .and_then(|_| {
            if !payload.is_empty() {
                stream.write_all(payload)?;
            }
            stream.flush()
        })
        .map_err(|error| SupervisorRpcError::new(format!("request write failed: {error}")))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|error| SupervisorRpcError::new(format!("read timeout failed: {error}")))?;
    let mut response = String::new();
    let read = BufReader::new(stream)
        .read_line(&mut response)
        .map_err(|error| SupervisorRpcError::new(format!("response read failed: {error}")))?;
    if read == 0 {
        return Err(SupervisorRpcError::new(
            "supervisor closed without a response",
        ));
    }
    serde_json::from_str(response.trim())
        .map_err(|error| SupervisorRpcError::new(format!("invalid supervisor response: {error}")))
}
