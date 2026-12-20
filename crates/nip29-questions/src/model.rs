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
    pub(crate) root_event_id: String,
    pub(crate) content: String,
    pub(crate) answers: Vec<QuestionAnswer>,
}

impl AnswerContribution {
    pub fn root_event_id(&self) -> &str {
        &self.root_event_id
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn answers(&self) -> &[QuestionAnswer] {
        &self.answers
    }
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
