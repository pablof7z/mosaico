use super::*;

#[test]
fn channel_send_rejects_arguments_outside_its_schema() {
    let error = channel_send_params(
        &json!({
            "message": "hello",
            "long_message": true,
        }),
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unsupported mosaico.channel_send argument"));
    assert!(error.contains("long_message"));
}

#[test]
fn channel_send_projects_correlated_wait_intent_to_the_daemon() {
    let waiting = channel_send_params(
        &json!({
            "message": "hello",
            "seconds": 30,
        }),
        false,
    )
    .unwrap();
    let fire_and_forget = channel_send_params(
        &json!({
            "message": "hello",
        }),
        false,
    )
    .unwrap();

    assert_eq!(waiting["wait_intent"], true);
    assert_eq!(fire_and_forget["wait_intent"], false);
}

#[test]
fn attachment_specs_are_typed_and_canonicalized() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("proof.txt");
    std::fs::write(&file, "proof").unwrap();
    let attachments = attachment_specs(
        &json!({
            "attachments": [format!("evidence={}", file.display())],
        }),
        true,
    )
    .unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].label, "evidence");
    assert_eq!(attachments[0].path, std::fs::canonicalize(file).unwrap());
}

#[test]
fn remote_mcp_cannot_read_local_attachment_paths() {
    let error = channel_send_params(
        &json!({ "message": "hello", "attachments": ["secret.txt"] }),
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unsupported mosaico.channel_send argument"));
}

#[test]
fn remote_actor_is_the_default_session() {
    let params = caller_params(json!({}), &json!({ "session": "remote-actor" }));
    assert_eq!(params["session"], "remote-actor");
}

#[test]
fn channel_ask_params_validates_questions_and_wait_intent() {
    let params = client_ops::AskCommand::from_json(
        &json!({
            "message": "Pick a rollout",
            "questions": [{
                "id": "rollout",
                "kind": "single_choice",
                "title": "Which rollout?",
                "options": [{"id": "gradual", "title": "Gradual"}]
            }],
            "seconds": 60,
        }),
        "mosaico.channel_ask",
    )
    .unwrap()
    .to_rpc_params();
    assert_eq!(params["wait_intent"], true);
    assert_eq!(params["questions"].as_array().unwrap().len(), 1);

    let err = client_ops::AskCommand::from_json(
        &json!({
            "message": "Pick a rollout",
            "questions": [],
        }),
        "mosaico.channel_ask",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("at least one question"));
}

#[test]
fn channel_answer_params_validates_fields() {
    let params = client_ops::AnswerCommand::from_json(
        &json!({
            "id": "abc123",
            "answers": [{"question_id": "rollout", "values": ["gradual"]}],
        }),
        "mosaico.channel_answer",
    )
    .unwrap()
    .to_rpc_params();
    assert_eq!(params["id"], "abc123");
    assert_eq!(params["answers"].as_array().unwrap().len(), 1);

    let err = client_ops::AnswerCommand::from_json(
        &json!({
            "id": "abc123",
            "answers": [{"question_id": "rollout", "values": ["gradual"]}],
            "bogus": 1,
        }),
        "mosaico.channel_answer",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("unsupported mosaico.channel_answer argument"));
}
