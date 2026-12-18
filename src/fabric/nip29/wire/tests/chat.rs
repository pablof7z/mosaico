use super::*;

fn digest() -> String {
    "aa".repeat(32)
}

fn decode_attachment_tags(tags: &[(&str, &str)]) -> ChatMessage {
    let keys = Keys::generate();
    let mut wire_tags = vec![Tag::parse(["h", "mychannel"]).unwrap()];
    wire_tags.extend(
        tags.iter()
            .map(|(url, label)| Tag::parse(["attachment", url, label, &digest()]).unwrap()),
    );
    let signed = EventBuilder::new(kind(KIND_CHAT), "still ordinary chat")
        .tags(wire_tags)
        .finalize(&keys)
        .unwrap();
    match Nip29WireCodec.decode_event(&signed) {
        Some(DomainEvent::ChatMessage(chat)) => chat,
        other => panic!("malformed attachments dropped the whole chat: {other:?}"),
    }
}

#[test]
fn encodes_repeated_pubkey_mentions() {
    let keys = Keys::generate();
    let first_pk = "dd".repeat(32);
    let second_pk = "ee".repeat(32);
    let event = DomainEvent::ChatMessage(ChatMessage::plain(
        agent(&keys, "codex"),
        "mychannel",
        "status: tests are green",
        vec![first_pk.clone(), second_pk.clone()],
        vec![crate::domain::ChatAttachment {
            url: "https://blossom.example/diagram.png".into(),
            label: "1/diagram.png".into(),
            sha256: digest(),
        }],
    ));
    let codec = Nip29WireCodec;
    let signed = super::signed_as_published(&event, &keys);

    assert_eq!(signed.kind.as_u16(), KIND_CHAT);
    assert!(has_tag(&signed, "h", "mychannel"));
    assert!(has_tag(&signed, "p", &first_pk));
    assert!(has_tag(&signed, "p", &second_pk));
    assert!(signed.tags.iter().any(|tag| {
        tag.as_slice()
            == [
                "attachment",
                "https://blossom.example/diagram.png",
                "1/diagram.png",
                &digest(),
            ]
    }));
    match codec.decode_event(&signed) {
        Some(DomainEvent::ChatMessage(chat)) => {
            assert_eq!(chat.channel, "mychannel");
            assert_eq!(chat.body(), "status: tests are green");
            assert_eq!(chat.mentioned_pubkeys, vec![first_pk, second_pk]);
            assert_eq!(chat.attachments.len(), 1);
            assert_eq!(chat.attachments[0].label, "1/diagram.png");
        }
        other => panic!("expected ChatMessage, got {other:?}"),
    }
}

#[test]
fn decode_ignores_parent_and_absolute_attachment_labels() {
    let chat = decode_attachment_tags(&[
        ("https://blossom.example/parent", "../secret.txt"),
        ("https://blossom.example/absolute", "/tmp/secret.txt"),
        ("https://blossom.example/good", "evidence/good.txt"),
    ]);

    assert_eq!(chat.body(), "still ordinary chat");
    assert_eq!(
        chat.attachments,
        vec![crate::domain::ChatAttachment {
            url: "https://blossom.example/good".into(),
            label: "evidence/good.txt".into(),
            sha256: digest(),
        }]
    );
}

#[test]
fn decode_keeps_the_first_duplicate_attachment_label() {
    let chat = decode_attachment_tags(&[
        ("https://blossom.example/first", "result.txt"),
        ("https://blossom.example/second", "result.txt"),
    ]);

    assert_eq!(chat.attachments.len(), 1);
    assert_eq!(chat.attachments[0].url, "https://blossom.example/first");
}

#[test]
fn decode_drops_attachment_labels_that_overlap_paths() {
    let parent_first = decode_attachment_tags(&[
        ("https://blossom.example/parent", "output"),
        ("https://blossom.example/child", "output/log.txt"),
    ]);
    let child_first = decode_attachment_tags(&[
        ("https://blossom.example/child", "output/log.txt"),
        ("https://blossom.example/parent", "output"),
    ]);

    assert_eq!(parent_first.attachments.len(), 1);
    assert_eq!(parent_first.attachments[0].label, "output");
    assert_eq!(child_first.attachments.len(), 1);
    assert_eq!(child_first.attachments[0].label, "output/log.txt");
}

#[test]
fn decode_ignores_non_http_attachment_urls() {
    let chat = decode_attachment_tags(&[
        ("file:///tmp/secret", "secret.txt"),
        ("ftp://files.example/result", "result.txt"),
        ("https://blossom.example/good", "good.txt"),
    ]);

    assert_eq!(chat.attachments.len(), 1);
    assert_eq!(chat.attachments[0].label, "good.txt");
}

#[test]
fn decode_ignores_incomplete_and_overlong_attachment_tags() {
    let keys = Keys::generate();
    let signed = EventBuilder::new(kind(KIND_CHAT), "still ordinary chat")
        .tags([
            Tag::parse(["h", "mychannel"]).unwrap(),
            Tag::parse(["attachment", "https://blossom.example/missing-label"]).unwrap(),
            // Three values is now INCOMPLETE, not complete: an attachment with
            // no declared digest cannot be verified on receipt, so it is not an
            // attachment this build will accept.
            Tag::parse([
                "attachment",
                "https://blossom.example/no-digest",
                "no-digest.txt",
            ])
            .unwrap(),
            Tag::parse([
                "attachment",
                "https://blossom.example/extra",
                "extra.txt",
                &digest(),
                "unexpected",
            ])
            .unwrap(),
        ])
        .finalize(&keys)
        .unwrap();

    match Nip29WireCodec.decode_event(&signed) {
        Some(DomainEvent::ChatMessage(chat)) => {
            assert_eq!(chat.body(), "still ordinary chat");
            assert!(chat.attachments.is_empty());
        }
        other => panic!("malformed attachments dropped the whole chat: {other:?}"),
    }
}

#[test]
fn encode_rejects_invalid_domain_attachments() {
    let keys = Keys::generate();
    let event = DomainEvent::ChatMessage(ChatMessage::plain(
        agent(&keys, "codex"),
        "mychannel",
        "chat survives only after fixing metadata",
        Vec::new(),
        vec![crate::domain::ChatAttachment {
            url: "file:///tmp/secret".into(),
            label: "../secret".into(),
            sha256: digest(),
        }],
    ));

    assert!(Nip29WireCodec.encode_event(&event).is_err());
}

#[test]
fn questions_roundtrip_and_malformed_questions_fail_closed() {
    let keys = Keys::generate();
    let question = nip29_questions::Question {
        id: "rollout".into(),
        kind: nip29_questions::QuestionKind::SingleChoice,
        short_title: "Rollout".into(),
        title: "Which rollout should we use?".into(),
        description: Some("Choose exposure level.".into()),
        options: vec![
            nip29_questions::QuestionOption {
                id: "progressive".into(),
                title: "Progressive".into(),
                description: Some("Start small.".into()),
            },
            nip29_questions::QuestionOption {
                id: "all".into(),
                title: "All at once".into(),
                description: None,
            },
        ],
    };
    let event = DomainEvent::ChatMessage(ChatMessage {
        from: agent(&keys, "codex"),
        channel: "mychannel".into(),
        payload: crate::domain::ChatPayload::Questions {
            body: "Need a call on rollout".into(),
            questions: vec![question.clone()],
        },
        mentioned_pubkeys: Vec::new(),
        attachments: Vec::new(),
    });
    let signed = super::signed_as_published(&event, &keys);
    assert!(signed
        .tags
        .iter()
        .all(|t| t.as_slice().first().map(String::as_str) != Some("tts29")));
    match Nip29WireCodec.decode_event(&signed) {
        Some(DomainEvent::ChatMessage(chat)) => {
            assert_eq!(chat.body(), "Need a call on rollout");
            assert_eq!(
                chat.payload,
                crate::domain::ChatPayload::Questions {
                    body: "Need a call on rollout".into(),
                    questions: vec![question],
                }
            );
        }
        other => panic!("expected Questions ChatMessage, got {other:?}"),
    }

    // Malformed question tags (orphan option) must fail closed at decode boundary.
    let bad = EventBuilder::new(kind(KIND_CHAT), "bad")
        .tags([
            Tag::parse(["h", "mychannel"]).unwrap(),
            Tag::parse(["option", "ghost", "yes", "Yes"]).unwrap(),
        ])
        .finalize(&keys)
        .unwrap();
    assert!(Nip29WireCodec.decode_event(&bad).is_none());
}

#[test]
fn answer_roundtrip_and_malformed_answers_fail_closed() {
    let keys = Keys::generate();
    let root = "a".repeat(64);
    let contribution = nip29_questions::AnswerContribution::new(
        root.clone(),
        "Rollout: Progressive",
        vec![nip29_questions::QuestionAnswer {
            question_id: "rollout".into(),
            values: vec!["progressive".into()],
        }],
    )
    .unwrap();
    let event = DomainEvent::ChatMessage(ChatMessage {
        from: agent(&keys, "pablo"),
        channel: "mychannel".into(),
        payload: crate::domain::ChatPayload::Answer(contribution.clone()),
        mentioned_pubkeys: vec!["b".repeat(64)],
        attachments: Vec::new(),
    });
    let signed = super::signed_as_published(&event, &keys);
    assert!(signed
        .tags
        .iter()
        .any(|t| t.as_slice() == ["e", &root, "", "root"]));
    assert!(signed
        .tags
        .iter()
        .any(|t| t.as_slice() == ["answer", "rollout", "progressive"]));
    assert!(signed
        .tags
        .iter()
        .all(|t| t.as_slice().first().map(String::as_str) != Some("tts29")));
    match Nip29WireCodec.decode_event(&signed) {
        Some(DomainEvent::ChatMessage(chat)) => {
            assert_eq!(chat.body(), "Rollout: Progressive");
            assert_eq!(
                chat.payload,
                crate::domain::ChatPayload::Answer(contribution)
            );
        }
        other => panic!("expected Answer ChatMessage, got {other:?}"),
    }

    // Malformed answer (missing "root" marker on `e` tag) must fail closed.
    let bad = EventBuilder::new(kind(KIND_CHAT), "Rollout: Progressive")
        .tags([
            Tag::parse(["h", "mychannel"]).unwrap(),
            Tag::parse(["e", &root]).unwrap(),
            Tag::parse(["answer", "rollout", "progressive"]).unwrap(),
        ])
        .finalize(&keys)
        .unwrap();
    assert!(Nip29WireCodec.decode_event(&bad).is_none());
}
