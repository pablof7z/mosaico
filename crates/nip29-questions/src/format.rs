use std::collections::BTreeMap;

use crate::model::{Question, QuestionAnswer, QuestionKind, MAX_CONTENT_CHARS};
use crate::validate::truncate_chars;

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
