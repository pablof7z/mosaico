use super::*;
use crate::channel_render::render_channel_read_row;
use crate::console_style::NameColors;

#[test]
fn command_line_message_arguments_expand_literal_newlines() {
    let message =
        resolve_send_message_body(Some(r"First paragraph.\n\nSecond paragraph.".into())).unwrap();

    assert_eq!(message, "First paragraph.\n\nSecond paragraph.");
}

#[test]
fn command_line_message_arguments_preserve_other_backslash_sequences() {
    let message = resolve_send_message_body(Some(r"Run cargo\test from C:\repo.".into())).unwrap();

    assert_eq!(message, r"Run cargo\test from C:\repo.");
}

#[test]
fn channel_read_row_prints_truncation_recovery_command() {
    let item = serde_json::json!({
        "id": "event-123",
        "from_pubkey": "pubkey-1",
        "from_slug": "writer",
        "host": "laptop",
        "body": "word0 word1...",
        "truncated": true,
        "created_at": 1_000,
    });
    let text = render_channel_read_row(&item, NameColors::Plain);
    assert!(text.contains("<writer@laptop> word0 word1..."));
    assert!(text.contains("mosaico channel read --id event-123"));
}

#[test]
fn channel_read_row_renders_hostless_sender_bare_not_with_question_mark() {
    let item = serde_json::json!({
        "id": "event-124",
        "from_pubkey": "pubkey-2",
        "from_slug": "Pablo",
        "host": "",
        "body": "hi",
        "truncated": false,
        "created_at": 1_000,
    });
    let text = render_channel_read_row(&item, NameColors::Plain);
    assert!(text.starts_with("<@Pablo> hi"), "got: {text}");
    assert!(!text.contains('?'), "got: {text}");
}

#[test]
fn channel_read_row_renders_local_attachment_directory() {
    let item = serde_json::json!({
        "id": "event-files",
        "from_pubkey": "pubkey-3",
        "from_slug": "writer",
        "host": "laptop",
        "body": "the files are ready",
        "attachment_dir": "/home/alice/.mosaico/tmp/attachments/abcdef",
        "created_at": 1_000,
    });

    let text = render_channel_read_row(&item, NameColors::Plain);
    assert!(text.contains("\n[attachments: /home/alice/.mosaico/tmp/attachments/abcdef]"));
}

#[test]
fn channel_read_colors_the_sender_name_independent_of_host() {
    for host in ["one", "two"] {
        let item = serde_json::json!({
            "from_ref": format!("codex@{host}"),
            "from_slug": "codex",
            "host": host,
            "body": "hi",
        });
        let text = render_channel_read_row(&item, NameColors::Truecolor);
        let expected = format!("\u{1b}[38;2;40;189;130m<codex@{host}>\u{1b}[0m hi");
        assert!(text.starts_with(&expected), "{text:?}");
    }
}
