//! Text-to-speech: the synthesis Model a conversation speaks with, the
//! failure it reports, and the task that synthesizes one sentence over
//! CosyVoice's realtime socket or the speech endpoint.

use super::*;

use std::sync::atomic::{AtomicU8, Ordering};

/// The HTTP speech format one voice conversation has negotiated so far.
///
/// Every HTTP sentence of the conversation shares it: once a sentence falls
/// back from pcm to mp3, later sentences request mp3 directly.
#[derive(Clone)]
pub(super) struct NegotiatedFormat(Arc<AtomicU8>);

impl NegotiatedFormat {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(0)))
    }

    pub(super) fn get(&self) -> SpeechAudioFormat {
        match self.0.load(Ordering::Relaxed) {
            1 => SpeechAudioFormat::Mpeg,
            _ => SpeechAudioFormat::Pcm,
        }
    }

    pub(super) fn set(&self, format: SpeechAudioFormat) {
        let value = match format {
            SpeechAudioFormat::Pcm => 0,
            SpeechAudioFormat::Mpeg => 1,
        };
        self.0.store(value, Ordering::Relaxed);
    }
}

/// How a conversation synthesizes its sentences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TtsWire {
    /// A CosyVoice realtime session.
    Cosyvoice,
    /// The OpenAI-compatible speech endpoint, one request per sentence.
    Http,
}

impl TtsWire {
    /// The name the `ready` frame carries.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Cosyvoice => "cosyvoice",
            Self::Http => "http",
        }
    }
}

/// The text-to-speech Model a conversation speaks with.
pub(super) struct TtsPlan {
    pub(super) target: Target,
    pub(super) wire: TtsWire,
    /// The voice the session query asked for; `None` uses the Model's own
    /// default.
    pub(super) voice: Option<String>,
    /// The format this conversation's HTTP sentences have negotiated.
    pub(super) format: NegotiatedFormat,
}

/// Why one sentence was not, or no longer is, spoken.
#[derive(Debug)]
pub(super) enum TtsFailure {
    /// A Space or Deployment quota refused the synthesis.
    Quota(String),
    /// The Provider refused or failed.
    Upstream(ModelError),
    /// The audio stream broke mid-sentence.
    Stream,
    /// A barge-in or a restart superseded the sentence.
    Superseded,
}

impl TtsFailure {
    /// The stable error code and message the listener's client reads, when
    /// the failure is one to tell.
    pub(super) fn frame(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Quota(detail) => Some(("quota", detail.clone())),
            Self::Upstream(ModelError::RateLimited { .. }) => Some((
                "rate_limited",
                "the speech synthesis Provider is busy; try again shortly".to_owned(),
            )),
            Self::Upstream(ModelError::Unauthorized { .. }) => Some((
                "tts_failed",
                "the speech synthesis Provider rejected its credential; check the Provider in \
                 Models settings"
                    .to_owned(),
            )),
            Self::Upstream(_) | Self::Stream => Some((
                "tts_failed",
                "the speech synthesis Provider did not answer; try again".to_owned(),
            )),
            Self::Superseded => None,
        }
    }

    /// The error-category name a log line carries.
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Quota(_) => "quota",
            Self::Upstream(ModelError::RateLimited { .. }) => "rate_limited",
            Self::Upstream(ModelError::Unauthorized { .. }) => "unauthorized",
            Self::Upstream(_) => "upstream",
            Self::Stream => "stream",
            Self::Superseded => "superseded",
        }
    }
}

/// Everything one sentence's synthesis needs, owned by its task.
pub(super) struct Synthesis {
    pub(super) server: Arc<SpaceServer>,
    pub(super) account: Id,
    pub(super) bot: Id,
    pub(super) bot_name: String,
    pub(super) target: Target,
    pub(super) wire: TtsWire,
    pub(super) voice: Option<String>,
    /// The conversation's shared HTTP format negotiation.
    pub(super) negotiated: NegotiatedFormat,
    /// Whether the client advertised that it can decode mp3.
    pub(super) allow_mp3: bool,
    pub(super) text: String,
    pub(super) seq: u32,
    pub(super) epoch: u64,
    pub(super) epoch_rx: watch::Receiver<u64>,
    pub(super) audio: mpsc::Sender<AudioEvent>,
}

/// The ledger side of one synthesis: its meter, the quota it holds until the
/// Provider accepts, and whether the attempt was billed.
pub(super) struct Billing {
    pub(super) meter: RunUsageMeter,
    pub(super) reservation: Option<ReservationGuard>,
    pub(super) recorded: bool,
    pub(super) chars: u64,
}

impl Billing {
    /// Writes the speech row once, when the Provider accepted the sentence.
    pub(super) async fn record(&mut self) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        self.meter
            .record_speech_attempt(0, self.chars, Usage::default(), None)
            .await;
        self.reservation = None;
    }
}

/// Starts synthesizing one sentence; it reports its audio and its end to
/// the loop, and stops when the loop's epoch moves past it. The returned
/// handle lets the conversation abort the task on a barge-in, stop_work, or
/// close.
pub(super) fn spawn_synthesis(synthesis: Synthesis) -> AbortHandle {
    let task = tokio::spawn(async move {
        let result = synthesize(&synthesis).await;
        if let Err(failure) = &result {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.session.speech",
                ok = false,
                error_kind = failure.kind(),
                seq = synthesis.seq,
                "a sentence was not spoken"
            );
        }
        let _ = synthesis
            .audio
            .send(AudioEvent::Done {
                epoch: synthesis.epoch,
                seq: synthesis.seq,
                result,
            })
            .await;
    });
    task.abort_handle()
}

/// Retires one synthesis task: only a completion of the current generation
/// frees a concurrency slot. Returns whether the slot was freed.
pub(super) fn retire_synthesis(current: bool, active: &mut usize) -> bool {
    if !current {
        return false;
    }
    *active = active.saturating_sub(1);
    true
}

/// Synthesizes one sentence and streams its audio to the loop.
async fn synthesize(synthesis: &Synthesis) -> Result<(), TtsFailure> {
    let mut epoch_rx = synthesis.epoch_rx.clone();
    let _ = epoch_rx.borrow_and_update();
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    // Admit the call before the Provider hears the sentence.
    let chars = u64::try_from(synthesis.text.chars().count()).unwrap_or(u64::MAX);
    let meter = usage_meter(
        &synthesis.server,
        synthesis.account,
        &synthesis.target,
        SpeechRole::Synthesize,
    )
    .with_bot(synthesis.bot, synthesis.bot_name.clone());
    let reservation = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        admitted = meter.begin_attempt(CallEstimate {
            tts_characters: chars,
            ..CallEstimate::default()
        }) => admitted.map_err(TtsFailure::Quota)?,
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    let mut billing = Billing {
        meter,
        reservation,
        recorded: false,
        chars,
    };
    let result = match synthesis.wire {
        TtsWire::Cosyvoice => match speak_cosyvoice(synthesis, &mut billing, &mut epoch_rx).await {
            Ok(()) => Ok(()),
            Err(failure @ (TtsFailure::Quota(_) | TtsFailure::Superseded)) => Err(failure),
            // A session that failed before any audio goes to the speech
            // endpoint for the same sentence; nothing was billed yet.
            Err(failure) if !billing.recorded => {
                tracing::info!(
                    target: "neha::voice",
                    event = "voice.session.tts_fallback",
                    error_kind = failure.kind(),
                    seq = synthesis.seq,
                    "a CosyVoice session did not speak; the speech endpoint serves"
                );
                speak_http(synthesis, &mut billing, &mut epoch_rx).await
            }
            Err(failure) => Err(failure),
        },
        TtsWire::Http => speak_http(synthesis, &mut billing, &mut epoch_rx).await,
    };
    drop(billing);
    if result.is_ok() {
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.speech",
            ok = true,
            wire = synthesis.wire.as_str(),
            seq = synthesis.seq,
            chars,
            "a sentence was spoken"
        );
    }
    result
}

/// Sends one audio chunk to the loop; false when the conversation ended.
async fn forward(
    synthesis: &Synthesis,
    epoch_rx: &mut watch::Receiver<u64>,
    bytes: Vec<u8>,
    format: SpeechAudioFormat,
) -> Result<(), TtsFailure> {
    let sent = tokio::select! {
        _ = epoch_rx.changed() => false,
        sent = synthesis
            .audio
            .send(AudioEvent::Chunk {
                epoch: synthesis.epoch,
                seq: synthesis.seq,
                bytes,
                format,
            }) => sent.is_ok(),
    };
    if sent {
        Ok(())
    } else {
        Err(TtsFailure::Superseded)
    }
}

/// Streams one sentence through the OpenAI-compatible speech endpoint.
pub(super) async fn speak_http(
    synthesis: &Synthesis,
    billing: &mut Billing,
    epoch_rx: &mut watch::Receiver<u64>,
) -> Result<(), TtsFailure> {
    let requested = if synthesis.allow_mp3 {
        synthesis.negotiated.get()
    } else {
        SpeechAudioFormat::Pcm
    };
    let voice = speech_voice_for(
        synthesis.target.tts_api,
        &synthesis.target.model_name,
        synthesis.voice.as_deref(),
    )
    .or_else(|| {
        // A CosyVoice sentence that fell back to the HTTP endpoint
        // still needs the model-family voice it would have used on
        // the socket.
        streaming_tts_kind(&synthesis.target.model_name)
            .and_then(|_| default_cosyvoice_voice(&synthesis.target.model_name))
            .map(str::to_owned)
    });
    let (stream, format) = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        synthesized = synthesize_with_format_fallback(
            &synthesis.server,
            &synthesis.target,
            &synthesis.text,
            voice.as_deref(),
            requested,
            synthesis.allow_mp3,
        ) => synthesized.map_err(TtsFailure::Upstream)?,
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    if synthesis.allow_mp3 && format == SpeechAudioFormat::Mpeg {
        synthesis.negotiated.set(SpeechAudioFormat::Mpeg);
    }
    // The Provider accepted the sentence: the attempt is billed now, before
    // the first byte, so a disconnect mid-sentence cannot lose the row.
    billing.record().await;
    let mut stream = stream.into_byte_stream();
    loop {
        let chunk = tokio::select! {
            _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
            chunk = stream.next() => match chunk {
                Some(Ok(chunk)) => chunk,
                Some(Err(_)) => return Err(TtsFailure::Stream),
                None => break,
            },
        };
        if !chunk.is_empty() {
            forward(synthesis, epoch_rx, chunk, format).await?;
        }
    }
    Ok(())
}

/// Streams one sentence through a CosyVoice realtime session.
async fn speak_cosyvoice(
    synthesis: &Synthesis,
    billing: &mut Billing,
    epoch_rx: &mut watch::Receiver<u64>,
) -> Result<(), TtsFailure> {
    let provider = synthesis.target.provider_id.to_string();
    let request = CosyVoiceRequest {
        base_url: &synthesis.target.base_url,
        api_key: &synthesis.target.api_key,
        model: &synthesis.target.model_name,
        provider: &provider,
        provider_scope: synthesis.target.scope,
        protocol: synthesis.target.protocol,
        voice: synthesis.voice.as_deref(),
        sample_rate: PLAYBACK_SAMPLE_RATE,
    };
    let mut session = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        session = synthesis.server.model.connect_cosyvoice_tts(request) => {
            session.map_err(TtsFailure::Upstream)?
        }
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    session.send_text(&synthesis.text);
    session.finish();
    let mut spoken = false;
    loop {
        let event = tokio::select! {
            _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
            event = session.events().recv() => match event {
                Some(event) => event,
                None => break,
            },
        };
        match event {
            TtsEvent::Audio(bytes) if !bytes.is_empty() => {
                // The session's first audio is the moment the sentence is
                // billed: a task that failed before it costs nothing.
                billing.record().await;
                spoken = true;
                forward(synthesis, epoch_rx, bytes, SpeechAudioFormat::Pcm).await?;
            }
            TtsEvent::Audio(_) => {}
            TtsEvent::SentenceStarted { .. } | TtsEvent::SentenceEnded { .. } => {}
            TtsEvent::Finished => return Ok(()),
            TtsEvent::Error(error) => return Err(TtsFailure::Upstream(error)),
            TtsEvent::Closed => break,
        }
    }
    if spoken {
        Ok(())
    } else {
        Err(TtsFailure::Stream)
    }
}

#[cfg(test)]
mod tests {
    use super::retire_synthesis;

    #[test]
    fn a_late_old_epoch_completion_does_not_free_a_current_slot() {
        let mut active = 2;
        assert!(!retire_synthesis(false, &mut active));
        assert_eq!(active, 2, "a stale completion must not free a current slot");
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 1);
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 0);
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 0, "the count never underflows");
    }
}
