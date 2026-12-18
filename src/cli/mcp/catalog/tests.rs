use super::*;

fn tool<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools
        .iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_else(|| panic!("missing tool {name}"))
}

#[test]
fn catalog_contains_agent_coordination_tools() {
    let tools = list();
    for name in [
        "mosaico.skill",
        "mosaico.wait",
        "mosaico.channel_join",
        "mosaico.channel_send",
        "mosaico.channel_ask",
        "mosaico.channel_answer",
        "mosaico.dispatch",
        "mosaico.my_session",
    ] {
        tool(&tools, name);
    }
}

#[test]
fn channel_ask_and_answer_schemas_expose_expected_fields() {
    let tools = list();
    let ask = tool(&tools, "mosaico.channel_ask");
    assert_eq!(
        ask["inputSchema"]["required"],
        json!(["message", "questions"])
    );
    for property in [
        "message",
        "questions",
        "channel",
        "tags",
        "force",
        "seconds",
    ] {
        assert!(
            ask["inputSchema"]["properties"].get(property).is_some(),
            "missing {property}"
        );
    }
    let q_items = &ask["inputSchema"]["properties"]["questions"]["items"];
    assert_eq!(q_items["type"], "object");
    assert_eq!(q_items["required"], json!(["id", "kind", "title"]));
    assert_eq!(q_items["properties"]["options"]["items"]["type"], "object");

    let answer = tool(&tools, "mosaico.channel_answer");
    assert_eq!(answer["inputSchema"]["required"], json!(["id", "answers"]));
    for property in ["id", "answers", "content"] {
        assert!(
            answer["inputSchema"]["properties"].get(property).is_some(),
            "missing {property}"
        );
    }
    let a_items = &answer["inputSchema"]["properties"]["answers"]["items"];
    assert_eq!(a_items["type"], "object");
    assert_eq!(a_items["required"], json!(["question_id", "values"]));
    assert_eq!(a_items["properties"]["values"]["items"]["type"], "string");
}

#[test]
fn wait_schema_exposes_ambient_and_correlated_forms() {
    let tools = list();
    let wait = tool(&tools, "mosaico.wait");
    assert_eq!(wait["annotations"]["readOnlyHint"], true);
    assert_eq!(wait["inputSchema"]["required"], json!(["seconds"]));
    for property in ["seconds", "channels", "from"] {
        assert!(wait["inputSchema"]["properties"].get(property).is_some());
    }
    assert_eq!(wait["inputSchema"]["properties"]["from"]["type"], "array");

    let send = tool(&tools, "mosaico.channel_send");
    assert_eq!(
        send["inputSchema"]["properties"]["seconds"]["type"],
        "integer"
    );
}

#[test]
fn channel_list_schema_uses_the_shared_path_projection_modes() {
    let tools = list();
    let list = tool(&tools, "mosaico.channel_list");
    let properties = &list["inputSchema"]["properties"];
    for property in ["workspace", "all", "recursive"] {
        assert!(properties.get(property).is_some(), "missing {property}");
    }
    assert!(properties.get("channel").is_none());
    assert_eq!(list["annotations"]["readOnlyHint"], true);
}

#[test]
fn channel_search_schema_is_read_only_and_uses_channel_arrays() {
    let tools = list();
    let search = tool(&tools, "mosaico.channel_search");
    let properties = &search["inputSchema"]["properties"];
    for property in [
        "from", "to", "contains", "channels", "since", "until", "limit", "cursor",
    ] {
        assert!(properties.get(property).is_some(), "missing {property}");
    }
    assert_eq!(properties["channels"]["type"], "array");
    assert_eq!(search["annotations"]["readOnlyHint"], true);
    assert_eq!(search["annotations"]["destructiveHint"], false);
}

#[test]
fn channel_create_uses_one_absolute_path_contract() {
    let tools = list();
    let create = tool(&tools, "mosaico.channel_create");
    let properties = &create["inputSchema"]["properties"];
    assert!(properties.get("channel").is_some());
    assert!(properties.get("name").is_none());
    assert!(properties.get("parent_channel").is_none());
    assert_eq!(
        create["inputSchema"]["required"],
        json!(["channel", "about"])
    );
}
