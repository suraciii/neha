//! The provider-neutral Model vocabulary shared by the Bot loop and Model adapters.

use crate::computer::Picture;
use crate::error::ErrorCode;
use crate::surface::ThinkingLevel;
use crate::usage::Usage;
use serde::{Deserialize, Serialize};

pub use crate::Continuation;

/// The actionable text a non-vision Model reads in place of image pixels.
///
/// The Bot loop appends it once to a User turn whose image attachments were
/// omitted; the model adapters use the same sentence for a tool picture.
pub const NON_VISION_PICTURE_NOTE: &str = "[this Model does not read images]";

/// The role of a Message sent to a Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The Space's instructions.
    System,
    /// A person's Message.
    User,
    /// A Bot's Message.
    Assistant,
    /// A tool's result.
    Tool,
}

/// How a Model serves the voice pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechRole {
    /// Speech to text (dictation / realtime transcription).
    Transcribe,
    /// Text to speech (read-aloud / realtime speech).
    Synthesize,
}

/// Classifies a Model identifier by the speech role its name implies.
///
/// This is the single authority catalog seeding, discovery, and the voice
/// routes share. Non-batch speech families (realtime, live, and multimodal
/// `audio` chat models without a speech marker) are not classified.
#[must_use]
pub fn speech_role_for_name(name: &str) -> Option<SpeechRole> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("realtime") {
        return None;
    }
    let tokens: Vec<&str> = lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let has_token = |wanted: &str| tokens.contains(&wanted);
    if has_token("live") {
        return None;
    }
    if lower.contains("whisper")
        || lower.contains("transcrib")
        || lower.contains("asr")
        || lower.contains("speech-to-text")
        || lower.contains("sensevoice")
        || has_token("stt")
    {
        return Some(SpeechRole::Transcribe);
    }
    if has_token("tts")
        || has_token("speech")
        || lower.contains("text-to-speech")
        || lower.contains("cosyvoice")
        || lower.contains("kokoro")
        || lower.contains("fish-speech")
    {
        return Some(SpeechRole::Synthesize);
    }
    None
}

/// A tool call a Model requested.
///
/// The arguments stay the raw JSON string the Model produced until the
/// Computer validates them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The identifier the Model gave the call.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The raw JSON arguments.
    pub arguments: String,
}

/// The normalized reasoning text a Provider exposed for one reply.
///
/// Provider-native signatures and encrypted thinking stay in [`Continuation`].
#[derive(Clone, Debug, PartialEq)]
pub struct ReasoningCapture {
    /// The plaintext reasoning, when the Provider exposed any.
    pub text: Option<String>,
    /// Whether the Provider hid some or all of the reasoning.
    pub redacted: bool,
}

/// One Message in a Model request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The role.
    pub role: Role,
    /// The text.
    pub content: Option<String>,
    /// The tool calls an assistant Message requested.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// The call a tool Message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// The pictures this Message carries for the Model to read.
    ///
    /// A tool result usually carries one screenshot; a User Message carries
    /// the pictures attached to the latest turn. Pictures reach the Model in
    /// the request only; they never return in a reply, and a record that
    /// replays a result does not read the pictures again.
    #[serde(skip)]
    pub pictures: Vec<Picture>,
}

impl Message {
    /// Builds a Message of a role.
    #[must_use]
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            pictures: Vec::new(),
        }
    }

    /// Builds a system Message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }

    /// Builds a User Message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }

    /// Builds an assistant Message.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }

    /// Builds an assistant Message that requested tools.
    #[must_use]
    pub fn assistant_with_calls(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            pictures: Vec::new(),
        }
    }

    /// Attaches pictures for the Model to read to this Message.
    #[must_use]
    pub fn with_pictures(mut self, pictures: Vec<Picture>) -> Self {
        self.pictures = pictures;
        self
    }

    /// Builds a tool result Message.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::tool_result_with_picture(tool_call_id, content, None)
    }

    /// Builds a tool result Message that may carry one picture.
    ///
    /// A tool result still hands back at most one picture; the picture joins
    /// the Message's picture list so a User turn can carry several.
    #[must_use]
    pub fn tool_result_with_picture(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        picture: Option<Picture>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            pictures: picture.into_iter().collect(),
        }
    }
}

/// A tool the Model may call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// The tool's name.
    pub name: String,
    /// What the tool does.
    pub description: String,
    /// Its JSON schema.
    pub parameters: serde_json::Value,
}

/// One request to a Model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRequest {
    /// The Messages, oldest first.
    pub messages: Vec<Message>,
    /// The tools the Model may call.
    pub tools: Vec<ToolSpec>,
    /// The largest reply in tokens, or `None` when the Model's output limit
    /// was not explicitly stated and the Provider should use its own default.
    pub max_output: Option<u32>,
    /// How much thought the Model should give this reply.
    pub thinking: Option<ThinkingLevel>,
    /// Provider-native state from the previous step.
    pub continuation: Option<Continuation>,
    /// Whether an empty reply is valid.
    pub allow_empty: bool,
    /// Whether the Model may call the offered tools.
    ///
    /// A private call that only reads text keeps the tools in its request so
    /// the Provider's cached prefix stays warm, and states here that no tool
    /// call may run. Public Protocols make this explicit on the wire.
    pub disable_tools: bool,
}

/// One reply from a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelReply {
    /// The text, when the Model wrote one.
    pub content: Option<String>,
    /// The normalized reasoning, separate from provider-native state.
    pub reasoning: Option<ReasoningCapture>,
    /// The tools the Model requested.
    pub tool_calls: Vec<ToolCall>,
    /// The usage the Provider reported.
    pub usage: Usage,
    /// Provider-native state the next step may need.
    pub continuation: Option<Continuation>,
}

/// The stable class of a failure that stopped a Run while answering.
///
/// The class lets a client explain the failure and suggest a next step in the
/// reader's language; the raw failure text stays in the Run's `error` for
/// diagnosis. A failure outside this vocabulary keeps its text alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFailureCode {
    /// The reply reached the Model's single-response output limit.
    Truncated,
    /// The Provider filtered the reply.
    Filtered,
    /// The Provider's reply stream ended before the reply was complete.
    StreamEnded,
    /// The Model produced an empty reply where the Run had to answer.
    EmptyReply,
    /// The request was larger than the Model's context.
    ContextTooLong,
    /// The Provider rate-limited the call.
    RateLimited,
    /// The Provider rejected the Model's credential.
    AuthFailed,
    /// The Provider or its transport failed.
    ProviderUnavailable,
    /// The Provider rejected the request itself.
    RequestRejected,
    /// The Run or Provider attempt reached its usage budget.
    BudgetExceeded,
    /// A Space or Deployment quota refused the Model call.
    QuotaExceeded,
}

impl RunFailureCode {
    /// Returns the stable wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::Filtered => "filtered",
            Self::StreamEnded => "stream_ended",
            Self::EmptyReply => "empty_reply",
            Self::ContextTooLong => "context_too_long",
            Self::RateLimited => "rate_limited",
            Self::AuthFailed => "auth_failed",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::RequestRejected => "request_rejected",
            Self::BudgetExceeded => "budget_exceeded",
            Self::QuotaExceeded => "quota_exceeded",
        }
    }
}

/// A Model call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFailure {
    /// The stable error code.
    pub code: ErrorCode,
    /// A message for the Bot to repeat.
    pub detail: String,
    /// The plain text generated before a truncated reply stopped.
    pub partial_text: Option<String>,
    /// The stable failure class a client can localize, when it is known.
    pub error_code: Option<RunFailureCode>,
    /// The usage the Provider reported for the failed call.
    pub usage: Usage,
    /// Whether the Provider said the request was larger than its context.
    pub context_too_large: bool,
    /// Whether the Run budget stopped the call before a Provider attempt.
    pub budget_exceeded: bool,
    /// Whether a truncated reply had already begun streaming a tool call.
    pub truncated_tool_call: bool,
}

/// The Model seam the loop calls.
pub trait Model {
    /// Runs one Model call.
    fn complete(
        &self,
        request: ModelRequest,
    ) -> impl std::future::Future<Output = Result<ModelReply, ModelFailure>> + Send;
}

#[cfg(test)]
mod tests {
    use super::{SpeechRole, speech_role_for_name};

    #[test]
    fn speech_roles_follow_model_name_families() {
        for name in [
            "whisper-1",
            "whisper-large-v3",
            "whisper-large-v3-turbo",
            "gpt-4o-transcribe",
            "gpt-4o-mini-transcribe",
            "gpt-4o-transcribe-diarize",
            "gemini-3.5-transcribe",
            "qwen3-asr-flash",
            "stepaudio-2.5-asr",
            "FunAudioLLM/SenseVoiceSmall",
            "paraformer-v2-asr",
            "sherpa-stt",
            "stt-model",
        ] {
            assert_eq!(
                speech_role_for_name(name),
                Some(SpeechRole::Transcribe),
                "{name:?}"
            );
        }
        for name in [
            "tts-1",
            "tts-1-hd",
            "gpt-4o-mini-tts",
            "gpt-4o-tts",
            "gemini-2.5-flash-preview-tts",
            "cosyvoice-v2",
            "cosyvoice-v2-flash",
            "speech-02-hd",
            "kokoro-v1",
            "fish-speech-1.5",
            "model-text-to-speech",
        ] {
            assert_eq!(
                speech_role_for_name(name),
                Some(SpeechRole::Synthesize),
                "{name:?}"
            );
        }
        for name in [
            "",
            "   ",
            "gpt-4o",
            "gpt-4o-audio-preview",
            "gpt-audio",
            "gpt-4o-mini-audio-preview",
            "gpt-realtime",
            "gpt-4o-realtime-preview",
            "gemini-2.0-flash-live-001",
            "gemini-2.5-flash-preview-native-audio-dialog",
            "qwen3-omni-flash",
            "gemini-2.5-pro",
            "claude-sonnet-4-6",
            "text-embedding-3-large",
        ] {
            assert_eq!(speech_role_for_name(name), None, "{name:?}");
        }

        // Case and surrounding whitespace are ignored.
        assert_eq!(
            speech_role_for_name("  GPT-4o-Transcribe "),
            Some(SpeechRole::Transcribe)
        );
        assert_eq!(
            speech_role_for_name("\tGemini-2.5-Flash-Preview-TTS\n"),
            Some(SpeechRole::Synthesize)
        );
    }
}
