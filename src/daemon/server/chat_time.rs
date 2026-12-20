//! Shared `since` time parsing for chat read/search params: a unix timestamp
//! or a duration string (`2h`, `30m`, ...) resolved against now.

pub(in crate::daemon::server) use crate::util::parse_time;

/// Deserialize a `since` field that may be null, a unix timestamp, or a
/// duration string accepted by [`parse_time`]. Used by `channel_read`.
pub(in crate::daemon::server) fn optional_time<'de, D>(
    d: D,
) -> std::result::Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    const MSG: &str = "since must be a non-negative timestamp or duration";
    match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom(MSG)),
        Some(serde_json::Value::String(s)) => {
            parse_time(&s).map(Some).map_err(serde::de::Error::custom)
        }
        Some(_) => Err(serde::de::Error::custom(MSG)),
    }
}
