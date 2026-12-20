use crate::client_ops::{self, RpcTransport};
use anyhow::Result;
use serde_json::{json, Value};

pub(super) async fn call(args: &Value, transport: &impl RpcTransport) -> Result<Value> {
    let cmd = client_ops::SearchCommand::from_json(args, "mosaico.channel_search")?;
    let structured = client_ops::channel_search(transport, cmd).await?;
    tool_result(structured)
}

fn tool_result(structured: Value) -> Result<Value> {
    let text = crate::channel_render::format_search_response(&structured)?;
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_text_is_the_same_xml_as_the_cli_and_structured_content_is_preserved() {
        let structured = json!({
            "channels": [{
                "ref": "#fava/research",
                "messages": [{
                    "id": "4e91c0b7f2de",
                    "from": "Pablo",
                    "recipients": ["reviewer"],
                    "body": "landed",
                    "created_at": 1,
                }]
            }],
            "next_cursor": "opaque",
        });
        let result = tool_result(structured.clone()).unwrap();

        assert_eq!(result["structuredContent"], structured);
        assert_eq!(
            result["content"][0]["text"],
            crate::channel_render::format_search_response(&structured).unwrap()
        );
        assert_eq!(result["isError"], false);
    }
}
