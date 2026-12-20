use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    AnswerBundle, AnswerContribution, AnswerContributionError, Question, QuestionAnswer,
    QuestionError, QuestionKind, QuestionOption, MAX_ANSWERS, MAX_ANSWER_VALUES, MAX_CONTENT_CHARS,
    MAX_ID_BYTES, MAX_OPTIONS, MAX_OPTION_DESC_CHARS, MAX_OPTION_TITLE_CHARS, MAX_QUESTIONS,
    MAX_QUESTION_DESC_CHARS, MAX_QUESTION_TITLE_CHARS, MAX_SHORT_TITLE_CHARS, ROOT_EVENT_ID_BYTES,
};

impl AnswerContribution {
    /// Validates and canonicalizes typed answer fields.
    pub fn new(
        root_event_id: impl Into<String>,
        content: impl Into<String>,
        answers: Vec<QuestionAnswer>,
    ) -> Result<Self, AnswerContributionError> {
        let root_event_id = root_event_id.into();
        if !is_lower_hex(&root_event_id, ROOT_EVENT_ID_BYTES) {
            return Err(AnswerContributionError::InvalidRoot);
        }
        let content = canonical_text(&content.into(), MAX_CONTENT_CHARS)
            .ok_or(AnswerContributionError::InvalidContent)?;
        let answers = canonical_answers(answers)?;
        Ok(Self {
            root_event_id,
            content,
            answers,
        })
    }
}

/// Validates and normalizes a list of questions (0..=3).
pub fn validate_questions(questions: &[Question]) -> Result<Vec<Question>, QuestionError> {
    if questions.len() > MAX_QUESTIONS {
        return Err(QuestionError::TooManyQuestions);
    }
    let mut seen_questions = BTreeSet::new();
    let mut out = Vec::with_capacity(questions.len());
    for (index, q) in questions.iter().enumerate() {
        let Some(id) = valid_identifier(&q.id) else {
            return Err(QuestionError::InvalidQuestionId { index });
        };
        if !seen_questions.insert(id.clone()) {
            return Err(QuestionError::DuplicateQuestionId { question_id: id });
        }
        let title = canonical_text(&q.title, MAX_QUESTION_TITLE_CHARS).ok_or_else(|| {
            QuestionError::InvalidTitle {
                question_id: id.clone(),
            }
        })?;
        let short_title = if q.short_title.trim().is_empty() {
            truncate_chars(&title, MAX_SHORT_TITLE_CHARS)
        } else {
            canonical_text(&q.short_title, MAX_SHORT_TITLE_CHARS).ok_or_else(|| {
                QuestionError::InvalidShortTitle {
                    question_id: id.clone(),
                }
            })?
        };
        let description = normalize_optional_description(
            q.description.as_deref(),
            MAX_QUESTION_DESC_CHARS,
            || QuestionError::InvalidDescription {
                question_id: id.clone(),
            },
        )?;
        let choices_required = matches!(
            q.kind,
            QuestionKind::SingleChoice | QuestionKind::MultipleChoice
        );
        if choices_required {
            if q.options.is_empty() || q.options.len() > MAX_OPTIONS {
                return Err(QuestionError::InvalidOptionCount { question_id: id });
            }
        } else if !q.options.is_empty() {
            return Err(QuestionError::InvalidOptionCount { question_id: id });
        }

        let mut seen_options = BTreeSet::new();
        let mut options = Vec::with_capacity(q.options.len());
        for (opt_idx, opt) in q.options.iter().enumerate() {
            let Some(opt_id) = valid_identifier(&opt.id) else {
                return Err(QuestionError::InvalidOptionId {
                    question_id: id,
                    index: opt_idx,
                });
            };
            if !seen_options.insert(opt_id.clone()) {
                return Err(QuestionError::DuplicateOptionId {
                    question_id: id,
                    option_id: opt_id,
                });
            }
            let opt_title =
                canonical_text(&opt.title, MAX_OPTION_TITLE_CHARS).ok_or_else(|| {
                    QuestionError::InvalidOptionTitle {
                        question_id: id.clone(),
                        option_id: opt_id.clone(),
                    }
                })?;
            let opt_desc = normalize_optional_description(
                opt.description.as_deref(),
                MAX_OPTION_DESC_CHARS,
                || QuestionError::InvalidOptionDescription {
                    question_id: id.clone(),
                    option_id: opt_id.clone(),
                },
            )?;
            options.push(QuestionOption {
                id: opt_id,
                title: opt_title,
                description: opt_desc,
            });
        }

        out.push(Question {
            id,
            kind: q.kind,
            short_title,
            title,
            description,
            options,
        });
    }
    Ok(out)
}

/// Returns true iff `answers` is a valid answer set for `questions`.
pub fn valid_question_answers(questions: &[Question], answers: &[QuestionAnswer]) -> bool {
    if answers.is_empty() || answers.len() > MAX_ANSWERS {
        return false;
    }
    let questions_by_id = questions
        .iter()
        .map(|question| (question.id.as_str(), question))
        .collect::<BTreeMap<_, _>>();
    let mut answered = BTreeSet::new();
    answers.iter().all(|value| {
        if !answered.insert(value.question_id.as_str()) {
            return false;
        }
        let Some(question) = questions_by_id.get(value.question_id.as_str()) else {
            return false;
        };
        if value.values.is_empty() || value.values.len() > MAX_ANSWER_VALUES {
            return false;
        }
        let selected = value.values.iter().collect::<BTreeSet<_>>();
        if selected.len() != value.values.len() {
            return false;
        }
        match question.kind {
            QuestionKind::Freeform => {
                value.values.len() == 1
                    && canonical_text(&value.values[0], MAX_CONTENT_CHARS).is_some()
            }
            QuestionKind::SingleChoice => {
                value.values.len() == 1 && option_ids(question).is_superset(&selected)
            }
            QuestionKind::MultipleChoice => option_ids(question).is_superset(&selected),
        }
    })
}

/// Returns true iff `answer` is a valid answer bundle for `questions`.
pub fn valid_answer(questions: &[Question], answer: &AnswerBundle) -> bool {
    valid_question_answers(questions, &answer.answers)
}

/// Deterministically selects the winning valid answer bundle by greatest
/// `(created_at, event_id)`.
pub fn select_answer(
    questions: &[Question],
    candidates: impl IntoIterator<Item = AnswerBundle>,
) -> Option<AnswerBundle> {
    candidates
        .into_iter()
        .filter(|answer| valid_answer(questions, answer))
        .max_by(|left, right| {
            (left.created_at, left.event_id.as_str())
                .cmp(&(right.created_at, right.event_id.as_str()))
        })
}

pub fn valid_identifier(value: &str) -> Option<String> {
    let valid = !value.is_empty()
        && value.len() <= MAX_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then(|| value.to_string())
}

pub(crate) fn canonical_text(value: &str, max_chars: usize) -> Option<String> {
    let trimmed = value.trim();
    let valid = !trimmed.is_empty()
        && trimmed.chars().count() <= max_chars
        && !trimmed
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'));
    valid.then(|| trimmed.to_string())
}

pub(crate) fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn normalize_optional_description(
    raw: Option<&str>,
    max_chars: usize,
    on_err: impl FnOnce() -> QuestionError,
) -> Result<Option<String>, QuestionError> {
    match raw {
        Some(raw) if !raw.trim().is_empty() => {
            canonical_text(raw, max_chars).map(Some).ok_or_else(on_err)
        }
        _ => Ok(None),
    }
}

fn option_ids(question: &Question) -> BTreeSet<&String> {
    question.options.iter().map(|option| &option.id).collect()
}

fn canonical_answers(
    answers: Vec<QuestionAnswer>,
) -> Result<Vec<QuestionAnswer>, AnswerContributionError> {
    if answers.is_empty() || answers.len() > MAX_ANSWERS {
        return Err(AnswerContributionError::InvalidAnswerCount);
    }
    let mut seen_questions = BTreeSet::new();
    let mut canonical = Vec::with_capacity(answers.len());
    for (index, answer) in answers.into_iter().enumerate() {
        let Some(question_id) = valid_identifier(&answer.question_id) else {
            return Err(AnswerContributionError::InvalidQuestionId { index });
        };
        if !seen_questions.insert(question_id.clone()) {
            return Err(AnswerContributionError::DuplicateQuestionId { question_id });
        }
        if answer.values.is_empty() || answer.values.len() > MAX_ANSWER_VALUES {
            return Err(AnswerContributionError::InvalidValueCount { question_id });
        }
        let mut values = Vec::with_capacity(answer.values.len());
        for (value_index, value) in answer.values.into_iter().enumerate() {
            let value = canonical_text(&value, MAX_CONTENT_CHARS).ok_or_else(|| {
                AnswerContributionError::InvalidValue {
                    question_id: question_id.clone(),
                    index: value_index,
                }
            })?;
            values.push(value);
        }
        canonical.push(QuestionAnswer {
            question_id,
            values,
        });
    }
    Ok(canonical)
}

fn is_lower_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
