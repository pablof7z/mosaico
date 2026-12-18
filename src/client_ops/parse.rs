use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Verify that `args` is a JSON object containing only keys in `allowed`.
pub(crate) fn allow_only(args: &Value, allowed: &[&str], surface: &str) -> Result<()> {
    let object = args
        .as_object()
        .with_context(|| format!("{surface} arguments must be an object"))?;
    if let Some(unknown) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        bail!("unsupported {surface} argument {unknown:?}");
    }
    Ok(())
}

/// Extract a required non-empty string field.
pub(crate) fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .with_context(|| format!("{key} is required"))
}

/// Extract an optional non-empty string field (blank strings are treated as `None`).
pub(crate) fn optional_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(ToString::to_string)
}

/// Extract a required positive integer (`>= 1`).
pub(crate) fn required_positive_u64(args: &Value, key: &str) -> Result<u64> {
    let value = args
        .get(key)
        .and_then(Value::as_u64)
        .with_context(|| format!("{key} must be a positive integer"))?;
    if value == 0 {
        bail!("{key} must be at least 1 second");
    }
    Ok(value)
}

/// Extract an optional positive integer (`>= 1` when key is present and non-null).
pub(crate) fn optional_positive_u64(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => required_positive_u64(args, key).map(Some),
    }
}

/// Extract a boolean field with a default value.
pub(crate) fn bool_or(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// Extract an optional array of non-empty strings.
///
/// Missing or `null` fields return an empty `Vec`. Non-array values or entries
/// that are not non-empty strings return an error.
pub(crate) fn string_array(args: &Value, key: &str) -> Result<Vec<String>> {
    let Some(value) = args.get(key) else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    value
        .as_array()
        .with_context(|| format!("{key} must be an array of strings"))?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|text| !text.trim().is_empty())
                .map(ToString::to_string)
                .with_context(|| format!("{key} entries must be non-empty strings"))
        })
        .collect()
}

/// Extract an optional Unix timestamp or relative duration string (e.g. `2h`, `30m`).
pub(crate) fn optional_time(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            if let Some(ts) = value.as_u64() {
                return Ok(Some(ts));
            }
            if let Some(raw) = value.as_str() {
                if raw.trim().is_empty() {
                    return Ok(None);
                }
                return crate::util::parse_time(raw).map(Some);
            }
            bail!("{key} must be a Unix timestamp or duration like 2h")
        }
    }
}

/// Parse and canonicalize an optional `attachments` array of `FILE` or `LABEL=FILE` specs.
///
/// When `base_dir` is `Some`, relative paths are resolved against `base_dir`
/// before canonicalization.
pub(crate) fn attachments(
    args: &Value,
    base_dir: Option<&Path>,
) -> Result<Vec<crate::attachment::Attachment>> {
    let Some(values) = args.get("attachments") else {
        return Ok(Vec::new());
    };
    if values.is_null() {
        return Ok(Vec::new());
    }
    let parsed = values
        .as_array()
        .context("attachments must be an array of FILE or LABEL=FILE strings")?
        .iter()
        .map(|value| {
            let raw = value
                .as_str()
                .context("attachments entries must be FILE or LABEL=FILE strings")?;
            let mut attachment = crate::attachment::parse_spec(raw).map_err(anyhow::Error::msg)?;
            if let Some(base) = base_dir {
                if attachment.path.is_relative() {
                    attachment.path = PathBuf::from(base).join(attachment.path);
                }
            }
            Ok(attachment)
        })
        .collect::<Result<Vec<_>>>()?;
    crate::attachment::canonicalize(parsed)
}

/// Parse an optional `agents` array of `"slug@backend"` strings into RPC objects.
pub(crate) fn agent_specs(args: &Value) -> Result<Vec<Value>> {
    let raw = string_array(args, "agents")?;
    raw.iter()
        .map(|spec| crate::channel_render::parse_agent_spec(spec))
        .collect()
}
