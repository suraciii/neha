//! Wire shapes of the voice endpoints and the realtime conversation socket.
//!
//! The Space builds these answers from the same speech Model catalog the
//! dictation, read-aloud, and voice conversation calls resolve, so the client
//! reads one typed contract instead of hand-copied shapes.

use neha::id::Id;
use neha::usage::ProviderScope;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The HTTP text-to-speech API a voice Model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub enum VoiceSpeechApi {
    /// OpenAI's `/audio/speech`.
    #[serde(rename = "openai")]
    OpenAi,
    /// Cartesia's `/tts/bytes`.
    #[serde(rename = "cartesia")]
    Cartesia,
}

/// One speech Model the Space can run for dictation, read-aloud, or a voice
/// conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceModelOption {
    /// The Provider that serves the Model.
    pub provider_id: Id,
    /// The Provider's display name.
    pub provider_name: String,
    /// Whether the Provider belongs to the User, the Space, or the Deployment.
    pub provider_scope: ProviderScope,
    /// The Model's identifier in the Space.
    pub model_id: Id,
    /// The name the Provider expects.
    pub model: String,
    /// The name the Settings page shows.
    pub display_name: String,
    /// The HTTP synthesis API for a text-to-speech Model; transcription
    /// options omit it, and older Spaces omit it entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub api: Option<VoiceSpeechApi>,
    /// Whether the speech-to-text Model can serve only a streaming session,
    /// never the HTTP transcription endpoint. Older Spaces omit it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub streaming_only: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The Models of one speech role, in the order the automatic choice follows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceRoleConfig {
    /// Whether any Model of this role is connected.
    pub available: bool,
    /// The automatic pick, when one exists.
    pub auto: Option<VoiceModelOption>,
    /// Every Model of this role the reader may use.
    pub models: Vec<VoiceModelOption>,
}

/// One native realtime dialog Model the Space can open a Talker session with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceRealtimeModelOption {
    /// The Provider that serves the Model.
    pub provider_id: Id,
    /// The Provider's display name.
    pub provider_name: String,
    /// Whether the Provider belongs to the User, the Space, or the Deployment.
    pub provider_scope: ProviderScope,
    /// The Model's identifier in the Space.
    pub model_id: Id,
    /// The name the Provider expects.
    pub model: String,
    /// The name the Settings page shows.
    pub display_name: String,
}

/// The native realtime dialog choices the Space can offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceRealtimeConfig {
    /// Whether native realtime dialog is available right now.
    pub available: bool,
    /// The automatic native Model, when one exists.
    pub auto: Option<VoiceRealtimeModelOption>,
    /// Every native Model the reader may use.
    pub models: Vec<VoiceRealtimeModelOption>,
}

/// The answer to `GET /api/voice/config`.
///
/// The transcription fields stay at the top level as before; `tts` is the
/// additive text-to-speech half an older Space omits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceConfig {
    /// Whether a speech-to-text Model is connected.
    pub available: bool,
    /// The automatic speech-to-text pick, when one exists.
    pub auto: Option<VoiceModelOption>,
    /// Every speech-to-text Model the reader may use.
    pub models: Vec<VoiceModelOption>,
    /// The text-to-speech choices; an older Space omits them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub tts: Option<VoiceRoleConfig>,
    /// The native realtime dialog choices; an older Space omits them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub realtime: Option<VoiceRealtimeConfig>,
}

/// The body of `POST /api/voice/speech`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
#[serde(deny_unknown_fields)]
pub struct VoiceSpeechRequest {
    /// The reply text to read.
    pub text: String,
    /// The Bot whose reply is read, for visibility and ledger attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub bot_id: Option<Id>,
    /// The Message being read; a log correlation only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub message_id: Option<Id>,
    /// The Provider of an explicit Model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub provider: Option<Id>,
    /// The Model of an explicit Model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub model: Option<Id>,
    /// The voice to speak in; absent uses the Model's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub voice: Option<String>,
    /// The audio format, `pcm` (the default) or `mp3`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub format: Option<String>,
}

/// One transcription answer: the raw transcript and its optional tidied text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
pub struct VoiceTranscribeResult {
    /// The transcript exactly as the Provider returned it.
    pub raw_text: String,
    /// The transcript the composer inserts, tidied when polish was asked for.
    pub text: String,
}

/// One frame a client sends on `/api/voice/dictate`.
///
/// After a valid `start`, audio arrives as binary frames of raw 16 kHz mono
/// Int16LE PCM until `finish` or `cancel`. One socket carries one dictation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceDictateClientFrame {
    /// Opens the dictation and chooses its speech Model and target Chat.
    Start {
        /// The speech-to-text Provider, when overriding Auto.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        stt_provider: Option<Id>,
        /// The speech-to-text Model, when overriding Auto.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        stt_model: Option<Id>,
        /// The spoken language, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        language: Option<String>,
        /// The Chat whose recent turns supply context hotwords, when any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        chat: Option<Id>,
        /// Whether to tidy the transcript before returning it.
        polish: bool,
    },
    /// Ends the recording and transcribes the accumulated audio.
    Finish,
    /// Drops the recording without transcribing it.
    Cancel,
    /// Keeps the socket alive.
    Ping,
}

/// One frame the Space sends on `/api/voice/dictate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceDictateServerFrame {
    /// The dictation is admitted; `streaming` says whether live partials may
    /// arrive. PCM may be sent as soon as this frame arrives.
    Ready {
        /// The resolved speech-to-text Model's name.
        stt: Option<String>,
        /// Whether the selected Model listens through Realtime STT.
        streaming: bool,
    },
    /// The words heard so far; replaces the previous partial.
    Partial {
        /// The unfinished transcript.
        text: String,
    },
    /// The finished transcript.
    Final {
        /// The transcript the composer inserts (tidied when polish was asked).
        text: String,
        /// The transcript exactly as the Provider returned it.
        raw_text: String,
        /// Whether the tidy pass changed the raw transcript.
        polished: bool,
    },
    /// The recording held no words; no transcript is inserted.
    Empty,
    /// The dictation was refused or failed.
    Error {
        /// The stable error code.
        code: String,
        /// The sentence the composer shows.
        message: String,
        /// Whether the client may retry or fall back to the HTTP endpoint.
        recoverable: bool,
    },
    /// The answer to a `ping`.
    Pong,
}

/// One frame a client sends on `/api/voice/session`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceClientFrame {
    /// Opens one utterance in the named mode.
    Start {
        /// `hands_free` or `push_to_talk`; unknown values keep the current mode.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        mode: Option<String>,
    },
    /// Ends the utterance and starts its transcription.
    Stop,
    /// Drops the uncommitted utterance without transcribing it.
    Cancel,
    /// Stops the Bot's speech and lets the listener interrupt.
    BargeIn,
    /// Ends the Chat's active work instead of steering it.
    StopWork,
    /// Gives the Screen back after the voice conversation paused it for the
    /// listener to take control.
    ///
    /// A client sends this only after it received a `screen_control` frame
    /// saying the Screen is controlled.
    ReleaseScreenControl,
    /// Changes the client's speaking mode.
    Mode {
        /// `hands_free` or `push_to_talk`; unknown values keep the current mode.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        mode: Option<String>,
    },
    /// Reports device facts the Space keeps for this conversation.
    ClientInfo {
        /// Whether the client has an echo-cancellation reference.
        aec_active: bool,
        /// The audio formats this client can decode, when it can do more than
        /// 24 kHz Int16LE PCM (`pcm`, `mp3`). Omitted by older clients.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        audio_formats: Option<Vec<String>>,
    },
    /// Reports how much of one sentence's audio the client actually played.
    Playback {
        /// The sentence's sequence number.
        seq: u32,
        /// Rendered milliseconds of that sentence, clamped by the Space.
        played_ms: u64,
    },
    /// Interrupts the Bot's speech at a precise played position.
    BargeInAt {
        /// The sentence's sequence number.
        seq: u32,
        /// Rendered milliseconds of that sentence before the interruption.
        played_ms: u64,
    },
    /// Keeps the socket alive.
    Ping,
}

/// One frame the Space sends on `/api/voice/session`.
///
/// Audio itself travels as binary frames after the first four bytes of the
/// sentence's sequence number; every JSON frame is one of these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "voice.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceServerFrame {
    /// The session is live and names the Models it resolved.
    Ready {
        /// The speech-to-text Model's name.
        stt: Option<String>,
        /// The speech synthesis Model's name.
        tts: Option<String>,
        /// Whether transcription streams as the listener speaks.
        streaming_stt: bool,
        /// `cosyvoice` or `http`.
        tts_wire: Option<String>,
        /// The conversation's starting mode.
        mode: String,
        /// Whether hands-free audio may stream continuously for the Space's
        /// upstream voice activity detection, without client `start`/`stop`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        server_vad: Option<bool>,
        /// The chosen engine: `native` or `cascade`; older Spaces omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        engine: Option<String>,
        /// The native realtime Model's name, when the engine is `native`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        dialog_model: Option<String>,
    },
    /// The conversation switched engines while the socket stayed open.
    EngineChanged {
        /// The engine now in use: `native` or `cascade`.
        engine: String,
        /// A stable code explaining why the engine changed.
        reason: String,
    },
    /// The Space changed whether hands-free audio streams continuously.
    ///
    /// A fallback to client-side voice activity detection is announced this
    /// way so the listener does not lose the conversation.
    TurnDetection {
        /// Whether the Space still drives utterances from upstream VAD.
        server_vad: bool,
    },
    /// Whether a listener holds the Bot's Screen control.
    ///
    /// The Screen is paused for the listener to operate; the microphone and
    /// voice conversation stay live. `open_screen` asks the client to show the
    /// Screen. Additive: older clients ignore the frame.
    ScreenControl {
        /// Whether a listener is holding Screen control right now.
        controlled: bool,
        /// Whether the client should open the Screen to show it.
        open_screen: bool,
    },
    /// The audio format of the binary frames that follow, when it changes.
    AudioFormat {
        /// `pcm` (24 kHz Int16LE) or `mp3`.
        format: String,
    },
    /// The conversation's state changed.
    State {
        /// `listening`, `thinking`, `speaking`, `working`, or `waiting`.
        state: String,
        /// What the Bot is working on, when the state names it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        detail: Option<String>,
    },
    /// The conversation hit a refusal or failure.
    Error {
        /// The stable error code.
        code: String,
        /// The sentence the Dock shows.
        message: String,
        /// Whether the error ended the utterance's own transcription and the
        /// client may release its next-utterance gate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        utterance: Option<bool>,
        /// Whether the error refused a `start` while the previous transcript
        /// was still pending.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        start_refused: Option<bool>,
    },
    /// The answer to a `ping`.
    Pong,
    /// The listener's words as they are recognized.
    PartialTranscript {
        /// The unfinished transcript so far.
        text: String,
    },
    /// The listener's committed words.
    FinalTranscript {
        /// The committed transcript.
        text: String,
    },
    /// The utterance produced no words.
    TranscriptEmpty,
    /// A screen wait the Dock must show; only a Question is answerable by voice.
    Waiting {
        /// `approval`, `question`, `credential`, or `control_request`.
        kind: String,
        /// The one-sentence brief the Dock shows.
        summary: String,
    },
    /// One sentence started playing; its text is the echo reference.
    Speaking {
        /// The sentence's sequence number.
        seq: u32,
        /// The sentence's spoken text.
        text: String,
    },
    /// One sentence's audio ended.
    AudioEnd {
        /// The sentence's sequence number.
        seq: u32,
    },
    /// The reply finished and the Dock returns to listening.
    Done,
}
