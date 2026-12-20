use anyhow::Result;
use clap::Args;
#[cfg(test)]
use serde_json::{json, Value};

#[derive(Args)]
pub(in crate::cli) struct ChannelSearchArgs {
    /// Match an author identity. Repeat to match any author.
    #[arg(long = "from", value_name = "IDENTITY")]
    pub(in crate::cli) from: Vec<String>,
    /// Match an explicit recipient identity. Repeat to match any recipient.
    #[arg(long = "to", value_name = "IDENTITY")]
    pub(in crate::cli) to: Vec<String>,
    /// Match a case-insensitive literal body substring. Repeat to match any text.
    #[arg(long, value_name = "TEXT")]
    pub(in crate::cli) contains: Vec<String>,
    /// Search this channel and its descendants. Repeat to search any subtree.
    /// Omit, or pass `#`, to search every currently observed channel. Quote
    /// paths in the shell: `'#fava/research'`.
    #[arg(
        long,
        value_name = "CHANNEL",
        value_parser = super::admin::parse_channel_path
    )]
    pub(in crate::cli) channel: Vec<String>,
    /// Match messages at or after this Unix timestamp or relative duration.
    #[arg(long, value_name = "TIME", value_parser = parse_search_time)]
    pub(in crate::cli) since: Option<u64>,
    /// Match messages at or before this Unix timestamp or relative duration.
    #[arg(long, value_name = "TIME", value_parser = parse_search_time)]
    pub(in crate::cli) until: Option<u64>,
    /// Maximum messages to return.
    #[arg(long, value_name = "COUNT")]
    pub(in crate::cli) limit: Option<u64>,
    /// Continue an earlier search page using its opaque cursor.
    #[arg(
        long,
        value_name = "CURSOR",
        conflicts_with_all = ["from", "to", "contains", "channel", "since", "until", "limit"]
    )]
    pub(in crate::cli) cursor: Option<String>,
}

pub(in crate::cli) async fn channel_search(args: ChannelSearchArgs) -> Result<()> {
    let cmd = crate::client_ops::SearchCommand::new(
        crate::client_ops::SearchFilters {
            from: args.from,
            to: args.to,
            contains: args.contains,
            channels: args.channel,
            since: args.since,
            until: args.until,
            limit: args.limit,
        },
        args.cursor,
    )?;
    let transport = crate::cli::context::CliRpcTransport::current_process();
    println!(
        "{}",
        crate::client_ops::channel_search_text(&transport, cmd).await?
    );
    Ok(())
}

pub(in crate::cli) fn parse_search_time(raw: &str) -> Result<u64, String> {
    crate::util::parse_time(raw).map_err(|error| error.to_string())
}

#[cfg(test)]
fn render_response_at(response: &Value, now: u64) -> Result<String> {
    crate::channel_render::format_search_response_at(response, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_time_accepts_unix_and_rejects_unknown_units() {
        assert_eq!(parse_search_time("1785348600").unwrap(), 1_785_348_600);
        assert!(parse_search_time("2w").unwrap_err().contains("units"));
        assert!(parse_search_time("soon")
            .unwrap_err()
            .contains("invalid time"));
    }

    #[test]
    fn search_params_are_query_only_without_caller_or_workspace_fields() {
        let params = crate::client_ops::SearchCommand::new(
            crate::client_ops::SearchFilters {
                from: vec!["@Pablo".into()],
                to: Vec::new(),
                contains: vec!["commit".into()],
                channels: vec!["#".into()],
                since: Some(10),
                until: Some(20),
                limit: Some(5),
            },
            None,
        )
        .unwrap()
        .to_rpc_params();
        assert_eq!(params["from"], json!(["@Pablo"]));
        assert!(params.get("session").is_none());
        assert!(params.get("cwd").is_none());
        assert!(params.get("workspace").is_none());
    }

    #[test]
    fn response_groups_channels_and_uses_canonical_message_elements() {
        let response = json!({
            "channels": [{
                "ref": "#fava/research&design",
                "messages": [{
                    "id": "4e91c0b7f2de",
                    "from": "Pablo",
                    "recipients": ["reviewer"],
                    "body": "landed <the> commit",
                    "attachment_dir": "/tmp/mosaico-files/4e91c0",
                    "created_at": 9_940,
                }]
            }, {
                "ref": "#fava/archive",
                "messages": [{
                    "id": "7bc421123456",
                    "from": "reviewer",
                    "recipients": [],
                    "body": "approved",
                    "created_at": 6_000,
                }]
            }],
            "next_cursor": "page&2",
        });

        let xml = render_response_at(&response, 10_000).unwrap();
        assert!(xml.starts_with("<mosaico>\n  <channel ref=\"#fava/research&amp;design\">"));
        assert!(xml.contains(
            "<message from=\"@Pablo\" id=\"4e91c0\" for=\"@reviewer\" attachment-dir=\"/tmp/mosaico-files/4e91c0\" age=\"1m\">landed &lt;the&gt; commit</message>"
        ));
        assert!(xml.contains(
            "<message from=\"@reviewer\" id=\"7bc421\" time=\"6000\">approved</message>"
        ));
        assert!(xml.contains("<next cursor=\"page&amp;2\" />"));
        assert!(xml.ends_with("\n</mosaico>"));
    }

    #[test]
    fn empty_response_keeps_the_agent_native_envelope() {
        assert_eq!(
            render_response_at(&json!({"channels": [], "next_cursor": null}), 10_000).unwrap(),
            "<mosaico>\n</mosaico>"
        );
    }
}
