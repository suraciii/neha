//! Question event data: the content a Question asks, the answer it takes, and
//! the three events that record it.

use std::collections::HashSet;

use ts_rs::TS;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::Id;
use crate::record::EventDataError;
use crate::time::Timestamp;

/// The longest text a Question or field label or answer may carry.
const MAX_FIELD_ID_CHARS: usize = 32;
/// The fewest and most fixed options one choice carries.
const MIN_OPTIONS: usize = 2;
/// The most fixed options one choice carries.
const MAX_OPTIONS: usize = 6;
/// The longest one option may be.
const MAX_OPTION_CHARS: usize = 80;
/// The fewest and most fields one short form asks.
const MIN_FIELDS: usize = 2;
/// The most fields one short form asks.
const MAX_FIELDS: usize = 4;
/// The longest one field's label may be.
const MAX_FIELD_LABEL_CHARS: usize = 80;
/// The longest one field's placeholder may be.
const MAX_PLACEHOLDER_CHARS: usize = 80;
/// The longest one boolean field's label may be.
const MAX_BOOLEAN_LABEL_CHARS: usize = 40;
/// The longest text answer one field may carry.
const MAX_ANSWER_TEXT_CHARS: usize = 4000;

/// The content one `ask_user` call asks the acting User.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct QuestionInput {
    /// The Question the User reads; a form's heading when it asks fields.
    pub text: String,
    /// The choices the User may pick, when the Question offers any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// Whether a single-Question answer may pick several of its options.
    ///
    /// `Some(true)` requires `options`; a short form cannot be multi-select
    /// as a whole because its `multi_choice` fields carry that themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi: Option<bool>,
    /// The 2 to 4 fields of a short form, when the Question asks one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<QuestionField>>,
    /// Optional detail shown with the Question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl QuestionInput {
    /// Checks the user-visible bounds of one Question.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.text.trim().is_empty() || self.text.chars().count() > 2000 {
            return Err(EventDataError::Data(
                "a Question has 1 to 2000 characters".to_owned(),
            ));
        }
        if let Some(options) = &self.options
            && !valid_options(options)
        {
            return Err(EventDataError::Data(format!(
                "a Question has {MIN_OPTIONS} to {MAX_OPTIONS} options of 1 to {MAX_OPTION_CHARS} characters each"
            )));
        }
        if self.fields.is_some() && (self.options.is_some() || self.multi.is_some()) {
            return Err(EventDataError::Data(
                "a Question uses fields or options and multi, not both".to_owned(),
            ));
        }
        if self.multi == Some(true) && self.options.is_none() {
            return Err(EventDataError::Data(
                "a multi-select Question asks 2 to 6 options".to_owned(),
            ));
        }
        if let Some(fields) = &self.fields {
            if !(MIN_FIELDS..=MAX_FIELDS).contains(&fields.len()) {
                return Err(EventDataError::Data(format!(
                    "a Question has {MIN_FIELDS} to {MAX_FIELDS} fields"
                )));
            }
            let mut seen = HashSet::with_capacity(fields.len());
            for field in fields {
                field.validate()?;
                if !seen.insert(field.id.as_str()) {
                    return Err(EventDataError::Data(
                        "a Question's fields have distinct ids".to_owned(),
                    ));
                }
            }
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|detail| detail.chars().count() > 4000)
        {
            return Err(EventDataError::Data(
                "a Question's detail has at most 4000 characters".to_owned(),
            ));
        }

        Ok(())
    }

    /// Checks one answer against the Question that asked it.
    ///
    /// This is the authoritative check every writer, replay, and command uses.
    /// A short form allows a partial answer and accepts text alone from an
    /// older client that does not send structured answers; options mode keeps
    /// the single-choice and multi-select shapes apart.
    pub fn validate_decision(&self, decision: &QuestionDecision) -> Result<(), EventDataError> {
        self.validate()?;
        decision.validate()?;
        let QuestionDecision::Answered {
            option,
            options,
            answers,
            ..
        } = decision
        else {
            return Ok(());
        };

        if let Some(fields) = &self.fields {
            if option.is_some() || options.is_some() {
                return Err(EventDataError::Data(
                    "a Question answered as a form carries answers, not an option".to_owned(),
                ));
            }
            let Some(answers) = answers else {
                // An older client answers a form with its summary text alone.
                return Ok(());
            };
            if answers.is_empty() {
                return Err(EventDataError::Data(
                    "a Question's form answer carries at least one field".to_owned(),
                ));
            }
            let mut seen = HashSet::with_capacity(answers.len());
            for answer in answers {
                let Some(field) = fields.iter().find(|field| field.id == answer.id) else {
                    return Err(EventDataError::Data(
                        "a Question's form answer names one of its fields".to_owned(),
                    ));
                };
                if !seen.insert(answer.id.as_str()) {
                    return Err(EventDataError::Data(
                        "a Question's form answers one field once".to_owned(),
                    ));
                }
                answer.validate_for(&field.kind)?;
            }
            return Ok(());
        }

        if let Some(choices) = &self.options {
            if answers.is_some() {
                return Err(EventDataError::Data(
                    "a Question with options carries no form answers".to_owned(),
                ));
            }
            if self.multi == Some(true) {
                if option.is_some() {
                    return Err(EventDataError::Data(
                        "a multi-select Question answer names its chosen options".to_owned(),
                    ));
                }
                let Some(chosen) = options else {
                    // A note alone, or an older client's text-only answer, is valid.
                    return Ok(());
                };
                return validate_chosen(
                    chosen,
                    choices.len(),
                    "a multi-select Question answer names one or more of its options without repeats",
                );
            }
            if options.is_some() {
                return Err(EventDataError::Data(
                    "a single-choice Question answer names one option, not several".to_owned(),
                ));
            }
            if let Some(index) = option
                && *index >= choices.len()
            {
                return Err(EventDataError::Data(
                    "a Question's option answer names one of its options".to_owned(),
                ));
            }
            return Ok(());
        }

        if option.is_some() || options.is_some() || answers.is_some() {
            return Err(EventDataError::Data(
                "a Question without options or fields takes text only".to_owned(),
            ));
        }
        Ok(())
    }
}

/// One field of a short-form Question.
///
/// The JSON is flat (`id`, `label`, `kind`, and the kind's own keys) while a
/// strict whitelist refuses any key the kind does not declare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(try_from = "Value")]
pub struct QuestionField {
    /// The key an answer names, unique within the Question.
    pub id: String,
    /// The short label the User reads.
    pub label: String,
    /// What kind of answer the field takes.
    #[serde(flatten)]
    pub kind: QuestionFieldKind,
}

impl QuestionField {
    /// Checks one field's id, label, and kind bounds.
    fn validate(&self) -> Result<(), EventDataError> {
        let id_len = self.id.chars().count();
        if !(1..=MAX_FIELD_ID_CHARS).contains(&id_len)
            || !self.id.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
            })
        {
            return Err(EventDataError::Data(
                "a Question field's id is 1 to 32 lowercase letters, digits, or underscores"
                    .to_owned(),
            ));
        }
        if self.label.trim().is_empty() || self.label.chars().count() > MAX_FIELD_LABEL_CHARS {
            return Err(EventDataError::Data(format!(
                "a Question field's label has 1 to {MAX_FIELD_LABEL_CHARS} characters"
            )));
        }
        match &self.kind {
            QuestionFieldKind::Choice { options } | QuestionFieldKind::MultiChoice { options } => {
                if !valid_options(options) {
                    return Err(EventDataError::Data(format!(
                        "a Question field's options are {MIN_OPTIONS} to {MAX_OPTIONS} choices of 1 to {MAX_OPTION_CHARS} characters each"
                    )));
                }
            }
            QuestionFieldKind::Text { placeholder } => {
                if placeholder
                    .as_ref()
                    .is_some_and(|placeholder| placeholder.chars().count() > MAX_PLACEHOLDER_CHARS)
                {
                    return Err(EventDataError::Data(format!(
                        "a Question field's placeholder has at most {MAX_PLACEHOLDER_CHARS} characters"
                    )));
                }
            }
            QuestionFieldKind::Boolean {
                yes_label,
                no_label,
            } => {
                for label in [yes_label, no_label].into_iter().flatten() {
                    if label.trim().is_empty() || label.chars().count() > MAX_BOOLEAN_LABEL_CHARS {
                        return Err(EventDataError::Data(format!(
                            "a Question field's boolean labels have 1 to {MAX_BOOLEAN_LABEL_CHARS} characters"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

/// What kind of answer one short-form field takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionFieldKind {
    /// One of 2 to 6 fixed choices.
    Choice {
        /// The choices the User may pick.
        options: Vec<String>,
    },
    /// One or more of 2 to 6 fixed choices.
    MultiChoice {
        /// The choices the User may pick.
        options: Vec<String>,
    },
    /// One short text answer.
    Text {
        /// Optional hint shown inside the empty input.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
    /// A yes or no answer with optional custom labels.
    Boolean {
        /// The label of the yes choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        yes_label: Option<String>,
        /// The label of the no choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        no_label: Option<String>,
    },
}

impl TryFrom<Value> for QuestionField {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        let Value::Object(mut object) = value else {
            return Err(EventDataError::Data(
                "a Question field is a JSON object".to_owned(),
            ));
        };
        if object.keys().any(|key| {
            !matches!(
                key.as_str(),
                "id" | "label" | "kind" | "options" | "placeholder" | "yes_label" | "no_label"
            )
        }) {
            return Err(EventDataError::Data(
                "a Question field names only id, label, kind, options, placeholder, yes_label, and no_label"
                    .to_owned(),
            ));
        }
        let Some(Value::String(id)) = object.remove("id") else {
            return Err(EventDataError::Data(
                "a Question field needs a string id, label, and kind".to_owned(),
            ));
        };
        let Some(Value::String(label)) = object.remove("label") else {
            return Err(EventDataError::Data(
                "a Question field needs a string id, label, and kind".to_owned(),
            ));
        };
        let Some(Value::String(kind)) = object.remove("kind") else {
            return Err(EventDataError::Data(
                "a Question field needs a string id, label, and kind".to_owned(),
            ));
        };
        let kind = match kind.as_str() {
            "choice" | "multi_choice" => {
                if object.keys().any(|key| key != "options") {
                    return Err(EventDataError::Data(
                        "a choice Question field carries only options".to_owned(),
                    ));
                }
                let Some(Value::Array(items)) = object.remove("options") else {
                    return Err(EventDataError::Data(
                        "a choice Question field carries options".to_owned(),
                    ));
                };
                let mut options = Vec::with_capacity(items.len());
                for item in items {
                    let Value::String(option) = item else {
                        return Err(EventDataError::Data(
                            "a Question field's options are strings".to_owned(),
                        ));
                    };
                    options.push(option);
                }
                if kind == "choice" {
                    QuestionFieldKind::Choice { options }
                } else {
                    QuestionFieldKind::MultiChoice { options }
                }
            }
            "text" => {
                if object.keys().any(|key| key != "placeholder") {
                    return Err(EventDataError::Data(
                        "a text Question field carries only placeholder".to_owned(),
                    ));
                }
                let placeholder = match object.remove("placeholder") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(placeholder)) => Some(placeholder),
                    Some(_) => {
                        return Err(EventDataError::Data(
                            "a Question field's placeholder is text".to_owned(),
                        ));
                    }
                };
                QuestionFieldKind::Text { placeholder }
            }
            "boolean" => {
                if object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "yes_label" | "no_label"))
                {
                    return Err(EventDataError::Data(
                        "a boolean Question field carries only yes_label and no_label".to_owned(),
                    ));
                }
                let yes_label = match object.remove("yes_label") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(label)) => Some(label),
                    Some(_) => {
                        return Err(EventDataError::Data(
                            "a Question field's boolean labels are text".to_owned(),
                        ));
                    }
                };
                let no_label = match object.remove("no_label") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(label)) => Some(label),
                    Some(_) => {
                        return Err(EventDataError::Data(
                            "a Question field's boolean labels are text".to_owned(),
                        ));
                    }
                };
                QuestionFieldKind::Boolean {
                    yes_label,
                    no_label,
                }
            }
            _ => {
                return Err(EventDataError::Data(
                    "a Question field's kind is choice, multi_choice, text, or boolean".to_owned(),
                ));
            }
        };
        Ok(Self { id, label, kind })
    }
}

/// One short-form field's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionFieldAnswer {
    /// The id of the field answered.
    pub id: String,
    /// The zero-based option index, for a `choice` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<usize>,
    /// The zero-based option indices, for a `multi_choice` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<usize>>,
    /// The text, for a `text` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The yes or no value, for a `boolean` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boolean: Option<bool>,
}

impl QuestionFieldAnswer {
    /// Checks that an answer carries only what its field's kind takes.
    fn validate_for(&self, kind: &QuestionFieldKind) -> Result<(), EventDataError> {
        match kind {
            QuestionFieldKind::Choice { options } => {
                if self.options.is_some() || self.text.is_some() || self.boolean.is_some() {
                    return Err(EventDataError::Data(
                        "a choice Question answer carries only its option".to_owned(),
                    ));
                }
                let Some(index) = self.option else {
                    return Err(EventDataError::Data(
                        "a choice Question answer names one of its options".to_owned(),
                    ));
                };
                if index >= options.len() {
                    return Err(EventDataError::Data(
                        "a choice Question answer names one of its options".to_owned(),
                    ));
                }
            }
            QuestionFieldKind::MultiChoice { options } => {
                if self.option.is_some() || self.text.is_some() || self.boolean.is_some() {
                    return Err(EventDataError::Data(
                        "a multi-choice Question answer carries only its options".to_owned(),
                    ));
                }
                let Some(chosen) = &self.options else {
                    return Err(EventDataError::Data(
                        "a multi-choice Question answer names one or more options".to_owned(),
                    ));
                };
                validate_chosen(
                    chosen,
                    options.len(),
                    "a multi-choice Question answer names one or more of its options without repeats",
                )?;
            }
            QuestionFieldKind::Text { .. } => {
                if self.option.is_some() || self.options.is_some() || self.boolean.is_some() {
                    return Err(EventDataError::Data(
                        "a text Question answer carries only its text".to_owned(),
                    ));
                }
                let Some(text) = &self.text else {
                    return Err(EventDataError::Data(
                        "a text Question answer carries text".to_owned(),
                    ));
                };
                if text.trim().is_empty() || text.chars().count() > MAX_ANSWER_TEXT_CHARS {
                    return Err(EventDataError::Data(format!(
                        "a text Question answer has 1 to {MAX_ANSWER_TEXT_CHARS} characters"
                    )));
                }
            }
            QuestionFieldKind::Boolean { .. } => {
                if self.option.is_some() || self.options.is_some() || self.text.is_some() {
                    return Err(EventDataError::Data(
                        "a boolean Question answer carries only yes or no".to_owned(),
                    ));
                }
                if self.boolean.is_none() {
                    return Err(EventDataError::Data(
                        "a boolean Question answer carries yes or no".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// The acting User's answer to a Question, as the record and responses keep it.
///
/// This tolerant reader-side type never refuses a field a later build adds:
/// an older client decodes a newer answer without failing, and an older
/// record still round-trips. A client's request uses [`QuestionAnswer`], which
/// refuses unknown fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionDecision {
    /// The User answered in their own words, picked options, or filled a form.
    Answered {
        /// The answer text; a clear human summary for every mode.
        text: String,
        /// The zero-based option index, when the User picked one option.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<usize>,
        /// The zero-based option indices, when a multi-select Question was answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<Vec<usize>>,
        /// The structured answers, when a short-form Question was answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<Vec<QuestionFieldAnswer>>,
    },
    /// The User skipped the Question.
    Skipped,
}

/// One acting User's answer as a client sends it.
///
/// The JSON shape matches [`QuestionDecision`] exactly; this strict request
/// type refuses unknown fields, and [`QuestionInput::validate_decision`]
/// checks the answer against the Question before it becomes a decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "Value")]
pub enum QuestionAnswer {
    /// The User answered in their own words, picked options, or filled a form.
    Answered {
        /// The answer text; a clear human summary for every mode.
        text: String,
        /// The zero-based option index, when the User picked one option.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<usize>,
        /// The zero-based option indices, when a multi-select Question was answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<Vec<usize>>,
        /// The structured answers, when a short-form Question was answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<Vec<QuestionFieldAnswer>>,
    },
    /// The User skipped the Question.
    Skipped,
}

impl TryFrom<Value> for QuestionAnswer {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        let Value::Object(mut object) = value else {
            return Err(EventDataError::Data(
                "a Question answer is a JSON object".to_owned(),
            ));
        };
        let Some(Value::String(kind)) = object.remove("kind") else {
            return Err(EventDataError::Data(
                "a Question answer names its kind".to_owned(),
            ));
        };
        match kind.as_str() {
            "answered" => {
                if object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "text" | "option" | "options" | "answers"))
                {
                    return Err(EventDataError::Data(
                        "a Question answer names only text, option, options, and answers"
                            .to_owned(),
                    ));
                }
                let Some(Value::String(text)) = object.remove("text") else {
                    return Err(EventDataError::Data(
                        "a Question answer carries text".to_owned(),
                    ));
                };
                let option = answer_index(object.remove("option"))?;
                let options = match object.remove("options") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        let mut indices = Vec::with_capacity(items.len());
                        for item in items {
                            let Some(index) =
                                item.as_u64().and_then(|index| usize::try_from(index).ok())
                            else {
                                return Err(EventDataError::Data(
                                    "a Question answer's options are option indices".to_owned(),
                                ));
                            };
                            indices.push(index);
                        }
                        Some(indices)
                    }
                    Some(_) => {
                        return Err(EventDataError::Data(
                            "a Question answer's options are option indices".to_owned(),
                        ));
                    }
                };
                let answers = match object.remove("answers") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        serde_json::from_value::<Vec<QuestionFieldAnswer>>(value).map_err(
                            |_| {
                                EventDataError::Data(
                                    "a Question answer's answers carry only field answers"
                                        .to_owned(),
                                )
                            },
                        )?,
                    ),
                };
                Ok(Self::Answered {
                    text,
                    option,
                    options,
                    answers,
                })
            }
            "skipped" => {
                if !object.is_empty() {
                    return Err(EventDataError::Data(
                        "a skipped Question answer carries only its kind".to_owned(),
                    ));
                }
                Ok(Self::Skipped)
            }
            _ => Err(EventDataError::Data(
                "a Question answer's kind is answered or skipped".to_owned(),
            )),
        }
    }
}

/// Parses one optional option index of a request answer.
fn answer_index(value: Option<Value>) -> Result<Option<usize>, EventDataError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .map(Some)
            .ok_or_else(|| {
                EventDataError::Data("a Question answer's option is an option index".to_owned())
            }),
        Some(_) => Err(EventDataError::Data(
            "a Question answer's option is an option index".to_owned(),
        )),
    }
}

impl From<QuestionAnswer> for QuestionDecision {
    fn from(answer: QuestionAnswer) -> Self {
        match answer {
            QuestionAnswer::Answered {
                text,
                option,
                options,
                answers,
            } => Self::Answered {
                text,
                option,
                options,
                answers,
            },
            QuestionAnswer::Skipped => Self::Skipped,
        }
    }
}

impl QuestionDecision {
    /// Checks the parts of an answer its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let Self::Answered { text, .. } = self
            && text.trim().is_empty()
        {
            return Err(EventDataError::Data(
                "a Question answer has text".to_owned(),
            ));
        }

        Ok(())
    }

    /// Returns the exact text the Model reads, or `None` for a skip.
    #[must_use]
    pub fn output(&self) -> Option<&str> {
        match self {
            Self::Answered { text, .. } => Some(text),
            Self::Skipped => None,
        }
    }
}

/// Checks that 2 to 6 non-blank options of at most 80 characters each are present.
fn valid_options(options: &[String]) -> bool {
    (MIN_OPTIONS..=MAX_OPTIONS).contains(&options.len())
        && options
            .iter()
            .all(|option| !option.trim().is_empty() && option.chars().count() <= MAX_OPTION_CHARS)
}

/// Checks that chosen indices are non-empty, unique, and inside the options.
fn validate_chosen(indices: &[usize], count: usize, message: &str) -> Result<(), EventDataError> {
    if indices.is_empty() {
        return Err(EventDataError::Data(message.to_owned()));
    }
    let mut seen = HashSet::with_capacity(indices.len());
    for &index in indices {
        if index >= count || !seen.insert(index) {
            return Err(EventDataError::Data(message.to_owned()));
        }
    }
    Ok(())
}

/// The data of `neha.question.requested`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionRequested {
    /// The Question.
    pub question: Id,
    /// The Bot Message that carries the Question's Card.
    pub message: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// What the User reads and may answer.
    pub input: QuestionInput,
    /// When an unattended run's Question expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
}

impl QuestionRequested {
    /// Checks the parts of one request that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.input.validate()?;
        if self.step == 0 {
            return Err(EventDataError::Data(
                "a Question starts at step 1 or later".to_owned(),
            ));
        }
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data("a Question names its call".to_owned()));
        }

        Ok(())
    }
}

/// The data of `neha.question.decided`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionDecided {
    /// The Question that was answered or skipped.
    pub question: Id,
    /// The run that waited for it.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// The User Message that carries the answer; absent when the User skipped.
    pub message: Option<Id>,
    /// The answer.
    pub decision: QuestionDecision,
}

impl QuestionDecided {
    /// Checks the parts of one answer that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.decision.validate()?;
        if self.message.is_some() != matches!(self.decision, QuestionDecision::Answered { .. }) {
            return Err(EventDataError::Data(
                "an answered Question names its answer Message; a skipped one names none"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.question.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionExpired {
    /// The Question that expired.
    pub question: Id,
    /// The run that waited for it.
    pub run: Id,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn field(id: &str, kind: Value) -> QuestionField {
        let mut value = json!({
            "id": id,
            "label": "Label",
        });
        for (key, item) in kind.as_object().expect("kind is an object") {
            value[key] = item.clone();
        }
        serde_json::from_value(value).expect("a valid field")
    }

    fn form() -> QuestionInput {
        QuestionInput {
            text: "Which settings should I use?".to_owned(),
            options: None,
            multi: None,
            fields: Some(vec![
                field(
                    "env",
                    json!({"kind": "choice", "options": ["Staging", "Production"]}),
                ),
                field(
                    "checks",
                    json!({"kind": "multi_choice", "options": ["Lint", "Tests", "Build"]}),
                ),
                field(
                    "note",
                    json!({"kind": "text", "placeholder": "Anything to know?"}),
                ),
                field(
                    "notify",
                    json!({"kind": "boolean", "yes_label": "Notify me", "no_label": "Stay quiet"}),
                ),
            ]),
            detail: Some("Choose any you care about.".to_owned()),
        }
    }

    fn single(multi: Option<bool>) -> QuestionInput {
        QuestionInput {
            text: "Which environment?".to_owned(),
            options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
            multi,
            fields: None,
            detail: None,
        }
    }

    fn answered(text: &str) -> QuestionDecision {
        QuestionDecision::Answered {
            text: text.to_owned(),
            option: None,
            options: None,
            answers: None,
        }
    }

    #[test]
    fn old_single_choice_records_round_trip_without_the_new_fields() {
        let input: QuestionInput = serde_json::from_value(json!({
            "text": "Which environment?",
            "options": ["Staging", "Production"],
            "detail": "Choose one.",
        }))
        .unwrap();
        assert_eq!(input.multi, None);
        assert_eq!(input.fields, None);
        assert!(input.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&input).unwrap(),
            json!({
                "text": "Which environment?",
                "options": ["Staging", "Production"],
                "detail": "Choose one.",
            })
        );

        let decision: QuestionDecision = serde_json::from_value(json!({
            "kind": "answered",
            "text": "Staging",
            "option": 0,
        }))
        .unwrap();
        assert_eq!(
            decision,
            QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: Some(0),
                options: None,
                answers: None,
            }
        );
        assert!(input.validate_decision(&decision).is_ok());
        assert_eq!(
            serde_json::to_value(&decision).unwrap(),
            json!({"kind": "answered", "text": "Staging", "option": 0})
        );
        assert_eq!(decision.output(), Some("Staging"));
    }

    #[test]
    fn new_fields_round_trip_and_serialize_flat() {
        let input = form();
        assert!(input.validate().is_ok());
        let value = serde_json::to_value(&input).unwrap();
        assert_eq!(
            value["fields"][0],
            json!({
                "id": "env",
                "label": "Label",
                "kind": "choice",
                "options": ["Staging", "Production"],
            })
        );
        assert_eq!(
            value["fields"][2],
            json!({"id": "note", "label": "Label", "kind": "text", "placeholder": "Anything to know?"})
        );
        assert_eq!(
            value["fields"][3],
            json!({
                "id": "notify",
                "label": "Label",
                "kind": "boolean",
                "yes_label": "Notify me",
                "no_label": "Stay quiet",
            })
        );
        assert_eq!(
            serde_json::from_value::<QuestionInput>(value).unwrap(),
            input
        );

        let multi = single(Some(true));
        let value = serde_json::to_value(&multi).unwrap();
        assert_eq!(value["multi"], json!(true));
        assert!(value.get("fields").is_none());
        assert_eq!(
            serde_json::from_value::<QuestionInput>(value).unwrap(),
            multi
        );

        let decision = QuestionDecision::Answered {
            text: "Staging, Production".to_owned(),
            option: None,
            options: Some(vec![0, 1]),
            answers: None,
        };
        let value = serde_json::to_value(&decision).unwrap();
        assert_eq!(
            value,
            json!({"kind": "answered", "text": "Staging, Production", "options": [0, 1]})
        );
        assert_eq!(
            serde_json::from_value::<QuestionDecision>(value).unwrap(),
            decision
        );
    }

    #[test]
    fn fields_reject_unknown_keys_and_wrong_kind_keys() {
        for bad in [
            json!({"id": "a", "label": "A", "kind": "text", "extra": true}),
            json!({"id": "a", "label": "A", "kind": "choice", "options": ["x", "y"], "placeholder": "p"}),
            json!({"id": "a", "label": "A", "kind": "multi_choice", "options": ["x", "y"], "yes_label": "Yes"}),
            json!({"id": "a", "label": "A", "kind": "text", "options": ["x", "y"]}),
            json!({"id": "a", "label": "A", "kind": "boolean", "options": ["x", "y"]}),
            json!({"id": "a", "label": "A", "kind": "slider"}),
            json!({"id": "a", "label": "A"}),
            json!({"id": 1, "label": "A", "kind": "text"}),
            json!({"id": "a", "label": "A", "kind": "choice"}),
            json!({"id": "a", "label": "A", "kind": "choice", "options": ["x", 2]}),
            json!({"id": "a", "label": "A", "kind": "text", "placeholder": 1}),
            json!({"id": "a", "label": "A", "kind": "boolean", "yes_label": 1}),
            json!("not an object"),
        ] {
            assert!(
                serde_json::from_value::<QuestionField>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        assert!(
            serde_json::from_value::<QuestionFieldAnswer>(json!({
                "id": "a", "extra": true
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<QuestionAnswer>(json!({
                "kind": "answered", "text": "ok", "extra": true
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<QuestionAnswer>(json!({"kind": "skipped", "extra": true}))
                .is_err()
        );
        // The response and record type tolerates fields a later build adds.
        assert_eq!(
            serde_json::from_value::<QuestionDecision>(json!({
                "kind": "answered", "text": "ok", "extra": true
            }))
            .unwrap(),
            answered("ok")
        );
        assert_eq!(
            serde_json::from_value::<QuestionDecision>(json!({"kind": "skipped", "extra": true}))
                .unwrap(),
            QuestionDecision::Skipped
        );
        assert!(serde_json::from_value::<QuestionDecision>(json!({"kind": "unknown"})).is_err());
    }

    #[test]
    fn question_answer_is_the_strict_request_shape() {
        // An older client's command JSON still parses.
        for (raw, expected) in [
            (
                json!({"kind": "answered", "text": "Staging", "option": 0}),
                QuestionAnswer::Answered {
                    text: "Staging".to_owned(),
                    option: Some(0),
                    options: None,
                    answers: None,
                },
            ),
            (
                json!({"kind": "answered", "text": "Lint, Build", "options": [0, 2]}),
                QuestionAnswer::Answered {
                    text: "Lint, Build".to_owned(),
                    option: None,
                    options: Some(vec![0, 2]),
                    answers: None,
                },
            ),
            (
                json!({
                    "kind": "answered",
                    "text": "Environment: Production",
                    "answers": [{"id": "env", "option": 1}],
                }),
                QuestionAnswer::Answered {
                    text: "Environment: Production".to_owned(),
                    option: None,
                    options: None,
                    answers: Some(vec![QuestionFieldAnswer {
                        id: "env".to_owned(),
                        option: Some(1),
                        options: None,
                        text: None,
                        boolean: None,
                    }]),
                },
            ),
            (json!({"kind": "skipped"}), QuestionAnswer::Skipped),
        ] {
            let answer: QuestionAnswer = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(answer, expected);
            assert_eq!(
                serde_json::to_value(&answer).unwrap(),
                serde_json::to_value(QuestionDecision::from(answer)).unwrap()
            );
        }

        // Unknown keys and kinds are refused on the request type.
        for bad in [
            json!({"kind": "answered", "text": "Staging", "option": 0, "extra": true}),
            json!({"kind": "skipped", "extra": true}),
            json!({"kind": "answered", "text": "Staging", "option": 0, "answers": [
                {"id": "env", "option": 0, "extra": true}
            ]}),
            json!({"kind": "unknown"}),
        ] {
            assert!(serde_json::from_value::<QuestionAnswer>(bad.clone()).is_err());
        }
    }

    #[test]
    fn question_input_enforces_form_and_mode_bounds() {
        let base = |input: QuestionInput| input.validate().map_err(|error| error.to_string());
        assert!(base(form()).is_ok());
        assert!(base(single(Some(true))).is_ok());
        assert!(single(Some(false)).validate().is_ok());

        // Field count, ids, labels, and per-kind bounds.
        let mut one = form();
        one.fields.as_mut().unwrap().truncate(1);
        assert!(base(one).is_err());
        let mut five = form();
        let extra = field("extra", json!({"kind": "text"}));
        for _ in 0..3 {
            five.fields.as_mut().unwrap().push(extra.clone());
        }
        five.fields.as_mut().unwrap().truncate(5);
        assert!(base(five).is_err());

        let mut duplicate = form();
        duplicate.fields.as_mut().unwrap()[1].id = "env".to_owned();
        assert!(base(duplicate).is_err());

        for bad_id in ["", "Upper", "has space", "with-dash", &"a".repeat(33)] {
            let mut input = form();
            input.fields.as_mut().unwrap()[0].id = bad_id.to_owned();
            assert!(base(input).is_err(), "id {bad_id:?}");
        }
        let mut ok_id = form();
        ok_id.fields.as_mut().unwrap()[0].id = "a_1".to_owned();
        assert!(base(ok_id).is_ok());

        for label in ["", "  ", &"x".repeat(81)] {
            let mut input = form();
            input.fields.as_mut().unwrap()[0].label = label.to_owned();
            assert!(base(input).is_err(), "label {label:?}");
        }

        let mut bad_choice = form();
        bad_choice.fields.as_mut().unwrap()[0].kind = QuestionFieldKind::Choice {
            options: vec!["only".to_owned()],
        };
        assert!(base(bad_choice).is_err());
        let mut blank_choice = form();
        blank_choice.fields.as_mut().unwrap()[0].kind = QuestionFieldKind::Choice {
            options: vec!["ok".to_owned(), " ".to_owned()],
        };
        assert!(base(blank_choice).is_err());
        let mut long_choice = form();
        long_choice.fields.as_mut().unwrap()[0].kind = QuestionFieldKind::MultiChoice {
            options: vec!["ok".to_owned(), "x".repeat(81)],
        };
        assert!(base(long_choice).is_err());
        let mut long_placeholder = form();
        long_placeholder.fields.as_mut().unwrap()[2].kind = QuestionFieldKind::Text {
            placeholder: Some("x".repeat(81)),
        };
        assert!(base(long_placeholder).is_err());
        let mut long_boolean = form();
        long_boolean.fields.as_mut().unwrap()[3].kind = QuestionFieldKind::Boolean {
            yes_label: Some("x".repeat(41)),
            no_label: None,
        };
        assert!(base(long_boolean).is_err());
        let mut blank_boolean = form();
        blank_boolean.fields.as_mut().unwrap()[3].kind = QuestionFieldKind::Boolean {
            yes_label: Some(" ".to_owned()),
            no_label: None,
        };
        assert!(base(blank_boolean).is_err());

        // Modes are exclusive.
        let mut mixed = single(None);
        mixed.fields = form().fields;
        assert!(base(mixed).is_err());
        let mut form_multi = form();
        form_multi.multi = Some(true);
        assert!(base(form_multi).is_err());
        let mut multi_without_options = single(None);
        multi_without_options.options = None;
        multi_without_options.multi = Some(true);
        assert!(base(multi_without_options).is_err());
        let mut text_with_multi = single(None);
        text_with_multi.options = None;
        text_with_multi.multi = Some(false);
        assert!(base(text_with_multi).is_ok());

        // The old bounds still hold.
        assert!(
            QuestionInput {
                text: "x".repeat(2000),
                options: Some(vec!["x".repeat(80); 6]),
                multi: Some(false),
                fields: None,
                detail: Some("x".repeat(4000)),
            }
            .validate()
            .is_ok()
        );
        assert!(
            QuestionInput {
                text: "x".repeat(2001),
                options: None,
                multi: None,
                fields: None,
                detail: None,
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn single_choice_answers_enforce_option_bounds() {
        let single = single(None);
        for ok in [
            answered("Staging"),
            QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: Some(1),
                options: None,
                answers: None,
            },
            QuestionDecision::Skipped,
        ] {
            assert!(single.validate_decision(&ok).is_ok(), "{ok:?}");
        }
        for bad in [
            QuestionDecision::Answered {
                text: "nope".to_owned(),
                option: Some(2),
                options: None,
                answers: None,
            },
            QuestionDecision::Answered {
                text: "nope".to_owned(),
                option: Some(0),
                options: Some(vec![0]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "nope".to_owned(),
                option: None,
                options: Some(vec![0, 1]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "nope".to_owned(),
                option: None,
                options: None,
                answers: Some(vec![QuestionFieldAnswer {
                    id: "a".to_owned(),
                    option: Some(0),
                    options: None,
                    text: None,
                    boolean: None,
                }]),
            },
            QuestionDecision::Answered {
                text: "  ".to_owned(),
                option: None,
                options: None,
                answers: None,
            },
        ] {
            assert!(single.validate_decision(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn multi_choice_answers_name_unique_in_range_options() {
        let multi = single(Some(true));
        for ok in [
            QuestionDecision::Answered {
                text: "Staging, Production".to_owned(),
                option: None,
                options: Some(vec![0]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Staging, Production".to_owned(),
                option: None,
                options: Some(vec![1, 0]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "A note without a pick".to_owned(),
                option: None,
                options: None,
                answers: None,
            },
            QuestionDecision::Skipped,
        ] {
            assert!(multi.validate_decision(&ok).is_ok(), "{ok:?}");
        }
        for bad in [
            QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: Some(0),
                options: None,
                answers: None,
            },
            QuestionDecision::Answered {
                text: "None".to_owned(),
                option: None,
                options: Some(vec![]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Twice".to_owned(),
                option: None,
                options: Some(vec![0, 0]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Out".to_owned(),
                option: None,
                options: Some(vec![2]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Form".to_owned(),
                option: None,
                options: Some(vec![0]),
                answers: Some(vec![]),
            },
        ] {
            assert!(multi.validate_decision(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn text_only_and_formless_answers_take_no_options() {
        let free = QuestionInput {
            text: "What should I name it?".to_owned(),
            options: None,
            multi: None,
            fields: None,
            detail: None,
        };
        assert!(free.validate_decision(&answered("Draft")).is_ok());
        assert!(free.validate_decision(&QuestionDecision::Skipped).is_ok());
        for bad in [
            QuestionDecision::Answered {
                text: "Draft".to_owned(),
                option: Some(0),
                options: None,
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Draft".to_owned(),
                option: None,
                options: Some(vec![0]),
                answers: None,
            },
            QuestionDecision::Answered {
                text: "Draft".to_owned(),
                option: None,
                options: None,
                answers: Some(vec![]),
            },
        ] {
            assert!(free.validate_decision(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn form_answers_allow_partial_answers_and_check_each_kind() {
        let form = form();
        let answer = |id: &str| QuestionFieldAnswer {
            id: id.to_owned(),
            option: None,
            options: None,
            text: None,
            boolean: None,
        };
        let decision = |answers: Vec<QuestionFieldAnswer>| QuestionDecision::Answered {
            text: "summary".to_owned(),
            option: None,
            options: None,
            answers: Some(answers),
        };

        // Partial answers are accepted, and an older client's text-only answer too.
        assert!(
            form.validate_decision(&decision(vec![QuestionFieldAnswer {
                id: "env".to_owned(),
                option: Some(1),
                ..answer("env")
            }]))
            .is_ok()
        );
        assert!(
            form.validate_decision(&decision(vec![
                QuestionFieldAnswer {
                    id: "env".to_owned(),
                    option: Some(0),
                    ..answer("env")
                },
                QuestionFieldAnswer {
                    id: "note".to_owned(),
                    text: Some("Ship after lunch".to_owned()),
                    ..answer("note")
                },
            ]))
            .is_ok()
        );
        assert!(form.validate_decision(&answered("text only")).is_ok());
        assert!(form.validate_decision(&QuestionDecision::Skipped).is_ok());
        for ok in [
            QuestionFieldAnswer {
                id: "checks".to_owned(),
                options: Some(vec![0, 2]),
                ..answer("checks")
            },
            QuestionFieldAnswer {
                id: "notify".to_owned(),
                boolean: Some(false),
                ..answer("notify")
            },
        ] {
            assert!(form.validate_decision(&decision(vec![ok])).is_ok());
        }

        // All-empty, unknown, duplicate, and top-level option answers are refused.
        let refused = [
            decision(vec![]),
            decision(vec![answer("unknown")]),
            decision(vec![
                QuestionFieldAnswer {
                    id: "env".to_owned(),
                    option: Some(0),
                    ..answer("env")
                },
                QuestionFieldAnswer {
                    id: "env".to_owned(),
                    option: Some(1),
                    ..answer("env")
                },
            ]),
            QuestionDecision::Answered {
                text: "summary".to_owned(),
                option: Some(0),
                options: None,
                answers: None,
            },
            QuestionDecision::Answered {
                text: "summary".to_owned(),
                option: None,
                options: Some(vec![0]),
                answers: None,
            },
        ];
        for bad in refused {
            assert!(form.validate_decision(&bad).is_err(), "{bad:?}");
        }

        // Each field kind refuses missing, out-of-range, and extra parts.
        let bad_answers = [
            // choice
            answer("env"),
            QuestionFieldAnswer {
                id: "env".to_owned(),
                option: Some(2),
                ..answer("env")
            },
            QuestionFieldAnswer {
                id: "env".to_owned(),
                options: Some(vec![0]),
                ..answer("env")
            },
            QuestionFieldAnswer {
                id: "env".to_owned(),
                option: Some(0),
                text: Some("extra".to_owned()),
                ..answer("env")
            },
            // multi_choice
            answer("checks"),
            QuestionFieldAnswer {
                id: "checks".to_owned(),
                options: Some(vec![]),
                ..answer("checks")
            },
            QuestionFieldAnswer {
                id: "checks".to_owned(),
                options: Some(vec![0, 0]),
                ..answer("checks")
            },
            QuestionFieldAnswer {
                id: "checks".to_owned(),
                options: Some(vec![3]),
                ..answer("checks")
            },
            QuestionFieldAnswer {
                id: "checks".to_owned(),
                option: Some(0),
                ..answer("checks")
            },
            // text
            answer("note"),
            QuestionFieldAnswer {
                id: "note".to_owned(),
                text: Some("  ".to_owned()),
                ..answer("note")
            },
            QuestionFieldAnswer {
                id: "note".to_owned(),
                text: Some("x".repeat(4001)),
                ..answer("note")
            },
            QuestionFieldAnswer {
                id: "note".to_owned(),
                text: Some("ok".to_owned()),
                boolean: Some(true),
                ..answer("note")
            },
            // boolean
            answer("notify"),
            QuestionFieldAnswer {
                id: "notify".to_owned(),
                boolean: Some(true),
                option: Some(0),
                ..answer("notify")
            },
        ];
        for bad in bad_answers {
            let decision = decision(vec![bad]);
            assert!(form.validate_decision(&decision).is_err(), "{decision:?}");
        }
    }
}
