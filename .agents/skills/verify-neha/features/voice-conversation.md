# Voice conversation

## Sub-features

- `voice-conversation-entry`: A one-to-one Chat with an empty composer shows a voice button at the right of the composer. Selecting it opens the Voice Dock in place of the composer; it is hidden in Groups, in Board Task threads, when the composer has text, and when the Space does not advertise `voice_session`. Opening a conversation calls `stopSpeak()` so read-aloud and live speech never overlap.
- `voice-conversation-dock`: The Dock shows **Connecting…**, **Listening**, **Thinking**, **Speaking**, **Working in background**, **Waiting for you**, or **Voice conversation ended**, plus a local level meter. It offers a Hands-free/Hold-to-talk switch (`data-mode`), mute, switch-to-keyboard, and hang up. Hold-to-talk works on a press and release and on Space/Enter; hands-free uses local voice activity gating. The default mode is stored on this device under `neha.voice.session.mode` (Settings → Voice).
- `voice-conversation-capture`: After the server says `ready`, the client opens the microphone with `getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 } })`, creates a 16 kHz `AudioContext` in the click stack, and loads the same-origin `pcm-capture.worklet.js`. It sends 20 ms 16 kHz Int16LE PCM frames, `start`/`stop`, and local VAD handles hands-free turns. No frames are sent on silence, and the microphone is not opened before `ready` or when the server reports no speech-to-text Model.
- `voice-conversation-protocol`: `GET /api/voice/session?chat=<id>` upgrades to a same-origin WebSocket. The private JSON protocol has client `start`, `stop`, `barge_in`, `mode`, and `ping`, then raw PCM frames; the server sends `ready`, `state`, `partial_transcript`, `final_transcript`, `speaking`, `audio_end`, `waiting`, `done`, `error`, and `pong`, then binary `[u32 BE seq][24 kHz Int16LE PCM]` frames. The server accepts only a readable one-to-one Chat the caller can use, allows one conversation per Chat, and holds each conversation's slot until the socket closes.
- `voice-conversation-turn`: The server transcribes each utterance through a streaming Provider when available (OpenAI `gpt-4o-transcribe`/`gpt-4o-mini-transcribe` Realtime or DashScope Qwen3-ASR Realtime), otherwise through the existing WAV speech-to-text endpoint. A refused or failed realtime session falls back to a separate HTTP-capable transcription Model (or to the same Model when it also serves HTTP); the fallback releases the live target's reservation and admits its own meter/quota before any WAV upload leaves the Space. A realtime-only Model with no HTTP-capable fallback reports `stt_failed` and never posts WAV audio to a live-only endpoint. The transcript is sent as the Chat's ordinary User Message. The followed Run's reply is split into sentences (at least 10 characters, at punctuation including commas or a line break) and synthesized concurrently (up to three in flight, CosyVoice streaming TTS when selected, otherwise the existing PCM speech endpoint), then played in sentence order. Large buffers are cut at a blank; each sentence is announced with `speaking { seq, text }` before its audio, and `done` waits for the server speech queue to drain.
- `voice-conversation-barge-in`: Starting to speak (or holding the push-to-talk control) while the Bot is thinking, speaking, or working sends `barge_in`; the client drops queued playback, the server clears the sentence queue and cancels the followed Runs without writing a Message. While an Approval, credential request, or takeover waits, `barge_in` stops only the speech and never stops the Run or decides the card.
- `voice-conversation-waits`: When a followed Run asks for an Approval, a credential, a takeover, or a Question, the Dock sends `waiting { kind, summary }` and shows a brief instead of the card's controls. Waits are tracked per Run because a Chat can have concurrent Subagent Runs: resolving one wait removes only that Run's entry, and the Dock is refreshed with any remaining wait. Approval, credential, and takeover decisions are never sent by voice; the card on screen is the only way to answer them. A Question can be answered aloud only when it is the sole wait, by matching one of its options (case and whitespace ignored) or with free text, which sends the normal `QuestionDecide` answer; with two waits or any non-Question wait, voice changes nothing.
- `voice-conversation-approval-safety`: The voice protocol has no approval-decide, credential-submit, or takeover-decide frame. A final transcript received while any Approval, credential, or takeover waits does not call `ApprovalDecide` and does not send another Message. Barge-in while any such wait remains stops only speech and never stops a Run. Tools that run longer than the announce delay report `state working` with the tool name; when a Run ends, the reply is announced and `done` returns the Dock to listening.
- `voice-conversation-lifecycle`: One conversation runs at a time across the page. Hanging up, switching Chat or Bot, hiding the page (`neha:window-hidden`), or unmounting stops capture, closes the socket, stops playback, and releases the microphone. The server's realtime handshake, recording transcription, and synthesis run as cancellable tasks: barge-in, a Provider restart, or hang-up aborts them, drops their reservations, and lets the Chat slot go without waiting for the Provider. The realtime handshake is started asynchronously on `start`; audio captured before the socket answers is fed to the session once it opens, and stopping before the handshake answers falls back (or reports there is none) instead of waiting on the Provider. Live STT events carry their session generation, so a late event from a closed session cannot clear a newer session; the adapter's `Error` followed by `Closed` enables the HTTP fallback once and does not abort the buffered recording. A terminal capture/transcription path (silence, rejected audio, failed or empty transcription) returns to the waiting state while any Approval/credential/takeover waits. Switching to read-aloud stops the voice conversation first. The client sends a `ping` every 25 seconds (the relay's idle timeout is 300 seconds) and reconnects nothing automatically after a close.
- `voice-conversation-errors`: Missing speech-to-text Models, missing speech Models, quota/rate limits, provider failures, silence, denied microphone permission, and unsupported browsers each produce the Dock's calm message with a retry or model-settings link where applicable. No error displays a Provider key, audio, transcript, or upstream body.
- `voice-conversation-models`: Automatic selection prefers streaming speech-to-text and streaming speech synthesis Models from the acting User's usable speech Models, falling back to the existing whisper-style transcription and TTS Models. A Local single-Space can use the existing relay; the client's ping keeps the WebSocket alive through it. Providers' Realtime and CosyVoice wire formats are implemented against their 2025/2026 shapes and are covered by fake-WebSocket tests, not live Provider calls.

## How to get to it (user POV)

- Connect an OpenAI-compatible Provider with a chat Model, `whisper-1` (or `gpt-4o-transcribe`), and `tts-1` (or CosyVoice); open a one-to-one Chat and leave the composer empty.
- Select **Start a voice conversation**. Wait for **Listening**, speak, and watch the user Message and the streamed Bot reply appear while the Dock switches to **Speaking**. Select **Hang up**.
- For a first-use or rule-based Approval, ask the Bot to write a file (with an **Ask** rule for `write_file` when the Bot is on a Hosted Computer). The Dock shows **Waiting for you**, the Approval card stays on screen, and speaking does not allow it; select **Allow once** to resume.
- Switch to **Hold to talk** and press the control while a slow reply is speaking: the reply stops and the Dock returns to listening without an extra Message.
- In a Space with only a text Model, select the voice entry: the Dock explains that no speech-to-text Model is connected and the microphone stays closed.
- On a Local single-Space, start `neha serve --relay` and confirm `Relay status: connected`; the voice WebSocket uses the same origin through the relay.

## Driving it with control-neha

```bash
STATE=/tmp/neha-voice-conversation-state.json
node .agents/skills/verify-neha/control-neha.mjs launch \
  --state "$STATE" --binary <built neha> --ui ui/dist
# Point the Owner's browser at a fake OpenAI-compatible upstream that serves
# /v1/models (chat, whisper-1, tts-1), /v1/audio/transcriptions,
# /v1/audio/speech (chunked PCM), and /v1/chat/completions SSE.
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

PR 3 verification assets live in
`/data/workspaces/neha-project-context/work/voice-pr3-verify/` (`fake-upstream.mjs`,
`verify.mjs`, `relay-probe.mjs`); evidence is in
`/data/workspaces/neha-project-context/evidence/2026-12-21-voice-pr3/`.
Chromium runs headless with a controllable fake microphone: an
`AudioContext` oscillator feeds `MediaStreamDestination` behind a
`getUserMedia` override, and the relay probe runs the real `neha-relay` binary
behind a local TLS terminator. Headless has no real sound card or loopback echo
reference, so AEC behavior is not measured there.

Relevant focused checks:

```bash
cargo test --locked -p neha-space --features test-support --test it server::voice_session
cargo test --locked -p neha-space --features test-support --test it server::voice
cargo test --locked -p neha-model-client --lib speech::
cargo test --locked -p neha --lib model::
pnpm --dir ui run check
just ci
```

## Gotchas

- The voice protocol deliberately has no Approval, credential, or takeover decision frame. The UI cannot approve by speech and the server never calls those decisions from a transcript. Wait state is held per Run; while any wait remains, barge-in only stops speech and a transcript neither answers a Question nor sends a Message.
- A realtime handshake and a WAV transcription are cancellable tasks. Do not await a Provider handshake or upload inside the socket loop; the Chat slot must release on hang-up even while a handshake/response is held. A Provider restart aborts dropped-sentence synthesis tasks and remembers their sequence numbers so a queued `Done` cannot retire a second slot.
- A realtime-only Model has no HTTP fallback unless a separate HTTP-capable transcription candidate exists. A fallback target may have a different scope/quota than the live target: dropping the old reservation and admitting the fallback's meter before the WAV upload is required; otherwise a Personal live Model could bypass an exhausted Space fallback. The fallback admission refusal is a `quota` error with no request or row.
- Live `Stt` events are tagged with the generation that opened their session. Do not handle `Error`/`Closed` without checking the generation and that the session still exists; otherwise an adapter's Error+Closed pair double-applies the fallback or an old Closed clears a new utterance's session.
- A streaming speech-to-text session commits once; `finish` must not commit a session whose transcript already arrived. The server falls back to WAV transcription when a streaming session's handshake is refused, and remembers that for the rest of the conversation.
- `on_text_delta` is installed only on Runs followed by a voice conversation; ordinary typing, dictation, and read-aloud never stream text deltas or add a `RunDelta` record.
- The sentence splitter requires at least ten characters and splits at commas as well as sentence-ending punctuation, so a short clause stays in the same sentence. `done` waits for the server's synthesized speech queue to drain; the client's `done` handling returns the Dock to listening while its local playback may still be draining (a non-blocking follow-up).
- The Voice Dock's capture worklet and the existing read-aloud player are different AudioWorklets; both are same-origin scripts under the existing CSP. Do not add `SharedArrayBuffer`, COOP/COEP headers, or cross-origin media.
- A browser without a usable loopback echo cancellation path still allows hands-free playback and hold-to-talk; echo from the Bot's own audio is a device/browser limitation and should be recorded as such, not hidden behind a fake AEC claim.
