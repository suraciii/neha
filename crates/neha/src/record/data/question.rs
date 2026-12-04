//! Question event data: the content a Question asks, the answer it takes, and
//! the three events that record it.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::record::EventDataError;
use crate::time::Timestamp;

/// The content one `ask_user` call asks the acting User.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionInput {
    /// The Question the User reads.
    pub text: String,
    /// The choices the User may pick, when the Question offers any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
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
            && (!(2..=6).contains(&options.len())
                || options
                    .iter()
                    .any(|option| option.trim().is_empty() || option.chars().count() > 80))
        {
            return Err(EventDataError::Data(
                "a Question has 2 to 6 options of 1 to 80 characters each".to_owned(),
            ));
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
}

/// The acting User's answer to a Question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum QuestionDecision {
    /// The User answered in their own words or picked an option.
    Answered {
        /// The answer text; an option's text when only an option was picked.
        text: String,
        /// The zero-based option index, when the User picked one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<usize>,
    },
    /// The User skipped the Question.
    Skipped,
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
