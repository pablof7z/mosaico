//! Product-agnostic NIP-29 structured questions and answers contract.
//!
//! Pure, engine-free tag encoding/decoding, validation, deterministic winner
//! selection, and human-readable summary formatting. Operates strictly on
//! `&[Vec<String>]` tag rows with zero Nostr-library dependencies and zero
//! product-specific markers.

mod format;
mod model;
mod validate;
mod wire;

pub use format::format_answer_content;
pub use model::{
    AnswerBundle, AnswerContribution, AnswerContributionError, Question, QuestionAnswer,
    QuestionError, QuestionKind, QuestionOption, MAX_ANSWERS, MAX_ANSWER_VALUES, MAX_CONTENT_CHARS,
    MAX_ID_BYTES, MAX_OPTIONS, MAX_OPTION_DESC_CHARS, MAX_OPTION_TITLE_CHARS, MAX_QUESTIONS,
    MAX_QUESTION_DESC_CHARS, MAX_QUESTION_TITLE_CHARS, MAX_SHORT_TITLE_CHARS, ROOT_EVENT_ID_BYTES,
};
pub use validate::{
    select_answer, valid_answer, valid_identifier, valid_question_answers, validate_questions,
};
pub use wire::{encode_questions, has_answer_rows, parse_questions};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_question() -> Question {
        Question {
            id: "rollout".into(),
            kind: QuestionKind::SingleChoice,
            short_title: "Rollout".into(),
            title: "Which rollout should we use?".into(),
            description: Some("Choose exposure level.".into()),
            options: vec![
                QuestionOption {
                    id: "progressive".into(),
                    title: "Progressive".into(),
                    description: Some("Start with a small cohort.".into()),
                },
                QuestionOption {
                    id: "all_at_once".into(),
                    title: "All at once".into(),
                    description: None,
                },
            ],
        }
    }

    #[test]
    fn question_encode_parse_roundtrip() {
        let q = sample_question();
        let rows = encode_questions(std::slice::from_ref(&q)).unwrap();
        let parsed = parse_questions(&rows).unwrap();
        assert_eq!(parsed, vec![q]);
    }

    #[test]
    fn orphan_option_fails_closed() {
        let rows = vec![vec![
            "option".into(),
            "ghost".into(),
            "yes".into(),
            "Yes".into(),
        ]];
        assert!(parse_questions(&rows).is_none());
    }

    #[test]
    fn omitted_label_on_long_title_truncates_short_title_and_validates() {
        let long_title =
            "Should we roll out the structured questions feature to every client tonight?";
        assert!(long_title.chars().count() > MAX_SHORT_TITLE_CHARS);
        let rows = vec![vec![
            "question".into(),
            "q1".into(),
            "freeform".into(),
            long_title.into(),
        ]];
        let parsed = parse_questions(&rows).expect("question should parse");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].short_title.chars().count(), MAX_SHORT_TITLE_CHARS);
        assert!(validate_questions(&parsed).is_ok());
    }

    #[test]
    fn answer_contribution_roundtrip_without_product_marker() {
        let root = "a".repeat(64);
        let contribution = AnswerContribution::new(
            root.clone(),
            "Rollout: Progressive",
            vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["progressive".into()],
            }],
        )
        .unwrap();

        let mut rows = vec![vec!["h".into(), "household".into()]];
        rows.extend(contribution.ordered_rows());
        rows.push(vec!["p".into(), "b".repeat(64)]);

        assert!(rows
            .iter()
            .all(|r| r.first().map(String::as_str) != Some("tts29")));
        let parsed = AnswerContribution::from_rows(contribution.content(), &rows).unwrap();
        assert_eq!(parsed, contribution);
    }

    #[test]
    fn answer_contribution_rejects_short_or_unmarked_e_tag() {
        let root = "a".repeat(64);
        let bad_rows = vec![
            vec!["e".into(), root],
            vec!["answer".into(), "rollout".into(), "progressive".into()],
        ];
        assert_eq!(
            AnswerContribution::from_rows("Rollout: Progressive", &bad_rows),
            Err(AnswerContributionError::InvalidRoot)
        );
    }

    #[test]
    fn select_answer_ignores_invalid_and_uses_deterministic_tiebreak() {
        let questions = vec![sample_question()];
        let invalid = AnswerBundle {
            event_id: "f".repeat(64),
            author: "1".repeat(64),
            created_at: 30,
            answers: vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["progressive".into(), "all_at_once".into()],
            }],
        };
        let older = AnswerBundle {
            event_id: "a".repeat(64),
            author: "1".repeat(64),
            created_at: 20,
            answers: vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["progressive".into()],
            }],
        };
        let winner = AnswerBundle {
            event_id: "b".repeat(64),
            author: "1".repeat(64),
            created_at: 20,
            answers: vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["all_at_once".into()],
            }],
        };
        let selected = select_answer(&questions, [invalid, older, winner.clone()]).unwrap();
        assert_eq!(selected, winner);
    }

    #[test]
    fn choice_questions_accept_custom_and_edited_text_answers() {
        let single = sample_question();
        let custom_single = AnswerBundle {
            event_id: "c".repeat(64),
            author: "1".repeat(64),
            created_at: 40,
            answers: vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["Progressive, but start with internal team first".into()],
            }],
        };
        assert!(valid_answer(&[single], &custom_single));

        let multi = Question {
            kind: QuestionKind::MultipleChoice,
            ..sample_question()
        };
        let mixed_multi = AnswerBundle {
            event_id: "d".repeat(64),
            author: "1".repeat(64),
            created_at: 41,
            answers: vec![QuestionAnswer {
                question_id: "rollout".into(),
                values: vec!["progressive".into(), "Also notify ops".into()],
            }],
        };
        assert!(valid_answer(&[multi], &mixed_multi));
    }

    #[test]
    fn format_answer_content_renders_human_titles() {
        let questions = vec![sample_question()];
        let answers = vec![QuestionAnswer {
            question_id: "rollout".into(),
            values: vec!["progressive".into()],
        }];
        assert_eq!(
            format_answer_content(&questions, &answers),
            "Rollout: Progressive"
        );
    }
}
