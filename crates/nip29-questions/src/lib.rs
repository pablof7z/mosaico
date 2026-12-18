//! Product-agnostic NIP-29 structured questions and answers contract.
//!
//! Pure, engine-free tag encoding/decoding, validation, deterministic winner
//! selection, and human-readable summary formatting. Operates strictly on
//! `&[Vec<String>]` tag rows with zero Nostr-library dependencies and zero
//! product-specific markers.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub const MAX_QUESTIONS: usize = 3;
pub const MAX_OPTIONS: usize = 8;
pub const MAX_ANSWERS: usize = 3;
pub const MAX_ANSWER_VALUES: usize = 8;
pub const MAX_ID_BYTES: usize = 64;
pub const MAX_SHORT_TITLE_CHARS: usize = 40;
pub const MAX_QUESTION_TITLE_CHARS: usize = 240;
pub const MAX_QUESTION_DESC_CHARS: usize = 500;
pub const MAX_OPTION_TITLE_CHARS: usize = 120;
pub const MAX_OPTION_DESC_CHARS: usize = 300;
pub const MAX_CONTENT_CHARS: usize = 4_000;
pub const ROOT_EVENT_ID_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    SingleChoice,
    MultipleChoice,
    Freeform,
}

impl QuestionKind {
    pub fn wire_tag(self) -> &'static str {
        match self {
            Self::SingleChoice => "single",
            Self::MultipleChoice => "multiple",
            Self::Freeform => "freeform",
        }
    }

    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw {
            "single" => Some(Self::SingleChoice),
            "multiple" => Some(Self::MultipleChoice),
            "freeform" => Some(Self::Freeform),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct QuestionOption {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Question {
    pub id: String,
    pub kind: QuestionKind,
    #[serde(default)]
    pub short_title: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct QuestionAnswer {
    pub question_id: String,
    pub values: Vec<String>,
}

/// Resolved winning answer bundle projected onto a question-bearing event.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct AnswerBundle {
    pub event_id: String,
    pub author: String,
    pub created_at: u64,
    pub answers: Vec<QuestionAnswer>,
}

/// Validated outbound or parsed single-event answer contribution (no author/timestamp).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnswerContribution {
    root_event_id: String,
    content: String,
    answers: Vec<QuestionAnswer>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuestionError {
    TooManyQuestions,
    InvalidQuestionId {
        index: usize,
    },
    DuplicateQuestionId {
        question_id: String,
    },
    InvalidTitle {
        question_id: String,
    },
    InvalidShortTitle {
        question_id: String,
    },
    InvalidDescription {
        question_id: String,
    },
    InvalidOptionCount {
        question_id: String,
    },
    InvalidOptionId {
        question_id: String,
        index: usize,
    },
    DuplicateOptionId {
        question_id: String,
        option_id: String,
    },
    InvalidOptionTitle {
        question_id: String,
        option_id: String,
    },
    InvalidOptionDescription {
        question_id: String,
        option_id: String,
    },
}

impl std::fmt::Display for QuestionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyQuestions => write!(f, "at most {MAX_QUESTIONS} questions are allowed"),
            Self::InvalidQuestionId { index } => write!(f, "question {index} has an invalid id"),
            Self::DuplicateQuestionId { question_id } => {
                write!(f, "duplicate question id '{question_id}'")
            }
            Self::InvalidTitle { question_id } => {
                write!(f, "question '{question_id}' has an invalid title")
            }
            Self::InvalidShortTitle { question_id } => {
                write!(f, "question '{question_id}' has an invalid short_title")
            }
            Self::InvalidDescription { question_id } => {
                write!(f, "question '{question_id}' has an invalid description")
            }
            Self::InvalidOptionCount { question_id } => {
                write!(
                    f,
                    "question '{question_id}' has an invalid number of options"
                )
            }
            Self::InvalidOptionId { question_id, index } => {
                write!(
                    f,
                    "question '{question_id}' option {index} has an invalid id"
                )
            }
            Self::DuplicateOptionId {
                question_id,
                option_id,
            } => write!(
                f,
                "question '{question_id}' has duplicate option id '{option_id}'"
            ),
            Self::InvalidOptionTitle {
                question_id,
                option_id,
            } => write!(
                f,
                "question '{question_id}' option '{option_id}' has an invalid title"
            ),
            Self::InvalidOptionDescription {
                question_id,
                option_id,
            } => write!(
                f,
                "question '{question_id}' option '{option_id}' has an invalid description"
            ),
        }
    }
}

impl std::error::Error for QuestionError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AnswerContributionError {
    InvalidRoot,
    InvalidContent,
    InvalidAnswerCount,
    InvalidQuestionId { index: usize },
    DuplicateQuestionId { question_id: String },
    InvalidValueCount { question_id: String },
    InvalidValue { question_id: String, index: usize },
}

impl std::fmt::Display for AnswerContributionError {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRoot => output.write_str("the answer root reference is invalid"),
            Self::InvalidContent => output.write_str("the answer content is invalid"),
            Self::InvalidAnswerCount => output.write_str("the answer count is invalid"),
            Self::InvalidQuestionId { index } => {
                write!(output, "answer {index} has an invalid question id")
            }
            Self::DuplicateQuestionId { question_id } => {
                write!(
                    output,
                    "question '{question_id}' is answered more than once"
                )
            }
            Self::InvalidValueCount { question_id } => {
                write!(
                    output,
                    "question '{question_id}' has an invalid value count"
                )
            }
            Self::InvalidValue { question_id, index } => {
                write!(
                    output,
                    "question '{question_id}' answer value {index} is invalid"
                )
            }
        }
    }
}

impl std::error::Error for AnswerContributionError {}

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

    /// Validates answer rows while ignoring engine-owned rows such as `h` or `p`.
    pub fn from_rows(
        content: impl Into<String>,
        rows: &[Vec<String>],
    ) -> Result<Self, AnswerContributionError> {
        let roots = named_rows(rows, "e");
        let [root] = roots.as_slice() else {
            return Err(AnswerContributionError::InvalidRoot);
        };
        if root.len() != 4 || !root[2].is_empty() || root[3] != "root" {
            return Err(AnswerContributionError::InvalidRoot);
        }
        let answer_rows = named_rows(rows, "answer");
        if answer_rows.is_empty() || answer_rows.len() > MAX_ANSWERS {
            return Err(AnswerContributionError::InvalidAnswerCount);
        }
        let answers = answer_rows
            .iter()
            .map(|row| QuestionAnswer {
                question_id: row.get(1).cloned().unwrap_or_default(),
                values: row.get(2..).unwrap_or_default().to_vec(),
            })
            .collect();
        Self::new(root[1].clone(), content, answers)
    }

    pub fn root_event_id(&self) -> &str {
        &self.root_event_id
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn answers(&self) -> &[QuestionAnswer] {
        &self.answers
    }

    /// Renders canonical tag rows for a NIP-29 `kind:9` answer event (excluding `h` / `p`).
    pub fn ordered_rows(&self) -> Vec<Vec<String>> {
        let mut rows = vec![vec![
            "e".to_string(),
            self.root_event_id.clone(),
            String::new(),
            "root".to_string(),
        ]];
        rows.extend(self.answers.iter().map(|answer| {
            let mut row = vec!["answer".to_string(), answer.question_id.clone()];
            row.extend(answer.values.clone());
            row
        }));
        rows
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
        let description = match q.description.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                Some(canonical_text(raw, MAX_QUESTION_DESC_CHARS).ok_or_else(|| {
                    QuestionError::InvalidDescription {
                        question_id: id.clone(),
                    }
                })?)
            }
            _ => None,
        };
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
            let opt_desc = match opt.description.as_deref() {
                Some(raw) if !raw.trim().is_empty() => {
                    Some(canonical_text(raw, MAX_OPTION_DESC_CHARS).ok_or_else(|| {
                        QuestionError::InvalidOptionDescription {
                            question_id: id.clone(),
                            option_id: opt_id.clone(),
                        }
                    })?)
                }
                _ => None,
            };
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

/// Encodes validated questions into canonical NIP-29 tag rows.
pub fn encode_questions(questions: &[Question]) -> Result<Vec<Vec<String>>, QuestionError> {
    let normalized = validate_questions(questions)?;
    let mut rows = Vec::new();
    for question in &normalized {
        rows.push(vec![
            "question".to_string(),
            question.id.clone(),
            question.kind.wire_tag().to_string(),
            question.title.clone(),
        ]);
        rows.push(vec![
            "label".to_string(),
            question.id.clone(),
            question.short_title.clone(),
        ]);
        if let Some(description) = &question.description {
            rows.push(vec![
                "description".to_string(),
                question.id.clone(),
                description.clone(),
            ]);
        }
        for option in &question.options {
            let mut row = vec![
                "option".to_string(),
                question.id.clone(),
                option.id.clone(),
                option.title.clone(),
            ];
            if let Some(description) = &option.description {
                row.push(description.clone());
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Parses question tag rows from any NIP-29 event. Fails closed (`None`) on
/// malformed, duplicate, or orphan question/label/description/option rows.
/// Returns `Some(vec![])` when no question-related rows are present.
pub fn parse_questions(rows: &[Vec<String>]) -> Option<Vec<Question>> {
    let question_rows = named_rows(rows, "question");
    if question_rows.len() > MAX_QUESTIONS {
        return None;
    }
    let labels = keyed_text(rows, "label", MAX_SHORT_TITLE_CHARS)?;
    let descriptions = keyed_text(rows, "description", MAX_QUESTION_DESC_CHARS)?;
    let mut options = keyed_options(rows)?;
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for value in question_rows {
        if value.len() != 4 || !seen.insert(value[1].clone()) {
            return None;
        }
        let id = valid_identifier(&value[1])?;
        let kind = QuestionKind::parse_wire(&value[2])?;
        let title = canonical_text(&value[3], MAX_QUESTION_TITLE_CHARS)?;
        let question_options = options.remove(&id).unwrap_or_default();
        let choices_required = matches!(
            kind,
            QuestionKind::SingleChoice | QuestionKind::MultipleChoice
        );
        if choices_required == question_options.is_empty() {
            return None;
        }
        result.push(Question {
            short_title: labels
                .get(&id)
                .cloned()
                .unwrap_or_else(|| truncate_chars(&title, MAX_SHORT_TITLE_CHARS)),
            description: descriptions.get(&id).cloned(),
            id,
            kind,
            title,
            options: question_options,
        });
    }
    if labels.keys().any(|id| !seen.contains(id))
        || descriptions.keys().any(|id| !seen.contains(id))
        || !options.is_empty()
    {
        return None;
    }
    Some(result)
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

/// Formats a human-readable summary of `answers` against `questions`, suitable
/// for the `content` field of a NIP-29 `kind:9` answer event.
pub fn format_answer_content(questions: &[Question], answers: &[QuestionAnswer]) -> String {
    let by_id = questions
        .iter()
        .map(|q| (q.id.as_str(), q))
        .collect::<BTreeMap<_, _>>();
    let mut lines = Vec::new();
    for answer in answers {
        let Some(question) = by_id.get(answer.question_id.as_str()) else {
            continue;
        };
        let label = if question.short_title.trim().is_empty() {
            question.title.as_str()
        } else {
            question.short_title.as_str()
        };
        let rendered_values: Vec<&str> = match question.kind {
            QuestionKind::Freeform => answer.values.iter().map(String::as_str).collect(),
            QuestionKind::SingleChoice | QuestionKind::MultipleChoice => answer
                .values
                .iter()
                .map(|val| {
                    question
                        .options
                        .iter()
                        .find(|opt| opt.id == *val)
                        .map(|opt| opt.title.as_str())
                        .unwrap_or(val.as_str())
                })
                .collect(),
        };
        lines.push(format!("{label}: {}", rendered_values.join(", ")));
    }
    let joined = lines.join("\n");
    truncate_chars(&joined, MAX_CONTENT_CHARS)
}

/// True if `rows` contains any `answer` tag row.
pub fn has_answer_rows(rows: &[Vec<String>]) -> bool {
    rows.iter()
        .any(|row| row.first().map(String::as_str) == Some("answer"))
}

pub fn valid_identifier(value: &str) -> Option<String> {
    let valid = !value.is_empty()
        && value.len() <= MAX_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then(|| value.to_string())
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

fn named_rows<'a>(rows: &'a [Vec<String>], name: &str) -> Vec<&'a [String]> {
    rows.iter()
        .filter(|row| row.first().map(String::as_str) == Some(name))
        .map(Vec::as_slice)
        .collect()
}

fn keyed_text(rows: &[Vec<String>], name: &str, max: usize) -> Option<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for value in named_rows(rows, name) {
        if value.len() != 3 {
            return None;
        }
        let id = valid_identifier(&value[1])?;
        if result.insert(id, canonical_text(&value[2], max)?).is_some() {
            return None;
        }
    }
    Some(result)
}

fn keyed_options(rows: &[Vec<String>]) -> Option<BTreeMap<String, Vec<QuestionOption>>> {
    let mut result: BTreeMap<String, Vec<QuestionOption>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for value in named_rows(rows, "option") {
        if !matches!(value.len(), 4 | 5) {
            return None;
        }
        let question_id = valid_identifier(&value[1])?;
        let id = valid_identifier(&value[2])?;
        if !seen.insert((question_id.clone(), id.clone())) {
            return None;
        }
        let values = result.entry(question_id).or_default();
        if values.len() == MAX_OPTIONS {
            return None;
        }
        let description = match value.get(4) {
            Some(description) if !description.is_empty() => {
                Some(canonical_text(description, MAX_OPTION_DESC_CHARS)?)
            }
            _ => None,
        };
        values.push(QuestionOption {
            id,
            title: canonical_text(&value[3], MAX_OPTION_TITLE_CHARS)?,
            description,
        });
    }
    Some(result)
}

fn canonical_text(value: &str, max_chars: usize) -> Option<String> {
    let trimmed = value.trim();
    let valid = !trimmed.is_empty()
        && trimmed.chars().count() <= max_chars
        && !trimmed
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'));
    valid.then(|| trimmed.to_string())
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn is_lower_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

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
                values: vec!["bogus".into()],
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
