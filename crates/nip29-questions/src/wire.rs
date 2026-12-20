use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    AnswerContribution, AnswerContributionError, Question, QuestionAnswer, QuestionError,
    QuestionKind, QuestionOption, MAX_ANSWERS, MAX_OPTIONS, MAX_OPTION_DESC_CHARS,
    MAX_OPTION_TITLE_CHARS, MAX_QUESTIONS, MAX_QUESTION_DESC_CHARS, MAX_QUESTION_TITLE_CHARS,
    MAX_SHORT_TITLE_CHARS,
};
use crate::validate::{canonical_text, truncate_chars, valid_identifier, validate_questions};

impl AnswerContribution {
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

/// True if `rows` contains any `answer` tag row.
pub fn has_answer_rows(rows: &[Vec<String>]) -> bool {
    rows.iter()
        .any(|row| row.first().map(String::as_str) == Some("answer"))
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
