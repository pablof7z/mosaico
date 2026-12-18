use super::*;
use clap::{error::ErrorKind, Parser};

mod channel_send;
mod read_search;

fn parse_err(args: &[&str]) -> clap::Error {
    match crate::cli::args::Cli::try_parse_from(args) {
        Ok(_) => panic!("expected parse failure for {args:?}"),
        Err(err) => err,
    }
}

#[test]
fn channel_list_workspace_flags_parse() {
    let one = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "list",
        "--workspace",
        "mosaico",
    ])
    .expect("channel list --workspace parses");
    match one.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::List {
                    workspace,
                    all,
                    recursive,
                },
        } => {
            assert_eq!(workspace.as_deref(), Some("mosaico"));
            assert!(!all);
            assert!(!recursive);
        }
        _ => panic!("expected channel list command"),
    }

    let all = crate::cli::args::Cli::try_parse_from(["mosaico", "channel", "list", "-a"])
        .expect("channel list -a parses");
    match all.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::List {
                    workspace,
                    all,
                    recursive,
                },
        } => {
            assert_eq!(workspace, None);
            assert!(all);
            assert!(!recursive);
        }
        _ => panic!("expected channel list command"),
    }

    let recursive =
        crate::cli::args::Cli::try_parse_from(["mosaico", "channel", "list", "--recursive"])
            .expect("channel list --recursive parses");
    match recursive.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::List {
                    workspace,
                    all,
                    recursive,
                },
        } => {
            assert_eq!(workspace, None);
            assert!(!all);
            assert!(recursive);
        }
        _ => panic!("expected channel list command"),
    }
}

#[test]
fn channel_list_rejects_conflicting_flags() {
    let conflict = parse_err(&["mosaico", "channel", "list", "--all", "--recursive"]);
    assert_eq!(conflict.kind(), ErrorKind::ArgumentConflict);
}

#[test]
fn channel_create_help_shows_about_limit() {
    let err = parse_err(&["mosaico", "channel", "create", "--help"]);
    let help = err.to_string();

    assert!(help.contains("<PATH>"));
    assert!(help.contains("Short, stable channel description (max 80 chars)"));
}

#[test]
fn channel_create_about_rejects_more_than_80_chars() {
    let too_long = "a".repeat(crate::channel_about::CHANNEL_ABOUT_MAX_CHARS + 1);
    let err = parse_err(&[
        "mosaico",
        "channel",
        "create",
        "#ops/room",
        "--about",
        &too_long,
    ]);

    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    assert!(
        err.to_string()
            .contains("--about must be 80 characters or fewer (got 81)"),
        "{err}"
    );
}

#[test]
fn channel_create_parses_hierarchical_path() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "create",
        "#workspace/epic/planning",
        "--about",
        "planning room",
        "--agent",
        "codex@laptop",
    ])
    .expect("channel create parses with positional path");

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Create {
                    path,
                    about,
                    agents,
                },
        } => {
            assert_eq!(path, "#workspace/epic/planning");
            assert_eq!(about, "planning room");
            assert_eq!(agents, vec!["codex@laptop".to_string()]);
        }
        _ => panic!("expected channel create command"),
    }
}

#[test]
fn channel_create_missing_path_is_required() {
    let err = parse_err(&["mosaico", "channel", "create", "--about", "room"]);
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    assert!(
        err.to_string().contains("<PATH>"),
        "expected missing PATH in {err}"
    );
}

#[test]
fn channel_archive_parses_channel_reference() {
    let cli = crate::cli::args::Cli::try_parse_from(["mosaico", "channel", "archive", "#ops"])
        .expect("channel archive parses");

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action: ChannelAction::Archive { channel },
        } => assert_eq!(channel, "#ops"),
        _ => panic!("expected channel archive command"),
    }
}

#[test]
fn channel_edit_about_parses() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "edit",
        "#workspace/epic/planning",
        "--about",
        "new description",
    ])
    .expect("channel edit parses");

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action: ChannelAction::Edit { channel, about },
        } => {
            assert_eq!(channel, "#workspace/epic/planning");
            assert_eq!(about, "new description");
        }
        _ => panic!("expected channel edit command"),
    }
}

#[test]
fn channel_edit_about_rejects_more_than_80_chars() {
    let too_long = "a".repeat(crate::channel_about::CHANNEL_ABOUT_MAX_CHARS + 1);
    let err = parse_err(&["mosaico", "channel", "edit", "#ops", "--about", &too_long]);

    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    assert!(
        err.to_string()
            .contains("--about must be 80 characters or fewer (got 81)"),
        "{err}"
    );
}

#[test]
fn channel_reply_parses_short_id_and_message_flag() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "reply",
        "abc123",
        "--message",
        "see [trace]",
        "--attach",
        "trace=./out/trace.bin",
    ])
    .unwrap();

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Reply {
                    id,
                    message_flag,
                    attachments,
                    ..
                },
        } => {
            assert_eq!(id, "abc123");
            assert_eq!(message_flag.as_deref(), Some("see [trace]"));
            assert_eq!(attachments.len(), 1);
            assert_eq!(attachments[0].label, "trace");
        }
        _ => panic!("expected channel reply command"),
    }
}

#[test]
fn channel_reply_rejects_removed_long_message_flag() {
    let error = parse_err(&[
        "mosaico",
        "channel",
        "reply",
        "abc123",
        "--message",
        "hello",
        "--long-message",
    ]);
    assert_eq!(error.kind(), ErrorKind::UnknownArgument);
}

#[test]
fn channel_react_parses_id_and_emoji() {
    let cli =
        crate::cli::args::Cli::try_parse_from(["mosaico", "channel", "react", "abc123", "👍"])
            .unwrap();

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action: ChannelAction::React { id, emoji },
        } => {
            assert_eq!(id, "abc123");
            assert_eq!(emoji, "👍");
        }
        _ => panic!("expected channel react command"),
    }
}

#[test]
fn channel_ask_parses_inline_title_options_and_default_wait() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "ask",
        "--title",
        "Ship tonight?",
        "--short-title",
        "Ship",
        "--option",
        "yes=Yes::Ship now",
        "--option",
        "No",
        "--channel",
        "#workspace/dev",
        "--wait",
    ])
    .unwrap();

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Ask {
                    title,
                    short_title,
                    options,
                    channel,
                    wait,
                    multiple,
                    freeform,
                    ..
                },
        } => {
            assert_eq!(title.as_deref(), Some("Ship tonight?"));
            assert_eq!(short_title.as_deref(), Some("Ship"));
            assert_eq!(options, vec!["yes=Yes::Ship now", "No"]);
            assert_eq!(channel.as_deref(), Some("#workspace/dev"));
            assert_eq!(wait, Some(300));
            assert!(!multiple);
            assert!(!freeform);
        }
        _ => panic!("expected channel ask command"),
    }
}

#[test]
fn channel_ask_parses_questions_json_and_explicit_wait() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "ask",
        "Please decide",
        "--questions-json",
        r#"[{"id":"q1","kind":"freeform","title":"Notes?"}]"#,
        "--wait",
        "45",
    ])
    .unwrap();

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Ask {
                    message,
                    questions_json,
                    wait,
                    ..
                },
        } => {
            assert_eq!(message.as_deref(), Some("Please decide"));
            assert!(questions_json.as_deref().unwrap().contains("freeform"));
            assert_eq!(wait, Some(45));
        }
        _ => panic!("expected channel ask command"),
    }
}

#[test]
fn channel_answer_parses_id_answers_and_json_flag() {
    let cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "answer",
        "abc123",
        "--answer",
        "rollout=progressive",
        "--answer",
        "targets=ios",
        "--answer",
        "targets=mac",
        "--json",
    ])
    .unwrap();

    match cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Answer {
                    id,
                    answers,
                    answers_json,
                    json,
                    ..
                },
        } => {
            assert_eq!(id, "abc123");
            assert_eq!(
                answers,
                vec!["rollout=progressive", "targets=ios", "targets=mac"]
            );
            assert!(answers_json.is_none());
            assert!(json);
        }
        _ => panic!("expected channel answer command"),
    }

    let json_cli = crate::cli::args::Cli::try_parse_from([
        "mosaico",
        "channel",
        "answer",
        "abc123",
        "--answers-json",
        r#"[{"question_id":"rollout","values":["progressive"]}]"#,
    ])
    .unwrap();
    match json_cli.cmd.expect("expected channel command") {
        crate::cli::args::Cmd::Channel {
            action:
                ChannelAction::Answer {
                    id,
                    answers,
                    answers_json,
                    ..
                },
        } => {
            assert_eq!(id, "abc123");
            assert!(answers.is_empty());
            assert!(answers_json.as_deref().unwrap().contains("progressive"));
        }
        _ => panic!("expected channel answer command"),
    }
}
